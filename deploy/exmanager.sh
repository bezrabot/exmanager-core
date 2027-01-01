#!/bin/sh
# ExManager on its server. Everything lives in this folder, except the authorization
# folder, which the server refuses inside a Git checkout: it is in
# ~/.local/state/exmanager-core/auth. No step needs root.
#   install [COMMIT]   download the release GitHub Actions built for COMMIT (default: the
#                      newest on main), switch under shared-rollout, open the public name once
#   rollback           ask shared-rollout to switch to the previous release
#   auto               what the minute timer runs: install the newest green main; roll it
#                      back when the public page or /mcp does not answer, and skip it after
#   backup             copy data, the ciphertext of the vaults and a SQLite-consistent auth
#                      snapshot to var/backups
#   invite PERSON-ID   print the person's invitation link and prepare their private folder.
#                      A new person gets an encrypted vault; its key is read from stdin
#                      and kept in RAM only: deploy/exmanager.sh invite PERSON-ID < KEY-FILE
#   open PERSON-ID     open an encrypted vault again after a restart of the machine:
#                      open PERSON-ID < KEY-FILE (RAM still holds the key: no file needed)
#   close PERSON-ID    close an encrypted vault and forget its key; the person's calls
#                      are refused until it is opened again
#   encrypt PERSON-ID  move a person's plain vault into an encrypted one: < KEY-FILE.
#                      The plain copy stays in var/state/exmanager/plain until you remove it.
#   revoke PERSON-ID   end the person's access at once
#   check [SSH-HOST]   an invented person signs in through the public name, adds a matter,
#                      the service restarts, the matter is still there, the vault closes and
#                      opens again by its key, the person is revoked. With SSH-HOST the client
#                      runs on that machine instead of this one.
# The public origin stays out of the repository in config/local.env. The first
# install writes it: EXMANAGER_ISSUER=https://NAME deploy/exmanager.sh install
#
# Private vaults: a person's vault is a gocryptfs folder (ciphertext in
# var/state/exmanager/vault/PERSON) mounted at var/state/exmanager/data/private/PERSON
# by its own user unit, so a restart of the service keeps it open. The key lives only in
# XDG_RUNTIME_DIR (RAM). After a restart of the machine every vault is closed and the server
# refuses that person, until the administrator opens it with the key kept off the server.
set -eu

PROJECT=$HOME/agents-projects/exmanager-core
STATE=$PROJECT/var/state/exmanager
AUTH=$HOME/.local/state/exmanager-core/auth
ROLLOUT=${AUTH%/*}/rollout
SETTINGS=$PROJECT/config/local.env
BIN=$PROJECT/bin/current/exmanager-mcp
HERE=$(cd "$(dirname "$0")" && pwd)
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
VAULTS=$STATE/vault
KEYS=$XDG_RUNTIME_DIR/exmanager-core/keys
GFS=$HOME/.local/share/exmanager-core/gocryptfs-2.7.0/gocryptfs
GFS_URL=https://github.com/rfjakob/gocryptfs/releases/download/v2.7.0/gocryptfs_v2.7.0_linux-static_amd64.tar.gz
GFS_SHA=3e2e2a5270921e01bfbb46ebc39b614d0146d6961a28de4ba9cc5d43534b8dcf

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
reads() {
    # Old installs use a relative target; shared-rollout writes an absolute one.
    dest=$(readlink -f "$PROJECT/bin/$1" 2>/dev/null) || return 0
    case "$dest" in "$PROJECT/bin/releases/"*) [ -d "$dest" ] && echo "releases/${dest##*/}" ;; esac
    return 0
}
link() {  # make bin/NAME a symlink to TARGET in one step
    ln -sfn "$2" "$PROJECT/bin/$1.tmp" && mv -T "$PROJECT/bin/$1.tmp" "$PROJECT/bin/$1"
}
restart() {
    systemctl --user restart exmanager-core-mcp.service
    sleep 1
    systemctl --user is-active --quiet exmanager-core-mcp.service \
        || die "not running: journalctl --user -u exmanager-core-mcp"
}

