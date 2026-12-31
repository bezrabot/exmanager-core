# Shared stateless UserIO MCP reader. No redirects or response logging.

import json
import urllib.error
import urllib.request
from pathlib import Path


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None  # Never forward the bearer token to another origin.


def fetch(request, timeout=30):
    return urllib.request.build_opener(_NoRedirect()).open(request, timeout=timeout)


def _request(config, method, params):
    token = Path(config["token_file"]).read_text().strip()
    if not token:
        raise ValueError("UserIO token file is empty")
    params = {**params, "_meta": {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
    }}
    body = json.dumps({
        "jsonrpc": "2.0", "id": "exmanager-userio",
        "method": method, "params": params,
    }).encode()
    request = urllib.request.Request(
        config["endpoint"].rstrip("/") + "/mcp",
        data=body,
        headers={
            "Authorization": f"Bearer {token}",
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
            "MCP-Protocol-Version": "2026-07-28",
            "Mcp-Method": method,
            "Mcp-Name": params["name"],
        },
        method="POST",
    )
    try:
        with fetch(request) as response:
            raw = response.read()
    except (urllib.error.URLError, TimeoutError) as error:
        raise RuntimeError("UserIO request did not complete") from error
    if raw.lstrip().startswith(b"{"):
        result = json.loads(raw)
    else:
        for line in raw.decode("utf-8").splitlines():
            if line.startswith("data: "):
                result = json.loads(line[6:])
                break
        else:
            raise RuntimeError("UserIO returned no MCP response")
    if "error" in result:
        raise RuntimeError("UserIO MCP request failed")
    return result["result"]


def poll(config, cursor):
    # No fallback to userio.workspace.poll or messenger.events: both return bodies.
    return _request(config, "events/poll", {
        "name": "message.received", "cursor": cursor, "maxEvents": 50,
    })


def call(config, name, arguments):
    tool = _request(config, "tools/call", {"name": name, "arguments": arguments})
    if tool.get("isError"):
        raise RuntimeError("UserIO tool failed")
    structured = tool.get("structuredContent")
    if isinstance(structured, dict):
        return structured
    content = tool.get("content", [])
    if content and isinstance(content[0].get("text"), str):
        return json.loads(content[0]["text"])
    raise RuntimeError("UserIO returned no structured result")


def audio_attachment(message):
    for one in message.get("attachments") or []:
        if isinstance(one, dict) and (one.get("kind") == "voice"
                                      or str(one.get("content_type") or "").startswith("audio/")):
            return one
    return None
