#!/usr/bin/env python3
"""One polling pass of the UserIO secretary (docs/inner-loop.md, UserIO secretary).

New incoming messages in configured direct Telegram chats are answered there;
tasks become private matters of the signed-in person, using the
loop's existing sign-in. Every incoming message id is claimed before sending
and is never sent twice. Message text never reaches logs, the repository or
stdout; only counts and sanitized failure reasons are logged.
"""

import argparse
import asyncio
import base64
import fcntl
import hashlib
import json
import logging
import os
import re
import subprocess
import sys
import urllib.request
from urllib.error import HTTPError, URLError
from contextlib import asynccontextmanager
from datetime import date, datetime, timezone
from functools import partial
from pathlib import Path
from tempfile import NamedTemporaryFile
from urllib.parse import quote, urlsplit
from zoneinfo import ZoneInfo

LOG = logging.getLogger("secretary")
REPLY_LIMIT = 700
HISTORY_LIMIT = 20
MODEL_TIMEOUT = 90
TRANSCRIBE_TIMEOUT = 180
VOICE_MAX_BYTES = 8 * 1024 * 1024
VOICE_ORIGINAL_KEPT = 2

INSTRUCTION = (
    "Ты секретарь человека: записываешь его дела в ExManager и отвечаешь коротко по-русски. "
    "Тебе дают список его открытых дел и текст нового сообщения. Ответь только JSON без пояснений: "
    '{"matter": {"title": "само дело кратко, словами человека", "due": "ГГГГ-ММ-ДД или null"} или null, '
    '"close": ["id"], "reply": "одна-две фразы: что записал или что ответил"}. '
    "Новое дело — когда человек просит сделать, напомнить или зафиксировать что-то. "
    "На приветствие или обычный разговор ответь по-человечески, оставь matter: null и close: []. "
    "Относительные даты считай по сегодняшней дате в часовом поясе человека. "
    "id для close берётся только из списка его дел; ничего не выдумывай."
)


from counterparty_reminders import review_chat, validate_config as validate_reminders
from morning_delivery import REST_FILE, _matching_draft
from userio_reader import audio_attachment, call as _userio_call, fetch as _fetch


def load_config(home):
    """The private secretary settings, or None when the home has none."""
    try:
        config = json.loads((home / "secretary.json").read_text())
    except FileNotFoundError:
        return None
    texts = ("person", "timezone", "endpoint", "token_file")
    if not isinstance(config, dict) or any(not isinstance(config.get(key), str) or not config[key].strip() for key in texts):
        raise ValueError("secretary.json has missing or empty fields")
    origin = urlsplit(config["endpoint"])
    if (origin.scheme != "https" or not origin.hostname or origin.username is not None
            or origin.path not in ("", "/") or origin.query or origin.fragment):
        raise ValueError("UserIO endpoint must use HTTPS")
    keys = ("model_base", "model", "model_key_file")
    # Normalize settings from an installed single-route release at the boundary.
    routes = config.get("model_routes", [{key: config.get(key) for key in keys}])
    if not isinstance(routes, list) or not routes:
        raise ValueError("secretary.json needs at least one model route")
    for route in routes:
        if not isinstance(route, dict) or any(
                not isinstance(route.get(key), str) or not route[key].strip() for key in keys):
            raise ValueError("each model route needs model_base, model and model_key_file")
        model = urlsplit(route["model_base"])
        if (model.scheme != "https" or not model.hostname or model.username is not None
                or model.query or model.fragment):
            raise ValueError("model_base must be an HTTPS URL without credentials or a query")
    config["model_routes"] = routes
    for key in keys:
        config.pop(key, None)
    speech = config["transcription"]
    if not isinstance(speech, dict) or not all(isinstance(speech.get(key), str) and speech[key].strip() for key in ("base", "model", "key_file")):
        raise ValueError("secretary.json needs transcription base, model and key_file")
    if urlsplit(speech["base"]).scheme != "https":
        raise ValueError("transcription base must use HTTPS")
    if not isinstance(config["chats"], list) or not config["chats"]:
        raise ValueError("secretary.json needs at least one chat")
    for chat in config["chats"]:
        if (not isinstance(chat, dict) or not isinstance(chat.get("conversation_id"), str)
                or not chat["conversation_id"].startswith("conv_")):
            raise ValueError("each chat needs a stored conversation")
        if chat.get("diagnostic"):
            continue  # a virtual test chat: no Telegram account, no provider
        if not re.fullmatch(r"telegram:[1-9][0-9]*", str(chat.get("account_ref"))):
            raise ValueError("each Telegram chat needs its Telegram account")
        if "start_at" in chat and not isinstance(chat["start_at"], int):
            raise ValueError("start_at must be unix seconds")
    return config


