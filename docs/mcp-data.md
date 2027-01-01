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
  private/INVENTED-ID/chats.json # that person's chat list and taken message links
  private/INVENTED-ID/reminders.json # that person’s reminder settings, if changed
  private/INVENTED-ID/recordings/ # original voice bytes and source links
  private/INVENTED-ID/.history/ # private write intents and undo history
  shared/                     # only the current files of matters with viewers
  directory/people/           # person Markdown records
  directory/groups/           # group Markdown records
  directory/memberships.json  # optional memberships: member, manager, admin
  directory/web-onboarding.json # optional list of IDs approved for first web sign-in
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

To delegate first browser sign-in to a group administrator, the operator
provisions a new directory person, an active \`member\` membership and an
empty vault, then adds the person ID to \`directory/web-onboarding.json\`
(a JSON array of person ID strings). Only use this list for new people, not
for account recovery. The web form refuses accounts with prior credentials,
nonempty or unavailable vaults, or access to existing shared matters. Do not
pre-share matters with a pending account. Once the person has signed in, the
administrator cannot issue another link for that ID, even after sign-out
or revocation. Keep using the operator's regular sign-in workflow for existing
accounts, managers, administrators and MCP. Removing an ID from the list
blocks redemption while it is absent; revoke or replace the link to cancel
it permanently. Keep the approved list separate from Git like the directory.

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

By default reminders use UTC, quiet hours from 22:00 to 08:00, five
messages per addressee per day, and an outside reminder starting one day
before the due date. In the web settings or with `reminder_settings`, the
signed-in person can change the UTC offset (minutes east), quiet hours
(local minutes since midnight in MCP) and daily limit for reminders to them.
Omit `settings` to read; pass all four fields to replace:
`{"settings":{"offset_min":180,"quiet_start_min":1320,"quiet_end_min":480,"max_per_day":5}}`.
`undo_last` can undo these changes just like a matter edit. Other addressees
still use defaults; their private settings are not read. The daily count
uses timestamps recorded by `said`;
older records without a timestamp still prevent repeats. A single
top-level directory group is treated as home; without one, another doer
is treated as outside. The watcher must confirm outside letters.

The [inner loop](inner-loop.md) calls the same tool with
`post_to_inbox: true` to post its own due/overdue reminders, without
claiming outside letters. `reminder_inbox` lists the signed-in person's
unacknowledged, visible due reminders, using the same durable standing.
Acknowledging via `occasion` with `action: answered` removes the reminder
from the inbox without resetting its standing.

## Chat list and message intake

Each person has their own chat list in their vault, in `chats.json`: for
every chat an id, a category, the person's yes or no to reading it, and the
links of the messages already taken. Nobody else decides or sees it. A
trusted local command shows the list, sets a decision and forgets a chat;
no model is involved:

```sh
exmanager-mcp chats INVENTED-ID --data /path/to/data
exmanager-mcp chats INVENTED-ID INVENTED-CHAT --data /path/to/data --read yes --category work
exmanager-mcp chats INVENTED-ID INVENTED-CHAT --data /path/to/data --forget
```

A trusted local importer delivers one message at a time. It must resolve
the person ID from its authenticated account mapping, not from the message,
and must have permission to send that person's messages to the configured
model server. A later UserIO connection can hand off the same fields with
this command. Do not let remote users invoke it on the server.

```sh
exmanager-mcp message-intake INVENTED-ID --data /path/to/data \
  --chat INVENTED-CHAT --link 'https://chat.invalid/c/5/messages/1' \
  --author 'Invented Author' --at 1767072000000 --text 'I will send the document tomorrow.' \
  --model-base https://model.invalid/v1 --model MODEL \
  [--key-file /path/to/private-key-file] --timeout-seconds 30