loop_pause() {
    systemctl --user stop 'exmanager-core-inner-loop@*.timer' 'exmanager-core-secretary@*.timer' \
        'exmanager-core-calls@*.timer' 'exmanager-core-chats@*.timer'
}

loop_stop() {
    loop_pause
    systemctl --user stop 'exmanager-core-inner-loop@*.service' 'exmanager-core-secretary@*.service' \
        'exmanager-core-calls@*.service' 'exmanager-core-chats@*.service'
}

loop_idle() {
    active=$(systemctl --user list-units --type=service --state=active,activating,deactivating,reloading \
        --no-legend --plain --no-pager 'exmanager-core-inner-loop@*.service' 'exmanager-core-secretary@*.service' \
        'exmanager-core-calls@*.service' 'exmanager-core-chats@*.service') || return 1
    [ -z "$active" ]
}

loop_units() {
    user_units=$HOME/.config/systemd/user
    stage=$PROJECT/bin/current
    for template in exmanager-core-inner-loop@.service exmanager-core-inner-loop@.timer \
        exmanager-core-secretary@.service exmanager-core-secretary@.timer \
        exmanager-core-calls@.service exmanager-core-calls@.timer \
        exmanager-core-chats@.service exmanager-core-chats@.timer; do
        installed=$user_units/$template
        target=$(readlink "$installed" || true)
        case "$target" in
            ""|"$stage/$template"|"$PROJECT/deploy/$template") ;;
            *) die "another $template is installed; it was left alone" ;;
        esac
        [ ! -e "$installed" ] || [ -L "$installed" ] || die "another $template is installed"
        # systemd may enable an instance with a link to the resolved release,
        # not to the stable template name. Recreate only our own such links.
        for dir in "$user_units" "$user_units/timers.target.wants"; do
            for instance_link in "$dir"/exmanager-core-inner-loop@*."${template##*.}" \
                "$dir"/exmanager-core-secretary@*."${template##*.}" \
                "$dir"/exmanager-core-calls@*."${template##*.}" \
                "$dir"/exmanager-core-chats@*."${template##*.}"; do
                [ -L "$instance_link" ] && [ "$instance_link" != "$installed" ] || continue
                case "$(readlink "$instance_link")" in
                    "$stage/$template"|"$PROJECT/deploy/$template"|"$PROJECT/bin/releases/"*/"$template")
                        rm "$instance_link" ;;
                esac
            done
        done
        if [ -f "$stage/$template" ]; then
            install -d "$user_units"
            ln -sfn "$stage/$template" "$installed.next"
            mv -Tf "$installed.next" "$installed"
        else
            [ ! -L "$installed" ] || rm "$installed"
        fi
    done
    systemctl --user daemon-reload
}

loop_start() {
    if [ -f "$PROJECT/bin/current/exmanager-core-chats@.timer" ]; then
        for vault in "$STATE/data/private/"*; do
            [ -f "$vault/chats-userio.json" ] || continue
            instance=$(systemd-escape --template=exmanager-core-chats@.timer "${vault##*/}")
            systemctl --user enable --now "$instance" || return 1
        done
    fi
    [ -f "$PROJECT/bin/current/exmanager-core-inner-loop@.timer" ] || return 0
    for home in "${AUTH%/*}"/inner-loop/*; do
        [ -f "$home/enabled" ] && [ -f "$home/fast-agent.yaml" ] || continue
        instance=$(systemd-escape --template=exmanager-core-inner-loop@.timer "${home##*/}")
        systemctl --user enable --now "$instance" || return 1
    done
    [ -f "$PROJECT/bin/current/exmanager-core-secretary@.timer" ] || return 0
    for home in "${AUTH%/*}"/inner-loop/*; do
        [ -f "$home/enabled" ] && [ -f "$home/fast-agent.yaml" ] && [ -f "$home/secretary.json" ] || continue
        instance=$(systemd-escape --template=exmanager-core-secretary@.timer "${home##*/}")
        systemctl --user enable --now "$instance" || return 1
    done
    [ -f "$PROJECT/bin/current/exmanager-core-calls@.timer" ] || return 0
    for vault in "$STATE/data/private/"*; do
        [ -f "$vault/calls-userio.json" ] || continue
        instance=$(systemd-escape --template=exmanager-core-calls@.timer "${vault##*/}")
        systemctl --user enable --now "$instance" || return 1
    done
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
    grep -qxF "${1#releases/}" "$PROJECT/.tmp/auto.skip" 2>/dev/null ||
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

