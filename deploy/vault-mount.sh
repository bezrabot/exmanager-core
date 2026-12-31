#!/bin/sh
# Runs as the transient user unit of one person's vault (started by exmanager.sh).
# A crash leaves a dead mount behind: clear it, then keep the vault open in the
# foreground. systemd restarts this unit when gocryptfs dies.
#   vault-mount.sh GOCRYPTFS KEY-FILE CIPHER-DIR MOUNT-POINT
[ $# -eq 4 ] && [ -s "$2" ] || { echo "usage: vault-mount.sh GOCRYPTFS KEY-FILE CIPHER-DIR MOUNT-POINT" >&2; exit 2; }
fusermount3 -uz "$4" 2> /dev/null || true
exec "$1" -fg -q -passfile "$2" "$3" "$4"
