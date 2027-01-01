#!/bin/sh
# The deploy adapter with fake GitHub, systemd, web and shared-rollout.
# Only shared-rollout may switch a running deployment, even on failure.
set -eu
script=$(cd "$(dirname "$0")" && pwd)/exmanager.sh
HOME=$(mktemp -d)
export HOME
trap 'rm -rf "$HOME"' EXIT
project=$HOME/agents-projects/exmanager-core
fakes=$HOME/fakes
mkdir -p "$fakes" "$project/config" "$project/deploy" "$project/bin/releases/aaaaaaaaaaaa" \
    "$project/bin/releases/bbbbbbbbbbbb" "$project/bin/releases/cccccccccccc"
cp "$script" "$(dirname "$script")"/*.service "$(dirname "$script")"/*.timer "$project/deploy/"
printf 'EXMANAGER_ISSUER=https://invented.example\nEXMANAGER_PORT=1\n' > "$project/config/local.env"
for r in aaaaaaaaaaaa bbbbbbbbbbbb cccccccccccc; do
    : > "$project/bin/releases/$r/exmanager-mcp"
    chmod +x "$project/bin/releases/$r/exmanager-mcp"
done
for r in bbbbbbbbbbbb cccccccccccc; do
    cp "$project/deploy"/exmanager-core-inner-loop@.* "$project/deploy"/exmanager-core-chats@.* "$project/bin/releases/$r/"
done
loop_home=$HOME/.local/state/exmanager-core/inner-loop/invented_owner
mkdir -p "$loop_home"
touch "$loop_home/fast-agent.yaml" "$loop_home/enabled"
private=$project/var/state/exmanager/data/private
mkdir -p "$private/invented_owner" "$private/invented_other"
touch "$private/invented_owner/chats-userio.json"
chat_unit=$HOME/.config/systemd/user/exmanager-core-chats@.timer
unit=$HOME/.config/systemd/user/exmanager-core-inner-loop@.timer
legacy=$HOME/.config/systemd/user/exmanager-core-inner-loop@invented_owner.timer
mkdir -p "$(dirname "$legacy")"
ln -s "$project/deploy/exmanager-core-inner-loop@.timer" "$legacy"
ln -s releases/aaaaaaaaaaaa "$project/bin/current"
fake() { printf '#!/bin/sh\n%s\n' "$2" > "$fakes/$1"; chmod +x "$fakes/$1"; }
fake gh 'case "$*" in *"repo view"*) echo invented/repo ;; *) cat "$HOME/newest" ;; esac'
fake git 'exit 0'
fake publish 'echo https://invented.example'
fake systemctl '
echo "$*" >> "$HOME/systemctl.log"
case "$2" in
link) mkdir -p "$HOME/.config/systemd/user"; ln -sf "$3" "$HOME/.config/systemd/user/" ;;
list-units) if [ -f "$HOME/busy" ]; then echo "invented pass still running"; fi ;;
esac
'
# release cccccccccccc does not answer
fake curl 'case "$(readlink "$HOME/agents-projects/exmanager-core/bin/current")" in
*cccc*) echo 502 ;;
*) case "$*" in */mcp) echo 401 ;; *) echo 200 ;; esac ;;
esac'
fake shared-rollout '
state=$HOME/.local/state/exmanager-core/rollout
receipt=$state/runs/123-456
case "$1" in
status) [ "$2" = "$receipt" ] || exit 99; exit "$(cat "$receipt/result")" ;;
esac
[ "$1" = "$state/runs" ] && [ "$3" = folder ] &&
    [ "$6" = exmanager-core-mcp.service ] && [ "$7" = -- ] || exit 99
shift 3
current=$1
candidate=$2
shift 4
old=$(readlink -f "$current")
test -x "$candidate/exmanager-mcp" || exit 99
mkdir -p "$receipt"
printf "rollout receipt: %s\\n" "$receipt"
date >> "$HOME/submissions"
ln -sfn "$candidate" "$current"
if "$@"; then rc=0; else
    ln -sfn "$old" "$current"
    "$@" || exit 3
    rc=1
fi
printf "%s\\n" "$rc" > "$receipt/result"
# The detached watcher has finished but its waiting client lost the outcome.
if [ -f "$HOME/interrupted" ]; then exit 4; fi
exit "$rc"
'
PATH=$fakes:$PATH
export PATH EXMANAGER_HEALTH_PAUSE=0
auto() { sh "$project/deploy/exmanager.sh" auto; }
current() { echo "releases/$(basename "$(readlink -f "$project/bin/current")")"; }

echo bbbbbbbbbbbbbbbb > "$HOME/newest"
touch "$HOME/busy"
if auto; then echo "switched during a running pass" >&2; exit 1; fi
[ "$(current)" = releases/aaaaaaaaaaaa ]
[ ! -e "$HOME/submissions" ]
rm "$HOME/busy"
auto
[ "$(current)" = releases/bbbbbbbbbbbb ]
[ "$(readlink "$unit")" = "$project/bin/current/exmanager-core-inner-loop@.timer" ]
[ ! -L "$legacy" ]
grep -q -F 'enable --now exmanager-core-inner-loop@invented_owner.timer' "$HOME/systemctl.log"
[ "$(readlink "$chat_unit")" = "$project/bin/current/exmanager-core-chats@.timer" ]
grep -q -F 'enable --now exmanager-core-chats@invented_owner.timer' "$HOME/systemctl.log"
! grep -q -F 'exmanager-core-chats@invented_other.timer' "$HOME/systemctl.log"

echo cccccccccccccccc > "$HOME/newest"
touch "$HOME/interrupted"
if auto; then echo "a silent release was accepted" >&2; exit 1; fi
[ "$(current)" = releases/bbbbbbbbbbbb ]
rm "$HOME/interrupted"
# The next tick reads the receipt and reconciles timers, without a new switch.
if auto; then echo "lost rollback receipt outcome" >&2; exit 1; fi
auto
[ "$(current)" = releases/bbbbbbbbbbbb ]
[ "$(wc -l < "$HOME/submissions")" = 2 ]
[ "$(readlink "$project/bin/previous")" = releases/aaaaaaaaaaaa ]
! grep -q -F 'restart exmanager-core-mcp.service' "$HOME/systemctl.log"
! grep -E 'stop .*@\*\.service' "$HOME/systemctl.log"

# a release taken back by hand stays away
sh "$project/deploy/exmanager.sh" rollback
echo bbbbbbbbbbbbbbbb > "$HOME/newest"
auto
[ "$(current)" = releases/aaaaaaaaaaaa ]
[ ! -L "$unit" ]
[ ! -L "$chat_unit" ]
grep -q -F 'stop exmanager-core-inner-loop@*.timer exmanager-core-secretary@*.timer exmanager-core-calls@*.timer exmanager-core-chats@*.timer' "$HOME/systemctl.log"
sh "$project/deploy/exmanager.sh" rollback
[ "$(current)" = releases/bbbbbbbbbbbb ]
[ -e "$unit" ]
echo "auto install: ok"