# Serializes install, timer and manual rollback, including app-specific
# reconciliation. The shared watcher separately owns the actual switch.
deploy_lock() {
    install -d -m 700 "$ROLLOUT"
    exec 8>"$ROLLOUT/deploy.lock"
    flock -n 8 || die "another ExManager deploy is running"
}

rollout_finish() {
    rc=$1
    IFS=' ' read -r old new mode < "$ROLLOUT/pending" || die "cannot read pending rollout"
    case "$rc" in
        0)
            [ "$(reads current)" = "$new" ] || die "accepted receipt does not match current"
            link previous "$old" || return 1
            if [ "$mode" = rollback ]; then skip "$old" || return 1; fi
            ;;
        1|2)
            [ "$(reads current)" = "$old" ] || die "receipt does not match the previous release"
            if [ "$rc" = 1 ]; then skip "$new" || return 1; fi
            ;;
        *) die "no verified rollout conclusion; inspect the receipt in $ROLLOUT/submission" ;;
    esac
    loop_units || return 1
    loop_start || return 1
    rm "$ROLLOUT/pending" || return 1
    case "$rc" in
        0) say "running $new" ;;
        1) die "$new was rejected; shared-rollout restored and checked $old" ;;
        2) die "no switch was made; still running $old" ;;
    esac
}

rollout_resume() {
    [ -f "$ROLLOUT/pending" ] || return 0
    receipt=$(sed -n 's/^rollout receipt: //p' "$ROLLOUT/submission")
    rc=2
    # The tool emits this line before submitting the detached watcher. Do not
    # submit a second job while a receipt has no verified terminal outcome.
    if [ -n "$receipt" ]; then
        rc=0
        shared-rollout status "$receipt" || rc=$?
    fi
    rollout_finish "$rc"
}

guarded_switch() {
    command -v shared-rollout >/dev/null 2>&1 || die "install shared-rollout on PATH before upgrading"
    prior=$1 target=$2 action=$3
    # Keep the check available to a detached watcher even if the checkout moves.
    cp "$HERE/exmanager.sh" "$ROLLOUT/probe.sh"
    : > "$ROLLOUT/submission"
    printf '%s %s %s\n' "$prior" "$target" "$action" > "$ROLLOUT/pending.next"
    mv -T "$ROLLOUT/pending.next" "$ROLLOUT/pending"
    loop_pause
    if ! loop_idle; then
        say "background work is still running or unconfirmed; deferring without stopping it"
        rollout_finish 2
        return
    fi
    rc=0
    shared-rollout "$ROLLOUT/runs" 60 folder "$PROJECT/bin/current" "$PROJECT/bin/$target" \
        exmanager-core-mcp.service -- /bin/sh "$ROLLOUT/probe.sh" probe \
        > "$ROLLOUT/submission" || rc=$?
    cat "$ROLLOUT/submission"
    rollout_finish "$rc"
}

auto_cmd() {
    settings
    deploy_lock
    rollout_resume
    commit=$(newest)
    [ -n "$commit" ] || return 0
    short=$(printf %.12s "$commit")
    current=$(reads current)
    [ "$current" != "releases/$short" ] || return 0
    if grep -qxF "$short" "$PROJECT/.tmp/auto.skip" 2>/dev/null; then return 0; fi
    [ -n "$current" ] || die "bootstrap the first release with install"
    command -v shared-rollout >/dev/null 2>&1 || die "install shared-rollout on PATH before upgrading"
    # The units and install command come from the checkout.
    git -C "$PROJECT" pull -q --ff-only origin main || say "the checkout was not updated"
    release "$commit"
    guarded_switch "$current" "releases/$short" install
}

