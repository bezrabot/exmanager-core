"""Fake UserIO, fake models, real private vault and intake commands."""

import base64
import json
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import chats_from_userio as connector

CLI = sys.argv.pop()
OWNER = "invented-owner"
ALLOWED = "conv_invented_allowed"
UNKNOWN = "conv_invented_unknown"
BLOCKED = "conv_invented_blocked"
AUDIO = b"OggS invented recording"
ORIGIN = "https://userio.invalid"


def event(chat, mid):
    return {"name": "message.received", "data": {
        "conversation_id": chat, "message_id": mid, "sender": "Invented Sender",
        "source": "telegram", "account_ref": "telegram:123",
        "received_at": "2026-01-02T03:04:05.321Z",
    }}


class FakeUserIO:
    def __init__(self):
        self.cursors = []
        self.reads = []
        self.downloads = []
        self.pages = {
            "10": [event(UNKNOWN, "unread"), event(UNKNOWN, "also unread")],
            "11": [event(ALLOWED, "text/1"), event(BLOCKED, "blocked"),
                   event(ALLOWED, "voice"), event(ALLOWED, "text/1")],
        }

    def poll(self, cursor):
        self.cursors.append(cursor)
        rows = self.pages.get(cursor, [])
        return {"resultType": "complete", "events": rows, "hasMore": False,
                "truncated": False, "cursor": {None: "10", "10": "11"}.get(cursor, "12")}

    def call(self, tool, args):
        mid = args["message_id"]
        if tool == "userio.channels.read":
            assert args == {"channel": "telegram", "message_id": mid, "include_images": False}
            assert mid in ("text/1", "voice"), "fetched a chat without consent"
            self.reads.append(mid)
            return {"ok": True, "message": {
                "message_id": mid, "conversation_id": ALLOWED, "direction": "incoming",
                "source": "telegram", "body": "I will send the invented report.",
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


class DecisionsTest(unittest.TestCase):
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
                    return connector.run_pass(data, OWNER, CLI, lambda _: fake)

                self.assertEqual(run().questions, 0)
                self.assertFalse(server.requests)
                self.assertEqual(run().questions, 1)
                self.assertFalse(fake.reads)
                self.assertFalse(fake.downloads)
                self.assertFalse(server.requests)
                self.assertEqual(run().questions, 0)
                self.assertEqual(run().questions, 0)
                state = vault / "chats-userio-cursor.json"
                state.write_text(json.dumps("10"))  # replay both pages after restart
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
            finally:
                server.shutdown()
                worker.join()


if __name__ == "__main__":
    unittest.main()
