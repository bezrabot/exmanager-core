#!/usr/bin/env python3
# One private polling pass. Outbound calls can read, never send or mark seen.

import argparse
import base64
import fcntl
import json
import os
import re
import subprocess
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from functools import partial
from pathlib import Path
from tempfile import NamedTemporaryFile
from urllib.parse import quote, urlsplit

import userio_reader

DAILY_QUESTIONS = 5
MAX_VOICE_BYTES = 20 * 1024 * 1024
EPOCH = datetime(1970, 1, 1, tzinfo=timezone.utc)
CHANNELS = {"mail", "telegram", "whatsapp", "matrix", "vk", "sms", "chatgpt",
            "max", "yandex", "dion"}


def required(row, key):
    value = row[key]
    if not isinstance(value, str) or not value.strip() or "\0" in value:
        raise ValueError("Invalid UserIO field or connector setting")
    return value


def channel(source):
    if source in {"mail", "email", "gmail"} or source.startswith(("gmail:", "email:")):
        return "mail"
    if source.startswith("matrix:"):
        return "matrix"
    return source if source in CHANNELS else None


def source_link(origin, chat, mid):
    return f"{origin.rstrip('/')}/app/chat/{quote(chat, safe='')}?m={quote(mid, safe='')}"


def millis(when):
    date = datetime.fromisoformat(when[:-1] + "+00:00" if when.endswith("Z") else when)
    if date.tzinfo is None:
        raise ValueError("Missing timezone in UserIO event")
    delta = date - EPOCH
    return (delta.days * 86_400 + delta.seconds) * 1000 + delta.microseconds // 1000


def valid_cursor(value):
    return isinstance(value, str) and re.fullmatch(r"[0-9]{1,17}", value) is not None


def poll_page(page, cursor):
    next_cursor = page["cursor"]
    events = page["events"]
    more = page["hasMore"]
    if (page["resultType"] != "complete" or page["truncated"] is not False
            or not valid_cursor(next_cursor) or not isinstance(events, list)
            or type(more) is not bool or (cursor is None and (events or more))
            or (cursor is not None and int(next_cursor) < int(cursor))
            or (more and next_cursor == cursor)):
        raise ValueError("Invalid UserIO event page; cursor not advanced")
    return events, next_cursor, more


@dataclass
class Pass:
    questions: int = 0
    events: int = 0
    more: bool = False
    paused: bool = False


class UserIO:
    def __init__(self, config):
        self.poll = partial(userio_reader.poll, config)
        self.call = partial(userio_reader.call, config)


class Intake:
    def __init__(self, binary, data, person, vault, config):
        self.binary = binary
        self.person = person
        self.data = str(data)
        self.vault = vault
        self.config = config

    def run(self, command, *args, message=None):
        out = subprocess.run(
            (self.binary, command, self.person, *args, "--data", self.data),
            input=message, encoding="utf-8", capture_output=True, timeout=195,
        )
        if out.returncode:
            raise RuntimeError(f"{command} failed")
        return out.stdout.strip()

    def gate(self, chat, link):
        outcome = self.run("chats", chat, "--check", link)
        if outcome.startswith("ask: "):
            return "ask"
        if outcome not in {"read", "refused", "undecided", "already taken"}:
            raise RuntimeError("Unexpected chat gate response")
        return outcome

    def text(self, chat, link, sender, at, body):
        self.run("message-intake", "--chat", chat, "--link", link, "--at", str(at),
                 "--model-base", required(self.config, "model_base"),
                 "--model", required(self.config, "model"),
                 "--key-file", required(self.config, "model_key_file"),
                 "--timeout-seconds", "90", "--message-stdin", message=sender + "\0" + body)

    def voice(self, chat, link, audio):
        speech = self.config["transcription"]
        # The voice intake makes its own durable vault copy before transcription.
        with NamedTemporaryFile(dir=self.vault, prefix=".userio-audio-") as recording:
            recording.write(audio)
            recording.flush()
            self.run("voice-intake", "--source", link, "--chat", chat, "--recording", recording.name,
                     "--transcription-base", required(speech, "base"),
                     "--model", required(speech, "model"),
                     "--key-file", required(speech, "key_file"),
                     "--timeout-seconds", "180", "--max-bytes", str(MAX_VOICE_BYTES))