install_cmd() {
    settings
    deploy_lock
    rollout_resume
    install -d -m 700 "$STATE/data" "$AUTH" "$PROJECT/var/backups"
    install -d "$PROJECT/var/log" "$PROJECT/bin/releases" "$PROJECT/.tmp"
    commit=${1:-}
    [ -n "$commit" ] || commit=$(newest)
    [ -n "$commit" ] || die "no successful Release run on main yet; see GitHub Actions"
    release "$commit"
    old=$(reads current)
    if [ -e "$PROJECT/bin/current" ] || [ -L "$PROJECT/bin/current" ]; then
        [ -n "$old" ] || die "current does not point at a staged release"
    fi
    new=releases/$(printf %.12s "$commit")
    if [ -n "$old" ] && [ "$old" != "$new" ]; then
        guarded_switch "$old" "$new" install
        return
    fi
    # First install has no running release for the watcher to restore.
    # An explicit install of the active version reapplies local unit settings.
    loop_stop
    [ -n "$old" ] || link current "$new"
    for unit in exmanager-core-mcp.service exmanager-core-backup.service exmanager-core-backup.timer \
        exmanager-core-auto.service exmanager-core-auto.timer; do
        [ -e "$HOME/.config/systemd/user/$unit" ] || systemctl --user link "$PROJECT/deploy/$unit"
        [ "$(readlink -f "$HOME/.config/systemd/user/$unit")" = "$PROJECT/deploy/$unit" ] \
            || die "another $unit is installed in ~/.config/systemd/user; it was left alone"
    done
    loop_units
    systemctl --user enable exmanager-core-mcp.service exmanager-core-backup.timer
    restart
    systemctl --user start exmanager-core-backup.timer
    name=${EXMANAGER_ISSUER#https://}
    if command -v publish >/dev/null 2>&1; then
        publish list | grep -q "^https://$name\." || publish "$name" "$EXMANAGER_PORT" --path /signin
    fi
    healthy || die "the public origin is not answering; the new loop was not started"
    loop_start
    systemctl --user enable --now exmanager-core-auto.timer
    say "running $new"
}

rollback_cmd() {
    settings
    deploy_lock
    rollout_resume
    old=$(reads previous)
    cur=$(reads current)
    [ -n "$cur" ] && [ -n "$old" ] && [ "$old" != "$cur" ] || die "nothing to roll back to"
    guarded_switch "$cur" "$old" rollback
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
            # An open vault is a mount: its plain text stays out, the ciphertext is copied instead.
            cp -a --one-file-system "$STATE/data/." "$stage/"
            if [ -d "$VAULTS" ]; then
                install -d -m 700 "$stage/vault"
                cp -a "$VAULTS/." "$stage/vault/"
            fi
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

vault_tool() {  # the static gocryptfs 2.7.0, downloaded once and checked by its checksum
    if [ ! -x "$GFS" ]; then
        tmp=$PROJECT/.tmp/gocryptfs.$$
        rm -rf "$tmp" && install -d "$tmp"
        curl -fsSL "$GFS_URL" -o "$tmp/gocryptfs.tgz" \
            && echo "$GFS_SHA  $tmp/gocryptfs.tgz" | sha256sum -c --quiet \
            && tar xzf "$tmp/gocryptfs.tgz" -C "$tmp" gocryptfs \
            && install -d -m 755 "${GFS%/*}" && chmod 755 "$tmp/gocryptfs" && mv -T "$tmp/gocryptfs" "$GFS" \
            || { rm -rf "$tmp"; die "gocryptfs 2.7.0 could not be downloaded and checked"; }
        rm -rf "$tmp"
    fi
}

vault_mounted() {  # MOUNT-POINT: read from the mount table; mountpoint(1) misses a dead FUSE mount
    awk -v m="$(readlink -f "$1")" '$2 == m { f = 1 } END { exit !f }' /proc/mounts
}

vault_key() {  # PERSON COMMAND: the key on stdin goes to RAM only, never to a disk
    [ "$(stat -f -c %T "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}")" = tmpfs ] \
        || die "$XDG_RUNTIME_DIR is not RAM: a key must not be written to a disk"
    [ -t 0 ] && die "give the key of $1 on stdin: deploy/exmanager.sh $2 $1 < KEY-FILE"
    install -d -m 700 "$KEYS" "$KEYS/$1"
    (umask 077; cat > "$KEYS/$1/key.new") || die "the key of $1 could not be read"
    [ -s "$KEYS/$1/key.new" ] || { rm -f "$KEYS/$1/key.new"; die "the key of $1 on stdin is empty"; }
    mv -T "$KEYS/$1/key.new" "$KEYS/$1/key"
}

vault_unit() { printf 'exmanager-core-vault@%s' "$1"; }

vault_start() {  # PERSON: mount the cipher at the private folder; says why when it does not open
    mount=$STATE/data/private/$1
    unit=$(vault_unit "$1")
    install -d -m 700 "$mount"
    systemctl --user stop "$unit" 2> /dev/null || true
    systemctl --user reset-failed "$unit" 2> /dev/null || true
    systemd-run --user --quiet --unit "$unit" --property=Restart=on-failure -- \
        "$HERE/vault-mount.sh" "$GFS" "$KEYS/$1/key" "$VAULTS/$1" "$mount" || return 1
    for _ in $(seq 50); do
        vault_mounted "$mount" && break
        sleep 0.2
    done
    if ! vault_mounted "$mount"; then
        systemctl --user stop "$unit" 2> /dev/null || true
        systemctl --user reset-failed "$unit" 2> /dev/null || true
        rm -rf "$KEYS/$1"  # a key that did not open the vault is not kept
        say "the vault of $1 did not open: the key does not fit, or see journalctl --user -u $unit"
        return 1
    fi
    chmod 700 "$mount"
    install -d -m 700 "$mount/matters" "$mount/finds"
}

vault_create() {  # PERSON: a new encrypted vault; its key is in RAM already
    vault_tool
    [ ! -e "$VAULTS/$1" ] || die "$1 already has an encrypted vault"
    install -d -m 700 "$VAULTS" "$VAULTS/$1"
    # Output is dropped: init may show the master key.
    "$GFS" -q -init -passfile "$KEYS/$1/key" "$VAULTS/$1" > /dev/null 2>&1 \
        || die "gocryptfs could not create the vault of $1"
    vault_start "$1" || die "the new vault of $1 did not open"
}

# The browser has reserved this random ID before invoking the helper. The same
# code can finish an interrupted mount; never issue a CLI invitation here.
provision_friend() (
    person=$1
    case "$person" in
        friend-*) code=${person#friend-} ;;
        *) die "invalid friend vault ID" ;;
    esac
    case "$code" in *[!A-Za-z0-9_-]*) die "invalid friend vault ID" ;; esac
    [ "${#code}" -eq 16 ] || die "invalid friend vault ID"
    install -d -m 700 "$STATE" "$VAULTS"
    exec 9>"$STATE/.provision-friend.lock"
    flock -n 9 || die "another friend vault is being prepared; try again"
    if [ -f "$VAULTS/$person/gocryptfs.conf" ]; then
        vault_open "$person" provision-friend 9>&-
        mount=$STATE/data/private/$person
        install -d -m 700 "$mount/matters" "$mount/finds"
        return
    fi
    [ ! -e "$VAULTS/$person" ] && [ ! -e "$STATE/data/private/$person" ] \
        || die "friend vault ID already in use"
    vault_tool
    vault_key "$person" provision-friend
    stage=$STATE/.friend-vault-$person
    rm -rf "$stage"
    trap 'rm -rf "$stage"; rm -rf "$KEYS/$person"' EXIT
    install -d -m 700 "$stage"
    "$GFS" -q -init -passfile "$KEYS/$person/key" "$stage" > /dev/null 2>&1
    mv -T "$stage" "$VAULTS/$person"
    vault_start "$person" 9>&-
    trap - EXIT
)

