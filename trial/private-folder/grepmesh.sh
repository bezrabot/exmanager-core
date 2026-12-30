# The public GrepMesh as the search inside a person's open folder.
# Sourced by run.sh. Needs: MODE, OPEN, TOOLS, OUT.
# GrepMesh listens on 127.0.0.1:9419 over TCP; loopback is shared by every
# user of a machine. With MODE=on each person's GrepMesh runs in a network
# namespace of its own (what a pod per person gives in K3s), so the port is
# not reachable for anybody else.

gm_ns() { printf 'pft-%s-%s' "$MODE" "$1"; }
gm_home() { printf '%s/%s/.gm' "$OPEN" "$1"; }

# gm_exec USER CMD...: run as USER where that person's GrepMesh is reachable.
gm_exec() {
  local u=$1
  shift
  if [ "$MODE" = on ]; then
    ip netns exec "$(gm_ns "$u")" sudo -u "$u" -H -- "$@"
  else
    as "$u" "$@"
  fi
}

gm_config() {
  local u=$1 root=$2
  python3 - "$TOOLS/grepmesh/config.example.json" "$u" "$root" <<'PY'
import json, sys
cfg = json.load(open(sys.argv[1]))
cfg.update(host_id=sys.argv[2], bind="127.0.0.1:9419", root=sys.argv[3],
           roots={"private": [sys.argv[3]]}, peers=[])
cfg["ocr"]["enabled"] = False
print(json.dumps(cfg, indent=1))
PY
}

gm_start() {
  local u=$1 h
  h=$(gm_home "$u")
  as "$u" mkdir -p "$h/config" "$h/data" "$h/cache" "$h/state" "$h/tmp"
  gm_config "$u" "$OPEN/$u" | as "$u" tee "$h/config.json" >/dev/null
  if [ "$MODE" = on ]; then
    ip netns add "$(gm_ns "$u")" 2>/dev/null || true
    ip netns exec "$(gm_ns "$u")" ip link set lo up
  fi
  # Every place GrepMesh may write (home, XDG dirs, temp) lies in the folder.
  gm_exec "$u" env HOME="$h" XDG_CONFIG_HOME="$h/config" XDG_DATA_HOME="$h/data" \
    XDG_CACHE_HOME="$h/cache" XDG_STATE_HOME="$h/state" TMPDIR="$h/tmp" \
    bash -c 'setsid "$0" --config "$1/config.json" >"$1/log" 2>&1 </dev/null &' \
    "$TOOLS/grepmesh/grepmesh-mcp" "$h"
  local i code
  for i in $(seq 1 90); do
    code=$(gm_exec "$u" curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:9419/ui/ || true)
    if [ "$code" != 000 ]; then
      echo "grepmesh for $u answers after ${i}s (HTTP $code)"
      return 0
    fi
    sleep 1
  done
  echo "grepmesh for $u did not answer; log tail:"
  as "$u" tail -n 20 "$h/log"
  return 1
}

# gm_search_out USER [direct]: GrepMesh answer for the word on stdin.
# "direct" searches from the machine's shared network, as an outsider would.
gm_search_out() {
  local u=$1 how=${2:-own}
  # The MCP search call over HTTP, as an agent makes it; then the CLI.
  local script='q=$(head -n1)
    body=$(printf "%s" "$q" | python3 -c "import json,sys; print(json.dumps({\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"search\",\"arguments\":{\"query\":sys.stdin.read(),\"hosts\":\"local\",\"wait_ms\":30000}}}))")
    printf "%s" "$body" | curl -sS -m 90 -H "Content-Type: application/json" \
      -H "Accept: application/json, text/event-stream" --data-binary @- http://127.0.0.1:9419/mcp 2>&1
    echo; echo "--- cli:"
    GREPMESH_URL=http://127.0.0.1:9419/mcp timeout 90 "$0" "$q" 2>&1'
  if [ "$how" = direct ]; then
    as "$u" bash -c "$script" "$TOOLS/grepmesh/grepmesh"
  else
    gm_exec "$u" bash -c "$script" "$TOOLS/grepmesh/grepmesh"
  fi
}

gm_stop() {
  local u=$1
  pkill -u "$u" -f grepmesh-mcp 2>/dev/null || true
  sleep 1
  pkill -KILL -u "$u" -f grepmesh-mcp 2>/dev/null || true
  if [ "$MODE" = on ]; then ip netns delete "$(gm_ns "$u")" 2>/dev/null || true; fi
}