def parse_due(text):
    """A YYYY-MM-DD date as milliseconds since 1970 UTC, or None."""
    if not isinstance(text, str) or not re.fullmatch(r"\d{4}-\d{2}-\d{2}", text.strip()):
        return None
    try:
        day = datetime.strptime(text.strip(), "%Y-%m-%d")
    except ValueError:
        return None
    return int(day.replace(tzinfo=timezone.utc).timestamp() * 1000)


def message_text(message):
    body = message.get("body")
    return body.strip() if isinstance(body, str) else ""


def incoming_messages(batch):
    """(incoming messages sorted by time, newest received_at of any message)."""
    newest = 0
    todo = []
    for message in batch.get("messages") or []:
        received = message.get("received_at")
        if not isinstance(received, (int, float)):
            continue
        newest = max(newest, int(received))
        if message.get("outgoing") or message.get("direction") == "outgoing":
            continue
        todo.append(message)
    return sorted(todo, key=lambda m: (m.get("received_at"), str(m.get("message_id")))), newest


def parse_model_reply(text, open_ids):
    """The strict JSON the model was asked for, or None when unusable."""
    try:
        data = json.loads(text)
    except (json.JSONDecodeError, ValueError):
        return None
    if not isinstance(data, dict) or not isinstance(data.get("reply"), str) or not data["reply"].strip():
        return None
    matter = data.get("matter") or None
    if matter is not None and (not isinstance(matter, dict)
                               or not isinstance(matter.get("title"), str) or not matter["title"].strip()):
        return None
    close = [one for one in (data.get("close") or []) if isinstance(one, str) and one in open_ids]
    return {
        "title": matter["title"].strip()[:200] if matter else None,
        "due": parse_due(matter.get("due") if matter else None),
        "close": close,
        "reply": data["reply"].strip()[:REPLY_LIMIT],
    }


def kept_reply(kind):
    """The fail-open answer: the message arrived and is kept."""
    if kind == "voice":
        return "Голосовое сохранил. Расшифровать пока не получилось; запись можно расшифровать позже."
    if kind == "voice_unavailable":
        return "Не удалось обработать голосовое. Не могу подтвердить, что запись сохранилась."
    if kind == "model":
        return "Не удалось обработать сообщение. Оно осталось в чате. Дело не создано."
    return "Сообщение получил и сохранил."


def request_id(message_id, text):
    """Stable for one answer. UserIO refuses an id reused with other text, and an
    unsent draft of an earlier attempt must not block the next one."""
    return "exmanager-secretary-" + hashlib.sha256(f"{message_id}\n{text}".encode()).hexdigest()[:24]


def claim_path(home, message_id):
    digest = hashlib.sha256(message_id.encode()).hexdigest()
    return home / "secretary-claims" / f"{digest}.json"


def _write_entry(entry, note, *, claim=False):
    entry.parent.mkdir(mode=0o700, exist_ok=True)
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
    return True


def claim_message(home, message_id, chat, kind, received_at):
    """Claim a message id once; False when this pass already took it."""
    return _write_entry(claim_path(home, message_id), {
        "message_id": message_id, "chat": chat, "kind": kind,
        "received_at": received_at, "draft_id": None, "state": "claimed",
    }, claim=True)


def voice_intake(binary, data, config, chat, message_id, index, audio):
    # This authenticated UserIO media URL has no token and is stable on replay.
    source = (config["endpoint"].rstrip("/") + "/v1/conversations/" + quote(chat, safe="")
              + "/media/" + quote(message_id, safe="") + f"/raw?attachment_index={index}")
    speech = config["transcription"]
    return subprocess.run([
        binary, "voice-intake", config["person"], "--data", data,
        "--source", source, "--recording", "-", "--transcript-only",
        "--transcription-base", speech["base"], "--model", speech["model"],
        "--key-file", speech["key_file"], "--timeout-seconds", str(TRANSCRIBE_TIMEOUT),
        "--max-bytes", str(VOICE_MAX_BYTES),
    ], input=audio, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        timeout=TRANSCRIBE_TIMEOUT + 15)


