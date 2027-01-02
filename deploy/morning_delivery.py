# Send an exact, opted-in Telegram morning message through UserIO.
import asyncio
import json
import os
import re
import urllib.error
import urllib.request
from datetime import date
from pathlib import Path
from tempfile import NamedTemporaryFile
from urllib.parse import urlsplit
from zoneinfo import ZoneInfo


REST_FILE = "morning-rest.json"


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None  # Never forward the bearer token to another origin.


def morning_window(policy, now):
    local = now.astimezone(ZoneInfo(policy["timezone"]))
    return local if 6 <= local.hour < 10 else None


def morning_paused(home, person, now):
    try:
        rest = json.loads((home / REST_FILE).read_text())
    except FileNotFoundError:
        return False
    if rest["person"] != person or rest["until"] is None:
        return False
    local = now.astimezone(ZoneInfo(rest["timezone"]))
    return local.date() < date.fromisoformat(rest["until"])


def _delivery_config(home):
    try:
        config = json.loads((home / "morning-delivery.json").read_text())
    except FileNotFoundError:
        return None
    required = ("person", "timezone", "endpoint", "token_file", "account_ref", "conversation_id")
    if not isinstance(config, dict) or any(not isinstance(config.get(key), str) or not config[key].strip() for key in required):
        raise ValueError("morning-delivery.json has missing or empty fields")
    origin = urlsplit(config["endpoint"])
    if (origin.scheme != "https" or not origin.hostname or origin.username is not None
            or origin.path not in ("", "/") or origin.query or origin.fragment):
        raise ValueError("UserIO endpoint must use HTTPS")
    if not re.fullmatch(r"telegram:[1-9][0-9]*", config["account_ref"]):
        raise ValueError("morning delivery requires a Telegram account")
    if not config["conversation_id"].startswith("conv_"):
        raise ValueError("morning delivery requires a stored conversation")
    return config


def _sse_json(raw):
    if raw.lstrip().startswith(b"{"):
        return json.loads(raw)
    for line in raw.decode("utf-8").splitlines():
        if line.startswith("data: "):
            return json.loads(line[6:])
    raise RuntimeError("UserIO returned no MCP response")


def _userio_call(config, name, arguments):
    token = Path(config["token_file"]).read_text().strip()
    if not token:
        raise ValueError("UserIO token file is empty")
    body = json.dumps({
        "jsonrpc": "2.0", "id": "exmanager-morning",
        "method": "tools/call",
        "params": {
            "name": name, "arguments": arguments,
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
            },
        },
    }).encode()
    request = urllib.request.Request(
        config["endpoint"].rstrip("/") + "/mcp",
        data=body,
        headers={
            "Authorization": f"Bearer {token}",
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
            "MCP-Protocol-Version": "2026-07-28",
            "Mcp-Method": "tools/call",
            "Mcp-Name": name,
        },
        method="POST",
    )
    try:
        with urllib.request.build_opener(NoRedirect()).open(request, timeout=30) as response:
            result = _sse_json(response.read())
    except (urllib.error.URLError, TimeoutError) as error:
        raise RuntimeError("UserIO request did not complete") from error
    if "error" in result:
        raise RuntimeError("UserIO MCP request failed")
    tool = result.get("result", {})
    if tool.get("isError"):
        raise RuntimeError("UserIO tool failed")
    structured = tool.get("structuredContent")
    if isinstance(structured, dict):
        return structured
    content = tool.get("content", [])
    if content and isinstance(content[0].get("text"), str):
        return json.loads(content[0]["text"])
    raise RuntimeError("UserIO returned no structured result")


def _matching_draft(result, chat, text):
    # messages.prepare answers flat; send and draft.status answer with "draft".
    draft = result.get("draft") or ({
        "id": result["draft_id"], "conversation_id": result.get("conversation_id"),
        "body": result.get("body"), "attachment_upload_ids": result.get("expected_attachments"),
    } if result.get("draft_id") else {})
    if (not result.get("ok") or not draft.get("id")
            or draft.get("conversation_id") != chat or draft.get("body") != text
            or draft.get("attachment_upload_ids")):
        raise RuntimeError("UserIO did not confirm the exact text-only draft")
    return draft


