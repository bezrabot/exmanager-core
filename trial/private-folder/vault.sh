# One private folder per person. Sourced by run.sh.
# MODE=on: gocryptfs folder on the shared disk, key on a tmpfs readable only
#          by the person, opened by a process of that person (FUSE without
#          allow_other, so only that uid gets in, root included).
# MODE=off: separation switched off: a plain folder anybody can read.
# Needs: MODE, DISK (shared disk mount), OPEN (where folders open), KEYS.

cipher_dir() { printf '%s/vault/%s/cipher' "$DISK" "$1"; }

vault_create() {
  local u=$1 c
  c=$(cipher_dir "$u")
  install -d -o "$u" -g "$u" -m 700 "$DISK/vault/$u" "$c" "$OPEN/$u"
  if [ "$MODE" = off ]; then
    chmod 755 "$DISK/vault/$u" "$c" "$OPEN/$u"
    return 0
  fi
  install -d -o "$u" -g "$u" -m 700 "$KEYS/$u"
  # The key is made and kept on a tmpfs, never printed, never on the disk.
  (umask 077 && head -c 32 /dev/urandom | base64 -w0 >"$KEYS/$u/key")
  chown "$u:$u" "$KEYS/$u/key"
  # Output is dropped: init may show the master key.
  as "$u" "$TOOLS/gocryptfs" -q -init -passfile "$KEYS/$u/key" "$c" >/dev/null 2>&1
}

vault_open() {
  local u=$1 c
  c=$(cipher_dir "$u")
  if [ "$MODE" = off ]; then
    mount --bind "$c" "$OPEN/$u"
    return
  fi
  as "$u" "$TOOLS/gocryptfs" -q -passfile "$KEYS/$u/key" "$c" "$OPEN/$u"
}

# From the mount table: stat-based mountpoint(1) misses a dead FUSE mount.
vault_mounted() { awk -v m="$OPEN/$1" '$2 == m { f = 1 } END { exit !f }' /proc/mounts; }

vault_close() {
  local u=$1
  vault_mounted "$u" || return 0
  if [ "$MODE" = on ]; then
    as "$u" fusermount3 -u "$OPEN/$u" 2>/dev/null || umount -l "$OPEN/$u"
  else
    umount "$OPEN/$u"
  fi
}

vault_fsck() {
  local u=$1
  [ "$MODE" = on ] || return 0
  as "$u" "$TOOLS/gocryptfs" -fsck -q -passfile "$KEYS/$u/key" "$(cipher_dir "$u")" >/dev/null 2>&1
}

# Readable as the person right now?
vault_readable() { as "$1" ls "$OPEN/$1" >/dev/null 2>&1; }

disk_attach() {
  install -d "$DISK"
  mount -o loop "$W/disk.img" "$DISK"
}

disk_detach() {
  umount "$DISK"
}
