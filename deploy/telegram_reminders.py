"""Mirror opted-in private reminders to the UserIO account's Saved Messages."""

import asyncio
import hashlib
import json
from pathlib import Path
import re
import subprocess

from morning_delivery import _write_entry


BUTTONS = [{"id": "done", "text": "Готово"}, {"id": "later", "text": "Не сейчас"}]


def settings(config):
    if (not isinstance(config, dict)
            or any(not isinstance(config.get(key), str) or not config[key].strip()
                   for key in ("person", "account_ref", "conversation_id", "bot_ref", "proof_request_id"))
            or not re.fullmatch(r"telegram:[1-9][0-9]*", config["account_ref"])
            or not re.fullmatch(r"[1-9][0-9]*", config["bot_ref"])
            or not config["conversation_id"].startswith("conv_")
            or type(config.get("start_at_ms")) is not int or config["start_at_ms"] < 0):
        raise ValueError("Invalid Telegram reminder binding")
    command = config.get("facade_command")
    if (not isinstance(command, list) or not command
            or any(not isinstance(arg, str) or not arg or "\0" in arg for arg in command)
            or not Path(command[0]).is_absolute()):
        raise ValueError("Configure the authorized UserIO facade command")
    return config


def facade(config, args):
    # The stdio facade routes to the existing connector. It owns no Telegram
    # session. Never log child output: it can include private material.
    def message(id, method, params):
        return {"jsonrpc": "2.0", "id": id, "method": method, "params": params}

    initialized = message(1, "initialize", {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": {"name": "exmanager-reminders", "version": "1"},
    })
    notification = {"jsonrpc": "2.0", "method": "notifications/initialized"}
    call = message(2, "tools/call", {"name": "message_buttons", "arguments": args})
    answer = subprocess.run(
        config["facade_command"], timeout=75, check=True, text=True,
        encoding="utf-8", input="".join(json.dumps(msg) + "\n" for msg in (initialized, notification, call)),
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    )
    for line in answer.stdout.splitlines():
        response = json.loads(line)
        if response.get("id") != 2:
            continue
        envelope = response.get("result") or {}
        body = envelope.get("structuredContent") or {}
        if (not envelope.get("isError") and body.get("ok") is True
                and body.get("operation") == "message.buttons"
                and body.get("account_ref") == config["account_ref"]
                and isinstance(body.get("result"), dict)):
            return body["result"]
    raise RuntimeError("UserIO did not confirm the requested operation")


def reference(items):
    return hashlib.sha256(json.dumps(items, ensure_ascii=False).encode("utf-8")).hexdigest()


def message_ref(receipt, config, request):
    if (receipt.get("status") != "sent" or receipt.get("request_id") != request
            or receipt.get("chat_id") != config["conversation_id"]
            or receipt.get("peer_ref") != config["account_ref"].split(":")[1]
            or receipt.get("via_bot_ref") != config["bot_ref"]
            or not isinstance(receipt.get("message_ref"), str) or not receipt["message_ref"]):
        raise RuntimeError("UserIO receipt does not match the Saved Messages binding")
    return receipt["message_ref"]


def tap_action(event, note, actor):
    if (not note or note.get("disposition") or not note.get("message")
            or event.get("actor_ref") != actor or event.get("message_ref") != note["message"]
            or not isinstance(event.get("event_id"), str) or not event["event_id"]):
        return None
    action = event.get("button_id")
    return action if action in ("done", "later") else None


def eligible(matter, person):
    return (matter.get("watcher") == person and matter.get("state") == "open"
            and bool(matter.get("revision")) and not matter.get("open_sub_matters"))


async def deliver(mcp, userio, config, request, note, known_matter=None):
    status = await userio("status", request_id=request)
    if status.get("status") == "not_sent":
        if status.get("chat_id") != config["conversation_id"] or status.get("request_id") != request:
            raise RuntimeError("Wrong UserIO status response")
        matter = known_matter or await mcp("read_matter", {"id": note["id"]})
        if not eligible(matter, config["person"]) or matter["revision"] != note["revision"]:
            return {"disposition": "stale"}
        title = " ".join(matter["title"].split())
        label = "Срок прошёл" if note["reason"].startswith("overdue:") else "Срок сегодня"
        status = await userio("send", request_id=request, buttons=BUTTONS,
                              text=f"{label}: «{title[:240]}».")
    return {"message": message_ref(status, config, request)}


async def pass_reminders(mcp, home, connector=facade):
    """Run under the loop's per-home lock, with the person's own MCP identity."""
    try:
        config = settings(json.loads((home / "telegram-reminders.json").read_text()))
    except FileNotFoundError:
        return None

    person, chat, account = (config[key] for key in ("person", "conversation_id", "account_ref"))
    if (await mcp("list_matters", {})).get("person") != person:
        raise ValueError("The signed-in person does not match the Telegram reminder binding")

    async def userio(mode, **args):
        return await asyncio.to_thread(connector, config, {
            "account_ref": account, "chat_id": chat, "mode": mode, **args,
        })

    # A prior, read-only smoke receipt proves the exact self-peer and helper
    # before any title can leave ExManager. Another chat cannot reuse that proof.
    proof = config["proof_request_id"]
    message_ref(await userio("status", request_id=proof), config, proof)

    path = home / "telegram-reminder-state.json"
    binding = [person, account, chat, config["bot_ref"]]
    try:
        state = json.loads(path.read_text())
    except FileNotFoundError:
        state = {"binding": binding, "cursor": 0, "sent": {}}
    if state["binding"] != binding:
        raise ValueError("Use a separate private home for another Telegram binding")
    sent = state["sent"]
    delivered = applied = 0

    # Reconcile a send before advancing the cursor, even when its reply was lost.
    for request, note in sent.items():
        if not note.get("message") and not note.get("disposition"):
            note.update(await deliver(mcp, userio, config, request, note))
            _write_entry(path, state)
            delivered += bool(note.get("message"))

    batch = await userio("poll", cursor=state["cursor"])
    events, cursor = batch.get("events"), batch.get("next_cursor")
    if (batch.get("chat_id") != chat or not isinstance(events, list)
            or type(cursor) is not int
            or (events and cursor <= state["cursor"])
            or (not events and cursor != state["cursor"])):
        raise RuntimeError("Invalid UserIO tap stream")
    for event in events:
        request = event.get("request_id")
        note = sent.get(request)
        action = tap_action(event, note, account.split(":")[1])
        if not action:
            continue
        if action == "done":
            outcome = await mcp("change_matter", {
                "id": note["id"], "if_revision": note["revision"], "state": "done",
                "reminder_tap": reference([binding, request]),
            })
            applied += len(outcome["changed"])
        note["disposition"] = action
        _write_entry(path, state)
    if events:
        state["cursor"] = cursor
        _write_entry(path, state)

    for row in (await mcp("reminder_inbox", {}))["reminders"]:
        if row.get("to") != person or (row.get("at") or 0) < config["start_at_ms"]:
            continue
        request = "exm-reminder-" + reference([binding, row["id"], row["reason"]])
        if request in sent:
            continue
        matter = await mcp("read_matter", {"id": row["id"]})
        if not eligible(matter, person):
            continue
        note = {"id": matter["id"], "revision": matter["revision"], "reason": row["reason"]}
        sent[request] = note
        _write_entry(path, state)
        note.update(await deliver(mcp, userio, config, request, note, matter))
        _write_entry(path, state)
        delivered += bool(note.get("message"))
    return delivered, applied
