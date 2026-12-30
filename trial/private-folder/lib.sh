# Shared helpers for the private folder trial. Sourced by run.sh.
# Needs: MODE (on|off), W (work dir), OUT (results dir).

GOCRYPTFS_URL=https://github.com/rfjakob/gocryptfs/releases/download/v2.7.0/gocryptfs_v2.7.0_linux-static_amd64.tar.gz
GOCRYPTFS_SHA=3e2e2a5270921e01bfbb46ebc39b614d0146d6961a28de4ba9cc5d43534b8dcf
GREPMESH_URL_TGZ=https://github.com/megamen32/grepmesh/releases/download/v0.2.35/grepmesh-linux-x86_64.tar.gz
GREPMESH_SHA=ef0514219a6793e17f859f2eb1a649713127f471fc94494cdc9fac532cf49537
TOOLS=/opt/pft

FAILS=0

# record NAME STATUS FIGURE: STATUS is pass, fail or info.
record() {
  printf '%s\t%s\t%s\n' "$1" "$2" "$3" >>"$OUT/results.tsv"
  printf '[%s] %-28s %s\n' "$2" "$1" "$3"
  if [ "$2" = fail ]; then FAILS=$((FAILS + 1)); fi
}

# expect NAME CONDITION_EXIT FIGURE: pass when the condition held (exit 0).
expect() {
  if [ "$2" -eq 0 ]; then record "$1" pass "$3"; else record "$1" fail "$3"; fi
}

as() {
  local u=$1
  shift
  sudo -u "$u" -H -- "$@"
}

now() { printf '%s' "$EPOCHREALTIME"; }
since() { awk -v a="$1" -v b="$EPOCHREALTIME" 'BEGIN { printf "%.2f", b - a }'; }

drop_caches() {
  sync
  echo 3 >/proc/sys/vm/drop_caches
}

# The secret words travel on stdin only, never in arguments: sudo writes
# command lines to the system log, which the outside search reads.
secrets() { printf '%s\n' "$@"; }

# hits_as USER PATH...: number of files that contain one of the words given
# on stdin, searched as USER with ripgrep, hidden and binary files included.
hits_as() {
  local u=$1
  shift
  as "$u" rg -uuu -a -l -F -f - "$@" 2>/dev/null | wc -l
}

fetch_tools() {
  install -d "$TOOLS"
  if [ ! -x "$TOOLS/gocryptfs" ]; then
    curl -fsSL "$GOCRYPTFS_URL" -o "$TOOLS/gocryptfs.tgz"
    echo "$GOCRYPTFS_SHA  $TOOLS/gocryptfs.tgz" | sha256sum -c --quiet || return 1
    tar -xzf "$TOOLS/gocryptfs.tgz" -C "$TOOLS" gocryptfs
  fi
  if [ ! -x "$TOOLS/grepmesh/grepmesh-mcp" ]; then
    install -d "$TOOLS/grepmesh"
    curl -fsSL "$GREPMESH_URL_TGZ" -o "$TOOLS/grepmesh.tgz"
    echo "$GREPMESH_SHA  $TOOLS/grepmesh.tgz" | sha256sum -c --quiet || return 1
    tar -xzf "$TOOLS/grepmesh.tgz" -C "$TOOLS/grepmesh"
  fi
  chmod -R a+rX "$TOOLS"
}

ensure_user() {
  id "$1" >/dev/null 2>&1 || useradd -m -s /bin/bash "$1"
}
