# MCP events, tasks, and questions

Compatibility report for the requesting agent, 31 December 2026. `2026-07-28`
is the latest published [MCP revision](https://modelcontextprotocol.io/specification/latest).
Events is a separate Beta extension ([SEP-3415], [pinned specification]).
Tasks is the [2026-07-28 Tasks extension], not the experimental
`2025-11-25` tasks API. Form callbacks use core [multi-round-trip requests].
Support below is documented or observed in source, not a live vendor test.
A blank entry in the community matrix is not evidence that a feature is absent.

| Client | Core subscriptions / task status stream | Events poll / push | Events webhook | Modern Tasks | Form callbacks |
| --- | --- | --- | --- | --- | --- |
| [Claude Code] | Tasks can be followed; exact status transport not assumed | Both, public beta, v2.1.345+ with opt-in | Not documented | v2.1.304+ in supported sessions | Interactive terminal; cloud/headless limitations |
| [Claude chat, Desktop and Cowork][Claude Code] | Not verified for ordinary Desktop/chat | Not verified outside Claude Code | Not documented | Supported cloud connectors in eligible chats/sessions; not ordinary Desktop parity | Some cloud task UIs and the Desktop Code tab; not all chat/Cowork surfaces |
| [ChatGPT] | Not verified | Not supported for Events | Documented with callback verification | Not verified | Not verified for MCP form elicitation; plugin action approvals are different |
| [BezHands] | Managed resource relay and task notifications are server/gateway features | No general Events consumer verified | Not verified | Shell gateway has a specific child-task bridge; not a general client claim | No general client form flow verified |
| [FastAgent] | Documented task polling; push task status not required | Both on current upstream; use modern mode if auto does not select it | Not implemented | [Yes][FastAgent Tasks]; foreground polling and interactive detach | Yes via client callbacks; interactive surface needed |

The local FastAgent checkout checked here predates the upstream Events/Tasks
sources. Upgrade or verify capabilities on the actual client before relying on
them. The server does not assume support from the client name.

## Subscribe

1. Sign in as the person and call `server/discover` at `/mcp` using
   `2026-07-28`. Then call `events/list`. Subscribe to `matter.changed` with
   empty arguments. Use `Mcp-Method` and for named requests
   `Mcp-Name: matter.changed`, plus the modern per-request `_meta`.
2. For poll, call `events/poll` (`{"name":"matter.changed","cursor":null}`) to
   start at the present. Subsequent requests must send the returned cursor.
   For push, POST `events/stream` with the same subscription and keep the SSE
   response open. Persist cursors from active, event and heartbeat messages;
   closing the request unsubscribes.
3. For webhook, the operator sets `EXMANAGER_WEBHOOK_HOSTS` to an explicit
   comma-separated list of approved HTTPS callback hostnames, then restarts
   the service. Until then the descriptor offers only poll and push. The
   person's authenticated client calls `events/subscribe` with
   `delivery: {type:"webhook",url,secret}` and the last cursor. It must echo
   the signed verification challenge before receiving data. Refresh before
   `refreshBefore` (grants are at most 60 seconds); use
   `events/unsubscribe` with the same name and delivery URL to revoke.
   Delivery resolves and pins a public IPv4 address on every attempt and does
   not follow redirects or use proxies. It sends Standard Webhooks signatures,
   not the person's OAuth token. No live vendor callback was configured.

The event payload is `{"id":"matter-id","reason":"new_matter"}`. Other reasons
are `due_today` (open matter, UTC calendar day, including on the day boundary)
and `answered` (a recorded answer on an occasion). The standard envelope adds
a cursor and occurrence metadata, not matter text, source, who answered, or
reply. Sharing a matter can make it newly visible. A replay rechecks current
visibility; unsharing prevents future delivery, not recall of delivered IDs.
Deadlines still belong to the reminder loop, even if nobody subscribes.

This is a bounded in-memory feed of observed state changes, not an audit log:
a poll sees changes between snapshots, and streams/webhooks sample even when no
tools are called. Multiple changes between samples can collapse; process
restarts and expired/truncated cursors can miss occurrences. On a gap, list
matters again. A feed does not replay another person's cursor, and bootstrapping
does not send historical matter IDs.

## Check an installation

Use two disposable sign-ins and isolated data. Start a poll or push
subscription as the first person. Add a private matter as the second person,
then one as the first. Only the first person's new matter ID should arrive.
Set its due date to today (UTC); the next event should be `due_today` for the
same ID. Neither result should contain a title. Unsubscribe or close the stream,
then discard the disposable fixture. The HTTP boundary tests in
`crates/mcp/tests/two_people/events.rs` exercise this without real data.

## Tasks and asking the person

`search` uses an asynchronous read-only task when the request declares
`io.modelcontextprotocol/tasks`, with `tasks/get` and cooperative cancellation.
The handle is scoped to the signed-in person. Search output is withheld if the
visibility it depended on has changed. Results are short-lived in server
memory; after a restart, call search again. Without opt-in, search is still an
ordinary tool call. No task-status push is advertised; follow the poll interval.

On a modern form-capable client, `finds` with `answer` but no `yes` asks the
person through `elicitation/create` in an `input_required` result. A retry
must carry the returned request state and the person's form response. Declining
or closing the form records nothing. The original `finds` listing and explicit
`answer` / `yes` flow remain available to older clients. The result can be undone
with the existing undo tool.

[SEP-3415]: https://modelcontextprotocol.io/seps/3415-events-extension
[pinned specification]: https://github.com/modelcontextprotocol/ext-events/blob/537c03d0815f422ce2b347651185164d53abbd32/specification/beta/events/events.mdx
[2026-07-28 Tasks extension]: https://github.com/modelcontextprotocol/ext-tasks/blob/09781e83a0ff0367b7df591ceb21ad9562d0e229/specification/2026-07-28/tasks.md
[multi-round-trip requests]: https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/mrtr
[Claude Code]: https://code.claude.com/docs/en/mcp
[ChatGPT]: https://developers.openai.com/plugins/build/mcp-events
[BezHands]: https://github.com/bezrabot/bezhands/blob/85dac402/docs/MCP_MODERN_PROGRAM.md
[FastAgent]: https://github.com/evalstate/fast-agent/blob/main/docs/docs/mcp/events.md
[FastAgent Tasks]: https://github.com/evalstate/fast-agent/blob/main/docs/docs/mcp/tasks.md
