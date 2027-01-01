"""Fake UserIO, fake models, real private vault and intake commands."""

import base64
import json
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from contextlib import contextmanager
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import HTTPRedirectHandler, Request, build_opener

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import chats_from_userio as connector

CLI = sys.argv.pop()
OWNER = "invented-owner"
ALLOWED = "conv_invented_allowed"
UNKNOWN = "conv_invented_unknown"
BLOCKED = "conv_invented_blocked"
AUDIO = b"OggS invented recording"
ORIGIN = "https://userio.invalid"
START = datetime(2026, 1, 2, tzinfo=timezone.utc)


def event(chat, mid, received_at="2026-01-02T03:04:05.321Z"):
    return {"name": "message.received", "data": {
        "conversation_id": chat, "message_id": mid, "sender": "Invented Sender",
        "source": "telegram", "account_ref": "telegram:123",
        "received_at": received_at,
    }}


class FakeUserIO:
    def __init__(self):
        self.cursors = []
        self.reads = []
        self.downloads = []
        self.pages = {
            "10": [event(UNKNOWN, "diagnostic-first"), event(UNKNOWN, "also unread")],
            "11": [event(ALLOWED, "text/1"), event(BLOCKED, "blocked"),
                   event(ALLOWED, "voice"), event(ALLOWED, "text/1")],
        }

    def poll(self, cursor):
        self.cursors.append(cursor)
        rows = self.pages.get(cursor, [])
        next_cursor = "10" if cursor is None else str(int(cursor) + bool(rows))
        return {"resultType": "complete", "events": rows, "hasMore": False,
                "truncated": False, "cursor": next_cursor}

    def call(self, tool, args):
        mid = args["message_id"]
        if tool == "userio.channels.read":
            assert args == {"channel": "telegram", "message_id": mid, "include_images": False}
            assert mid in ("text/1", "voice", "diagnostic-first", "diagnostic"), "unexpected read"
            self.reads.append(mid)
            return {"ok": True, "message": {
                "message_id": mid, "conversation_id": UNKNOWN if mid.startswith("diagnostic") else ALLOWED,
                "direction": "incoming",
                "source": "telegram", "body": ("Diagnostic body: I will send the invented report."
                                               if mid.startswith("diagnostic") else "I will send the invented report."),
                "attachments": [{"kind": "voice", "idx": 1}] if mid == "voice" else [],
            }}
        assert tool == "userio.messenger.media"
        assert args == {"account_ref": "telegram:123", "conversation_id": ALLOWED,
                        "message_id": "voice", "attachment_index": 1}
        self.downloads.append(mid)
        return {"ok": True, "content": {"dataBase64": base64.b64encode(AUDIO).decode()}}


class Models(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.requests.append((self.path, body))
        if self.path == "/v1/chat/completions":
            reply = {"choices": [{"message": {
                "content": '{"promises":["Send the invented report."]}',
            }}]}
        elif self.path == "/v1/audio/transcriptions":
            reply = {"text": "An invented transcript."}
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(reply).encode())


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


