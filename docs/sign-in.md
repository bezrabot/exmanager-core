# Invitation sign-in for MCP

ExManager listens on `127.0.0.1` only. It does not send invitations, require
a password, or use an outside sign-in service. The administrator who can
run the binary and write to its authorization directory authorizes a
**person ID**, not a name or email address. Use the same ID as in that
person's matters; the invitation changes neither the directory of people
nor the visibility of a matter. Matter records and undo live in the [data folder](mcp-data.md).

## Run locally

```sh
install -d -m 700 "$HOME/.local/state/exmanager/auth"
cargo run -p exmanager-mcp -- serve \
  --data "$HOME/.local/state/exmanager/data" \
  --auth-dir "$HOME/.local/state/exmanager/auth" --issuer http://127.0.0.1:8730
```

In another terminal, give the intended person the address
`http://127.0.0.1:8730/mcp` (loopback is for local clients only) and give
them the link printed by this command **privately**:

```sh
cargo run -p exmanager-mcp -- invite PERSON-ID \
  --auth-dir "$HOME/.local/state/exmanager/auth" --issuer http://127.0.0.1:8730
```

The link is a credential. Don't forward it, put it in tickets, or run the
command with captured stdout or shell tracing. When the client opens
ExManager's sign-in page, the person can paste the entire invitation
link there or open it in the same browser and choose **Use invitation**.
Then they review the requesting app and choose **Continue** on the
sign-in page. Opening or previewing the link does not spend it; successful
consent does. The page is in Russian and English. The default lifetime is
one hour; `--ttl SECONDS` sets it, up to one day.

To end access for the person immediately on subsequent requests:

```sh
cargo run -p exmanager-mcp -- revoke PERSON-ID \
  --auth-dir "$HOME/.local/state/exmanager/auth" --issuer http://127.0.0.1:8730
```

This invalidates outstanding invitations and authorization codes as well
as access and refresh tokens. It does not interrupt a request already
admitted or remove matters. To restore access, issue a new invitation;
the old credentials stay unusable. There is no token-file option.

## Client and public edge notes

