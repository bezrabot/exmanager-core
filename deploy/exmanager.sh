#!/bin/sh
# ExManager on its server. Everything lives in this folder, except the authorization
# folder, which the server refuses inside a Git checkout: it is in
# ~/.local/state/exmanager-core/auth. No step needs root.
#   install [COMMIT]   download the release GitHub Actions built for COMMIT (default: the
#                      newest on main), switch to it, restart, open the public name once
#   rollback           switch back to the release before the current one and restart
#   auto               what the minute timer runs: install the newest green main; roll it
#                      back when the public page or /mcp does not answer, and skip it after
#   backup             copy data and a SQLite-consistent auth snapshot to var/backups
#   invite PERSON-ID   print the person's invitation link and prepare their private folder
#   revoke PERSON-ID   end the person's access at once
#   check [SSH-HOST]   an invented person signs in through the public name, adds a matter,
#                      the service restarts, the matter is still there, the person is revoked.
#                      With SSH-HOST the client runs on that machine instead of this one.
# The public origin stays out of the repository in config/local.env. The first
# install writes it: EXMANAGER_ISSUER=https://NAME deploy/exmanager.sh install
set -eu

PROJECT=$HOME/agents-projects/exmanager-core
STATE=$PROJECT/var/state/exmanager
AUTH=$HOME/.local/state/exmanager-core/auth
SETTINGS=$PROJECT/config/local.env
BIN=$PROJECT/bin/current/exmanager-mcp
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}

say() { echo "exmanager: $*" >&2; }
die() { say "$*"; exit 1; }

settings() {
    if [ ! -f "$SETTINGS" ]; then
        [ "${EXMANAGER_ISSUER:-}" ] || die "first install: EXMANAGER_ISSUER=https://NAME $0 install"
        install -d -m 700 "${SETTINGS%/*}"
        (umask 077; printf 'EXMANAGER_ISSUER=%s\nEXMANAGER_PORT=%s\n' \
            "$EXMANAGER_ISSUER" "${EXMANAGER_PORT:-8730}" > "$SETTINGS")
    fi
    . "$SETTINGS"
    [ "${EXMANAGER_ISSUER#https://}" != "$EXMANAGER_ISSUER" ] || die "EXMANAGER_ISSUER must be an https origin"
}

repo() { cd "$PROJECT" && gh repo view --json nameWithOwner --jq .nameWithOwner; }
reads() { readlink "$PROJECT/bin/$1" 2>/dev/null || true; }
link() {  # make bin/NAME a symlink to TARGET in one step
    ln -sfn "$2" "$PROJECT/bin/$1.tmp" && mv -T "$PROJECT/bin/$1.tmp" "$PROJECT/bin/$1"
}
restart() {
    systemctl --user restart exmanager-core-mcp.service
    sleep 1
    systemctl --user is-active --quiet exmanager-core-mcp.service \
        || die "not running: journalctl --user -u exmanager-core-mcp"
}

release() {  # COMMIT: bin/releases/<its first 12 signs>, downloaded and tried unless already there
    short=$(printf %.12s "$1")
    dest=$PROJECT/bin/releases/$short
    if [ ! -x "$dest/exmanager-mcp" ]; then
        name=exmanager-mcp-$short-x86_64-unknown-linux-gnu
        id=$(gh api "repos/$(repo)/actions/artifacts?name=$name" --jq '.artifacts[0].id // empty')
        [ -n "$id" ] || die "GitHub Actions has no $name yet; see its Release workflow"
        tmp=$PROJECT/.tmp/release-$short
        rm -rf "$tmp"
        install -d "$tmp"
        gh api "repos/$(repo)/actions/artifacts/$id/zip" > "$tmp/$name.zip"
        unzip -q "$tmp/$name.zip" -d "$tmp"
        tar xzf "$tmp/$name.tar.gz" -C "$tmp"
        "$tmp/exmanager-mcp" 2>&1 | grep -q 'usage: exmanager-mcp' || die "the binary does not run on this machine"
        chmod 755 "$tmp/exmanager-mcp"
        mv "$tmp" "$dest"
    fi
}