vault_open() {  # PERSON COMMAND: the vault is open when this returns
    mount=$STATE/data/private/$1
    [ -d "$VAULTS/$1" ] || die "$1 has no encrypted vault"
    if vault_mounted "$mount"; then say "the vault of $1 is already open"; return 0; fi
    [ -z "$(ls -A "$mount" 2> /dev/null)" ] \
        || die "files lie in $mount outside the encryption; move them into the open vault by hand"
    vault_tool
    [ -s "$KEYS/$1/key" ] || vault_key "$1" "$2"
    vault_start "$1"
}

vault_close() {  # PERSON: stop the unit, forget the key, remove the empty mount point; files stay
    mount=$STATE/data/private/$1
    unit=$(vault_unit "$1")
    systemctl --user stop "$unit" 2> /dev/null || true
    systemctl --user reset-failed "$unit" 2> /dev/null || true
    fusermount3 -uz "$mount" 2> /dev/null || true
    rm -rf "$KEYS/$1"
    rmdir "$mount" 2> /dev/null || true
}

# Two folders hold the same entries: type, mode and name of everything, the bytes of every file.
vault_same() {
    a=$(mktemp)
    b=$(mktemp)
    (cd "$1" && find . -mindepth 1 -printf '%y %m %p\0' | sort -z) > "$a"
    (cd "$2" && find . -mindepth 1 -printf '%y %m %p\0' | sort -z) > "$b"
    cmp -s "$a" "$b" || { rm -f "$a" "$b"; return 1; }
    (cd "$1" && find . -type f -print0 | sort -z | xargs -0 -r sha256sum) > "$a"
    (cd "$2" && find . -type f -print0 | sort -z | xargs -0 -r sha256sum) > "$b"
    cmp -s "$a" "$b"
    same=$?
    rm -f "$a" "$b"
    return $same
}