@contextmanager
def owner_page(data):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    origin = f"http://127.0.0.1:{port}"
    auth = data / "test-auth"
    auth.mkdir(mode=0o700)
    settings = ["--auth-dir", str(auth), "--issuer", origin]
    invite = subprocess.check_output([CLI, "invite", OWNER, *settings], text=True).strip()
    http = build_opener(NoRedirect)
    with subprocess.Popen([CLI, "serve", *settings, "--port", str(port), "--data", str(data)],
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as server:
        try:
            for _ in range(100):
                with socket.socket() as probe:
                    if probe.connect_ex(("127.0.0.1", port)) == 0:
                        break
                assert server.poll() is None, "installed web binary exited"
                time.sleep(0.02)

            def request(path, fields=None, cookie=""):
                headers = {"Origin": origin, "Cookie": cookie}
                payload = None if fields is None else urlencode(fields).encode()
                # 303 responses carry the session cookie or confirm a form submission.
                try:
                    return http.open(Request(origin + path, payload, headers), timeout=3)
                except HTTPError as response:
                    if response.code != 303:
                        raise
                    return response

            with request("/page/sign-in", {"invitation": invite}) as response:
                cookie = response.headers["Set-Cookie"].split(";", 1)[0]
            yield lambda path="/", fields=None: request(path, fields, cookie)
        finally:
            if server.poll() is None:
                server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()


class DecisionsTest(unittest.TestCase):
    def test_question_budget(self):
        self.assertEqual(connector.count_today(None, '2026-01-02'), 0)
        state = {'day': '2026-01-02', 'count': 5}
        self.assertEqual(connector.count_today(state, '2026-01-02'), 5)
        self.assertEqual(connector.count_today(state, '2026-01-03'), 0)
        with self.assertRaises(ValueError):
            connector.count_today(state, '2026-01-01')

    def test_event_metadata_and_page_validation(self):
        self.assertEqual(connector.required({"x": "source"}, "x"), "source")
        with self.assertRaises(ValueError):
            connector.required({"x": ""}, "x")
        self.assertEqual(connector.channel("gmail:invented"), "mail")
        self.assertEqual(connector.channel("matrix:invented"), "matrix")
        self.assertIsNone(connector.channel("diagnostic"))
        self.assertEqual(connector.millis("1970-01-01T01:00:00.321+01:00"), 321)
        self.assertEqual(connector.millis("1970-01-01T00:00:00.321Z"), 321)
        self.assertEqual(connector.source_link(ORIGIN, ALLOWED, "text/1"),
                         f"{ORIGIN}/app/chat/{ALLOWED}?m=text%2F1")
        self.assertFalse(connector.valid_cursor("1e3"))
        self.assertTrue(connector.valid_cursor("1000"))
        page = FakeUserIO().poll("10")
        self.assertEqual(connector.poll_page(page, "10"), (page["events"], "11", False))
        with self.assertRaises(ValueError):
            connector.poll_page(page | {"truncated": True}, "10")
        with self.assertRaises(ValueError):
            connector.poll_page(page, "13")


class ConnectorTest(unittest.TestCase):
    def test_metadata_gate_replay_and_real_intakes(self):
        with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(
            ("127.0.0.1", 0), Models
        ) as server:
            data = Path(folder)
            vault = data / "private" / OWNER
            for name in ("matters", "finds"):
                (vault / name).mkdir(parents=True, exist_ok=True)
            key = vault / "invented-key"
            key.write_text("invented")
            for chat, decision in ((ALLOWED, "yes"), (BLOCKED, "no")):
                subprocess.run([CLI, "chats", OWNER, chat, "--data", str(data),
                                "--read", decision, "--category", "invented"], check=True)
            server.requests = []
            worker = threading.Thread(target=server.serve_forever)
            worker.start()
            try:
                base = f"http://127.0.0.1:{server.server_port}/v1"
                config = {
                    "person": OWNER, "endpoint": ORIGIN, "token_file": str(key),
                    "model_base": base, "model": "invented",
                    "model_key_file": str(key),
                    "transcription": {"base": base, "model": "invented", "key_file": str(key)},
                }
                (vault / "chats-userio.json").write_text(json.dumps(config))
                fake = FakeUserIO()

                def run():
                    # Each pass starts with only the vault (as a fresh process would).
                    return connector.run_pass(data, OWNER, CLI, lambda _: fake, clock=lambda: START)

                self.assertEqual(run().questions, 0)
                self.assertFalse(server.requests)
                self.assertEqual(run().questions, 1)
                self.assertFalse(fake.reads)
                self.assertFalse(fake.downloads)
                self.assertFalse(server.requests)
                self.assertEqual(run().questions, 0)
                self.assertEqual(run().questions, 0)
                state = vault / "chats-userio-cursor.json"
                state.write_text(json.dumps(json.loads(state.read_text()) | {"cursor": "10"}))  # replay both pages after restart
                self.assertEqual(run().questions, 0)
                self.assertEqual(run().questions, 0)
                self.assertEqual(fake.cursors, [None, "10", "11", "12", "10", "11"])
                self.assertEqual(fake.reads, ["text/1", "voice"])
                self.assertEqual(fake.downloads, ["voice"])
                self.assertEqual([path for path, _ in server.requests],
                                 ["/v1/chat/completions", "/v1/audio/transcriptions"])
                self.assertIn(b"Invented Sender", server.requests[0][1])
                self.assertIn(AUDIO, server.requests[1][1])
                finds = [file.read_text() for file in (vault / "finds").glob("*.md")]
                self.assertEqual(len(finds), 2)
                self.assertEqual(sum("Send the invented report." in find for find in finds), 1)
                self.assertTrue(any(f"{ORIGIN}/app/chat/{ALLOWED}?m=text%2F1" in find
                                    for find in finds))
                chats = (vault / "chats.json").read_text()
                self.assertIn(UNKNOWN, chats)
                self.assertNotIn("also unread", chats)
                self.assertIsNone(next(row["read"] for row in json.loads(chats)["chats"]
                                       if row["id"] == UNKNOWN))
                with owner_page(data) as page:
                    with page() as response:
                        html = response.read().decode()
                    self.assertEqual(html.count(f"Разрешить чтение нового чата <code>{UNKNOWN}</code>?"), 1)
                    self.assertEqual(html.count("Разрешить чтение нового чата"), 1)
                    self.assertFalse(any(mid.startswith("diagnostic") for mid in fake.reads))
                    self.assertFalse(any(b"Diagnostic body:" in body for _, body in server.requests))
                    self.assertFalse(any(b"Diagnostic body:" in file.read_bytes()
                                         for file in vault.rglob("*") if file.is_file()))
                    with page("/page/chats", {"id": UNKNOWN, "category": "invented",
                                              "action": "yes"}) as response:
                        self.assertEqual(response.code, 303)
                    with page() as response:
                        self.assertNotIn("Разрешить чтение нового чата", response.read().decode())
                    fake.pages["12"] = [event(UNKNOWN, "diagnostic", "2026-01-02T03:05:00Z")]
                    self.assertEqual(run().questions, 0)
                    self.assertEqual(run().questions, 0)  # next pass must not replay the message
                    self.assertEqual(fake.reads.count("diagnostic"), 1)
                    self.assertIn(b"Diagnostic body:", server.requests[-1][1])
                    diagnostic = [f for f in (vault / "finds").glob("*.md")
                                  if f"?m=diagnostic" in f.read_text()]
                    self.assertEqual(len(diagnostic), 1)
                    self.assertIn("Send the invented report.", diagnostic[0].read_text())
                    print("Diagnostic: page questions=1; pre-consent body files=0, reads=0; "
                          "post-consent diagnostic finds=1.")
            finally:
                server.shutdown()
                worker.join()


    def test_only_new_events_and_five_questions_per_day_across_restarts(self):
        with tempfile.TemporaryDirectory() as folder:
            data = Path(folder)
            vault = data / "private" / OWNER
            (vault / "matters").mkdir(parents=True)
            (vault / "finds").mkdir()
            (vault / "chats-userio.json").write_text(json.dumps({
                "person": OWNER, "endpoint": ORIGIN,
            }))
            fake = FakeUserIO()
            old = event("conv_old", "old", "2026-01-01T23:59:59Z")
            fake.pages["10"] = [old, *[event(f"conv_new_{i}", str(i)) for i in range(6)]]
            fake.pages["11"] = []

            def run(now=START):
                return connector.run_pass(data, OWNER, CLI, lambda _: fake, clock=lambda: now)

            self.assertEqual(run().questions, 0)
            self.assertEqual(run().questions, 5)
            self.assertEqual(run().questions, 0)
            chats = vault / "chats.json"
            self.assertEqual(len(json.loads(chats.read_text())["chats"]), 5)
            self.assertNotIn("conv_old", chats.read_text())
            self.assertEqual(run(START.replace(day=3)).questions, 1)
            self.assertEqual(len(json.loads(chats.read_text())["chats"]), 6)
            self.assertFalse(fake.reads)
            self.assertFalse(fake.downloads)


if __name__ == "__main__":
    unittest.main()
