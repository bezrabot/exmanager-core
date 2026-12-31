#!/usr/bin/env python3
"""Import only explicitly approved, finished UserIO meeting transcripts."""

import argparse
import fcntl
import hashlib
import json
import math
import os
import re
import subprocess
from pathlib import Path
from tempfile import NamedTemporaryFile
from urllib.parse import urlsplit

import userio_reader

MAX_TRANSCRIPT_BYTES = 512 * 1024


def https_url(value, *, origin=False):
    if not isinstance(value, str) or re.search(r"[\\\x00-\x20\x7f?#]", value):
        raise ValueError("Invalid connector URL")
    parsed = urlsplit(value)
    if (parsed.scheme != "https" or not parsed.hostname or parsed.username is not None
            or (origin and parsed.path not in ("", "/"))):
        raise ValueError("Expected HTTPS without credentials")
    return value.rstrip("/")


def approved_meetings(meetings):
    approved = []
    for mid, consent in meetings.items():
        if consent.get("participants_consented") is not True:
            continue
        if not re.fullmatch(r"[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}", mid):
            raise ValueError("Expected a UserIO Telemost meeting ID")
        approved.append(mid)
    return approved


def receipt(source, owner):
    return hashlib.sha256(json.dumps([source, owner]).encode("utf-8")).hexdigest()


def finished_transcript(reply, mid, owner):
    """None means wait, empty means no audio, errors must not mark a receipt."""
    record = reply["meeting"]
    if reply.get("ok") is not True or record["id"] != mid or record["owner"] != owner:
        raise ValueError("Unexpected meeting or UserIO owner")
    status = record["status"]
    if status in {"submitting", "accepted", "waiting", "recording", "finalizing"}:
        return None
    if status in {"no_audio", "cancelled", "expired"}:
        return ""
    if status != "recorded" or record.get("partial") or record.get("processing_error"):
        raise ValueError("Recording not complete")
    tracks = [track for track in record["tracks"] if track["bytes"] > 44]
    if not tracks or any(track.get("transcription_status") == "failed" for track in tracks):
        raise ValueError("Final transcription unavailable")
    if any(track.get("transcription_status") != "ready" or track.get("archived") is not True
           for track in tracks):
        return None
    rows = []
    for track in tracks:
        index = track["index"]
        if type(index) is not int or index < 0 or not track["transcripts"]:
            raise ValueError("Invalid final track")
        for chunk in track["transcripts"]:
            at = track["started_offset"] + chunk["offset"]
            text = chunk["text"]
            if not math.isfinite(at) or at < 0 or not isinstance(text, str):
                raise ValueError("Invalid transcript fragment")
            # UserIO's speaker labels are chunk-local, not participant identities.
            # Do not let unlabelled lines in a chunk become apparent speaker labels.
            if body := " ".join(text.split()):
                rows.append((at, index, body))
    transcript = "\n".join(f"Track {index} at {at:g}s: {text}"
                           for at, index, text in sorted(rows))
    if len(transcript.encode("utf-8")) > MAX_TRANSCRIPT_BYTES:
        raise ValueError("Transcript exceeds intake limit")
    return transcript


def run_pass(data, person, binary):
    if not re.fullmatch(r"[A-Za-z0-9_-]+", person):
        raise ValueError("Invalid person id")
    vault = data / "private" / person
    if not vault.is_dir() or vault.is_symlink() or vault.parent.is_symlink():
        raise ValueError("Open the person's vault before polling")
    config = json.loads((vault / "calls-userio.json").read_text(encoding="utf-8"))
    if config["person"] != person:
        raise ValueError("Connector belongs to a different person")
    approved = approved_meetings(config["meetings"])
    # UserIO does transcription itself (including while the call is active).
    # Never fetch audio or try to make up for a missing server transcript.
    if not approved or config.get("userio_stt_verified") is not True:
        return 0, 0, 0
    origin = https_url(config["endpoint"], origin=True)
    owner = config["userio_owner"]
    if not isinstance(owner, str) or not owner.strip():
        raise ValueError("Expected the linked UserIO owner")
    model = ("--model-base", https_url(config["model_base"]), "--model", config["model"],
             "--timeout-seconds", "90")
    if key := config.get("model_key_file"):
        model += ("--key-file", key)

    def cli(command, *args):
        out = subprocess.run(
            (binary, command, person, "--data", str(data), *args),
            capture_output=True, encoding="utf-8", timeout=100,
        )
        if out.returncode:
            raise RuntimeError("Private intake failed")
        return out.stdout.strip()

    completed = waiting = failed = 0
    fd = os.open(vault / ".calls-userio-lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "r+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        cli("chats")  # Require that the intake CLI can open the same person's vault.
        for mid in approved:
            source = f"{origin}/telemost?id={mid}"
            marker = vault / (".calls-userio-done-" + receipt(source, owner))
            if marker.is_dir() and not marker.is_symlink():
                continue
            try:
                reply = userio_reader.call(config, "userio.meetings.telemost.get", {"meeting_id": mid})
                text = finished_transcript(reply, mid, owner)
                if text is None:
                    waiting += 1
                    continue
                if text:
                    with NamedTemporaryFile(mode="w", encoding="utf-8", dir=vault,
                                            prefix=".userio-transcript-") as file:
                        file.write(text)
                        file.flush()
                        result = cli("meeting-intake", "--transcript", file.name,
                                     "--source", source, "--consent", "yes", *model)
                        if result not in {"nothing", "already taken"} and not re.fullmatch(
                            r"found [1-9][0-9]*", result
                        ):
                            raise ValueError("Unexpected meeting intake result")
                # If a process stops before this atomic receipt, meeting-intake
                # deduplicates existing finds by source on the next pass.
                marker.mkdir(mode=0o700)
                completed += 1
            except Exception:
                # A bad meeting must not block other approvals or leak content.
                failed += 1
    return completed, waiting, failed


def main():
    parser = argparse.ArgumentParser(description="Import approved UserIO meeting transcripts.")
    parser.add_argument("person")
    parser.add_argument("--data", type=Path, required=True)
    parser.add_argument("--intake", default=str(Path(__file__).with_name("exmanager-mcp")))
    args = parser.parse_args()
    try:
        completed, waiting, failed = run_pass(args.data, args.person, args.intake)
    except Exception:
        parser.exit(1, "Не удалось запустить импорт звонков UserIO. Проверьте личные настройки.\n")
    print(f"Завершено: {completed}. В ожидании: {waiting}. С ошибкой: {failed}.")
    if failed:
        parser.exit(1, "Импорт звонков с ошибкой можно повторить.\n")


if __name__ == "__main__":
    main()