def _write_entry(entry, note, *, claim=False):
    with NamedTemporaryFile(mode="w", encoding="utf-8", dir=entry.parent, delete=False) as saved:
        try:
            json.dump(note, saved, ensure_ascii=False)
            saved.write("\n")
            saved.flush()
            os.fsync(saved.fileno())
            if claim:
                try:
                    os.link(saved.name, entry)
                except FileExistsError:
                    return False
            else:
                os.replace(saved.name, entry)
        finally:
            Path(saved.name).unlink(missing_ok=True)
    fd = os.open(entry.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)
    return True


async def post_morning(mcp, home, now, compose, connector=_userio_call):
    config = _delivery_config(home)
    if config is None:
        return False

    async def userio(tool, args):
        return await asyncio.to_thread(connector, config, tool, args)

    person, chat = config["person"], config["conversation_id"]
    if morning_paused(home, person, now):
        return False
    local = now.astimezone(ZoneInfo(config["timezone"]))
    inbox = home / "morning-inbox"
    entry = inbox / f"{local.date()}.json"

    # A claim is written before the only send. After interruption only read
    # the exact original draft; an unknown outcome is never another send.
    previous = None
    seen = set()
    for path in sorted(inbox.glob("????-??-??.json"), reverse=True):
        note = json.loads(path.read_text())
        if note["person"] != person:
            raise ValueError("use a separate private home for each person")
        if note.get("pending"):
            if note["chat"] != chat:
                raise ValueError("restore the original chat before reconciling delivery")
            draft = _matching_draft(await userio("userio.draft.status", {
                "conversation_id": chat, "draft_id": note["draft_id"],
            }), chat, note["text"])
            if draft["id"] != note["draft_id"] or draft.get("status") != "approved" or not draft.get("receipt"):
                raise RuntimeError("Morning delivery is unconfirmed; reconcile the original draft")
            _write_entry(path, {**note, "pending": False})
            return True
        if path.name < entry.name:
            seen.add(note["text"])
            if previous is None:
                previous = note

    if morning_window(config, now) is None or entry.exists():
        return False
    listed = await mcp("list_matters", {})
    if listed["person"] != person:
        raise ValueError("the signed-in person does not match the morning settings")

    message = compose(listed["matters"], person, local, previous)
    if message is None or message["text"] in seen:
        return False

    target = await userio("userio.channels.read", {
        "chat_id": chat, "history_limit": 1, "include_images": False,
    })
    peer = target.get("chat") or {}
    if (not target.get("ok") or peer.get("id") != chat or peer.get("source") != "telegram"
            or peer.get("account_ref") != config["account_ref"] or peer.get("conversation_kind") != "direct"):
        raise RuntimeError("The configured UserIO target is not a direct chat on the configured Telegram account")

    capabilities = await userio("userio.messenger.capabilities", {"account_ref": config["account_ref"]})
    reply = capabilities.get("operations", {}).get("reply", {})
    if not reply.get("supported") or not reply.get("allowed"):
        raise RuntimeError("UserIO Telegram reply is unavailable")

    text = message["text"]
    draft = _matching_draft(await userio("userio.messages.prepare", {
        "conversation_id": chat, "text": text,
        "request_id": f"exmanager-morning-{local.date().isoformat()}",
    }), chat, text)

    inbox.mkdir(mode=0o700, exist_ok=True)
    note = {"person": person, **message, "chat": chat, "draft_id": draft["id"], "pending": True}
    if not _write_entry(entry, note, claim=True):
        return False

    receipt = _matching_draft(await userio("userio.messages.send", {
        "draft_id": draft["id"], "confirm": True, "expected_text": text,
        "expected_chat_id": chat, "expected_attachments": [],
    }), chat, text)
    if receipt["id"] != draft["id"] or not receipt.get("sent") or not receipt.get("receipt"):
        raise RuntimeError("UserIO has not confirmed morning delivery")
    _write_entry(entry, {**note, "pending": False})
    return True
