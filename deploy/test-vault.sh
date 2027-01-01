#!/bin/sh
# The vault commands with a real gocryptfs and a fake systemd: a new person's
# vault is encrypted, its key lives in RAM only, a restart of the machine closes
# it until the key is given, and a plain vault moves without losing a file.
# Needs fuse3 (fusermount3, /dev/fuse) and /dev/shm.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
HOME=$(mktemp -d)
export HOME
XDG_RUNTIME_DIR=$(mktemp -d /dev/shm/exmanager-vault-test.XXXXXX)  # RAM, as /run/user/UID is
export XDG_RUNTIME_DIR
project=$HOME/agents-projects/exmanager-core
state=$project/var/state/exmanager
keys=$XDG_RUNTIME_DIR/exmanager-core/keys
fakes=$HOME/fakes
stop_all() {  # a restart of the machine: every unit ends and waits for its unmount
    for pid in "$fakes"/*.pid; do
        if [ -f "$pid" ]; then p=$(cat "$pid"); kill "$p" 2> /dev/null || true
            while kill -0 "$p" 2> /dev/null; do sleep 0.05; done; rm -f "$pid"
        fi
    done
}
trap 'stop_all; rm -rf "$HOME" "$XDG_RUNTIME_DIR"' EXIT
fail() { echo "vault test: $*" >&2; exit 1; }

mkdir -p "$fakes" "$project/deploy" "$project/config" "$project/bin/current" \
    "$HOME/.local/state/exmanager-core/auth" "$state/data/shared"
cp "$here/exmanager.sh" "$here/vault-mount.sh" "$project/deploy/"
chmod +x "$project/deploy/vault-mount.sh"
printf 'EXMANAGER_ISSUER=https://invented.example\nEXMANAGER_PORT=1\n' > "$project/config/local.env"
printf '#!/bin/sh\necho "https://invented.example/signin?invitation=invented"\n' > "$project/bin/current/exmanager-mcp"
chmod +x "$project/bin/current/exmanager-mcp"
sqlite3 "$HOME/.local/state/exmanager-core/auth/oauth.sqlite3" 'CREATE TABLE example (value TEXT);'

# systemd-run starts the unit's program on its own and notes its pid; systemctl
# stops it by that pid and writes down what happened to the MCP service.
fake() { printf '#!/bin/sh\n%s\n' "$2" > "$fakes/$1"; chmod +x "$fakes/$1"; }
fake systemd-run '
    unit=; while [ "$1" != -- ]; do [ "$1" = --unit ] && { shift; unit=$1; }; shift; done; shift
    setsid "$@" >"$HOME/fakes/$unit.log" 2>&1 &
    echo $! >"$HOME/fakes/$unit.pid"'
fake systemctl '
    case "$2" in
        stop) if [ "$3" = exmanager-core-mcp.service ]; then echo stop >>"$HOME/fakes/mcp.log"; exit 0; fi
            pid=$(cat "$HOME/fakes/$3.pid" 2> /dev/null) && {
                kill "$pid" 2> /dev/null
                while kill -0 "$pid" 2> /dev/null; do sleep 0.05; done
                rm -f "$HOME/fakes/$3.pid"
            } ;;
        restart) echo restart >>"$HOME/fakes/mcp.log" ;;
    esac
    exit 0'
PATH=$fakes:$PATH
export PATH

exm() { sh "$project/deploy/exmanager.sh" "$@"; }
mounted() { awk -v m="$1" '$2 == m { f = 1 } END { exit !f }' /proc/mounts; }
has() { grep -r -a -q -F "$1" "$2" 2> /dev/null; }  # HAS TEXT FOLDER
listing() { (cd "$1" && find . -mindepth 1 -printf '%y %m %p\0' | sort -z; find . -type f -print0 | sort -z | xargs -0 -r sha256sum) | sha256sum; }
refuses() { if exm "$@" > /dev/null 2>&1; then fail "$* was accepted"; fi; }
key() { head -c 32 /dev/urandom | base64 -w0; }
key_a=$HOME/key-a; key_b=$HOME/key-b
key > "$key_a"; key > "$key_b"

# --- a new person gets an encrypted vault, the key stays in RAM
link=$(exm invite alice < "$key_a")
[ "$link" = https://invented.example/signin?invitation=invented ] || fail "no invitation link"
[ -f "$state/vault/alice/gocryptfs.conf" ] || fail "no cipher folder"
mounted "$state/data/private/alice" || fail "the new vault is not mounted"
[ -d "$state/data/private/alice/matters" ] && [ -d "$state/data/private/alice/finds" ] || fail "no folders in the vault"
[ "$(stat -c %a "$keys/alice/key")" = 600 ] || fail "the key in RAM is not 0600"
has "$(cat "$key_a")" "$state" && fail "the key lies in the data folder"
has "$(cat "$key_a")" "$project/var" && fail "the key lies under var"
printf -- '---\ntitle: otter-secret\n---\nnote\n' > "$state/data/private/alice/matters/otter.md"
has otter-secret "$state/data/private/alice" || fail "the matter is not in the open vault"
has otter-secret "$state/vault/alice" && fail "the matter lies in plain text in the cipher folder"
exm open alice > /dev/null || fail "open of an open vault fails"  # RAM still holds the key: no file needed

# --- a restart of the machine: RAM and the units are gone; the vault stays closed until the key is given
stop_all
rm -rf "$XDG_RUNTIME_DIR/exmanager-core"
mounted "$state/data/private/alice" && fail "still mounted after the machine restarted"
refuses open alice < /dev/null
exm open alice < "$key_a" > /dev/null
mounted "$state/data/private/alice" || fail "not mounted after open"
has otter-secret "$state/data/private/alice" || fail "the matter is gone after open"
# a wrong key does not open it
exm close alice
refuses open alice < "$key_b"
mounted "$state/data/private/alice" && fail "a wrong key opened the vault"

# --- close: unmounted, the mount point and the key are gone, the matter is kept
exm open alice < "$key_a" > /dev/null
exm close alice
mounted "$state/data/private/alice" && fail "still mounted after close"
[ -e "$state/data/private/alice" ] && fail "the mount point is left behind"
[ -e "$keys/alice" ] && fail "the key is left in RAM"
exm open alice < "$key_a" > /dev/null
has otter-secret "$state/data/private/alice" || fail "the matter is gone after close and open"

# --- a plain vault moves into an encrypted one: same entries, same bytes, the plain copy kept
bob=$state/data/private/bob
mkdir -p "$bob/matters/sub" "$bob/finds" "$bob/.history"
printf -- '---\ntitle: heron-secret\n---\n' > "$bob/matters/one.md"
printf 'two' > "$bob/matters/sub/two.md"
printf 'old' > "$bob/.history/one.md.1"
chmod 600 "$bob/matters/one.md" "$bob/.history/one.md.1"
chmod 755 "$bob/matters/sub"
before=$(listing "$bob")
refuses encrypt bob < /dev/null   # no key: nothing changes
[ "$(listing "$bob")" = "$before" ] || fail "the plain vault changed without a key"
exm encrypt bob < "$key_b" 2> /dev/null
[ -d "$state/vault/bob" ] && mounted "$bob" || fail "bob's vault is not encrypted and mounted"
[ "$(listing "$bob")" = "$before" ] || fail "the encrypted vault differs from the plain one"
[ "$(listing "$state/plain/bob")" = "$before" ] || fail "the kept plain copy differs"
has heron-secret "$state/vault/bob" && fail "the matter lies in plain text in the cipher folder"
has heron-secret "$bob" || fail "the matter is not in the open vault"
[ "$(cat "$fakes/mcp.log")" = "$(printf 'stop\nrestart')" ] || fail "the service was not stopped and started"
refuses encrypt bob < "$key_b"
refuses encrypt nobody < "$key_b"

# --- a person with a plain vault is invited again without a key; a new one is not invited without a key
mkdir -p "$state/data/private/carol/matters"
exm invite carol < /dev/null > /dev/null
[ ! -e "$state/vault/carol" ] && [ -d "$state/data/private/carol/finds" ] || fail "carol's plain vault changed"
refuses invite dan < /dev/null
[ ! -e "$state/data/private/dan" ] && [ ! -e "$state/vault/dan" ] || fail "dan left something behind"

# --- browser approval opens a new vault without issuing an invitation
friend=friend-a_b-cdef12345678
refuses provision-friend
refuses provision-friend friend-short < "$key_a"
[ ! -e "$state/vault/friend-short" ] || fail "an invalid friend ID left a vault"
result=$(exm provision-friend "$friend" < "$key_a")
[ -z "$result" ] || fail "friend provision printed an invitation"
[ -f "$state/vault/$friend/gocryptfs.conf" ] || fail "no friend cipher folder"
mounted "$state/data/private/$friend" || fail "the friend vault is not mounted"
[ -d "$state/data/private/$friend/matters" ] && [ -d "$state/data/private/$friend/finds" ] \
    || fail "no folders in the friend vault"
exm provision-friend "$friend" < "$key_a" > /dev/null

# --- the backup holds the ciphertext and the shared data, never the plain text of an open vault
printf 'shared note\n' > "$state/data/shared/README.md"
exm backup
backup=$project/var/backups/exmanager/$(date +%F)
[ -f "$backup/vault/alice/gocryptfs.conf" ] && [ -f "$backup/shared/README.md" ] || fail "the backup lacks the cipher or the shared data"
[ -f "$backup/auth.sqlite3" ] || fail "the backup lacks the auth snapshot"
has otter-secret "$backup" && fail "the backup holds the plain text of an open vault"
has heron-secret "$backup" && fail "the backup holds the plain text of an open vault"
[ ! -e "$backup/plain" ] && [ ! -e "$state/data/plain" ] || fail "the plain copy lies in the data folder"
echo "vault: ok"