```

All model settings are explicit: there is no default address and no default
model, so name a cheap one. The key file is optional, because a local
OpenAI-compatible server may need none. `--at` is milliseconds since 1970
in UTC.

The command prints one line and succeeds in every decided case:

- `ask: may I read chat …?` — the chat is not decided yet. This question is
  due once; nothing of the message was stored or sent to the model. Every
  later message from that chat prints `undecided` until the person decides.
- `refused` — the person said no; nothing was stored or sent.
- `found N` — N promises became private finds, each with the message link
  as its source. Only the person's yes through `finds` makes a matter.
- `nothing` — the model found no promise; the message is taken.
- `already taken` — the same message link was taken before; the model is
  not called again.

Only the chat id is kept for a chat that is not allowed. With immediate intake the message text
itself is never stored: for an allowed chat the vault keeps the link in
`chats.json` and, for each promise, the find. A failing or unreadable model
answer exits with an error and stores nothing, so the same message can be
delivered again. A decision changed while the model is working is honoured:
nothing is stored after a no. A find is written before its mark; if the
process stops in between, the find itself counts as the mark. A find taken
back with `undo_last` leaves the message taken; `--forget` the chat to read
it again.

For scheduled review, pass `--defer` in place of all model options.
Only an explicitly approved chat queues message text in the same private
vault. The next `review_chat_messages` MCP pass marks the link taken and
removes the queued text after review. Refusing or forgetting the chat also
clears its queue. Immediate intake and scheduled review share the same
find and taken-link logic.

## Voice intake

A trusted local importer can deliver an OGG/Opus message for an already
provisioned person without exposing an upload route. The importer must
resolve the person ID from its authenticated account mapping, not from
the message, and must have permission to send that person's recording
to the configured transcription service. The [UserIO secretary](inner-loop.md#userio-secretary)
uses this command with the downloaded bytes and a stable, credential-free
message link. Do not let remote users invoke it on the server. Pass
\`--recording -\` to pipe the original over standard input without staging
a file. Stage any temporary download in the person's vault, not in
\`shared/\`.

```sh
exmanager-mcp voice-intake INVENTED-ID --data /path/to/data \
  --source 'https://voice.invalid/messages/123' \
  --recording /path/to/authorized-download.ogg \
  --transcription-base https://transcription.invalid/v1 --model MODEL \
  --key-file /path/to/private-key-file --timeout-seconds 30 --max-bytes 8388608
```

All transcription settings are explicit; the command reads the key from
the specified file, never from a key value on the command line. Use a
trusted HTTPS transcription endpoint (HTTP is useful for a local test).
An empty upload or one above the size limit is rejected before storing
it. A source must be an HTTP(S) link without credentials; supply the
same exact link on every delivery.

The original is never transcoded or placed in `shared/`. Inside the
person's open vault, `recordings/voice-…/` holds `recording.ogg` and
`source`. Both files are published together before transcription.
If the command was interrupted before publishing, run it again with
`--recording`; it replaces any unfinished staging directory for that
source. After publication you can retry without `--recording` even
after a restart; a redelivery never replaces the stored audio. A failed
or blank transcription exits with status 2 and keeps the original; no
find or matter is created. By default, successful transcription creates
one private find; only the person's yes through `finds` makes a matter. A repeated
delivery of a source that already has a find is a no-op, even if the
person has answered it. Concurrent deliveries may both call the
transcription service, but they cannot publish two finds for one source
in a vault.

For a direct request to the secretary, use \`--transcript-only\` instead.
It keeps the original in the same way, but returns only the UTF-8
transcript on standard output and creates no find. Keep this output
private; the secretary captures it through a pipe, not in the journal.
This option cannot be combined with \`--chat\`, which is for approved chat
imports that feed the finds list.

To take back the find, use the owner's usual `undo_last` (after newer
changes have been undone). This retains the original for retry. To also
take the recording out of intake, pause deliveries and move its entire
entry directory to an archive inside the same vault. Move it back to
restore it. No recording download is exposed through MCP.

## Meeting transcripts

Use `meeting-intake` from a trusted local importer with an already
provisioned person. This is the same handoff for a UTF-8 transcript exported
by a UserIO recorder or a transcript file supplied by the person. The
importer resolves the person ID from its authenticated account mapping, not
from the transcript. Get all participants' consent **before recording** and
verify that it covers sending the transcript to the configured model before
using `--consent yes`. Without this explicit attestation the command does
not read the file or send anything. Do not expose this command remotely.

```sh
exmanager-mcp meeting-intake PERSON-ID --data /path/to/data \
  --transcript /private/transcript.txt --source https://recorder.invalid/meetings/ID \
  --consent yes --model-base https://model.invalid/v1 --model MODEL \
  --timeout-seconds 30