vault_fill() {  # PERSON KEPT MOUNT: a new vault holding what KEPT has, mounted at MOUNT
    install -d -m 700 "$VAULTS" "$VAULTS/$1" \
        && "$GFS" -q -init -passfile "$KEYS/$1/key" "$VAULTS/$1" > /dev/null 2>&1 \
        && vault_start "$1" && cp -a "$2/." "$3/" && vault_same "$2" "$3"
}

invite_cmd() {
    settings
    person=$1
    if [ -d "$VAULTS/$person" ]; then
        vault_open "$person" invite
    elif [ -d "$STATE/data/private/$person" ]; then
        say "the vault of $person is a plain folder; to encrypt it: deploy/exmanager.sh encrypt $person < KEY-FILE"
    else
        vault_key "$person" invite
        vault_create "$person"
    fi
    "$BIN" invite "$person" --auth-dir "$AUTH" --issuer "$EXMANAGER_ISSUER"
    [ -d "$VAULTS/$person" ] || install -d -m 700 "$STATE/data/private/$person/matters" \
        "$STATE/data/private/$person/finds"
}

open_cmd() {
    settings
    vault_open "$1" open
}

close_cmd() {
    settings
    vault_close "$1"
}

encrypt_cmd() {
    settings
    person=$1
    plain=$STATE/data/private/$person
    kept=$STATE/plain/$person
    [ ! -e "$VAULTS/$person" ] || die "$person already has an encrypted vault"
    [ -d "$plain" ] && ! vault_mounted "$plain" || die "$person has no plain vault to encrypt"
    [ ! -e "$kept" ] || die "$kept is still there: look at it and remove it first"
    vault_tool
    vault_key "$person" encrypt
    # Nobody writes into the vault while it is copied; the service comes back whatever happens.
    systemctl --user stop exmanager-core-mcp.service
    trap restart EXIT
    install -d -m 700 "$STATE/plain"
    mv -T "$plain" "$kept" || die "the plain vault could not be moved; nothing changed"
    if vault_fill "$person" "$kept" "$plain"; then
        say "the vault of $person is encrypted and open; the plain copy is kept in $kept until you remove it"
    else
        vault_close "$person"
        rm -rf "$VAULTS/$person"
        mv -T "$kept" "$plain" || say "the plain vault is kept in $kept; move it back to $plain by hand"
        die "the vault of $person was not copied completely; its plain folder is back in place"
    fi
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
    keyfile=$(mktemp)
    linkfile=$(mktemp)
    chmod 600 "$keyfile"
    # a failed check leaves no invited person and no vault behind
    trap 'revoke_cmd "$person" 2> /dev/null || true; vault_close "$person" 2> /dev/null || true
        rm -rf "$STATE/data/private/$person" "$VAULTS/$person"; rm -f "$keyfile" "$linkfile"' EXIT
    title="Sign-in check $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    head -c 32 /dev/urandom | base64 -w0 > "$keyfile"
    invite_cmd "$person" < "$keyfile" > "$linkfile"
    token=$(client add "$EXMANAGER_ISSUER" "$(cat "$linkfile")" "$title")
    vault=$STATE/data/private/$person
    [ -d "$VAULTS/$person" ] && vault_mounted "$vault" || die "the vault of $person is not encrypted and open"
    plain_in() { grep -r -a -q -F "$title" "$1" 2> /dev/null; }
    plain_in "$VAULTS/$person" && die "the matter lies in plain text in the cipher folder"
    plain_in "$vault" || die "the matter is not in the open vault"
    restart
    client list "$EXMANAGER_ISSUER" "$token" | grep -q "$title" || die "the matter is not there after the restart"
    vault_close "$person"
    if client list "$EXMANAGER_ISSUER" "$token" 2> /dev/null | grep -q "$title"; then
        die "the closed vault still answers"
    fi
    vault_open "$person" open < "$keyfile"
    client list "$EXMANAGER_ISSUER" "$token" | grep -q "$title" || die "the matter is not there after the vault opened again"
    revoke_cmd "$person"
    client list "$EXMANAGER_ISSUER" "$token" 2> /dev/null && die "$person still has access"
    vault_close "$person"
    rm -rf "$STATE/data/private/$person" "$VAULTS/$person"
    say "$person signed in, added a matter in an encrypted vault, kept it over a restart and over close and open by key, and lost access on revoke"
}

case "${1:-}" in
    install) install_cmd "${2:-}" ;;
    rollback) rollback_cmd ;;
    auto) auto_cmd ;;
    probe) settings; healthy; if [ -n "${EXMANAGER_ROLLOUT_PROBE:-}" ]; then "$EXMANAGER_ROLLOUT_PROBE"; fi ;;
    backup) backup_cmd ;;
    invite) [ -n "${2:-}" ] || die "give the person ID"; invite_cmd "$2" ;;
    provision-friend) provision_friend "${2:-}" ;;
    open) [ -n "${2:-}" ] || die "give the person ID"; open_cmd "$2" ;;
    close) [ -n "${2:-}" ] || die "give the person ID"; close_cmd "$2" ;;
    encrypt) [ -n "${2:-}" ] || die "give the person ID"; encrypt_cmd "$2" ;;
    revoke) [ -n "${2:-}" ] || die "give the person ID"; revoke_cmd "$2" ;;
    check) check_cmd "${2:-}" ;;
    *) die "install [COMMIT] | rollback | auto | backup | invite PERSON-ID | open PERSON-ID | close PERSON-ID | encrypt PERSON-ID | revoke PERSON-ID | check [SSH-HOST]" ;;
esac