def ask_model(config, system, user):
    # Log the route index, never the URL, headers or provider response.
    for index, route in enumerate(config["model_routes"], 1):
        try:
            return _ask_route(route, system, user)
        except HTTPError as error:
            error.close()
            LOG.warning("Model route %d failed: HTTP %d", index, error.code)
            if error.code != 429 and not 500 <= error.code < 600:
                raise
            last = error
        except (URLError, TimeoutError) as error:
            if isinstance(error, URLError) and not isinstance(error.reason, TimeoutError):
                LOG.warning("Model route %d failed: connection error", index)
                raise
            LOG.warning("Model route %d failed: timeout", index)
            last = error
        except Exception as error:
            LOG.warning("Model route %d failed: %s", index, type(error).__name__)
            raise
    raise last


def _ask_route(config, system, user):
    key = Path(config["model_key_file"]).read_text().strip()
    if not key:
        raise RuntimeError("model key file is empty")
    body = json.dumps({
        "model": config["model"],
        "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}],
        "max_tokens": 400,
        "temperature": 0.1,
    }).encode()
    request = urllib.request.Request(
        config["model_base"].rstrip("/") + "/chat/completions",
        data=body,
        headers={"Authorization": f"Bearer {key}", "Content-Type": "application/json"},
        method="POST",
    )
    with _fetch(request, MODEL_TIMEOUT) as response:
        answer = json.loads(response.read())
    return answer["choices"][0]["message"]["content"]


def _load_state(home):
    try:
        state = json.loads((home / "secretary-state.json").read_text())
    except (FileNotFoundError, json.JSONDecodeError):
        state = {}
    state.setdefault("chats", {})
    state.setdefault("requeue", {})
    return state


def reconcile_claims(home, userio, state):
    """Finish or release claims left behind by an interrupted pass.

    A claim whose draft UserIO confirms as delivered is terminal; anything
    else went out to nobody, so the claim is released and the message is
    queued again. Nothing is ever sent twice.
    """
    released = finished = 0
    folder = home / "secretary-claims"
    for entry in sorted(folder.glob("*.json")) if folder.is_dir() else ():
        try:
            note = json.loads(entry.read_text())
        except (json.JSONDecodeError, OSError):
            continue
        if note.get("state") != "claimed" or not note.get("message_id"):
            continue
        message_id = note["message_id"]
        draft_id = note.get("draft_id")
        if draft_id:
            try:
                result = userio("userio.draft.status", {"conversation_id": note["chat"], "draft_id": draft_id})
                draft = result.get("draft") or {}
            except Exception:
                continue  # ask again on the next pass; never send blind
            if draft.get("id") == draft_id and draft.get("status") == "approved" and draft.get("receipt"):
                note["state"] = "sent"
                _write_entry(entry, note)
                state["requeue"].pop(message_id, None)
                finished += 1
                continue
        state["requeue"][message_id] = {"chat": note.get("chat"), "received_at": note.get("received_at")}
        # Saved before the claim goes, so a pass that dies next does not lose the message.
        _write_entry(home / "secretary-state.json", state)
        entry.unlink(missing_ok=True)
        released += 1
    return released, finished


def _model_user(matters, text, local):
    listed = [{"id": m.get("id"), "title": m.get("title"), "due": m.get("due")} for m in matters]
    return (f"Сегодня: {local.date().isoformat()}; часовой пояс: {local.tzinfo.key}.\n"
            "Открытые дела: " + json.dumps(listed, ensure_ascii=False) + "\nСообщение: " + text)


def rest_command(text, today):
    # Standalone commands are local and work even when every model is down.
    phrase = " ".join(text.lower().split()).rstrip(".!")
    if phrase in {"закончить отдых", "возобнови утренние напоминания"}:
        return "resume"
    match = re.fullmatch(r"(?:я )?(?:пока )?отдыхаю до (\d{1,2}|\d{4}-\d{2}-\d{2}|\d{2}\.\d{2}\.\d{4})", phrase)
    if not match:
        return None
    raw = match.group(1)
    try:
        if raw.isdecimal():
            day = int(raw)
            month = today.month + (day < today.day)
            until = date(today.year + (month == 13), (month - 1) % 12 + 1, day)
        elif "." in raw:
            until = datetime.strptime(raw, "%d.%m.%Y").date()
        else:
            until = date.fromisoformat(raw)
    except ValueError:
        return "invalid"
    return until if until >= today else "invalid"


