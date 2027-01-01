package hub

import (
	"encoding/json"
	"net/http"
	"reflect"
	"sort"
	"testing"
)

// Run against the BezHands Hub using the overlay in docs/connections-per-person.md.
func TestExManagerConnectionsPerPerson(t *testing.T) {
	s := New(Config{ConfigDir: t.TempDir(), PublicOrigin: "https://hub.example", OAuthClientSecret: "fixture-signing-key"})
	t.Cleanup(func() { _ = s.Close() })

	people := []string{"fixture-a", "fixture-b"}
	for _, person := range people {
		machine := "shell:" + person
		assigned, personal := person+"-assigned", person+"-personal"
		targets := []string{"hub", machine, "mcp:" + machine + ":" + assigned, "mcp:" + machine + ":" + personal}
		s.agents[machine] = &Agent{AgentID: machine, Kind: "virtual_shell", Transport: "heartbeat", Status: "online", Meta: map[string]any{
			"approved": true, "server_id": person + "-executor", "mcp_agents": []any{
				map[string]any{"ref": assigned, "enabled": true, "transport": "streamable-http"},
				map[string]any{"ref": personal, "enabled": true, "transport": "streamable-http",
					"owner_profile_id": person, "connection_scopes_version": 1, "connection_instance": "fixture-generation"},
			},
		}}
		s.accessProfiles[person] = AccessProfile{ID: person, Version: 1, AccessMode: accessModeFull,
			AllowedTargets: targets, AllowedTools: []string{"discover"}}
		s.managedMCP[person] = managedMCPToken{ID: person, ClientID: person, TokenKind: configuredMCPBearerTokenKind,
			TokenDigest: configuredMCPBearerDigest(person), ProfileID: person, Scope: "gptadmin.read gptadmin.exec", AccessMode: accessModeFull}
	}

	if err := saveAccessProfilesState(s.accessProfilesStatePath(), s.accessProfiles); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	err := s.saveManagedMCPStateLocked()
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}

	for i, person := range people {
		t.Run(person, func(t *testing.T) {
			machine := "shell:" + person
			w := oauthInventoryRequest(t, s, http.MethodPost, "/mcp", person, map[string]any{
				"jsonrpc": "2.0", "id": 1, "method": "tools/call",
				"params": map[string]any{"name": "discover", "arguments": map[string]any{"detail": "full"}},
			})
			var reply map[string]any
			if w.Code != http.StatusOK || json.Unmarshal(w.Body.Bytes(), &reply) != nil {
				t.Fatalf("discover HTTP %d: %s", w.Code, w.Body.String())
			}
			var got []string
			discovery := mapValue(mapValue(reply["result"])["structuredContent"])
			for _, row := range outputRows(discovery["servers"]) {
				if id := firstString(mapValue(row), "server_id"); id != "hub" {
					got = append(got, id)
				}
			}
			sort.Strings(got)
			want := []string{"mcp:" + machine + ":" + person + "-assigned", "mcp:" + machine + ":" + person + "-personal", machine}
			if !reflect.DeepEqual(got, want) {
				t.Fatalf("discovered %v, want only %v (response: %s)", got, want, w.Body.String())
			}
			initialize := func(owner string) (int, []byte) {
				t.Helper()
				w := oauthInventoryRequest(t, s, http.MethodPost, "/connection/"+owner+"-personal/mcp", person, map[string]any{
					"jsonrpc": "2.0", "id": 2, "method": "initialize",
					"params": map[string]any{"protocolVersion": "2025-11-25"},
				})
				return w.Code, w.Body.Bytes()
			}
			code, body := initialize(person)
			var own map[string]any
			if code != http.StatusOK || json.Unmarshal(body, &own) != nil || mapValue(own["result"]) == nil {
				t.Fatalf("own connection failed: HTTP %d: %s", code, body)
			}
			if code, _ := initialize(people[1-i]); code != http.StatusForbidden {
				t.Fatalf("foreign connection not refused: HTTP %d", code)
			}
		})
	}
}
