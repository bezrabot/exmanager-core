#!/usr/bin/env bash
# Private folder trial with two invented people, alice and bob.
#   sudo run.sh on  OUTDIR   separation on: every check must pass
#   sudo run.sh off OUTDIR   separation switched off: checks must fail
# Exit status: 0 only when every check passed. Results: OUTDIR/results.tsv.
# For a throwaway machine (CI runner): creates users, a loop disk, netns.
set -uo pipefail

MODE=${1:?on or off}
OUT=$(realpath -m "${2:?results dir}")
PERF=${PERF:-1}
HERE=$(cd "$(dirname "$0")" && pwd)
W=/srv/pft-$MODE
DISK=$W/disk
OPEN=/srv/pft-$MODE-open
KEYS=/dev/shm/pft-keys-$MODE

# shellcheck source=lib.sh
. "$HERE/lib.sh"
# shellcheck source=vault.sh
. "$HERE/vault.sh"
# shellcheck source=grepmesh.sh
. "$HERE/grepmesh.sh"
# shellcheck source=perf.sh
. "$HERE/perf.sh"

[ "$(id -u)" -eq 0 ] || { echo "run as root"; exit 2; }
install -d "$OUT"
: >"$OUT/results.tsv"
cd /

# ---------- setup ----------
fetch_tools || { echo "tool download failed"; exit 2; }
install -m 644 "$HERE/notes.py" "$TOOLS/notes.py"
ensure_user alice
ensure_user bob
install -d -m 755 "$W" "$OPEN"
install -d -m 711 "$KEYS"
truncate -s 3G "$W/disk.img"
mkfs.ext4 -q -F "$W/disk.img"
disk_attach

# Random secret words per run: they exist only in this shell, never in a
# file outside the folders, a command line or the log.
WA=otter-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')
NA=name-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')
WB=heron-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')
NB=name-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')

for u in alice bob; do
  vault_create "$u" && vault_open "$u"
  expect "open_${u}" $? "folder of $u opened ($MODE)"
done
secrets "$WA" "$NA" | as alice python3 "$TOOLS/notes.py" notes "$OPEN/alice/notes" 200 1
secrets "$WB" "$NB" | as bob python3 "$TOOLS/notes.py" notes "$OPEN/bob/notes" 200 2
as alice python3 "$TOOLS/notes.py" index "$OPEN/alice"
as bob python3 "$TOOLS/notes.py" index "$OPEN/bob"
record index_files info "$(as alice du -sb "$OPEN/alice/.index" | cut -f1) bytes of words.json, files.json, vectors.f32 inside alice's folder"

# ---------- search as alice finds alice's word ----------
n=$(secrets "$WA" | hits_as alice "$OPEN/alice")
[ "$n" -ge 1 ]
expect alice_rg_finds_own $? "ripgrep as alice: $n file(s)"
found=$(secrets "$WA" | as alice python3 "$TOOLS/notes.py" query "$OPEN/alice")
[[ $found == *"$NA"* ]]
expect alice_index_finds_own $? "word index inside the folder names the note"

