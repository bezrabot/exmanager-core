"""Review overdue counterparty letters at the watcher's private terminal."""

import argparse
import asyncio
import hashlib
import json
import re
import sys
from functools import partial
from pathlib import Path
from urllib.parse import urlsplit

from morning_delivery import _matching_draft
from secretary import mcp_session
from userio_reader import call

AGENT = "counterparty-reminders"


def validate_config(config):
    fields = ("person", "endpoint", "token_file", "account_ref")
    if not isinstance(config, dict) or any(
        not isinstance(config.get(field), str) or not config[field].strip() for field in fields
    ):
        raise ValueError("Missing reminder settings")
    origin = urlsplit(config["endpoint"])
    if (origin.scheme != "https" or not origin.hostname or origin.username is not None
            or origin.path not in ("", "/") or origin.query or origin.fragment):
        raise ValueError("UserIO endpoint must be an HTTPS origin")
    if not re.fullmatch(r"telegram:[1-9][0-9]*", config["account_ref"]):
        raise ValueError("A Telegram account is required")
    chats = config.get("chats")
    if not isinstance(chats, dict) or any(
        not person.strip() or person == config["person"]
        or not isinstance(chat, str) or not re.fullmatch(r"conv_[A-Za-z0-9_-]+", chat)
        for person, chat in chats.items()
    ):
        raise ValueError("Map counterparty IDs to existing direct UserIO chats")


def request_id(person, draft):
    # Stable across restarts, chat changes and title edits. An old UserIO
    # draft with a different snapshot is a conflict, not a second send.
    key = json.dumps([person, draft["id"], draft["reason"]], separators=(",", ":"))
    return "exm-reminder-" + hashlib.sha256(key.encode()).hexdigest()


async def _drafts(mcp, person):
    result = await mcp("what_to_say_now", {"agent": AGENT, "counterparty_drafts": True})
    if result["person"] != person:
        raise ValueError("The signed-in person does not match the watcher")
    return [draft for draft in result["drafts"] if draft["confirm_by"] == person]


async def _call(userio, tool, args):
    return await asyncio.to_thread(userio, tool, args)


async def _status(userio, selector, text):
    result = await _call(userio, "userio.draft.status", selector)
    if result.get("ok") and result.get("draft") == {"state": "absent"}:
        return None
    draft = _matching_draft(result, selector["conversation_id"], text)
    if draft.get("attachment_upload_ids") != []:
        raise RuntimeError("The exact empty attachment list was not confirmed")
    return draft


async def _deliver(mcp, userio, config, draft, chat):
    text = draft["text"]
    selector = {"conversation_id": chat, "request_id": request_id(config["person"], draft)}
    stored = await _status(userio, selector, text)
    if stored is None:
        try:
            await _call(userio, "userio.messages.prepare", {
                **selector, "text": text, "account_ref": config["account_ref"],
            })
        except RuntimeError:
            pass  # The response may be lost after the durable write.
        stored = await _status(userio, selector, text)
        if stored is None:
            raise RuntimeError("The original UserIO draft was not saved")

    exact = {"draft_id": stored["id"], "confirm": True, "expected_text": text,
             "expected_chat_id": chat, "expected_attachments": []}
    if stored["status"] == "proposed":
        if draft not in await _drafts(mcp, config["person"]):
            return False
        try:
            await _call(userio, "userio.messages.send", exact)
        except RuntimeError:
            pass  # Check the durable outcome even if the HTTP response was lost.
        stored = await _status(userio, selector, text)
    if stored and stored["status"] == "sending":
        await _call(userio, "userio.draft.reconcile_delivery", exact)
        stored = await _status(userio, selector, text)
    receipt = stored.get("receipt") if stored and stored["status"] == "approved" else None
    if not isinstance(receipt, str) or not receipt or receipt.startswith("scheduled:"):
        raise RuntimeError("Use the original UserIO draft status; delivery has no receipt")
    return True


async def review(config, mcp, userio, confirm):
    person = config["person"]
    recorded = 0
    for draft in await _drafts(mcp, person):
        chat = config["chats"].get(draft["to"])
        if chat is None:
            continue
        if confirm(draft, chat) is not True:
            continue
        if draft not in await _drafts(mcp, person):
            continue  # Closed, edited, no longer due, or already handled while on screen.
        target = await _call(userio, "userio.channels.read", {
            "channel": "telegram", "chat_id": chat, "history_limit": 1, "include_images": False,
        })
        peer = target.get("chat") or {}
        if (not target.get("ok") or peer.get("id") != chat or peer.get("source") != "telegram"
                or peer.get("account_ref") != config["account_ref"]
                or peer.get("conversation_kind") != "direct"):
            raise RuntimeError("The configured recipient is not a direct chat on this Telegram account")
        occasion = {key: draft[key] for key in ("id", "reason")}
        claim = await mcp("occasion", {**occasion, "action": "claim", "agent": AGENT})
        if not claim["speak"] and claim.get("standing", {}).get("Claimed", {}).get("by") != AGENT:
            continue
        if not await _deliver(mcp, userio, config, draft, chat):
            continue
        result = await mcp("occasion", {
            **occasion, "action": "said", "agent": AGENT,
            "to": draft["to"], "text": draft["text"],
        })
        if result.get("recorded") is not True:
            raise RuntimeError("The receipt is safe in UserIO, but ExManager did not record the send")
        recorded += 1
    return recorded


def terminal_confirm(draft, chat):
    # repr keeps embedded terminal control characters out of the approval UI.
    print(f"Получатель: {draft['to']!r}. Чат: {chat!r}.")
    print(f"Черновик: {draft['text']!r}")
    return input("Отправить именно этот текст? Введите «да», чтобы отправить: ").strip().lower() == "да"


async def run(home):
    config = json.loads((home / "counterparty-reminders.json").read_text())
    validate_config(config)
    async with mcp_session(home) as mcp:
        recorded = await review(config, mcp, partial(call, config), terminal_confirm)
    print(f"Подтверждена доставка писем: {recorded}.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("home", type=Path, help="private FastAgent home for the watcher")
    args = parser.parse_args()
    if not sys.stdin.isatty() or not sys.stdout.isatty():
        print("Для согласия владельца нужен личный интерактивный терминал.", file=sys.stderr)
        return 2
    try:
        asyncio.run(run(args.home.resolve()))
    except (Exception, KeyboardInterrupt):
        print("Проверка остановлена. Перед повтором сохраните исходный чат и черновик UserIO.",
              file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
