"""Fake UserIO recorder and model; real meeting intake and vault."""

import io
import json
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import calls_from_userio as connector
from test_calls_from_userio import ACCOUNT, MID, ORIGIN, PERSON, SOURCE, TEXT, meeting

transcript = f"Track 1 at 0s: {TEXT}"
model_requests = []
userio_requests = []


class Model(BaseHTTPRequestHandler):
    def do_POST(self):
        message = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        model_requests.append((self.path, message["messages"][1]["content"]))
        answer = json.dumps({"promises": [{"text": "send the draft", "quote": transcript}]})
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps({"choices": [{"message": {"content": answer}}]}).encode())


def fake_userio(request):
    payload = json.loads(request.data)
    userio_requests.append((request.full_url, payload["params"]["name"],
                            payload["params"]["arguments"]))
    response = {"result": {"structuredContent": meeting()}}
    return io.BytesIO(json.dumps(response).encode())


with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(("127.0.0.1", 0), Model) as model:
    data = Path(folder)
    vault = data / "private" / PERSON
    other = data / "private" / "invented-other"
    for private in (vault, other):
        for name in ("matters", "finds"):
            (private / name).mkdir(parents=True)
    key = vault / "invented-token"
    key.write_text("invented")
    base = f"http://127.0.0.1:{model.server_port}"
    (vault / "calls-userio.json").write_text(json.dumps({
        "person": PERSON, "endpoint": ORIGIN, "token_file": str(key),
        "userio_owner": ACCOUNT, "userio_stt_verified": True,
        "meetings": {MID: {"participants_consented": True}},
        "model_base": base, "model": "fixture",
    }))
    worker = threading.Thread(target=model.serve_forever)
    worker.start()
    https_url = connector.https_url
    try:
        # Only the invented loopback model bypasses HTTPS validation in this fixture.
        with (patch.object(connector, "https_url", side_effect=lambda url, **kw:
                           base if url == base else https_url(url, **kw)),
              patch.object(connector.userio_reader, "fetch", side_effect=fake_userio)):
            assert connector.run_pass(data, PERSON, sys.argv[1]) == (1, 0, 0)
            next(vault.glob(".calls-userio-done-*")).rmdir()  # crash before receipt
            assert connector.run_pass(data, PERSON, sys.argv[1]) == (1, 0, 0)
            assert connector.run_pass(data, PERSON, sys.argv[1]) == (0, 0, 0)
        assert userio_requests == [(ORIGIN + "/mcp", "userio.meetings.telemost.get",
                                    {"meeting_id": MID})] * 2
        assert model_requests == [("/chat/completions", transcript)]
        find, = (vault / "finds").glob("*.md")
        content = find.read_text()
        assert "send the draft" in content and SOURCE in content
        assert not list((vault / "matters").glob("*.md"))
        assert not list((other / "finds").glob("*.md"))
    finally:
        model.shutdown()
        worker.join()
