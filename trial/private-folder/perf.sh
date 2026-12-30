# Size and speed of 10,000 small files, and FUSE inside a container.
# Sourced by run.sh. Needs: OPEN, DISK, W, TOOLS, OUT.

PERF_FILES=10000
PERF_NEEDLE=perf-needle-4242

# perf_target LABEL USER DIR: copy the files in, search, read, as USER.
perf_target() {
  local label=$1 u=$2 dir=$3 t
  drop_caches
  t=$(now)
  as "$u" cp -r "$W/src" "$dir/perf"
  as "$u" sync
  record "perf_${label}_write_s" info "$(since "$t")"
  drop_caches
  t=$(now)
  local n
  n=$(as "$u" rg -l -F "$PERF_NEEDLE" "$dir/perf" | wc -l)
  record "perf_${label}_search_cold_s" info "$(since "$t") (files found: $n)"
  t=$(now)
  as "$u" rg -l -F "$PERF_NEEDLE" "$dir/perf" >/dev/null
  record "perf_${label}_search_warm_s" info "$(since "$t")"
  drop_caches
  t=$(now)
  as "$u" find "$dir/perf" -type f -exec cat {} + >/dev/null
  record "perf_${label}_read_all_cold_s" info "$(since "$t")"
}

kib_used() { du -sk "$1" | cut -f1; }
bytes_apparent() { du -sb --apparent-size "$1" | cut -f1; }

perf_run() {
  python3 "$TOOLS/notes.py" bulk "$W/src" "$PERF_FILES" 7 "$PERF_NEEDLE"
  chmod -R a+rX "$W/src"
  record perf_source_bytes info "$(bytes_apparent "$W/src") bytes in $PERF_FILES files"

  install -d -o alice -g alice -m 700 "$DISK/plain-alice"
  perf_target plain alice "$DISK/plain-alice"
  record perf_plain_size info "$(kib_used "$DISK/plain-alice/perf") KiB used, $(bytes_apparent "$DISK/plain-alice/perf") bytes apparent"

  local c before_k before_b
  c=$(cipher_dir alice)
  before_k=$(kib_used "$c")
  before_b=$(bytes_apparent "$c")
  perf_target vault alice "$OPEN/alice"
  record perf_vault_size info "$(($(kib_used "$c") - before_k)) KiB used, $(($(bytes_apparent "$c") - before_b)) bytes apparent (ciphertext on disk)"
}

# FUSE in a container: which rights a gocryptfs mount needs. Docker stands
# in for a K3s pod: the same seccomp, AppArmor and capability defaults.
container_trial() {
  if ! command -v docker >/dev/null; then
    record container_fuse info "not tried: no docker"
    return
  fi
  docker pull -q ubuntu:24.04 >/dev/null
  local inner='set -e; mkdir -p /c /p; head -c 32 /dev/urandom | base64 -w0 >/k
gocryptfs -q -init -passfile /k /c >/dev/null 2>&1
gocryptfs -q -passfile /k /c /p
echo ok >/p/x; cat /p/x'
  local name flags out
  while IFS='|' read -r name flags; do
    # shellcheck disable=SC2086
    out=$(timeout 120 docker run --rm $flags \
      -v "$TOOLS/gocryptfs:/usr/local/bin/gocryptfs:ro" \
      -v /usr/bin/fusermount3:/usr/bin/fusermount3:ro \
      ubuntu:24.04 bash -c "$inner" 2>&1 | tail -n 1)
    if [ "$out" = ok ]; then
      record "container_$name" info "mounts (flags: ${flags:-none})"
    else
      record "container_$name" info "fails (flags: ${flags:-none}): ${out:0:120}"
    fi
  done <<'EOF'
default|
device|--device /dev/fuse
device_cap|--device /dev/fuse --cap-add SYS_ADMIN
device_cap_noapparmor|--device /dev/fuse --cap-add SYS_ADMIN --security-opt apparmor=unconfined
privileged|--privileged
EOF
}