newest() {  # the newest commit on main whose Release run succeeded
    gh run list -R "$(repo)" --workflow release.yml --branch main --status success \
        --limit 1 --json headSha --jq '.[0].headSha // empty'
}
skip() {  # RELEASE: the timer must not bring it back
    install -d "$PROJECT/.tmp"
    echo "${1#releases/}" >> "$PROJECT/.tmp/auto.skip"
}
status() { curl -s -o /dev/null -m 10 -w '%{http_code}' "$@" || true; }
healthy() {  # the public page answers, and /mcp asks an unknown caller to sign in
    for _ in 1 2 3 4 5; do
        [ "$(status "$EXMANAGER_ISSUER/")" = 200 ] \
            && [ "$(status -X POST "$EXMANAGER_ISSUER/mcp")" = 401 ] && return 0
        sleep "${EXMANAGER_HEALTH_PAUSE:-3}"
    done
    return 1
}

auto_cmd() {
    settings
    install -d "$PROJECT/.tmp"
    exec 8>"$PROJECT/.tmp/auto.lock"
    flock -n 8 || return 0
    commit=$(newest)
    [ -n "$commit" ] || return 0
    short=$(printf %.12s "$commit")
    old=$(reads current)
    before=$(reads previous)
    [ "$old" != "releases/$short" ] || return 0
    if grep -qx "$short" "$PROJECT/.tmp/auto.skip" 2> /dev/null; then return 0; fi
    # the units and this script come from the checkout: bring it to the same main
    git -C "$PROJECT" pull -q --ff-only origin main || say "the checkout was not updated"
    if sh "$PROJECT/deploy/exmanager.sh" install "$commit" && healthy; then
        say "installed $short"
        return 0
    fi
    skip "$short"
    if [ "$(reads current)" != "$old" ]; then
        link current "$old"
        [ -z "$before" ] || link previous "$before"
        restart
    fi
    die "$short did not answer and was taken back; running $old"
}

