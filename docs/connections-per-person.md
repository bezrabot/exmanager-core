# Connections per person

Each employee's assistant signs in as that employee to ExManager. It also has a
distinct managed BezHands connection. The assistant does not get the firm's
provisioning account or another employee's bearer. ExManager does not store a
second copy of BezHands access rules.

| What | Who sets it | Where it is enforced |
| --- | --- | --- |
| Assigned MCP connections and machines | One designated firm administrator assigns specific MCP child and stable machine targets to each employee. | BezHands binds the assistant's credential to that employee's profile. An empty assignment is not a wildcard. |
| Personal MCP connections | The employee adds or removes their own connections within their profile and existing machine access. This cannot grant new machines, another profile, or administration. | BezHands binds private children to the exact owner profile and resolves secrets through the managed connection. The administrator can maintain definitions but cannot use the employee's private connection as that employee. |
| Messengers and calls | The employee authorizes their own UserIO account and decides which chats or calls can be read. An administrator's assignment does not give that consent. | UserIO scopes the account; expose its MCP through that person's BezHands connection. ExManager's existing background intake uses the person's UserIO binding, vault and consent rules. It is not a general gateway for agents. |

For example, the administrator assigns employee A one machine and one MCP
connection, and does the same separately for employee B. A and B can each
have a personal connection in addition. Neither assistant gets the other's
catalog or managed endpoint by guessing a target. Use [the BezHands consumer
profile flow](https://github.com/megamen32/bezhands/blob/d851f5f952e54ac4e66d307d777685cda0a36817/MCP_SERVERS.md#5-profiles-and-the-consumer-connection)
with exact targets, not a shared administrative profile. The administrator
revokes their assignment by removing the grant and can restore the recorded
prior grant after checking the stable target. An employee can disable or remove
their own child and restore its previous definition; revoked credentials must be
authorized again by their owner rather than restored from logs or copied.

## Where the gaps belong

- **BezHands enrollment:** The current shared-fleet writer requires an
  administrator to pin a previously unseen owner-bound child. The self-service
  path belongs on that writer: derive the owner from the caller, require an
  already allowed machine, and keep personal definitions separate from admin
  grants. Do not give employees the provisioning credential to bridge the gap.
- **UserIO events:** Metadata-only `message.received` polling is in the open
  [UserIO PR #226](https://github.com/megamen32/universal-userio/pull/226).
  Finish it in UserIO; never substitute a poll that includes chat bodies. A
  consented call's finalized transcript currently has to be checked using the
  approved meeting's status. Add a scoped transcript-ready event in UserIO
  once all tracks are archived and ready. Events carry stable IDs, not text or
  recordings. The person's existing intake owns its cursor and checks consent
  before fetching any content.
- **BezHands event relay:** Root catalog notifications already follow the
  caller's visible catalog. They are not a relay of child events. If an
  assistant needs an upstream event feed through BezHands, add the relay there
  under the same owner-profile and target checks as the child tool calls.
  Until then, keep the existing background intake and do not advertise event
  relay support. ExManager's own matter events are independent.

Design review in the `exmanager-core` coordination topic: proposal **#62**,
coordinator reply **#63**. The coordinator agreed with the split and added
employee self-service for personal MCP connections. This design does not
deploy profiles or ship the upstream gaps.

## One isolation check

Run the following from the root of this repository, with a clean BezHands
checkout at `d851f5f952e54ac4e66d307d777685cda0a36817` (release 1281) in
`BEZHANDS_DIR`. The overlay runs the fixture against the actual Hub HTTP
handler without changing the BezHands checkout or starting a deployed Hub.

```sh
exmanager_dir=$PWD
(
    cd "${BEZHANDS_DIR:?set to the pinned BezHands checkout}/go-hub" || exit
    overlay=$(mktemp) || exit
    trap 'rm -f "$overlay"' EXIT
    python3 - "$overlay" "$exmanager_dir" <<'PY' || exit
import json
import pathlib
import sys
virtual = pathlib.Path.cwd() / "internal/hub/exmanager_connections_per_person_test.go"
source = pathlib.Path(sys.argv[2]) / "deploy/tests/bezhands_connections_per_person_test.go"
pathlib.Path(sys.argv[1]).write_text(json.dumps({"Replace": {str(virtual): str(source)}}))
PY
    go test -overlay="$overlay" ./internal/hub -run '^TestExManagerConnectionsPerPerson$' -count=1 -v
)
```

The test seeds two invented profiles with independent credentials and distinct
machines, assigned children and personal children. Each discover response must
contain exactly the caller's fixture targets. Each credential must be accepted
at its own personal endpoint and denied at the other one. This checks access,
not the not-yet-built enrollment or event flows.
