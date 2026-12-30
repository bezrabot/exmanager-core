# MCP data on disk

`exmanager-mcp serve --data FOLDER` is the only server mode. Keep this
folder separate from the OAuth directory. The server creates the common
directories. Before using a person’s private data, provision their vault
and its `matters` and `finds` subdirectories (mode `0700`), **inside** the
open mount, not beneath a closed mount point:

```
FOLDER/
  private/INVENTED-ID/matters/  # the watcher's private Markdown records
  private/INVENTED-ID/finds/    # that person's Markdown finds
  private/INVENTED-ID/.history/ # private write intents and undo history
  shared/                     # only the current files of matters with viewers
  directory/people/           # person Markdown records
  directory/groups/           # group Markdown records
  directory/memberships.json  # optional memberships
```

The OAuth person ID is the vault directory name and must be a plain
filename component. The service must already have access to an open vault;
it does not unlock vaults or fall back to plaintext when they are closed.
A missing vault does not stop shared reads or another person’s private work.
Writing a shared matter needs both the editor’s vault (the undo index)
and the watcher’s vault (the actual history). The editor’s index contains
no matter text. No revision, pending write, or private publication is
stored in `shared`. An older standalone store with `shared/.history` must
be migrated into authorized vaults before serving; MCP refuses it. Keep vaults and the server data root accessible only
to the service/authorized local operators, not to HTTP clients.

Share or unshare using `change_matter`, not by editing the watcher or
viewers in YAML. A cross-folder move durably prepares both versions in
the watcher’s vault, removes the old live file, then publishes the new
one. Recovery resumes after either step; if the vault is closed the move
waits for it to reopen. If a hand edit conflicts during recovery, the
prepared version remains readable in the vault’s history. Do not remove
history files to fix a conflict. MCP notifies the vault owner once, without
showing a server path, and leaves the set-aside text intact. Undo skips
set-aside attempts (both edits and undo attempts) and checks visibility
and exact current bytes before reversing an older applied edit. A hand
edit of other fields is visible
on the next request. Pass `revision` from `read_matter` as `if_revision`
to `change_matter` to refuse changes based on a stale read. Exact bytes are compared again before writing;
editors that need exclusion through the final atomic rename must
cooperate with the data root’s `.mcp-lock`.

`occasion` records coordination only, never delivers a message. Agents
of one signed-in person must pass distinct stable `agent` IDs and use
the same reason string for the same occasion. With `action=claim`, write
only if `speak=true` **and** you already have the watcher’s consent for
outward contact. Use `action=said` with `agent`, `to`, and `text` to
record the sent message; use `action=answered` with `to` (the addressee
who replied) and `text` to record the first reply. All actions require
visibility of the matter. The records stay in the signed-in person’s
vault and are not undone with matter edits.

Call `what_to_say_now` with `{"agent":"stable-agent-id"}` to get and claim
ready reminders about open matters watched by the signed-in person. Each
reminder has `id`, `reason`, `kind`, `to`, `due` (UTC milliseconds or null),
and `confirm_by` (the watcher for outside letters, otherwise null). Use
`id`, `reason`, `agent`, and `to` with `occasion` to record what was
actually said. The tool does not send anything or grant consent. A silent
claim lasts five minutes and suppresses repeat handouts even to the same
agent. Record `said` to prevent further handouts for that occasion.

Reminders use the core defaults: UTC, quiet from 22:00 to 08:00, five
messages per addressee per day, and an outside reminder starting one day
before the due date. The daily count uses timestamps recorded by `said`;
older records without a timestamp still prevent repeats. A single
top-level directory group is treated as home; without one, another doer
is treated as outside. The watcher must confirm outside letters.