def handle(event, userio, intake, origin, since, gate_question):
    if event["name"] != "message.received":
        raise ValueError("Unexpected UserIO event")
    data = event["data"]
    chat = required(data, "conversation_id")
    mid = required(data, "message_id")
    if not re.fullmatch(r"conv_[A-Za-z0-9_-]+", chat):
        raise ValueError("Invalid UserIO chat id")
    at = millis(required(data, "received_at"))
    if at <= since:
        return False
    link = source_link(origin, chat, mid)
    gate = gate_question(chat, link)
    if gate != "read":
        # The undecided row itself is the durable private question. Do not fetch any content.
        return gate == "ask"

    source = required(data, "source")
    args = {"message_id": mid, "include_images": False}
    selected = channel(source)
    if selected:
        args["channel"] = selected
    reply = userio.call("userio.channels.read", args)
    msg = reply.get("message") or {}
    if (reply.get("ok") is not True or msg.get("message_id") != mid
            or msg.get("conversation_id") != chat or msg.get("direction") != "incoming"
            or msg.get("source") != source):
        raise ValueError("UserIO did not return the exact incoming message")
    attachment = userio_reader.audio_attachment(msg)
    if attachment:
        if intake.gate(chat, link) != "read":
            return False
        media = userio.call("userio.messenger.media", {
            "account_ref": required(data, "account_ref"), "conversation_id": chat,
            "message_id": mid, "attachment_index": int(attachment.get("idx") or 0),
        })
        encoded = required(media.get("content") or {}, "dataBase64")
        if media.get("ok") is not True or len(encoded) > 4 * ((MAX_VOICE_BYTES + 2) // 3):
            raise ValueError("Voice payload unavailable or too large")
        audio = base64.b64decode(encoded, validate=True)
        if not audio or len(audio) > MAX_VOICE_BYTES:
            raise ValueError("Invalid voice payload size")
        intake.voice(chat, link, audio)
    elif isinstance(msg.get("body"), str) and msg["body"].strip():
        intake.text(chat, link, required(data, "sender"), at, msg["body"])
    return False


def keep_state(path, state):
    with NamedTemporaryFile(mode="w", dir=path.parent, prefix=".userio-state-", delete=False) as out:
        temporary = Path(out.name)
        try:
            json.dump(state, out)
            out.flush()
            os.fsync(out.fileno())
            os.replace(temporary, path)
            fd = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)
        finally:
            temporary.unlink(missing_ok=True)


class DailyLimit(Exception):
    pass


def count_today(state, day):
    if state is None:
        return 0
    saved_day, count = state["day"], state["count"]
    if (not isinstance(saved_day, str) or saved_day > day
            or type(count) is not int or not 0 <= count <= DAILY_QUESTIONS):
        raise ValueError("Invalid daily chat question budget")
    return count if saved_day == day else 0


def read_state(path):
    try:
        return json.loads(path.read_text())
    except FileNotFoundError:
        return None


def limited_gate(path, gate, clock, chat, link):
    day = clock().astimezone(timezone.utc).date().isoformat()
    count = count_today(read_state(path), day)
    if count == DAILY_QUESTIONS:
        raise DailyLimit
    # Reserve before calling the gate: the question may already be durable if
    # the process is stopped or loses the CLI response. Don't refund on error.
    keep_state(path, {"day": day, "count": count + 1})
    outcome = gate(chat, link)
    if outcome != "ask":
        keep_state(path, {"day": day, "count": count})
    return outcome


def utc_now():
    return datetime.now(timezone.utc)


def run_pass(data, person, binary, userio_factory=UserIO, *, clock=utc_now):
    if not re.fullmatch(r"[A-Za-z0-9_-]+", person):
        raise ValueError("Invalid person id")
    vault = data / "private" / person
    if not vault.is_dir() or vault.is_symlink() or (data / "private").is_symlink():
        raise ValueError("Open the person's vault before polling")
    config = json.loads((vault / "chats-userio.json").read_text())
    if config["person"] != person:
        raise ValueError("Connector belongs to a different person")
    origin = required(config, "endpoint")
    parsed = urlsplit(origin)
    if (parsed.scheme != "https" or not parsed.hostname or parsed.username is not None
            or parsed.path not in ("", "/") or parsed.query or parsed.fragment):
        raise ValueError("UserIO endpoint must be an HTTPS origin")
    intake = Intake(binary, data, person, vault, config)
    cursor_path = vault / "chats-userio-cursor.json"
    fd = os.open(vault / ".chats-userio-lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "r+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        # Verify the same vault that intake will use before making any UserIO call.
        intake.run("chats")
        state = read_state(cursor_path)
        if state is None or valid_cursor(state):
            # A legacy plain cursor has no activation time. Rebaseline it
            # rather than replaying a potentially old backlog.
            cursor = None
            since = (clock() - EPOCH) // timedelta(milliseconds=1)
        else:
            cursor, since = state["cursor"], state["since"]
            if not valid_cursor(cursor) or type(since) is not int:
                raise ValueError("Invalid stored UserIO cursor")
        userio = userio_factory(config)
        events, next_cursor, more = poll_page(userio.poll(cursor), cursor)
        result = Pass(events=len(events), more=more)
        limit = partial(limited_gate, vault / "chats-userio-questions.json", intake.gate, clock)
        try:
            for event in events:
                result.questions += handle(event, userio, intake, origin, since, limit)
        except DailyLimit:
            # Keep the page in UserIO until the next UTC day. Replaying a
            # question or an already taken message is safe.
            result.paused = True
            return result
        if next_cursor != cursor:
            keep_state(cursor_path, {"cursor": next_cursor, "since": since})
        return result


def main():
    parser = argparse.ArgumentParser(description="Poll one page of one person's UserIO messages.")
    parser.add_argument("person")
    parser.add_argument("--data", type=Path, required=True)
    parser.add_argument("--intake", default=str(Path(__file__).with_name("exmanager-mcp")))
    args = parser.parse_args()
    try:
        result = run_pass(args.data, args.person, args.intake)
    except Exception:
        # Even errors from UserIO and intake may include private data.
        parser.exit(1, "Не удалось завершить опрос UserIO. Повторите запуск с тем же курсором.\n")
    print(f"Событий: {result.events}. Новых запросов о чтении чата: {result.questions}.")
    if result.paused:
        print("Дневной лимит вопросов исчерпан. Опрос продолжится в следующие сутки по UTC.")
    elif result.more:
        print("Есть ещё события. Повторите опрос.")


if __name__ == "__main__":
    main()
