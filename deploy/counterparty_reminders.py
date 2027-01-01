"""Review overdue counterparty letters in the watcher's private secretary chat."""

import asyncio
import hashlib
import json
import re

from morning_delivery import _matching_draft

AGENT = "counterparty-reminders"


def validate_config(config, secretary):
    if (not isinstance(config, dict)
            or any(config.get(key) != secretary[key] for key in ("person", "endpoint", "token_file"))):
        raise ValueError("Reminder settings must use the secretary's person and UserIO connection")
    chat = config.get("secretary_chat")
    account = config.get("account_ref")
    if not any(item["conversation_id"] == chat and not item.get("diagnostic")
               and item["account_ref"] == account for item in secretary["chats"]):
        raise ValueError("Choose the watcher's private Telegram secretary chat")
    if not re.fullmatch(r"[1-9][0-9]*", str(config.get("watcher_peer_id", ""))):
        raise ValueError("Pin the watcher's Telegram peer ID")
    private_chats = {item["conversation_id"] for item in secretary["chats"]}
    chats = config.get("chats")
    if not isinstance(chats, dict) or any(
        not person.strip() or person == config["person"]
        or not isinstance(target, str) or not re.fullmatch(r"conv_[A-Za-z0-9_-]+", target)
        or target in private_chats
        for person, target in chats.items()
    ):
        raise ValueError("Map counterparties to existing chats outside the secretary's chats")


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


async def _deliver_exact(userio, account, chat, key, text, *, still_current=None):
    selector = {"conversation_id": chat, "request_id": key}
    stored = await _status(userio, selector, text)
    if stored is None:
        try:
            await _call(userio, "userio.messages.prepare", {
                **selector, "text": text, "account_ref": account,
            })
        except RuntimeError:
            pass  # The response may be lost after the durable write.
        stored = await _status(userio, selector, text)
        if stored is None:
            raise RuntimeError("The original UserIO draft was not saved")

    exact = {"draft_id": stored["id"], "confirm": True, "expected_text": text,
             "expected_chat_id": chat, "expected_attachments": []}
    if stored["status"] == "proposed":
        if still_current is not None and not await still_current():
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



async def deliver_approved(config, mcp, userio, draft, chat):
    """The PR 41 sender: only the previously approved snapshot can be sent."""
    person = config["person"]

    async def still_current():
        return draft in await _drafts(mcp, person)

    if not await still_current():
        return False
    target = await _call(userio, "userio.channels.read", {
        "channel": "telegram", "chat_id": chat, "history_limit": 1, "include_images": False,
    })
    peer = target.get("chat") or {}
    if (not target.get("ok") or peer.get("id") != chat or peer.get("source") != "telegram"
            or peer.get("account_ref") != config["account_ref"]
            or peer.get("conversation_kind") != "direct"
            or not re.fullmatch(r"[1-9][0-9]*", str(peer.get("peer_id")))
            or str(peer.get("peer_id")) == str(config["watcher_peer_id"])):
        raise RuntimeError("The configured recipient is not a counterparty chat on this Telegram account")
    occasion = {key: draft[key] for key in ("id", "reason")}
    claim = await mcp("occasion", {**occasion, "action": "claim", "agent": AGENT})
    if not claim["speak"] and claim.get("standing", {}).get("Claimed", {}).get("by") != AGENT:
        return False
    if not await _deliver_exact(userio, config["account_ref"], chat, request_id(person, draft),
                                draft["text"], still_current=still_current):
        return False
    result = await mcp("occasion", {
        **occasion, "action": "said", "agent": AGENT, "to": draft["to"], "text": draft["text"],
    })
    if result.get("recorded") is not True:
        raise RuntimeError("The receipt is safe in UserIO, but ExManager did not record the send")
    return True


QUESTION_PREFIX = "Отправить письмо контрагенту?"


def question(config, draft, target):
    # The identifier binds the visible question to the entire snapshot and route.
    binding = [config[key] for key in ("person", "endpoint", "account_ref",
                                       "secretary_chat", "watcher_peer_id")]
    snapshot = json.dumps([binding, draft, target], sort_keys=True, ensure_ascii=False)
    key = "exm-reminder-question-" + hashlib.sha256(snapshot.encode()).hexdigest()[:48]
    text = (f"{QUESTION_PREFIX}\n"
            f"Получатель: {draft['to']}. Чат: {target}.\n\n{draft['text']}\n\n"
            "Ответьте именно на это сообщение словом «да», чтобы отправить. "
            f"Другой ответ пропустит письмо.\nНомер черновика: {key[-48:]}.")
    return key, text


def replies_by_question(config, messages):
    """Map exact outgoing question text to its authenticated incoming Telegram replies."""
    peer = str(config["watcher_peer_id"])
    account = config["account_ref"]
    coordinates = {
        "account_ref": account, "conversation_id": config["secretary_chat"], "peer_id": peer,
        "channel": "telegram", "conversation_kind": "direct",
    }
    questions, replies = {}, {}
    for message in messages:
        source = message.get("source") or {}
        native = source.get("provider_message_id")
        if (any(source.get(key) != value for key, value in coordinates.items())
                or not isinstance(native, str) or not re.fullmatch(r"[1-9][0-9]{0,9}", native)):
            continue
        author = message.get("author") or {}
        text = message.get("text")
        if (source.get("direction") == "outgoing" and author.get("id") == account.split(":")[1]
                and isinstance(text, str) and text.startswith(QUESTION_PREFIX)):
            questions.setdefault(text, []).append((native, message))
        parent = source.get("reply_to_provider_message_id")
        if (source.get("direction") == "incoming" and author.get("id") == peer
                and author.get("is_bot") is not True and isinstance(parent, str)
                and re.fullmatch(r"[1-9][0-9]{0,9}", parent) and int(native) > int(parent)):
            replies.setdefault(parent, []).append((int(native), message))
    grouped = {}
    consumed = set()
    for text, anchors in questions.items():
        answers = [answer for native, _ in anchors for answer in replies.get(native, [])]
        consumed.update(answer["source"]["message_id"] for _, answer in answers)
        if len(anchors) == 1 and not anchors[0][1].get("edited_at") and answers:
            grouped[text] = min(answers, key=lambda answer: answer[0])[1]
    return grouped, consumed


def explicit_yes(reply):
    body = reply.get("text")
    return (isinstance(body, str) and body.strip().casefold() == "да"
            and not reply.get("media") and not reply.get("edited_at"))


async def review_chat(config, mcp, userio, batch, decisions, save):
    """Show each snapshot once; persist yes/no before touching a counterparty."""
    chat = config["secretary_chat"]
    if str(batch["chat"].get("peer_id")) != str(config["watcher_peer_id"]):
        raise ValueError("The secretary chat is not the watcher's pinned Telegram peer")
    if not batch["history_scoped"]:
        raise ValueError("The history does not belong to the watcher's secretary chat")
    answers, consumed = replies_by_question(config, batch["history"])
    for draft in await _drafts(mcp, config["person"]):
        target = config["chats"].get(draft["to"])
        if target is None:
            continue
        key, text = question(config, draft, target)
        if key not in decisions:
            await _deliver_exact(userio, config["account_ref"], chat, key, text)
            decisions[key] = "waiting"
            save()
        if decisions[key] == "waiting" and text in answers:
            decisions[key] = "approved" if explicit_yes(answers[text]) else "skipped"
            save()
        if decisions[key] == "approved" and await deliver_approved(config, mcp, userio, draft, target):
            decisions[key] = "sent"
            save()
    return consumed
