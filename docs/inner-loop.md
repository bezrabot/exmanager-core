# Run ExManager's inner loop

The inner loop is opt-in for each person. A systemd user timer starts a
separate, one-pass FastAgent process on enable, then about every three
hours, and checks at 07:00 Moscow time. The process reads only the
signed-in person's ExManager MCP tools. Dot, Claude
and other agents can stay connected without any subscription or special
coordination service.

The worker first calls `what_to_say_now` with `post_to_inbox: true`. ExManager
claims and posts the person's own due/overdue reminders in their private
in-app inbox, using the same occasion records as outer agents. Delivery
is the durable record itself, not a second write. An MCP client reads
`reminder_inbox` and can acknowledge a reminder using `occasion` with
`action: answered`. This hides it from the inbox, without allowing a repeat.
Quiet hours and daily limits still apply. The reminder inbox and chat review never send to a counterparty. The
optional [morning delivery](#morning-delivery-through-userio) uses a separate
private configuration and sends only to the person's own Telegram chat.

Next, the worker takes batches from `review_chat_messages`. An approved
connection queues incoming messages with the existing `message-intake`
command using `--defer` **instead of** the model options. No text from an
undecided or refused chat is queued. A low-cost model reviews each pending
message without tools or conversation history; only that message is
given to the model. If the connection already knows which visible matter
the message is about, it can supply `--defer --matter MATTER-ID` at intake. Otherwise
the review is counted without a matter; promise finding does not guess a
matter. The same MCP tool submits the findings, rechecks chat
consent and marks the link taken. An outer agent may review it sooner
through the same tool. Findings wait for the person, and nothing is sent
to the chat. A failed review leaves the message available for a later pass.

## Enable on the installed server

These steps use a release that includes `inner-loop.py` and a dedicated
FastAgent MCP 0.11.10 environment. Create it with Python 3.12 or later:

```sh
LOOP_VENV="$HOME/.local/share/exmanager-core/inner-loop-venv-0.11.10"
python3.12 -m venv "$LOOP_VENV"
"$LOOP_VENV/bin/python" -m pip install 'fast-agent-mcp==0.11.10'
```

Do not use a
shared FastAgent home, a shared OAuth identity or a repository checkout
for credentials. Use the model provider the person agreed to use for
their approved chat messages.

1. Make a directory (mode 0700), for example
   `~/.local/state/exmanager-core/inner-loop/INVENTED-ID`. In it, create a
   private `fast-agent.yaml` such as:

   ```yaml
   default_model: openai.gpt-4.1-mini
   mcp:
     servers:
       exmanager:
         transport: http
         url: https://exmanager.invalid/mcp
         auth:
           oauth: true
   ```

   Use the installed MCP URL and provision the person's model credentials
   in that home using FastAgent's normal provider setup. Sign the home in
   with an invitation from the same environment the passes run in, because
   the keyring of the systemd user service is what they read:

   ```sh
   WORKER="$PWD/bin/current/inner-loop.py"
   GATEWAY="$HOME/.local/state/exmanager-core/model-gateway"
   deploy/exmanager.sh invite INVENTED-ID | systemd-run --user --quiet --pipe --wait --collect \
     -p WorkingDirectory="$LOOP_HOME" -p UMask=0077 \
     "$LOOP_VENV/bin/python" "$WORKER" "$LOOP_HOME" --gateway "$GATEWAY" --sign-in
   ```

   This plays the person at [ExManager sign-in](sign-in.md) from the server
   and keeps the refresh token in the keyring, so every later pass renews the
   sign-in by itself. An access token alone lasts ten minutes; a pass that
   reports `MCP sign-in is required` has lost its refresh token (a revoked
   person, or thirty days without a pass) and needs this command again. Run
   it for one home at a time and never while a pass is running: reusing a
   spent refresh token ends that sign-in. The loop needs no other person's
   access.

2. To review chats, set up [the model gateway](#token-usage-and-limits)
   and the private \`gateway.key\`. Without it the loop still handles
   reminders and mornings; it leaves queued chats untouched.

3. After sign-in, opt in only the intended home:

   \`\`\`sh
   touch "$LOOP_HOME/enabled"
   sh deploy/exmanager.sh install
   \`\`\`

   The deploy script installs the unit templates that come with the chosen
   release, and enables only opted-in instances. It stops passes before
   switching releases. Rolling back installs the matching units, or takes
   them down for a release that did not ship them. The homes, authorizations,
   morning receipts, and model usage are not removed.

   For an immediate pass use
   \`systemctl --user start exmanager-core-inner-loop@INVENTED-ID.service\`.
   The journal reports counts without message contents. For a different
   time zone, set the instance timer's \`OnCalendar\` to a time within its
   local morning window with a systemd user drop-in.

## Token usage and limits

The gateway is local to the installed worker, not a network proxy. Keep it
and the worker homes under the trusted ExManager service account. Do not
give ordinary users or spending administrators filesystem access to these
directories. The administrator receives the report, not the gateway
database, worker files, or model keys.

1. Create `~/.local/state/exmanager-core/model-gateway` with mode 0700 and
   a `settings.json` inside with mode 0600. For example:

   ```json
   {
     "administrator": "invented-admin",
     "people": {
       "invented-person": {"key": "replace-with-a-private-key", "token_limit": 100000}
     }
   }
   ```

2. Give each person a different random gateway key. Put that person's key
   in `gateway.key` in their FastAgent home, mode 0600. This is separate
   from the model provider key. The gateway matches the key to the person
   returned by the signed-in MCP session, not a name supplied by the
   message or by the model.
3. Set the model and provider in the person's FastAgent home as usual.
   Their own models go through the same gateway and must return token usage
   in a format FastAgent understands. Start a new pass after changing the
   settings or rotating a key.

The lifetime token limit counts input and output tokens across models and
passes. Zero blocks all model runs. The exact count is known on completion:
the final run can cross the limit, but the next run will not start, including
in a concurrent pass. The loop prints the reason and leaves messages queued;
model-free reminders still run. These limits apply to the installed inner
loop, not to independent clients or direct provider calls.

Run a report as the service operator, using the person's or the spending
administrator's normal MCP sign-in in a **trusted** FastAgent home:

```sh
WORKER="$PWD/bin/current/inner-loop.py"
GATEWAY="$HOME/.local/state/exmanager-core/model-gateway"
"$LOOP_VENV/bin/python" "$WORKER" "$LOOP_HOME" --gateway "$GATEWAY" --report person
"$LOOP_VENV/bin/python" "$WORKER" "$ADMIN_HOME" --gateway "$GATEWAY" --report admin
```

The spending administrator sees person totals and sums for currently shared
matters they can see. All other attributed usage is one sum, with no private
titles, IDs or run details. Reviews without a known matter are counted
separately. The person's report only includes their own spending, uses
their current matter access, and can be given to that person alone.

Each run is first written to `runs.sqlite3` as unconfirmed. If the process
dies or the model does not report usage, that person's next model call is
blocked rather than treated as free. With that person's worker stopped,
list run IDs with `--gateway "$GATEWAY" --unconfirmed`, then use
`--gateway "$GATEWAY" --resolve RUN_ID TOKENS` with the verified usage
(0 only for a known unbilled run). To undo that correction, use `unknown`
instead of a token count, or restore the previous verified count. Back up
the private settings and SQLite file with passes stopped; keep them on
rollback so upgrading again does not reset spending.

## Private morning preview for an invented person

The preview is off unless `morning-test.json` exists in the dedicated
invented person's private FastAgent home (mode `0700`). Sign in to MCP
as that invented person, using an isolated data root. Example settings:

```json
{"person": "invented-orbit", "timezone": "Europe/Moscow"}
```

The person ID must start with `invented-`; the time zone is an IANA
name. The existing timer checks the preview on passes between 06:00
and 10:00 local time (end exclusive). Missed mornings are not backfilled.
The pass reads `list_matters` over MCP and only considers current open
matters watched by the configured person. It picks one focus, prioritizes
due and overdue matters, and distinguishes work that is waiting when
ranking it. The message names the selected matter without inventing a next
step. The previous note helps vary the focus. If there are no open matters
or the proposed note
would repeat one already delivered, the preview stays silent.

Delivery is one local file `morning-test-inbox/YYYY-MM-DD.json` in that
home. Read its `text` field there. It is not the regular reminder inbox
and is not sent to a chat, a model provider, or the service journal.
Concurrent runs and retries cannot overwrite a delivered date. To
disable the preview, remove `morning-test.json`; the normal loop still
runs. Remove or move the private inbox to undo the preview files.
Do not enable it for real accounts or connect this inbox to a real chat.

## Morning delivery through UserIO

Use an isolated test chat with invented text before enabling the owner's
connection. Real delivery is a separate, explicit opt-in after the owner
agrees. Keep the token and config in private mode-0600 files outside the
repository. Use the existing UserIO bearer, scoped to the intended direct
Telegram chat where possible. Example \`morning-delivery.json\` in the
private loop home:

\`\`\`json
{
  "person": "invented-owner",
  "timezone": "Europe/Moscow",
  "endpoint": "https://userio.example",
  "token_file": "/private/userio-token",
  "account_ref": "telegram:123",
  "conversation_id": "conv_invented_owner"
}
\`\`\`

The worker checks the signed-in person and the configured direct Telegram
chat and account. It prepares the exact text with a date-stable request
ID, then confirms only that draft. The private
\`morning-inbox/YYYY-MM-DD.json\` records the claim before sending and the
receipt state after it. If interrupted after claiming, the next pass reads
the original draft and never sends it again. If it is not confirmed, inspect
the original draft and reconcile delivery in UserIO before taking further
action; do not delete the claim or create a replacement to get around an
uncertain send. Move \`morning-delivery.json\` out of the home to stop Telegram
delivery without stopping the private reminder inbox.

## Telegram reminder buttons

The opt-in mirrors new private due and overdue reminders from the inner loop
to **Saved Messages on a dedicated test account only**. Use invented matters;
do not enable this on an owner's regular loop home. The normal morning message
and counterparty approvals do not change. «Готово» closes the exact version
the reminder was about. «Не сейчас» leaves the matter open. If the matter
changed since the reminder or has open sub-matters, the button does not close
it. `undo_last` reopens a matter without letting the old tap close it again.

First use UserIO's `message_buttons` to verify the dedicated account, the exact
Saved Messages chat (native peer equals the account ID), the inline helper and
a single event for a tap. Verify that only one connector owns the account
session. The helper's token stays in UserIO; ExManager must not start another
Telegram session or another helper poller. Do not buy Premium. If the isolated
binding or its token is unavailable, stop and notify the coordinator.

Enable the existing inner loop for an invented person and put
`telegram-reminders.json` in that private home (mode `0600`):

```json
{
  "person": "invented-owner",
  "account_ref": "telegram:123",
  "conversation_id": "conv_invented_saved",
  "bot_ref": "456",
  "proof_request_id": "invented-userio-smoke-send",
  "start_at_ms": 1798758000000,
  "facade_command": ["/private/bin/userio-mcp-facade", "--config", "/private/facade.json"]
}
```

Set `start_at_ms` to the opt-in time in UTC milliseconds, before generating
the invented reminders. `proof_request_id` names the prior UserIO smoke
message: a read-only status call verifies its account, self-peer, chat and
helper before any matter title is sent. Give the facade access to
`message.buttons` for this account only. The command runs the stdio facade
or a private transport to it; it does not run the Telegram connector.

A pass sends each eligible occasion once and polls taps using the private
`telegram-reminder-state.json` cursor. A lost send reply is read back by its
original request ID. A lost close reply can be retried with the same tap key:
the matter and the receipt are committed together. Taps are handled on the
next inner-loop pass; the regular timer runs roughly every three hours.
Remove `telegram-reminders.json` to stop both sending and reading taps. Keep
the state and UserIO journal if you re-enable, so earlier sends and taps do
not repeat. No delivery to real people is enabled by this setup.

## UserIO secretary

An opted-in home can also answer people who write to the UserIO manager from
their own Telegram accounts (wish 16). A user timer starts a pass about every
30 seconds; the pass reads only the configured direct chats, one by one, with
\`userio.channels.read\`, and never touches any other chat. The person is
identified by the private settings, never by the message text.

For every new incoming message the pass claims the message id once in the
private home. It handles text over the same signed-in MCP session as the
loop and answers in the same chat with \`userio.messages.prepare\` and a
confirmed send. A claimed message is never sent twice: an interrupted pass
reconciles its claim against the draft receipt before anything goes out
again. Ordinary conversation gets an answer without adding or closing a
matter. The text model receives today's date in the person's time zone.
When it cannot process the message, the reply says the message stayed in
the chat and no matter was created. To try again, send the request again
once a route is working; there is no automatic replay of that reply.

For a Telegram voice message the secretary downloads the original from that
account and hands it to [\`voice-intake\`](mcp-data.md#voice-intake) through a
private pipe. The command keeps it in the signed-in person's open vault and
transcribes only on the configured transcription server. The secretary
uses the transcript as the message text: the same model can add or close
matters and reply in the same chat. A new matter uses the Telegram message
ID as its source; the secretary does not create a separate find.
If transcription fails, the sender is told that the recording was kept
for another try. To recover the transcript locally, run \`voice-intake
--transcript-only\` with the saved \`source\` and omit \`--recording\`. This
does not replay the secretary's reply. The journal carries counts and safe
failure reasons, never message text, provider response bodies or keys.

The private \`secretary.json\` in the home turns the secretary on; moving it
out stops the passes:

\`\`\`json
{
  "person": "invented-orbit",
  "timezone": "Europe/Moscow",
  "endpoint": "https://userio.example",
  "token_file": "/private/userio-token",
  "model_routes": [
    {"model_base": "https://primary.example/v1", "model": "invented-primary", "model_key_file": "/private/primary-key"},
    {"model_base": "https://backup.example/v1", "model": "invented-backup", "model_key_file": "/private/backup-key"}
  ],
  "transcription": {"base": "https://speech.example/v1", "model": "invented-speech", "key_file": "/private/speech-key"},
  "chats": [{"conversation_id": "conv_invented_test", "account_ref": "telegram:123", "start_at": 1798721447}]
}
\`\`\`

The endpoint and token are the same UserIO bearer as morning delivery uses.
Each chat must be a stored direct Telegram conversation of the configured
account. \`start_at\` (unix seconds) is optional: without it the pass answers
only messages that arrive after the first one, with it also everything sent
from that moment on. Every model route must be one the person agreed to;
its key file stays private and the model sees only that person's matters.
The secretary tries `model_routes` in order, moving to the next route on
HTTP 429, HTTP 5xx or timeout. The journal records the route number and why
it failed. Old settings with only top-level `model_base`, `model` and
`model_key_file` still describe one route. Back up `secretary.json` before
replacing those fields with the list; restore it if rolling back the release.
After rollout, verify with an isolated UserIO diagnostic chat, an approved
working backup and a test first route that returns 429. No real chat is
needed for this check.

Both the secretary pass and the inner-loop pass take \`secretary.lock\` in the
home: two sessions of one home must never refresh the sign-in together
(see the refresh token rule above). Enable the units with
\`sh deploy/exmanager.sh install\` after adding \`secretary.json\`; the timer
starts only for homes that have the file.

## Disable or replace

For external-agent-only mode, remove the opt-in and stop both the schedule and any active pass:

```sh
rm "$LOOP_HOME/enabled"
systemctl --user disable --now exmanager-core-inner-loop@INVENTED-ID.timer
systemctl --user stop exmanager-core-inner-loop@INVENTED-ID.service
```

This does not stop MCP or cancel an existing reminder record. Stop
deferring new imports if nobody reviews the queue; an outer agent can
finish pending messages over MCP. Remove the worker's local OAuth session
when decommissioning it. Withdrawing chat approval deletes that chat's
pending text. Normal undo still applies to findings.

To replace FastAgent, override the service command or run another
scheduler. Use a distinct stable agent ID for a different agent and the
same MCP tools; there is no internal loop API or privileged data path.
Before rolling back, stop the loop and finish reviewing queued messages
or take a private backup: an older build may drop unknown queue fields
when rewriting a chat list. When rolling back to a release before the
gateway, restore the matching unit template before re-enabling a timer; otherwise the file condition
skips it. An old worker has no spending limit, so leave it off if the
limit must stay in force.