def _apply_rest(home, config, command, message):
    if command == "invalid":
        return "Не удалось определить будущую дату. Напишите дату в формате ДД.ММ.ГГГГ."
    entry = home / REST_FILE
    order = [message["received_at"], str(message["message_id"])]
    try:
        prior = json.loads(entry.read_text())
    except FileNotFoundError:
        prior = {}
    if prior.get("person") == config["person"] and prior["order"] >= order:
        if prior["order"] > order:
            return "Более новая команда уже изменила расписание утренних напоминаний."
        until = prior["until"]
    else:
        until = None if command == "resume" else command.isoformat()
        _write_entry(entry, {"person": config["person"], "timezone": config["timezone"],
                             "until": until, "order": order})
    if until is None:
        return "Утренние напоминания возобновятся."
    day = date.fromisoformat(until)
    return (f"Утренние напоминания на паузе до {day:%d.%m.%Y}. В этот день они возобновятся. "
            "Чтобы закончить отдых раньше, напишите «Закончить отдых».")


def _normalize(message):
    """One message in the shape the pass works with, from either UserIO read."""
    source = message.get("source") or {}
    body = message.get("text")
    return {
        "message_id": source.get("message_id") or message.get("message_id"),
        "direction": source.get("direction") or message.get("direction"),
        "received_at": message.get("at") if message.get("at") is not None else message.get("received_at"),
        "body": body if body is not None else message.get("body"),
        "attachments": message.get("media") or message.get("attachments") or [],
    }


def _read_chat(userio, chat_config, limit=HISTORY_LIMIT):
    """One chat read; the shape of a diagnostic test chat differs from Telegram."""
    chat = chat_config["conversation_id"]
    if chat_config.get("diagnostic"):
        return userio("userio.diagnostic.get", {"conversation_id": chat})
    target = userio("userio.channels.read", {
        "chat_id": chat, "history_limit": 1, "include_images": False,
    })
    history = userio("userio.messenger.history", {
        "account_ref": chat_config["account_ref"], "conversation_id": chat,
        "limit": limit,
    })
    messages = history.get("messages") or []
    return {"ok": bool(target.get("ok") and history.get("ok")),
            "chat": target.get("chat") or {}, "history": messages,
            "history_scoped": (history.get("conversation_id") == chat
                               and history.get("account_ref") == chat_config["account_ref"]),
            "messages": [_normalize(m) for m in messages]}


def _chat_identity(batch, chat, chat_config):
    """True when the read really is the configured chat of the configured account."""
    peer = batch.get("chat") or batch.get("conversation") or {}
    if not batch.get("ok") or peer.get("id") != chat:
        return False
    if chat_config.get("diagnostic"):
        return peer.get("source") == "diagnostic" and peer.get("account_ref") == "diagnostic"
    return (peer.get("source") == "telegram"
            and peer.get("account_ref") == chat_config["account_ref"]
            and peer.get("conversation_kind") == "direct")


def _reply_allowed(userio, chat_config):
    """Telegram only: the account must be able to reply at all."""
    if chat_config.get("diagnostic"):
        return True
    try:
        capabilities = userio("userio.messenger.capabilities", {"account_ref": chat_config["account_ref"]})
        reply = capabilities.get("operations", {}).get("reply", {})
        return bool(reply.get("supported") and reply.get("allowed"))
    except Exception:
        return False


def _send_reply(userio, chat, message_id, reply_text):
    """One answer through the claim's stable request id, so it never goes out twice."""
    return userio("userio.diagnostic.message", {
        "conversation_id": chat, "request_id": request_id(message_id, reply_text),
        "body": reply_text, "direction": "outgoing",
    })