- [Current MCP authorization](https://modelcontextprotocol.io/specification/latest/basic/authorization):
  RFC 9728 protected-resource discovery (both `/mcp`-specific and root
  well-known endpoints), RFC 8414 issuer metadata, authorization code
  with mandatory PKCE `S256`, RFC 9207 issuer identification on callbacks,
  and a single audience bound to `ISSUER/mcp`. If older clients omit
  `resource`, it defaults to that one audience. Any other audience is
  rejected. The sole scope is `mcp`; access to each matter is still decided
  by ExManager's privacy rules.
- [Claude custom connectors](https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp)
  and [ChatGPT OAuth](https://developers.openai.com/apps-sdk/build/auth/)
  support CIMD and DCR. Use **Automatic registration (DCR)** in Claude or
  DCR in ChatGPT without prearranged credentials. DCR is deprecated in
  MCP 2026-07-28 but is still a compatibility path. The server accepts
  public PKCE clients and the `client_secret_basic` and `client_secret_post`
  methods. ChatGPT gets an HTTP discovery challenge before any private
  response, and authenticated tool descriptions carry `_meta.securitySchemes`.
  Return addresses must match the registered address; only the port of an
  HTTP IP-loopback callback may vary. The consent page shows the actual
  callback origin, not just the app's self-declared name.
- To enable CIMD, pass `--cimd HTTPS-URL` once per trusted client metadata
  document to `serve`. Copy the exact URL from the connector setup. Only
  allow documents on domains you trust to serve these files publicly: the
  server fetches only these exact URLs over HTTPS, without redirects or
  ambient proxies. It checks document identity, structure, supported
  authentication and callback addresses. CIMD uses the public-client
  method `none` with PKCE; it does not implement `private_key_jwt`. With
  no approved URL the server advertises no CIMD support. New sign-ins
  fetch the document rather than using an old callback list.
- The later public edge must use one HTTPS origin as `--issuer`, route
  `/mcp`, both well-known metadata paths, `/authorize`, `/register`,
  `/token`, `/signin`, `/signin.js`, `/`, `/page.css`, `/page/*`, `/account`,
  `/account.js` and `/account/*` to the same loopback server, and
  preserve the browser's `Origin`, the request's `Host` (`/mcp` answers only
  to the issuer's name and to loopback names) and the OAuth headers. The
  server allows up to 20 public registrations still awaiting a first
  grant in a rolling 60-second window, shared by all callers. Above that
  it returns HTTP 429 with `Retry-After: 60`. The budget survives a
  restart and does not rely on forwarded addresses. Granted clients can
  keep signing in and refreshing as before. The edge must not log query
  strings, credential headers, or request/response bodies. Changing the origin requires a new authorization directory and
  new invitations. Live Claude and ChatGPT checks are a separate
  item.

An access token lasts at most ten minutes, a code ninety seconds, and a
refresh grant at most thirty days. Refresh rotates the credential; reuse
of a spent refresh token ends that grant family. SQLite in the private
directory outside Git holds hashes of invitations, codes, tokens and
client secrets. The server doesn't log them. The authorization logic uses
[`oxide-auth` 0.6.1](https://docs.rs/oxide-auth/0.6.1/oxide_auth/) for
the grant, PKCE and refresh flows, with ExManager's invitation,
transactional hash storage, and MCP discovery as adapters.

## Ключ доступа и пароль

Откройте одноразовое приглашение и войдите в дела. Если сначала
подключили MCP по приглашению, откройте страницу дел в том же браузере:
администраторское приглашение уже создало веб-сеанс. Ссылка из
\`invite_another_app\` открывает доступ только для MCP-приложения.
В настройках выберите «Способы входа».
Запомните показанное имя для входа и добавьте ключ доступа. Браузер может
предложить Touch ID, распознавание лица или код устройства. Можно добавить
до десяти ключей и по желанию задать пароль длиной от 12 символов.

В следующий раз введите это имя и используйте ключ доступа или пароль.
Они работают и на странице дел, и на экране подключения MCP. На экране
MCP проверьте имя приложения и отдельно разрешите ему доступ. В том же
браузере можно использовать действующий веб-сеанс; в другом войдите с
ключом или паролем. Новая ссылка для каждого приложения не нужна.

Если вы потеряли доступ, попросите администратора о новом одноразовом
приглашении. При потере устройства сначала попросите отозвать доступ:
отзыв удаляет все ключи доступа и пароль и завершает веб-сеансы и
подключения MCP. По новому приглашению можно настроить способы входа заново.

WebAuthn uses the configured HTTPS origin (or `http://localhost` for local
testing) and a recent browser with WebAuthn JSON support. Challenges are
single-use and expire after two minutes. Passwords are stored as salted
Argon2id hashes. The shared SQLite ledger allows five password attempts
per sign-in ID and thirty across the server in a sixty-second window.
The limits affect only password sign-in, not passkeys or invitations.
Rolling back the binary disables those sign-in methods, but revoking an
account with the previous binary still removes its credentials.

An installed candidate can be checked with a disposable person, without
touching an existing account. With Python Playwright and Chromium
available, pipe that person's invitation to
`python3 deploy/test-passkey.py ISSUER PERSON-ID deploy/exmanager.sh revoke PERSON-ID`.
Set `CHROMIUM` to an installed Chromium executable if needed. The test
consumes the invitation, saves a virtual passkey and an optional password,
checks web sign-in and MCP authorization without another link, and then
revokes the disposable person. Remove the test vault afterward.

## On a server

`deploy/exmanager.sh` keeps one ExManager in the project folder of an
ordinary user, as a user service without root: matters in
`var/state/exmanager/data`. Invitations and tokens are in
`~/.local/state/exmanager-core/auth`, because the server refuses an
authorization folder inside a Git checkout; both folders are `0700`. The
binary comes from the Release workflow of GitHub Actions, named after its
commit; nothing is compiled on the server.

```sh
EXMANAGER_ISSUER=https://NAME deploy/exmanager.sh install   # the first time
deploy/exmanager.sh install [COMMIT]                        # later
deploy/exmanager.sh rollback
deploy/exmanager.sh invite PERSON-ID < KEY-FILE
deploy/exmanager.sh open PERSON-ID < KEY-FILE               # after a restart of the machine
deploy/exmanager.sh close PERSON-ID
deploy/exmanager.sh encrypt PERSON-ID < KEY-FILE            # a plain vault becomes encrypted
deploy/exmanager.sh revoke PERSON-ID
deploy/exmanager.sh check [SSH-HOST]
```

The public origin and the port stay in `config/local.env`, outside Git.
The daily timer uses `sqlite3` and `flock` to copy the data folder and
make a consistent SQLite backup of
`~/.local/state/exmanager-core/auth/oauth.sqlite3` at
`var/backups/exmanager/YYYY-MM-DD/auth.sqlite3`. The auth snapshot is
`0600`, in a `0700` backup directory. The first complete snapshot of the
day is kept on reruns, and the last seven daily directories are retained.
`deploy/exmanager.sh backup` runs the same job manually. Keep a private
copy on separate storage to recover from loss of the server disk.

To restore authorization, stop `exmanager-core-mcp.service` with
`systemctl --user`, keep the current auth directory aside for rollback,
and restore `auth.sqlite3` as `oauth.sqlite3` (mode `0600`) in a fresh
auth directory (mode `0700`). Keep the same issuer. Before reopening
access, reapply any revocations made since the snapshot and replace
affected invitations: restoring the database also restores its view of
which credentials had been used or revoked, including saved passkeys and passwords.

### Private vaults

A person's private folder is a [gocryptfs](https://github.com/rfjakob/gocryptfs)
2.7.0 vault, as [the trial](private-folder-trial.md) showed it: the
ciphertext lies in `var/state/exmanager/vault/PERSON` (names encrypted
too) and is mounted at `var/state/exmanager/data/private/PERSON` by a user
unit of its own, `exmanager-core-vault@PERSON`. The binary is the static
one from its release, checked by a fixed checksum, downloaded on first use
to `~/.local/share/exmanager-core/gocryptfs-2.7.0`. Only this user gets
into an open vault.

The key is one line the administrator keeps **off the server** (a password
manager, their own machine), for example from
`head -c 32 /dev/urandom | base64 -w0 > KEY-FILE`. The server never writes
it to a disk: `invite`, `open` and `encrypt` read it from stdin and keep it
only in RAM, under `XDG_RUNTIME_DIR/exmanager-core/keys`. Losing it loses
the vault.

Who gives the key after a restart: **the administrator.** A restart of the
service (`install`, `rollback`) keeps every vault open. A restart of the
machine empties the RAM: every vault stays closed and the server refuses
that person's calls with "private folder is unavailable", so their
assistant does not work, until `deploy/exmanager.sh open PERSON-ID <
KEY-FILE` is run for each. Nothing on the server's disk can open a vault.
A key service on the server itself would open everything by itself, but
would keep a key next to the vaults; that is the owner's decision and is
not built.

- `invite PERSON-ID < KEY-FILE`: a new person gets an encrypted vault. A
  person whose vault is already encrypted gets a new invitation and, when
  the vault is closed, must give the key too. A person with a plain folder
  from before keeps it; `encrypt` moves it.
- `encrypt PERSON-ID < KEY-FILE`: the service stops, the plain folder is
  moved to `var/state/exmanager/plain/PERSON`, a new vault takes its place
  with the same entries (every file's bytes are compared), then the service
  starts again. If anything differs the plain folder is moved back. The
  plain copy is kept until you remove it by hand; backups made before it is
  removed hold plain text too.
- `close PERSON-ID`: unmounts, forgets the key and removes the mount
  point, so the server refuses that person. `open` mounts it again.
- `revoke` ends web sessions and MCP grants and removes passkeys and the password;
  it does not close or delete the vault.

A backup copies the ciphertext (`vault/` beside the data folders), never
the plain text of an open vault: open vaults are mounts and the copy stays
on one file system. To restore, put `data/` and `vault/` back and open each vault
with its key. `check` proves the whole way with an invented person: the
matter is in the open vault and not in the cipher folder, it is there after
a restart of the service, gone when the vault is closed and back after
`open` with the key.

`check` with `SSH-HOST` runs the client on that machine instead. `install`
opens the public name once with `publish NAME PORT`, whose edge passes
every path of that one name to the server and leaves the browser's
`Origin` as it is.

### Protected upgrades

Install the single [`shared-rollout` binary](https://github.com/megamen32/agent-herder/tree/28bbe7925ee0ed0c1d10b27e2d4f73e793a529ff/deploy/shared-rollout)
from a build host into `~/.local/bin` on the deployment host before the
cutover. The user systemd manager must have lingering enabled. Do not copy
the tool into an ExManager release. On a server with the legacy timer, fast
forward the deployment checkout to this script between timer runs, before
the timer sees a new green release. Reload the user manager after updating the
unit file. Keep the current release running as the baseline. Only the very
first install bootstraps without a previous running release.

`exmanager-core-auto.timer` runs `deploy/exmanager.sh auto` every minute.
Upgrades (including `install COMMIT` over a different running release) and
manual `rollback` all use the shared tool's `folder` carrier. ExManager
pauses the background timers and defers the switch if a pass is still
active. The watcher switches `bin/current`, restarts MCP and checks the public
page and the unauthenticated MCP challenge. Set `EXMANAGER_ROLLOUT_PROBE` in
private `config/local.env` to the absolute path of an executable test
transaction if one is available. It runs after those two HTTP checks, with
no arguments, on both candidate and restored revisions. It must not depend
on the initiating shell, expose any credentials or contact real users.

Only the watcher restores a rejected release. ExManager reconciles the
background unit templates and timers against the release the receipt
confirms. A rejected release, or one removed by manual `rollback`, is not
retried by the timer. To retry it, remove its line from `.tmp/auto.skip`.
Keep both releases on disk and keep unit configuration and stored data
compatible with them; the watcher does not roll back data.

If a waiting deploy command is interrupted, read the run directory from
`~/.local/state/exmanager-core/rollout/submission` and use
`shared-rollout status RUN_DIRECTORY`. The next timer tick reads the
receipt before doing anything else. For an unverified restoration, follow
the shared tool's `recover RUN_DIRECTORY` procedure on that same run after
checking its status. Do not start another rollout or edit `bin/current` by
hand while the receipt is unresolved.

### UserIO rollback pilot

Use a separate deployment with its own unit namespace, data, auth and
**test accounts only**. Configure its secretary for a virtual UserIO
diagnostic conversation (`diagnostic: true`); confirm the conversation reports
`source=diagnostic` and `account_ref=diagnostic`, with no real provider or
phone route. Do not point the deployment at any live user's secretary or
matter store.

1. Install a good candidate through the shared watcher. Send one ordinary
   synthetic text request and read back its virtual outgoing answer. Record
   the exact answer with the accepted release revision.
2. Stage a deliberately unhealthy candidate on that same isolated deployment.
   Let the watcher restore the previous release, without a manual switch.
   Read back the `Restored` receipt and restored revision before sending
   another ordinary request with a fresh request ID. Record the second
   answer with the restored revision and the receipt outcome.

Keep the acceptance note private. Neither the ordinary HTTP probe nor the
fake-watcher shell test is proof of these two diagnostic answers.

## Страница дел

Откройте обычный адрес сервера в браузере и вставьте личную ссылку-приглашение.
Можно также открыть приглашение и выбрать «Открыть дела». Если вы уже
использовали администраторское приглашение для MCP, откройте страницу дел
в том же браузере. В другом браузере войдите с ключом доступа или паролем,
если вы их настроили, или попросите администратора о новом приглашении.
После входа сохраните обычный адрес сервера без приглашения.
Выход на странице завершает только сеанс этого браузера. Отзыв доступа
завершает также сеансы браузера.

На вкладке «Сегодня» показаны ваши открытые шаги, которые можно начать.
Кнопка «Закрыть» сразу закрывает дело и в MCP. Дерево и закрытые дела видны
на вкладке «Проекты», а обещания и ожидания — на вкладке «Люди».
Одни и те же права действуют на странице и в MCP. В настройках можно изменить
смещение от UTC, тихие часы и дневной предел напоминаний для себя.
Кнопка «Отменить последнее изменение» отменяет последнее изменение,
сделанное от вашего имени на странице или через MCP.

### Команда и приглашения

На вкладке «Команда» видны группы, в которых вы состоите или которыми
руководите, и их действующие участники. Контактные данные здесь не показаны.
Администратор управляет своим подразделением и группами внутри него.
Руководитель видит список доступных ему общих дел своего подразделения и
его вложенных групп. Сотрудник видит здесь общие дела, за которые отвечает
сам. В списке указаны текущий исполнитель и состояние дела, а не история
того, кто отметил его готовым. В обычных разделах по-прежнему видны все
доступные вам дела. Ни должность, ни назначение исполнителем сами по себе
не открывают чужие дела.

Администратор может создать одноразовую ссылку для нового сотрудника своей
группы, если оператор подготовил учётную запись для первого входа.
Передайте ссылку только этому человеку. ExManager ничего не отправляет сам.
Ссылка действует один час. На странице приглашения сотрудник нажимает
«Открыть дела». До первого входа можно отозвать ссылку кнопкой на странице
выдачи или заменить её новой. После первого входа доступ отзывает оператор:
кнопка отзыва ссылки не закрывает уже открытый сеанс.

## Своё пространство для друга

Регистрация друзей по умолчанию выключена. Чтобы разрешить её на установленном сервере,
администратор указывает свой идентификатор в `EXMANAGER_FRIEND_INVITERS` в
`config/local.env` и задаёт `EXMANAGER_FRIEND_VAULT_HELPER` абсолютным путём к
`deploy/exmanager.sh` из установленного проекта. Чтобы дать право подтверждения
ещё одному участнику, добавьте его идентификатор через пробел (заключите значение
в кавычки). Сам факт входа не даёт этого права. Изменения вступают в силу после
перезапуска `exmanager-core-mcp.service`.

1. Друг вставляет общий адрес HTTPS с окончанием `/mcp` в пользовательские
   коннекторы Claude Desktop. В открытом браузере он нажимает «Создать своё
   пространство» и лично сообщает знакомому участнику код сверки. ExManager
   сам никому не пишет. Код действует 15 минут и не позволяет войти.
2. Участник входит в свою учётную запись, открывает «Способы входа» →
   «Подтвердить регистрацию друга», вводит полученный код и новый случайный
   ключ хранилища. Перед подтверждением он сохраняет этот ключ вне сервера
   вместе с именем хранилища `friend-<код>`, доступным также после подтверждения.
   Сервер открывает обычное зашифрованное хранилище, без групп и без чужих дел.
   Если открытие не удалось, повторите подтверждение с тем же кодом и ключом.
3. Друг в исходной вкладке нажимает «Мне подтвердили регистрацию», настраивает
   ключ доступа для следующих входов и отдельно разрешает доступ приложению.
   Без подтверждения не создаётся хранилище и не выдаётся доступ. Другу не нужен
   доступ к серверу. Владелец сервера технически может прочитать данные открытого
   хранилища, как и для любого установленного хранилища.

Действующий лимит `/register` не меняется. Сервер отдельно принимает не более
пяти запросов на личное пространство в минуту и держит не более 30 ожидающих
запросов. Один участник может подтвердить до пяти новых запросов за 24 часа;
повтор того же подтверждения не занимает ещё одно место. Эти лимиты сохраняются
при перезапуске.

После перезагрузки администратор открывает хранилище обычной командой
`deploy/exmanager.sh open friend-<код> < ФАЙЛ-КЛЮЧА`. Чтобы отключить регистрацию,
уберите `EXMANAGER_FRIEND_INVITERS` и перезапустите службу: новые подтверждения
и выдача доступа по незавершённым запросам прекратятся, а существующие учётные
записи останутся. Чтобы отозвать отдельный доступ, используйте
`deploy/exmanager.sh revoke friend-<код>`. Данные при отзыве не удаляются.
Если открытие прервалось и код уже истёк, доступ по нему не выдаётся; администратор
может закрыть оставшееся пустое хранилище и убрать его зашифрованную копию.