```

For recorder exports, pass the stable credential-free source URL. Omit
`--source` for a local file; its canonical `file:` URL is the source. Keep
the source under its existing access controls. The model receives the
transcript text, not the source URL. Use speaker labels on transcript lines
and a private model endpoint authorized for this text (`--key-file` is
optional, as with message intake).

The command prints `found N`, `already taken` for a source with existing
meeting finds in that vault, or `nothing` when there was no commitment.
Model errors or invalid excerpts leave the vault without new finds; retry
the same input after correcting the problem. An empty result is not kept.
The full transcript stays at the source. The private find keeps the source
and a checked excerpt, plus any explicitly stated doer, needed-by and
deadline words from that excerpt. Review the excerpt and answer each find
through the existing MCP `finds` tool; only a yes creates a private matter.

At confirmation, a role is assigned if its label matches exactly one
person already visible to the watcher (by name or ID). Otherwise the
matter keeps the watcher's default role; an unresolved stated role is
reported. Only an explicit calendar date (`YYYY-MM-DD`, at UTC midnight)
or RFC 3339 timestamp can set the matter's due date automatically.
A relative or otherwise ambiguous deadline stays as spoken in the find,
with a warning to set the calendar date separately. Undo uses `undo_last`;
undoing the original import removes its finds and permits reimport.

## Импорт записанных звонков UserIO

Коннектор Телемоста после окончания встречи передаёт готовую расшифровку в
`meeting-intake`. Он не подключается к встречам, не пишет участникам, не
скачивает и не отправляет аудио. Находки видит только владелец, и они
не становятся делами без его «да».

1. Перед запуском записи настройте **экземпляр UserIO, который расшифровывает
   Телемост**: задайте явно `USERIO_STT_BACKEND=http` и `USERIO_STT_URL`
   с адресом разрешённого сервера `/v1/audio/transcriptions`. Проверьте
   рабочую конфигурацию службы и сетевые ограничения: аудио должно уходить
   только на этот сервер. Не полагайтесь на адрес UserIO по умолчанию.
   UserIO может начать расшифровку прямо во время звонка. Если маршрут не
   проверен, не запускайте запись для импорта.
2. Организатор **до начала записи** сообщает всем, что встреча записывается,
   где будет расшифрована запись и как будет обработан текст, и получает
   согласие всех участников. Не записывайте новых участников без их
   согласия. Видимое имя бота-записывателя не заменяет уведомление.
   Владелец запускает запись в UserIO и берёт внутренний UUID записи из
   ссылки `/telemost?id=…`; это не идентификатор комнаты Яндекса.
3. В открытом личном хранилище создайте `private/INVENTED-ID/calls-userio.json`
   с правами `0600`. Укажите личный токен UserIO на чтение своих записей,
   внутренний ID того же владельца в UserIO и разрешённый сервер анализа
   текста. Признак `userio_stt_verified` — подтверждение оператора, а не
   проверка удалённой конфигурации самим ExManager. Ставьте его только если
   маршрут проверен для всей записи, а `participants_consented` — только
   для записи, на которую получено согласие.

```json
{
  "person": "INVENTED-ID",
  "userio_owner": "INVENTED-USERIO-ID",
  "endpoint": "https://userio.invalid",
  "token_file": "/path/to/personal-userio-token",
  "userio_stt_verified": true,
  "model_base": "https://private-model.invalid/v1",
  "model": "MODEL",
  "meetings": {
    "11111111-2222-5333-8444-555555555555": {"participants_consented": true}
  }
}
```

При необходимости добавьте `model_key_file` с путём к ключу модели. На
сервер анализа попадает только текст. Полная запись и расшифровка
остаются под контролем доступа UserIO; для передачи в `meeting-intake`
текст кратковременно хранится в закрытом временном файле в личном
хранилище. После принудительной остановки процесса оставшийся файл
`.userio-transcript-*` можно удалить, пока импорт не запущен.

При установке этот таймер запускается для открытых хранилищ с настройками.
Если настройки появились после установки или хранилище было закрыто,
включите `systemctl --user enable --now exmanager-core-calls@INVENTED-ID.timer`.
Один проход вручную:

```sh
python3 /path/to/bin/current/calls_from_userio.py INVENTED-ID --data /path/to/data
```

Проверьте находки через MCP \`finds\` от имени владельца. Чтобы прекратить
импорт, выключите таймер и удалите разрешение на соответствующую запись
из настроек. Ошибки оставляют запись в UserIO для повторного прохода.
Для отмены находок используйте \`undo_last\`. Чтобы разрешить повторный импорт,
после отмены уберите соответствующую отметку \`.calls-userio-done-*\` в личную
резервную копию (имя содержит SHA-256 от JSON-пары ссылки и ID владельца
UserIO); вернуть её можно обратным переносом. Уже существующие находки с
той же ссылкой не дублируются.

Автоматический путь пока поддерживает только Телемост. Для других
каналов используйте существующий доверенный экспорт готового текста в
\`meeting-intake\`, если можно подтвердить тот же маршрут расшифровки и согласие
участников. Импорт не обращается к истории чатов за обходной расшифровкой.

## Чтение новых сообщений из UserIO

Коннектор запускается отдельной командой рядом с сервером и работает только
от имени одного человека. В открытом личном хранилище
`private/INVENTED-ID` создайте файл \`chats-userio.json\` с правами \`0600\`:

\`\`\`json
{
  "person": "INVENTED-ID",
  "endpoint": "https://userio.invalid",
  "token_file": "/path/to/personal-userio-token",
  "model_base": "https://model.invalid/v1",
  "model": "MODEL",
  "model_key_file": "/path/to/model-key",
  "transcription": {
    "base": "https://transcription.invalid/v1",
    "model": "VOICE-MODEL",
    "key_file": "/path/to/transcription-key"
  }
}
\`\`\`

Укажите токен именно этого человека, с правом чтения его событий и получения
разрешённых сообщений и вложений. Не используйте чужой или общий токен.
Скрипт `deploy/exmanager.sh install` устанавливает пользовательские таймеры
только для хранилищ с этим файлом. При первом запуске таймер запоминает текущую
позицию в UserIO и время включения, не читая историю. После этого он проверяет
одну страницу новых входящих событий примерно каждые две минуты. Сообщения
с датой не позже включения пропускаются, даже если UserIO добавил их позднее.
Появляется не больше пяти новых вопросов в сутки по UTC. После пятого
вопроса незавершённая страница событий остаётся в UserIO до следующих суток.
При повторе страницы уже показанный вопрос не добавляется заново.
Для незнакомого чата
ExManager сразу создаёт одну запись в категории «Новые» и показывает один
вопрос на личной странице с делами. Пока вы не ответили, повторные события
и перезапуск не создают новых вопросов. При желании измените категорию и
нажмите «Да» или «Нет». Ответ сохраняется сразу, без участия модели.
Прежде чем разрешать чтение, получите согласие участников чата.

До согласия коннектор не запрашивает текст или вложения. Пропущенные
сообщения не обрабатываются задним числом. В настройках страницы, в разделе
«Чаты», можно добавить чат, изменить решение или убрать чат по идентификатору.
После удаления новое сообщение снова вызовет вопрос. Там же можно отменить
последнее изменение списка; уже отброшенные сообщения не восстанавливаются.
Чтобы прекратить чтение без повторных вопросов, нажмите «Запретить чтение»,
а не «Убрать из списка». Команда сервера \`exmanager-mcp chats\` работает с тем
же списком. Коннектор не пишет в чаты и не помечает сообщения прочитанными.

Для первого входа на личную страницу нужно приглашение администратора.
Если вы использовали его для MCP, страница уже открыта для вас в том же
браузере. Для повторного входа можно настроить ключ доступа или пароль.
Ссылка для подключения ещё одного MCP-приложения не даёт доступа к странице
и не позволяет ответить вместо владельца. После обновления войдите заново
с новым приглашением, если прежний веб-сеанс перестал действовать.
Действующие токены MCP продолжают работать.

Нужна версия UserIO с опросом \`events/poll\` для \`message.received\`
([UserIO #226](https://github.com/megamen32/universal-userio/pull/226)).
До включения запросите у личного подключения UserIO начальную позицию
(\`events/poll\` с \`cursor: null\`). Он должен завершиться успешно и не вернуть
ни одного события. Если запрос не поддерживается или личному токену он
недоступен, не включайте таймер. Старые методы опроса возвращают текст сразу,
поэтому коннектор не использует их даже при недоступности нового метода. Если вызов не удался, повторите
запуск с тем же курсором. В журнал выводятся только общие счётчики и
указание повторить запуск, а записи и ссылки остаются в личном хранилище.

Чтобы отключить коннектор для одного человека, уберите `chats-userio.json`
в закрытую резервную копию, затем выполните `systemctl --user disable --now
exmanager-core-chats@INVENTED-ID.timer` и `systemctl --user stop
exmanager-core-chats@INVENTED-ID.service`. `deploy/exmanager.sh rollback`
возвращает таймеры и код предыдущего релиза, не удаляя согласия, находки
или счётчик вопросов. Чтобы начать с текущей позиции, уберите файл \`chats-userio-cursor.json\` в
закрытую резервную копию. Его можно вернуть, чтобы повторить опрос с
прежней позиции: уже принятые сообщения повторно не попадут в находки.
При смене подключения UserIO не переносите курсор от старого подключения.
Чтобы отменить принятую находку, используйте обычный \`undo_last\`.