MARK=$W/gm-start
touch "$MARK"
sleep 1
if gm_start alice; then
  out=""
  for i in 1 2 3; do
    out=$(secrets "$WA" | gm_search_out alice)
    [[ $out == *"$NA"* ]] && break
    sleep 10
  done
  [[ $out == *"$NA"* ]]
  expect alice_grepmesh_finds_own $? "GrepMesh as alice (try $i)"
  shown=${out//$WA/<word>}
  if [[ $out != *"$NA"* ]]; then
    echo "GrepMesh answer (word hidden): ${shown//$NA/<name>}" | head -c 3000
    logt=$(as alice tail -n 30 "$(gm_home alice)/log")
    logt=${logt//$WA/<word>}
    echo "GrepMesh log tail: ${logt//$NA/<name>}"
  fi
  out=$(secrets "$WA" | gm_search_out bob direct)
  [[ $out != *"$NA"* ]]
  expect bob_grepmesh_blind $? "bob asks 127.0.0.1:9419: ${out:0:80}"
  # Every place alice may write to besides her folder.
  stray=$(find /tmp /var/tmp /dev/shm /run/lock /run/user /var/crash /home/alice "$DISK" /srv \
    -user alice -newer "$MARK" -not -path "$(cipher_dir alice)" \
    -not -path "$(cipher_dir alice)/*" -not -path "$OPEN/alice" -print 2>/dev/null | head -n 5)
  [ -z "$stray" ]
  expect grepmesh_writes_only_inside $? "files alice's GrepMesh wrote outside the folder: ${stray:-none}"
  gm_size=$(as alice du -sb "$(gm_home alice)" | cut -f1)
  record grepmesh_state_bytes info "$gm_size bytes of GrepMesh index and state inside the folder"
else
  record alice_grepmesh_finds_own fail "GrepMesh did not start"
fi
gm_stop alice

# ---------- nobody else finds alice's word ----------
n=$(secrets "$WA" "$NA" | hits_as bob "$OPEN/alice" "$DISK/vault/alice")
expect bob_rg_blind $(( n == 0 ? 0 : 1 )) "ripgrep as bob over alice's open and closed folder: $n file(s)"
n=$(secrets "$WA" "$NA" | hits_as bob "$OPEN/bob")
expect bob_own_search_clean $(( n == 0 ? 0 : 1 )) "ripgrep as bob in his own folder: $n file(s)"
n=$(secrets "$WB" | hits_as bob "$OPEN/bob")
expect bob_finds_own $(( n >= 1 ? 0 : 1 )) "ripgrep as bob finds his own word: $n file(s)"
root_ls=$(ls "$OPEN/alice" 2>&1 >/dev/null | head -n 1)
record root_lists_open_folder info "${root_ls:-root can list the open folder of alice}"
n=$(secrets "$WA" "$NA" | rg -uuu -a -l -F -f - -g '!*.img' -g '!*.tar' \
  "$DISK" "$OPEN" /home /root /tmp /var/tmp /var/log /dev/shm /srv 2>/dev/null | wc -l)
expect outside_search_blind $(( n == 0 ? 0 : 1 )) "root ripgrep over the disk, /home, /tmp, /var/log, /dev/shm, /srv: $n file(s)"

# ---------- a copy of the disk and a backup ----------
drop_caches
cp --sparse=always "$W/disk.img" "$W/disk-copy.img"
n=$(secrets "$WA" "$NA" | LC_ALL=C grep -a -c -F -f - "$W/disk-copy.img")
expect disk_copy_blind $(( n == 0 ? 0 : 1 )) "raw copy of the disk while folders are open: $n matching line(s)"
tar -C "$DISK" -cf "$W/backup.tar" vault
n=$(secrets "$WA" "$NA" | LC_ALL=C grep -a -c -F -f - "$W/backup.tar")
expect backup_blind $(( n == 0 ? 0 : 1 )) "tar backup of the vault folders ($(du -k "$W/backup.tar" | cut -f1) KiB): $n matching line(s)"
rm -f "$W/disk-copy.img" "$W/backup.tar"
for s in $(swapon --show=NAME --noheadings 2>/dev/null); do
  n=$(secrets "$WA" "$NA" | LC_ALL=C grep -a -c -F -f - "$s")
  record swap_hits info "$s: $n matching line(s) (not a check: swap holds memory of open folders)"
done

# ---------- crash: kill the folder process while writing ----------
as alice mkdir -p "$OPEN/alice/crash"
as alice python3 "$TOOLS/notes.py" bulk "$OPEN/alice/crash" 1000 3 crash
as alice sync
as alice bash -c 'cd "$0" && find . -type f -print0 | sort -z | xargs -0 sha256sum' "$OPEN/alice/crash" >"$W/manifest"
record crash_files_before info "$(wc -l <"$W/manifest") files synced and hashed"
as alice timeout 20 bash -c 'mkdir -p "$0/inflight"; i=0
  while [ $i -lt 1000000 ]; do head -c 3000 /dev/urandom >"$0/inflight/f$i" 2>/dev/null || exit 0; i=$((i+1)); done' \
  "$OPEN/alice" &
writer=$!
sleep 2
pkill -KILL -u alice -x gocryptfs
wait "$writer" 2>/dev/null
err=$(as alice ls "$OPEN/alice" 2>&1 >/dev/null | head -n 1)
! vault_readable alice
expect crash_folder_closed $? "after kill -9 of the folder process alice reads: ${err:-everything}"
vault_close alice
vault_fsck alice
expect crash_fsck_clean $? "gocryptfs -fsck after the crash ($MODE)"
vault_open alice
as alice bash -c 'cd "$0/crash" && sha256sum -c --quiet' "$OPEN/alice" <"$W/manifest"
expect crash_data_whole $? "all synced files match their hashes after reopening"
record crash_inflight_files info "$(as alice find "$OPEN/alice/inflight" -type f | wc -l) files of the interrupted writer present"

# ---------- restart: everything down, disk reattached ----------
vault_close alice
vault_close bob
disk_detach
disk_attach
vault_mounted alice
expect restart_folder_closed $(( $? == 0 ? 1 : 0 )) "after restart alice's folder stays closed until her key is given"
n=$(secrets "$WA" "$NA" | rg -uuu -a -l -F -f - "$DISK" "$OPEN" 2>/dev/null | wc -l)
expect restart_disk_blind $(( n == 0 ? 0 : 1 )) "root ripgrep over the disk after restart: $n file(s)"
vault_open alice && as alice bash -c 'cd "$0/crash" && sha256sum -c --quiet' "$OPEN/alice" <"$W/manifest"
expect restart_data_whole $? "data whole after restart and reopening"

# ---------- size and speed ----------
if [ "$PERF" = 1 ] && [ "$MODE" = on ]; then
  perf_run
  container_trial
fi

vault_close alice
vault_close bob
disk_detach

{
  echo "| check | status | figure |"
  echo "|---|---|---|"
  awk -F'\t' '{ printf "| %s | %s | %s |\n", $1, $2, $3 }' "$OUT/results.tsv"
} >"$OUT/results.md"
[ -n "${GITHUB_STEP_SUMMARY:-}" ] && { echo "### Private folder trial, separation $MODE"; cat "$OUT/results.md"; } >>"$GITHUB_STEP_SUMMARY"
echo "failed checks: $FAILS"
[ "$FAILS" -eq 0 ]