async def _answer_one(message, config, home, mcp, userio, model, matters, binary, data, local):
    # Claim, record and answer once; return a fail-open kind or None.
    chat = message["_chat"]
    message_id = str(message.get("message_id"))
    text = message_text(message)
    attachment = audio_attachment(message)
    kind = "voice" if attachment else ("text" if text else "attachment")
    if not claim_message(home, message_id, chat, kind, int(message.get("received_at") or 0)):
        return "taken"
    fail_kind = None
    if kind == "voice":
        try:
            account = message["_account_ref"]
            index = int(attachment.get("attachment_index", attachment.get("idx", 0)))
            media = await asyncio.to_thread(userio, "userio.messenger.media", {
                "account_ref": account, "conversation_id": chat,
                "message_id": message_id, "attachment_index": index,
            })
            if (not account or media.get("account_ref") != account or media.get("conversation_id") != chat
                    or (media.get("source") or {}).get("message_id") != message_id):
                raise ValueError("voice download does not match the message")
            content = media.get("content") or {}
            if content.get("partial"):
                raise ValueError("voice download is incomplete")
            audio = base64.b64decode(content["dataBase64"], validate=True)
            intake = await asyncio.to_thread(voice_intake, binary, data, config, chat, message_id, index, audio)
            if intake.returncode == VOICE_ORIGINAL_KEPT:
                fail_kind = "voice"
            elif intake.returncode != 0:
                fail_kind = "voice_unavailable"
            else:
                text = intake.stdout.decode("utf-8").strip()
                if not text:
                    fail_kind = "voice_unavailable"
        except Exception:
            fail_kind = "voice_unavailable"
    command = rest_command(text, local.date()) if not fail_kind else None
    if fail_kind:
        reply_text = kept_reply(fail_kind)
    elif command is not None:
        reply_text = _apply_rest(home, config, command, message)
    elif text:
        try:
            reply = await asyncio.to_thread(model, config, INSTRUCTION, _model_user(matters, text, local))
            plan = parse_model_reply(reply, {m.get("id") for m in matters})
            if plan is None:
                LOG.warning("Model reply did not match the secretary format")
        except Exception as error:
            LOG.warning("Secretary model did not complete: %s", type(error).__name__)
            plan = None
        if plan is None:
            fail_kind = "model"
            reply_text = kept_reply(fail_kind)
        else:
            reply_text = plan["reply"]
            if plan["title"]:
                await mcp("add_matter", {"title": plan["title"], "due": plan["due"], "source": message_id})
            for matter_id in plan["close"]:
                await mcp("change_matter", {"id": matter_id, "state": "done"})
    else:
        reply_text = kept_reply(None)
    entry = claim_path(home, message_id)
    if message["_diagnostic"]:
        result = await asyncio.to_thread(_send_reply, userio, chat, message_id, reply_text)
        if not result.get("ok"):
            raise RuntimeError("UserIO did not accept the diagnostic answer")
    else:
        draft = _matching_draft(await asyncio.to_thread(userio, "userio.messages.prepare", {
            "conversation_id": chat, "text": reply_text,
            "request_id": request_id(message_id, reply_text),
        }), chat, reply_text)
        note = json.loads(entry.read_text())
        note["draft_id"] = draft["id"]
        _write_entry(entry, note)
        receipt = _matching_draft(await asyncio.to_thread(userio, "userio.messages.send", {
            "draft_id": draft["id"], "confirm": True, "expected_text": reply_text,
            "expected_chat_id": chat, "expected_attachments": [],
        }), chat, reply_text)
        if receipt["id"] != draft["id"] or not receipt.get("sent") or not receipt.get("receipt"):
            raise RuntimeError("UserIO has not confirmed the secretary reply")
    note = json.loads(entry.read_text())
    note["state"] = "sent"
    _write_entry(entry, note)
    return fail_kind


