#!/bin/sh
# Exercise the installed backup command without touching the live service.
set -eu
script=$(dirname "$0")/exmanager.sh
HOME=$(mktemp -d)
export HOME
trap 'rm -rf "$HOME"' EXIT
project=$HOME/agents-projects/exmanager-core
source=$HOME/.local/state/exmanager-core/auth/oauth.sqlite3
today=$project/var/backups/exmanager/$(date +%F)
mkdir -p "$project/var/state/exmanager/data" "${source%/*}" "$today"
printf '%s\n' invented > "$today/legacy.md"

# A missing source must fail without creating an empty database or deleting the
# previously installed data-only snapshot.
if sh "$script" backup; then
    echo "backup unexpectedly succeeded without an auth database" >&2
    exit 1
fi
test ! -e "$source"
test ! -e "$today/auth.sqlite3"
test -f "$today/legacy.md"

sqlite3 "$source" "CREATE TABLE example (value TEXT); INSERT INTO example VALUES ('invented');"
sh "$script" backup
test -f "$today/legacy.md"
test "$(stat -c %a "$today/auth.sqlite3")" = 600
restored=$HOME/restored.sqlite3
install -m 600 "$today/auth.sqlite3" "$restored"
test "$(sqlite3 "$restored" 'PRAGMA integrity_check; SELECT value FROM example;')" = "$(printf 'ok\ninvented')"

# A clean daily run contains both data and auth, and a rerun keeps that snapshot.
rm -r "$today"
printf '%s\n' invented > "$project/var/state/exmanager/data/example.md"
sh "$script" backup
sqlite3 "$source" "UPDATE example SET value = 'changed';"
sh "$script" backup
test -f "$today/example.md"
test "$(sqlite3 -readonly "$today/auth.sqlite3" 'SELECT value FROM example;')" = invented