install_cmd() {
    settings
    install -d -m 700 "$STATE/data" "$AUTH" "$PROJECT/var/backups"
    install -d "$PROJECT/var/log" "$PROJECT/bin/releases" "$PROJECT/.tmp"
    commit=${1:-}
    [ -n "$commit" ] || commit=$(newest)
    [ -n "$commit" ] || die "no successful Release run on main yet; see GitHub Actions"
    release "$commit"
    old=$(reads current)
    new=releases/$(printf %.12s "$commit")
    if [ "$old" != "$new" ]; then
        [ -n "$old" ] && link previous "$old"
        link current "$new"
    fi
    for unit in exmanager-core-mcp.service exmanager-core-backup.service exmanager-core-backup.timer \
        exmanager-core-auto.service exmanager-core-auto.timer; do
        [ -e "$HOME/.config/systemd/user/$unit" ] || systemctl --user link "$PROJECT/deploy/$unit"
        [ "$(readlink -f "$HOME/.config/systemd/user/$unit")" = "$PROJECT/deploy/$unit" ] \
            || die "another $unit is installed in ~/.config/systemd/user; it was left alone"
    done
    systemctl --user daemon-reload
    systemctl --user enable exmanager-core-mcp.service exmanager-core-backup.timer
    restart
    systemctl --user start exmanager-core-backup.timer
    systemctl --user enable --now exmanager-core-auto.timer
    name=${EXMANAGER_ISSUER#https://}
    publish list | grep -q "^https://$name\." || publish "$name" "$EXMANAGER_PORT" --path /signin
    say "running $commit at $EXMANAGER_ISSUER/mcp"
}

rollback_cmd() {
    old=$(reads previous)
    cur=$(reads current)
    [ -n "$old" ] && [ "$old" != "$cur" ] || die "nothing to roll back to: $cur is the only release"
    link current "$old"
    link previous "$cur"
    skip "$cur"
    restart
    say "running $old again; one more rollback returns to $cur"
}

backup_cmd() (
    umask 077
    root=$PROJECT/var/backups/exmanager
    install -d -m 700 "$root"
    exec 9>"$root/.lock"
    flock 9
    today=$root/$(date +%F)
    if [ ! -f "$today/auth.sqlite3" ]; then
        stage=$(mktemp -d "$root/.stage.XXXXXX")
        trap 'rm -rf "$stage"' EXIT
        if [ ! -d "$today" ]; then
            cp -a "$STATE/data/." "$stage/"
            chmod 700 "$stage"
        fi
        # The read-only source must exist; SQLite copies a consistent view of
        # the live database, including committed changes in the WAL.
        (cd "$stage" && sqlite3 -readonly "$AUTH/oauth.sqlite3" \
            ".timeout 10000" ".backup auth.sqlite3")
        chmod 600 "$stage/auth.sqlite3"
        if [ -d "$today" ]; then
            # Upgrade a legacy data-only snapshot without touching its data.
            mv -T "$stage/auth.sqlite3" "$today/auth.sqlite3"
        else
            mv -T "$stage" "$today"
        fi
    fi
    for old in $(find "$root" -mindepth 1 -maxdepth 1 -type d \
        -name '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]' -printf '%f\n' | sort | head -n -7); do
        rm -rf "$root/$old"
    done
)

invite_cmd() {
    settings
    "$BIN" invite "$1" --auth-dir "$AUTH" --issuer "$EXMANAGER_ISSUER"
    install -d -m 700 "$STATE/data/private/$1" "$STATE/data/private/$1/matters" "$STATE/data/private/$1/finds"
}

revoke_cmd() {
    settings
    "$BIN" revoke "$1" --auth-dir "$AUTH" --issuer "$EXMANAGER_ISSUER"
}

check_cmd() {
    settings
    host=${1:-}
    client() {  # the public client, here or through ssh on another machine
        if [ -z "$host" ]; then sh "$PROJECT/deploy/signin.sh" "$@"; return; fi
        # ssh hands the remote shell one string, so every argument is quoted for it
        quoted=
        for arg in "$@"; do quoted="$quoted '$(printf %s "$arg" | sed "s/'/'\\\\''/g")'"; done
        ssh "$host" "sh -s --$quoted" < "$PROJECT/deploy/signin.sh"
    }
    person=check-$(date +%s)
    # a failed check leaves no invited person behind
    trap 'revoke_cmd "$person" 2> /dev/null || true; rm -rf "$STATE/data/private/$person"' EXIT
    title="Sign-in check $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    token=$(client add "$EXMANAGER_ISSUER" "$(invite_cmd "$person")" "$title")
    restart
    client list "$EXMANAGER_ISSUER" "$token" | grep -q "$title" || die "the matter is not there after the restart"
    revoke_cmd "$person"
    client list "$EXMANAGER_ISSUER" "$token" 2> /dev/null && die "$person still has access"
    rm -rf "$STATE/data/private/$person"
    say "$person signed in, added a matter, kept it over a restart and lost access on revoke"
}

case "${1:-}" in
    install) install_cmd "${2:-}" ;;
    rollback) rollback_cmd ;;
    auto) auto_cmd ;;
    backup) backup_cmd ;;
    invite) [ -n "${2:-}" ] || die "give the person ID"; invite_cmd "$2" ;;
    revoke) [ -n "${2:-}" ] || die "give the person ID"; revoke_cmd "$2" ;;
    check) check_cmd "${2:-}" ;;
    *) die "install [COMMIT] | rollback | auto | backup | invite PERSON-ID | revoke PERSON-ID | check [SSH-HOST]" ;;
esac