async def run_pass(home, mcp_factory, userio, model, *, binary, data, now=None):
    """One pass over every configured chat; never log message text."""
    config = load_config(home)
    if config is None:
        return "off"
    local = (now or datetime.now(timezone.utc)).astimezone(ZoneInfo(config["timezone"]))
    state = _load_state(home)
    reconcile_claims(home, userio, state)
    answered = kept = failed = 0
    reminders = None
    try:
        settings = json.loads((home / "counterparty-reminders.json").read_text())
        validate_reminders(settings, config)
        reminders = settings
    except FileNotFoundError:
        pass  # The watcher has not opted in.
    except (OSError, ValueError):
        failed += 1
    async with mcp_factory(home) as mcp:
        view = await mcp("list_matters", {})
        if view.get("person") != config["person"]:
            raise ValueError("the signed-in person does not match the secretary settings")
        matters = [m for m in view.get("matters", []) if m.get("state") == "open"]
        for chat_config in config["chats"]:
            chat = chat_config["conversation_id"]
            reviewing = reminders is not None and chat == reminders["secretary_chat"]
            try:
                batch = await asyncio.to_thread(_read_chat, userio, chat_config,
                                                100 if reviewing else HISTORY_LIMIT)
            except Exception:
                failed += 1
                continue
            if not _chat_identity(batch, chat, chat_config) or not _reply_allowed(userio, chat_config):
                continue
            consumed = set()
            if reviewing:
                try:
                    consumed = await review_chat(
                        reminders, mcp, userio, batch, state.setdefault("reminder_decisions", {}),
                        lambda: _write_entry(home / "secretary-state.json", state),
                    )
                except Exception:
                    failed += 1
                    continue  # Do not feed possible approval replies to the model.
            chat_state = state["chats"].setdefault(chat, {})
            if chat_state.get("cursor") is None:
                chat_state["cursor"] = int(chat_config.get("start_at") or 0) - 1
                if chat_state["cursor"] < 0:
                    _, newest = incoming_messages(batch)
                    chat_state["cursor"] = max(newest - 1, 0)
            incoming, newest = incoming_messages(batch)
            fresh = [m for m in incoming if int(m.get("received_at") or 0) > chat_state["cursor"]]
            seen = {str(m.get("message_id")) for m in fresh}
            for message_id in [mid for mid, note in state["requeue"].items() if note.get("chat") == chat]:
                state["requeue"].pop(message_id, None)
                if message_id in seen:
                    continue  # already queued as fresh
                old = next((m for m in incoming if str(m.get("message_id")) == message_id), None)
                if old is not None:
                    fresh.append(old)
            fresh.sort(key=lambda m: (m.get("received_at"), str(m.get("message_id"))))
            for message in fresh:
                if message.get("message_id") in consumed:
                    continue
                message["_chat"] = chat
                message["_account_ref"] = chat_config.get("account_ref")
                message["_diagnostic"] = bool(chat_config.get("diagnostic"))
                if claim_path(home, str(message.get("message_id"))).exists():
                    continue
                try:
                    outcome = await _answer_one(message, config, home, mcp, userio, model, matters, binary, data, local)
                except Exception:
                    failed += 1  # the claim and its draft wait for the next reconcile
                    continue
                if outcome is None:
                    answered += 1
                elif outcome != "taken":
                    kept += 1
            chat_state["cursor"] = max(newest, int(chat_state["cursor"]))
    _write_entry(home / "secretary-state.json", state)
    return f"answered {answered}; kept without a matter {kept}; failed {failed}"


@asynccontextmanager
async def mcp_session(home):
    """The person's own MCP tools through the loop's existing sign-in."""
    from fast_agent import FastAgent
    from fast_agent.mcp.gen_client import gen_client
    from fast_agent.mcp.oauth_client import suppress_interactive_oauth

    fast = FastAgent("ExManager secretary", home=home, workspace=home,
                     config_path=str(home / "fast-agent.yaml"), parse_cli_args=False,
                     isolated=True, quiet=True)

    @fast.agent(name="secretary", instruction="secretary pass", use_history=False, skills=False,
                model="passthrough")
    async def agent():
        pass

    async def call(name, args):
        result = await client.call_tool(name, args)
        if result.is_error or not result.content:
            raise RuntimeError(f"MCP tool {name} did not complete")
        return json.loads(result.content[0].text)

    with suppress_interactive_oauth():
        async with fast.run():
            registry = fast.context.server_registry
            async with gen_client("exmanager", registry) as client:
                yield call


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("home", type=Path, help="private FastAgent home for one person")
    parser.add_argument("--data", required=True, type=Path, help="data folder of the installed MCP server")
    args = parser.parse_args()
    home = args.home.resolve()
    if load_config(home) is None:
        return 0  # the secretary is not opted in for this home
    lock_path = home / "secretary.lock"
    lock_path.touch(mode=0o600, exist_ok=True)
    with lock_path.open("r") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return 0  # a pass of this home is already running; the next tick retries
        try:
            config = load_config(home)
            outcome = asyncio.run(run_pass(
                home, mcp_session, partial(_userio_call, config), ask_model,
                binary=Path(__file__).resolve().with_name("exmanager-mcp"), data=args.data,
            ))
        except Exception:
            print("Secretary pass failed; check the private settings, MCP sign-in and keys.", file=sys.stderr)
            return 1
    if outcome != "off":
        print(f"Secretary: {outcome}.", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
