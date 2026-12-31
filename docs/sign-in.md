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
  `/token`, `/signin`, `/signin.js`, `/`, `/page.css` and `/page/*` to the
  same loopback server, and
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
deploy/exmanager.sh invite PERSON-ID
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
which credentials had been used or revoked.

`check` takes the whole way with an invented person: sign-in through the
public name, a matter, a restart, revocation; with `SSH-HOST` the client
runs on that machine. `install` opens the public name once with `publish
NAME PORT`, whose edge passes every path of that one name to the server
and leaves the browser's `Origin` as it is.

The server installs every green `main` by itself: the
`exmanager-core-auto.timer` runs `deploy/exmanager.sh auto` every minute.
A release whose public page or `/mcp` does not answer is taken back and not
tried again; so is one removed by `rollback`. To try it again, delete its
line from `.tmp/auto.skip`.

## Страница дел

Откройте обычный адрес сервера в браузере и вставьте личную ссылку-приглашение.
Можно также открыть приглашение и выбрать «Открыть дела». Если вы уже
использовали одно приглашение для MCP, запросите другое: каждое действует
только один раз. После входа сохраните обычный адрес сервера без приглашения.
Выход на странице завершает только сеанс этого браузера. Отзыв доступа
завершает также сеансы браузера.

На вкладке «Сегодня» показаны ваши открытые шаги, которые можно начать.
Кнопка «Закрыть» сразу закрывает дело и в MCP. Дерево и закрытые дела видны
на вкладке «По проекту», а обещания и ожидания — на вкладке «Кто кого ждёт».
Одни и те же права действуют на странице и в MCP. В настройках можно изменить
смещение от UTC, тихие часы и дневной предел напоминаний для себя.
Кнопка «Отменить последнее изменение» отменяет последнее изменение,
сделанное от вашего имени на странице или через MCP.
