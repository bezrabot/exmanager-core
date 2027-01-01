# Design

Sections marked *built* exist in the code. The rest is a plan and was not tried yet.

## The narrow core

Remember who promised what to whom, people outside the firm included, and bring it to the end. Reading a chat, filing a task and reminding are cheap on the market. The free place is the combination: all messengers and calls in one list, an assistant for every person, and agents that do the work.

Success of the first version: in two weeks it finds at least 8 of 10 promises, errs in at most 1 of 10, and the morning messages are still read in the second week. If not, we stop while the code is small.

## Entities

Three: **person**, **group**, **matter**. The rest follows from links.

| Word | Meaning | State |
| --- | --- | --- |
| Person | One record per human with all addresses | built |
| Group | Firm, department, team, or two people with shared matters; groups nest | built |
| Employee | Has a membership in our group, from a date, as member, manager or admin | built |
| Counterparty | Has matters with us and no membership | built |
| User | Any person with a sign-in; a counterparty can become one, the record stays | built (OAuth uses the existing person ID) |
| Matter | Result, due date, source, and three roles: who does it, who needs it, who watches it | built |
| Project | A top matter with its goal and people | planned |
| Promise | A matter one does for another | built |
| External | Somebody outside our group does it | built |

Two links between matters: *within* (one matter above, any depth) and *waits for* (many matters, a date, or somebody's answer). A circle is shown to the person with the question which link to remove; other work goes on.

Over MCP, `add_matter` and `change_matter` accept `waits_for`, an array such as `[{"kind":"matter","value":"matter-id"},{"kind":"until","value":1798632000000},{"kind":"answer_from","value":"person-id"}]`. The date is in UTC milliseconds. Changing the array replaces it; omit it to keep the waits, or pass `[]` to remove them. Use `undo_last` to take back the change. Remove an answer wait when the answer comes.

`list_matters` shows `startable` for each returned matter: an open matter can start if it has no visible open prerequisite, future date or pending answer. Missing and hidden matter links do not block from the caller's point of view. A visible cycle stays in the record and is shown as a chain with a question about which link to remove. A wait cycle made entirely of open matters still blocks its members; it does not stop unrelated work.

- Any matter can be split at any time, a subtree can move or become a project; sources and history stay.
- Today shows only steps that can be done now, each with its path.
- No percentages: show what is left, what holds it and for how many days nothing moved.
- A matter with open sub-matters doesn't close by itself.
- The promise stays on the top matter; a slipping sub-matter warns in time.
- Whoever got a sub-matter sees it, not what lies above.

Path, subtree, circles and "what can start" come from a small library shared with agent-herder. It knows ids and links only, is taken at a fixed commit, and a switch needed by one project moves that piece into the project.

## Several agents, no repeats

The lead is chosen per occasion (a matter and a reason to write), not per person. *The claim rule is built.*

1. An agent claims the occasion, then writes. Another one sees who wrote, what, and the answer. It may add something new.
2. A claim without a message is free again after five minutes, and the inner loop takes it.
3. With the inner loop enabled, due reminders go to the person's private MCP inbox without a subscription. In outer-agent-only mode the same occasions are available to outer agents.
4. One shared Telegram chat, signed messages; a reply goes to its author; quiet hours and the daily number are common.
5. New matters are found using shared taken-message links per approved chat. The inner loop reviews pending messages about every three hours; an outer agent can review them sooner.
6. A find keeps its message, duplicates merge, the person is asked once, a refusal counts for all agents.
7. An agent that can't subscribe is told in an ordinary answer: "3 finds, ask the person".

*Built*: [review overdue counterparty letters](counterparty-reminders.md) in the watcher's private Telegram secretary chat. ExManager previews but cannot send from MCP. Only an explicit reply to the exact question approves that letter, and UserIO keeps one durable outgoing letter and receipt per occasion.

Limit: in its own chat an outer agent can write past these rules. Only the shared chat is enforced.

## One MCP server

Tools, resources and events are the whole surface; the inner loop has no other door.

- *Built* (`crates/mcp`): an HTTP server on rmcp, localhost only, at `/mcp`, for 2026-07-28 and the older protocol with `initialize`. Nine tools: list (also by `held`: mine, or what nobody else holds), read matters, add, change (also close, move, share), take or release the work and, as the watcher, hand it to a viewer, split, undo the last change, people, search, finds that wait for the person's yes. Every answer passes `may_see`: a hidden matter looks like a missing one in lists, counts, search, errors, paths and waits. An answer carries a hint like "2 finds wait for the person's yes" for agents that can't subscribe. A person signs in through [MCP OAuth](sign-in.md) with an administrator-issued one-time invitation tied to their person ID. `Callers` checks each bearer token; an invalid token gets a 401 discovery challenge and no private data. The book is kept in memory until the storage of files is joined.
- One public HTTPS address, own sign-in for everyone (OAuth). It speaks 2026-07-28 and the older protocol: old clients get all tools, new ones events as well.
- *Built*: [MCP events, tasks, and form callbacks](mcp-events.md). The `io.modelcontextprotocol/events` feed reports a newly visible matter, a matter due today, or a recorded answer. The payload is just the matter ID and reason, after checking visibility. Poll and push use the existing `/mcp`; verified webhooks require an operator-approved destination. Call-transcribed events are still planned.
- Works alone. UserIO adds messengers, mail and calls; BezHands adds the person's own machine; agent-herder takes work for agents, and the matter keeps a link to it.
- Outward it goes only through the connections of the person it works for. [Per-person connections](connections-per-person.md) defines who provisions them, where missing events belong, and how to verify isolation at BezHands.
- Telegram voice goes unchanged (OGG/Opus) only to the privately configured OpenAI-compatible transcription server; on failure, tell the sender and keep the recording for another try instead of creating an empty matter.
- *Built*: the [optional inner loop](inner-loop.md) is a separate FastAgent process. It posts own due reminders through MCP and reviews approved, queued chat messages on a cheap model. It has no direct data or delivery access.

## Memory and privacy

- Markdown storage is *built*. Each matter, person and group has one `<id>.md` file in its own entity type's folder. A move changes `within`, not the file name. YAML front matter between `---` lines holds the record's fields; the Markdown below is for goal, decisions, next step and other notes. The store preserves unknown YAML values and the exact Markdown body on rewrite; it may normalize front-matter formatting.
- The `matters-in-files` crate reads a caller-supplied local folder and reports broken files without dropping valid ones. It checks for changes since reading, writes records atomically and keeps prior contents in `.history` in the same folder. Undo restores the latest program change without overwriting a hand edit; undo itself can be undone. Keep `.history` under the same access controls as the records. The caller supplies an already-authorized folder; encryption and access control are separate steps.
- Exact search (GrepMesh) is required. *Built*: [MCP search by meaning](search-by-meaning.md) runs beside it with about two seconds for the meaning worker. Exact results come first. Without the meaning worker the answer still comes and says so.
- Every find has a source and a date; a guess differs from a confirmed fact.
- Each person has an encrypted folder and key on the server, opened only for that person's processes, with their own search inside. Index and vectors lie in the same folder. A shared group has its own folder. Tried with two invented people: [private-folder-trial.md](private-folder-trial.md). *Built* on the installed server without root: a gocryptfs vault per person, the key in RAM and given by the administrator after a restart ([sign-in.md](sign-in.md#private-vaults)).
- The server's owner with full rights can still reach an open folder on purpose; this protects from accidents, other agents and lost disks.
- Memory is measured by 30 real questions with known answers; the questions stay outside the repository.

## Money

*Built for the inner loop:* FastAgent reports tokens per model run. The local model gateway records the signed-in person and the matter, if known, and uses one key and one cumulative token limit per person. A person's own provider goes through the same gateway. The spending administrator sees totals per person and for matters shared with them; private matters are one line without titles or IDs. See [setting up spending and limits](inner-loop.md#token-usage-and-limits).

## Order of work

1. *Built*: `list_matters` uses [the shared work graph](https://github.com/megamen32/agent-herder/tree/29d4ceb235020e1d21c8979a81ad33c8627247d5/crates/work-graph) at a pinned commit for parent links and matter waits.
2. Storage: matters as files, both ways, with undo.
3. The encrypted folder with search inside, tried with two invented people.
4. The MCP server with sign-in: two people, nobody sees the other's private matters.
5. Chats from UserIO and the finding of promises. Consent of the people in a chat comes first.
6. Private reminders and the morning message. [Reminder buttons](inner-loop.md#telegram-reminder-buttons) use the separate UserIO account and its inline helper, initially in an isolated test chat only.
7. *Built*: one [page for the signed-in person](sign-in.md#страница-дел), with ready work, the visible project tree, waiting, and private reminder settings. Closing and undo use the same commands and vault as MCP. The Team tab uses group membership for the roster and scope, and the existing explicit matter visibility rule for every row. It also offers operator-delegated first sign-in for new employees.

## Передача дела агентам

Наблюдатель может передать приватное дело в свою тему agent-herder через
MCP-инструмент \`agent_work\`. Сначала он подтверждает, какие слова можно передать
в эту тему. Затем вызов с \`id\`, \`action: "hand"\`, \`text\` и \`check\` создаёт пункт
в списке темы. ExManager отправляет только согласованный текст и способ
проверки. Название дела, его источник и заметки не отправляются автоматически.
Herder и BezHands по-прежнему решают, кто может взять и выполнить пункт.

В ответе и при чтении дела поле \`herder\` показывает ссылку на тему, номер
пункта и его последнее известное состояние. Для обновления вызовите
\`agent_work\` с тем же \`id\` и \`action: "sync"\`. Если Herder вернул
\`done\` с подтверждением результата в \`note\`, ExManager сохраняет подтверждение
в \`herder.proof\` и закрывает дело, если у него нет открытых поддел.
Если они есть, закройте их и повторите обновление. Фонового опроса нет.

Для настройки положите \`herder.json\` с правами \`0600\` в открытое личное
хранилище наблюдателя (\`private/<id человека>/herder.json\`). Укажите \`url\`
(HTTPS-адрес персонального Herder с путём \`/mcp\`, HTTP допустим только для
тестового локального адреса), \`token\` (личный токен Herder), \`topic\` (тему,
которой разрешено видеть передаваемый текст) и \`member\` (имя наблюдателя
в теме). Не передавайте токен через MCP ExManager и не записывайте его в дело.
У каждого человека своё подключение; без него передача недоступна.

При сбое повторите вызов с тем же делом и подключением: ExManager сначала
ищет прежний пункт, а не создаёт дубликат. Чтобы отозвать незавершённое
поручение, вызовите \`action: "cancel"\`. Отмену должен подтвердить Herder;
затем \`undo_last\` может откатывать локальные записи, не меняя историю Herder.
Дело с такой связью нельзя расшарить: в подтверждении могут быть приватные
сведения из темы.
