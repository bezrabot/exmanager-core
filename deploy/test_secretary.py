"""Secretary pass tests over a fake UserIO, a fake model and a fake MCP."""

import asyncio
import base64
import io
import json
import os
import unittest
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
from unittest.mock import Mock, patch
from urllib.error import HTTPError, URLError

import secretary
from morning_delivery import post_morning

PERSON = "invented-secretary"
CHAT = "conv_invented_test"
OTHER_CHAT = "conv_invented_other"
ACCOUNT = "telegram:123"
CONFIG = {
    "person": PERSON, "timezone": "Europe/Moscow", "endpoint": "https://userio.invalid",
    "token_file": "/private/token", "model_base": "https://model.invalid/v1",
    "model": "invented-model", "model_key_file": "/private/model-key",
    "transcription": {"base": "https://speech.invalid/v1", "model": "invented-speech",
                      "key_file": "/private/speech-key"},
    "chats": [{"conversation_id": CHAT, "account_ref": ACCOUNT}],
}
TEXT_MESSAGE = {"message_id": f"{ACCOUNT}|peer:10", "direction": "incoming", "outgoing": False,
                "received_at": 1798766400, "body": "Позвони маме завтра"}
VOICE_MESSAGE = {"message_id": f"{ACCOUNT}|456:11", "direction": "incoming", "outgoing": False,
                 "received_at": 1798766460,
                 "attachments": [{"idx": 0, "attachment_index": 1, "kind": "voice", "content_type": "audio/ogg"}]}
OUTGOING = {"message_id": f"{ACCOUNT}|peer:12", "direction": "outgoing", "outgoing": True,
            "received_at": 1798766470, "body": "mine"}
AUDIO = b"invented-ogg-bytes"
TRANSCRIPT = "тестовое голосовое сообщение"
MODEL_OK = json.dumps({"matter": {"title": "Позвонить маме", "due": "2027-01-01"},
                       "close": [], "reply": "Записал: позвонить маме 1 января."}, ensure_ascii=False)
REPLY_TEXT = "Записал: позвонить маме завтра."


def flat_prepare(draft):
    """The shape UserIO answers messages.prepare with."""
    return {"ok": True, "conversation_id": draft["conversation_id"], "draft_id": draft["id"],
            "body": draft["body"], "status": "proposed", "expected_attachments": []}


class TestChat(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.home = Path(directory.name)
        (self.home / "secretary.json").write_text(json.dumps(CONFIG))
        self.chat = {"id": CHAT, "source": "telegram", "account_ref": ACCOUNT,
                     "conversation_kind": "direct"}
        self.messages = []
        self.mcp_calls = []
        self.matters = [{"id": "m1", "title": "Старое дело", "state": "open", "due": None}]
        self.model_answers = [MODEL_OK]
        self.model_calls = []
        self.media = {"content": {"dataBase64": base64.b64encode(AUDIO).decode()}}
        self.drafts = {}
        self.by_request = {}
        self.diag_seen = set()
        self.failed_reads = False
        self.closed = False
        self._chat_of_read = CHAT

    # ---- fakes

    def userio(self, name, args):
        if name == "userio.channels.read":
            if self.failed_reads:
                raise RuntimeError("UserIO request did not complete")
            self.assertEqual(args["chat_id"], self._chat_of_read)
            return {"ok": True, "chat": dict(self.chat, id=args["chat_id"])}
        if name == "userio.messenger.history":
            if self.failed_reads:
                raise RuntimeError("UserIO request did not complete")
            return {"ok": True, "account_ref": ACCOUNT, "conversation_id": self._chat_of_read,
                    "messages": list(self.messages)}
        if name == "userio.diagnostic.get":
            self.assertEqual(args["conversation_id"], self._chat_of_read)
            return {"ok": True, "conversation": {"id": args["conversation_id"], "source": "diagnostic",
                                                 "account_ref": "diagnostic"},
                    "messages": list(self.messages)}
        if name == "userio.diagnostic.message":
            self.assertEqual(args["direction"], "outgoing")
            self.assertTrue(args["request_id"].startswith("exmanager-secretary-"))
            self.diag_replies = getattr(self, "diag_replies", 0) + 1
            self.diag_seen.add(args["request_id"])
            self.diag_body = args["body"]
            return {"ok": True, "duplicate": self.diag_replies > 1,
                    "request_id": args["request_id"]}
        if name == "userio.messenger.capabilities":
            return {"operations": {"reply": {"supported": True, "allowed": True}}}
        if name == "userio.messenger.media":
            self.assertEqual(args["account_ref"], ACCOUNT)
            self.assertEqual(args["conversation_id"], CHAT)
            self.assertEqual(args["attachment_index"], 1)
            return dict(self.media, account_ref=ACCOUNT, conversation_id=CHAT,
                        source={"message_id": args["message_id"]})
        if name == "userio.messages.prepare":
            request_id = args["request_id"]
            if request_id in self.by_request:
                if self.by_request[request_id]["body"] != args["text"]:
                    raise RuntimeError("UserIO tool failed")  # as UserIO does
                return flat_prepare(self.by_request[request_id])
            draft = {"id": f"draft-{len(self.by_request)}", "conversation_id": args["conversation_id"],
                     "body": args["text"]}
            self.by_request[request_id] = draft
            self.drafts[draft["id"]] = draft
            return flat_prepare(draft)
        if name == "userio.messages.send":
            draft = self.drafts[args["draft_id"]]
            self.assertEqual(args["expected_text"], draft["body"])
            self.assertEqual(args["expected_chat_id"], draft["conversation_id"])
            return {"ok": True, "draft": {**draft, "sent": True, "receipt": "telegram:test"}}
        if name == "userio.draft.status":
            return {"ok": True, "draft": {**self.drafts[args["draft_id"]],
                                          "status": "approved", "receipt": "telegram:test"}}
        self.fail(f"Unexpected tool {name}")

    async def mcp(self, name, args):
        self.mcp_calls.append((name, args))
        if name == "list_matters":
            return {"person": PERSON, "matters": list(self.matters)}
        if name == "add_matter":
            self.matters.append({"id": f"m{len(self.matters)}", "title": args["title"],
                                 "state": "open", "due": args.get("due")})
            return {"ok": True}
        if name == "change_matter":
            self.assertEqual(args["state"], "done")
            self.closed = True
            return {"ok": True}
        self.fail(f"Unexpected MCP tool {name}")

    def model(self, config, system, user):
        self.model_calls.append(user)
        self.assertIn("Сообщение: ", user)
        return self.model_answers.pop(0)

    async def one_pass(self, **config_changes):
        if "chat_of_read" in config_changes:
            self._chat_of_read = config_changes["chat_of_read"]
        return await secretary.run_pass(self.home, self.mcp_factory, self.userio,
                                        self.model, data=self.home / "data",
                                        now=datetime(2027, 1, 1, 22, tzinfo=timezone.utc),
                                        binary=Path(os.environ.get("EXMANAGER_TEST_BINARY", "unused")))

    def mcp_factory(self, home):
        self.assertEqual(home, self.home)
        return self.mcp_cm()

    def mcp_cm(self):
        outer = self

        class _CM:
            async def __aenter__(self):
                return outer.mcp

            async def __aexit__(self, *exc):
                return False
        return _CM()

    # ---- helpers

    def claims(self):
        folder = self.home / "secretary-claims"
        return [json.loads(p.read_text()) for p in sorted(folder.glob("*.json"))] if folder.is_dir() else []

    def state(self):
        return json.loads((self.home / "secretary-state.json").read_text())



class TestCounterpartyPhone(TestChat):
    def setUp(self):
        super().setUp()
        self.target = "conv_invented_counterparty"
        self.peer = "456"
        self.chat["peer_id"] = self.peer
        self.letter = {
            "id": "m1", "reason": "ask:2026-12-29", "to": "invented-doer",
            "confirm_by": PERSON, "due": 1,
            "text": "Подскажите, когда ждать вымышленную посылку?\nСпасибо!",
        }
        (self.home / "counterparty-reminders.json").write_text(json.dumps({
            "person": PERSON, "account_ref": ACCOUNT, "endpoint": CONFIG["endpoint"],
            "token_file": CONFIG["token_file"], "secretary_chat": CHAT,
            "watcher_peer_id": self.peer, "chats": {"invented-doer": self.target},
        }))
        self.sent = []
        self.recorded = False

    def telegram(self, number, text, *, reply_to="", outgoing=False, author=None, edited_at=0):
        self.messages.append({
            "source": {"channel": "telegram", "conversation_kind": "direct", "peer_id": self.peer,
                       "conversation_id": CHAT, "account_ref": ACCOUNT,
                       "message_id": f"{ACCOUNT}|{self.peer}:{number}", "provider_message_id": str(number),
                       "reply_to_provider_message_id": reply_to,
                       "direction": "outgoing" if outgoing else "incoming"},
            "author": {"id": author or (ACCOUNT.split(":")[1] if outgoing else self.peer)},
            "text": text, "at": 1798766400 + number, "edited_at": edited_at, "media": [],
        })

    def userio(self, name, args):
        if name == "userio.channels.read" and args["chat_id"] == self.target:
            return {"ok": True, "chat": dict(self.chat, id=self.target, peer_id="789")}
        if name == "userio.draft.status":
            draft = self.by_request.get(args["request_id"])
            return {"ok": True, "draft": draft or {"state": "absent"}}
        if name == "userio.messages.prepare":
            result = super().userio(name, args)
            self.drafts[result["draft_id"]].update(status="proposed", attachment_upload_ids=[])
            return result
        if name == "userio.messages.send":
            result = super().userio(name, args)
            draft = self.drafts[args["draft_id"]]
            self.assertEqual(args["expected_attachments"], [])
            self.assertIs(args["confirm"], True)
            self.assertEqual(draft["status"], "proposed")
            self.sent.append((draft["conversation_id"], draft["body"]))
            draft.update(status="approved", receipt="telegram:test")
            if draft["conversation_id"] == CHAT:
                self.telegram(len(self.messages) + 10, draft["body"], outgoing=True)
            return result
        return super().userio(name, args)

    async def mcp(self, name, args):
        if name == "what_to_say_now":
            self.assertIs(args["counterparty_drafts"], True)
            return {"person": PERSON, "drafts": [] if self.recorded else [dict(self.letter)]}
        if name == "occasion":
            if args["action"] == "claim":
                return {"speak": True}
            self.assertEqual(args["action"], "said")
            self.assertEqual(args["to"], self.letter["to"])
            self.assertEqual(args["text"], self.letter["text"])
            self.recorded = True
            return {"recorded": True}
        return await super().mcp(name, args)

    async def ask_once(self):
        await self.one_pass()
        await self.one_pass()  # silence is not consent and must not repeat the question
        [(chat, question)] = self.sent
        self.assertEqual(chat, CHAT)
        self.assertIn(f"Получатель: {self.letter['to']}. Чат: {self.target}.", question)
        self.assertIn(f"\n{self.letter['text']}\n", question)
        self.assertIn("«да»", question)
        self.assertFalse(self.recorded)
        self.assertEqual(self.model_calls, [])

    async def test_reply_yes_sends_the_exact_letter_once(self):
        await self.ask_once()
        self.telegram(11, "да", reply_to="10")
        await self.one_pass()
        await self.one_pass()
        self.assertEqual(self.sent[1:], [(self.target, self.letter["text"])])
        self.assertTrue(self.recorded)
        self.assertEqual(self.model_calls, [])

    async def test_first_reply_other_than_yes_skips_even_if_yes_follows(self):
        await self.ask_once()
        self.telegram(11, "да, но позже", reply_to="10")
        self.telegram(12, "да", reply_to="10")
        await self.one_pass()
        await self.one_pass()
        self.assertEqual(len(self.sent), 1)
        self.assertFalse(self.recorded)
        self.assertEqual(self.model_calls, [])

    async def test_old_question_cannot_authorize_an_edited_letter(self):
        await self.ask_once()
        self.letter["text"] = "Новый текст."
        self.telegram(11, "да", reply_to="10")
        await self.one_pass()
        self.assertEqual([chat for chat, _ in self.sent], [CHAT, CHAT])
        self.assertIn("\nНовый текст.\n", self.sent[-1][1])
        self.assertFalse(self.recorded)
        self.assertEqual(self.model_calls, [])

class TestSecretaryPass(TestChat):
    async def test_text_message_becomes_matter_and_reply(self):
        self.messages = [TEXT_MESSAGE]
        outcome = await self.one_pass()
        self.assertIn("answered 1", outcome)
        self.assertEqual(self.mcp_calls[1], ("add_matter", {
            "title": "Позвонить маме", "due": secretary.parse_due("2027-01-01"),
            "source": TEXT_MESSAGE["message_id"]}))
        self.assertEqual(len(self.drafts), 1)
        note = self.claims()[0]
        self.assertEqual(note["state"], "sent")
        self.assertEqual(note["kind"], "text")

    async def test_same_message_is_never_answered_twice(self):
        self.messages = [TEXT_MESSAGE]
        await self.one_pass()
        outcome = await self.one_pass()
        self.assertIn("answered 0", outcome)
        self.assertEqual(len(self.drafts), 1)
        self.assertEqual(len(self.claims()), 1)

    async def test_cursor_advances_past_seen_messages(self):
        self.messages = [TEXT_MESSAGE, OUTGOING]
        await self.one_pass()
        self.assertEqual(self.state()["chats"][CHAT]["cursor"], OUTGOING["received_at"])

    @unittest.skipUnless(os.environ.get("EXMANAGER_TEST_BINARY"), "requires a built exmanager-mcp")
    async def test_voice_pass_handles_transcript_as_text_and_keeps_original_when_offline(self):
        answer = json.loads(MODEL_OK)
        answer["close"] = ["m1"]
        self.model_answers = [json.dumps(answer)]
        requests = []

        class Speech(BaseHTTPRequestHandler):
            def do_POST(self):
                body = self.rfile.read(int(self.headers["Content-Length"]))
                requests.append((self.path, self.headers["Authorization"], body))
                self.send_response(200)
                self.end_headers()
                self.wfile.write(json.dumps({"text": TRANSCRIPT}).encode())

            def log_message(self, *args):
                pass

        vault = self.home / "data" / "private" / PERSON
        for folder in ("finds", "matters"):
            (vault / folder).mkdir(parents=True)
        key = self.home / "speech-key"
        key.write_text("invented-key")
        with HTTPServer(("127.0.0.1", 0), Speech) as server:
            # Inject the loopback test route after validating the production config.
            config = secretary.load_config(self.home)
            config["transcription"] = dict(config["transcription"], key_file=str(key),
                                           base=f"http://127.0.0.1:{server.server_port}/v1")
            worker = Thread(target=server.serve_forever)
            worker.start()
            try:
                # A caption does not make an attached voice message a text request.
                self.messages = [dict(VOICE_MESSAGE, body="Голосовое сообщение")]
                with patch.object(secretary, "load_config", return_value=config):
                    first = await self.one_pass()
                    duplicate = await self.one_pass()
            finally:
                await asyncio.to_thread(server.shutdown)
                worker.join()

        self.messages = [dict(VOICE_MESSAGE, message_id=f"{ACCOUNT}|456:13",
                              received_at=VOICE_MESSAGE["received_at"] + 1)]
        with patch.object(secretary, "load_config", return_value=config):
            offline = await self.one_pass()

        self.assertIn("answered 1", first)
        self.assertIn("answered 0", duplicate)
        self.assertIn("kept without a matter 1", offline)
        self.assertEqual(len(self.model_calls), 1)
        self.assertIn(f"Сообщение: {TRANSCRIPT}", self.model_calls[0])
        self.assertEqual([(name, args) for name, args in self.mcp_calls if name != "list_matters"], [
            ("add_matter", {"title": answer["matter"]["title"],
                            "due": secretary.parse_due("2027-01-01"),
                            "source": VOICE_MESSAGE["message_id"]}),
            ("change_matter", {"id": "m1", "state": "done"}),
        ])
        self.assertEqual(list((vault / "finds").glob("*.md")), [])
        self.assertEqual(list((vault / "matters").glob("*.md")), [])
        recordings = list((vault / "recordings").glob("*/recording.ogg"))
        self.assertEqual([entry.read_bytes() for entry in recordings], [AUDIO, AUDIO])
        self.assertIn(CONFIG["endpoint"] +
                      f"/v1/conversations/{CHAT}/media/telegram%3A123%7C456%3A11/raw?attachment_index=1",
                      [(entry.parent / "source").read_text() for entry in recordings])
        self.assertEqual(len(requests), 1)
        self.assertEqual(requests[0][:2], ("/v1/audio/transcriptions", "Bearer invented-key"))
        self.assertIn(AUDIO, requests[0][2])
        self.assertEqual(len(self.drafts), 2)
        success, failure = list(self.drafts.values())
        self.assertEqual(success["body"], answer["reply"])
        self.assertIn("Расшифровать", failure["body"])
        self.assertIn("сохранил", failure["body"])
        self.assertEqual(failure["conversation_id"], CHAT)
        self.assertEqual({note["state"] for note in self.claims()}, {"sent"})

    async def test_model_failure_says_no_matter_and_does_not_promise_retry(self):
        self.messages = [TEXT_MESSAGE]
        self.model = Mock(side_effect=RuntimeError("model down"))
        outcome = await self.one_pass()
        self.assertIn("kept without a matter 1", outcome)
        self.assertEqual(self.mcp_calls, [("list_matters", {})])
        body = list(self.drafts.values())[0]["body"]
        self.assertIn("Дело не создано", body)
        self.assertNotIn("позже", body)
        self.assertIn("answered 0", await self.one_pass())
        self.assertEqual(self.model.call_count, 1)

    async def test_unusable_model_json_answers_that_the_message_is_kept(self):
        self.messages = [TEXT_MESSAGE]
        self.model_answers = ["не json вовсе"]
        outcome = await self.one_pass()
        self.assertIn("kept without a matter 1", outcome)
        self.assertEqual(self.mcp_calls, [("list_matters", {})])

    async def test_mcp_failure_answers_nothing_and_keeps_the_message_unclaimed(self):
        self.messages = [TEXT_MESSAGE]

        async def broken(name, args):
            if name == "list_matters":
                raise RuntimeError("MCP tool list_matters did not complete")
            return await self.mcp(name, args)
        self.mcp = broken
        with self.assertRaises(Exception):
            await self.one_pass()
        self.assertEqual(self.drafts, {})
        self.assertEqual(self.claims(), [])

    async def test_closed_matter_follows_the_model(self):
        self.messages = [TEXT_MESSAGE]
        self.model_answers = [json.dumps({"matter": None, "close": ["m1"], "reply": "Закрыл."})]
        await self.one_pass()
        self.assertTrue(self.closed)
        self.assertEqual(self.mcp_calls[1], ("change_matter", {"id": "m1", "state": "done"}))

    async def test_unknown_close_ids_are_dropped(self):
        self.messages = [TEXT_MESSAGE]
        self.model_answers = [json.dumps({"matter": None, "close": ["nope"], "reply": "Закрыл."})]
        await self.one_pass()
        self.assertFalse(self.closed)
        self.assertEqual(self.mcp_calls, [("list_matters", {})])

    async def test_only_the_configured_chat_is_polled(self):
        self.messages = [TEXT_MESSAGE]
        config = dict(CONFIG, chats=[{"conversation_id": OTHER_CHAT, "account_ref": ACCOUNT}])
        (self.home / "secretary.json").write_text(json.dumps(config))
        self._chat_of_read = OTHER_CHAT
        outcome = await self.one_pass()
        self.assertIn("answered 1", outcome)
        sent = list(self.drafts.values())[0]
        self.assertEqual(sent["conversation_id"], OTHER_CHAT)

    async def test_diagnostic_talk_survives_first_route_http_429(self):
        self.messages = [dict(TEXT_MESSAGE, body="Привет, как настроение?")]
        key = self.home / "invented-key"
        key.write_text("invented-bearer")
        routes = [dict(model_base=f"https://{host}.invalid/v1", model=host,
                       model_key_file=str(key)) for host in ("limited", "backup")]
        config = {k: v for k, v in CONFIG.items() if k not in routes[0]}
        config.update(model_routes=routes, chats=[{"conversation_id": CHAT, "diagnostic": True}])
        (self.home / "secretary.json").write_text(json.dumps(config))
        reply = "Привет! Рад тебя слышать."
        visited = []

        def fetch(request, timeout):
            request_body = json.loads(request.data)
            visited.append(request_body)
            if request_body["model"] == "limited":
                raise HTTPError(request.full_url, 429, "invented-provider-detail", {}, None)
            answer = {"reply": reply, "matter": None, "close": []}
            return io.BytesIO(json.dumps({"choices": [{"message": {
                "content": json.dumps(answer),
            }}]}).encode())

        self.model = secretary.ask_model
        with patch.object(secretary, "_fetch", fetch), self.assertLogs("secretary", "WARNING") as logs:
            outcome = await self.one_pass()
        self.assertIn("answered 1", outcome)
        self.assertEqual(self.diag_body, reply)
        self.assertEqual(self.mcp_calls, [("list_matters", {})])
        self.assertEqual([body["model"] for body in visited], ["limited", "backup"])
        prompt = visited[1]["messages"]
        self.assertIn("2027-01-02", prompt[1]["content"])
        self.assertIn("Europe/Moscow", prompt[1]["content"])
        self.assertIn("обычный разговор", prompt[0]["content"].lower())
        self.assertIn("429", "\n".join(logs.output))
        self.assertNotIn("invented-provider-detail", "\n".join(logs.output))

    async def test_rest_command_pauses_morning_until_local_date_and_can_end_early(self):
        (self.home / "morning-delivery.json").write_text(json.dumps({
            **CONFIG, "conversation_id": CHAT, "account_ref": ACCOUNT,
        }))
        compose = Mock(return_value={"id": "m1", "text": "«Собрать макет»."})

        async def deliver(now):
            return await post_morning(self.mcp, self.home, now, compose,
                                      lambda _, name, args: self.userio(name, args))

        self.messages = [dict(TEXT_MESSAGE, body="Отдыхаю до 5.")]
        await self.one_pass()
        self.assertIn("05.01.2027", next(iter(self.drafts.values()))["body"])
        self.assertFalse(await deliver(datetime(2027, 1, 4, 4, tzinfo=timezone.utc)))
        compose.assert_not_called()
        self.assertTrue(await deliver(datetime(2027, 1, 5, 4, tzinfo=timezone.utc)))

        self.messages.append(dict(TEXT_MESSAGE, message_id="pause-again",
                                  received_at=TEXT_MESSAGE["received_at"] + 1,
                                  body="Отдыхаю до 2027-01-09"))
        await self.one_pass()
        morning = datetime(2027, 1, 6, 4, tzinfo=timezone.utc)
        self.assertFalse(await deliver(morning))
        self.messages.append(dict(TEXT_MESSAGE, message_id="resume",
                                  received_at=TEXT_MESSAGE["received_at"] + 2,
                                  body="Закончить отдых"))
        await self.one_pass()
        self.assertIn("возобнов", list(self.drafts.values())[-1]["body"].lower())
        compose.return_value = {"id": "m2", "text": "«Покрасить макет»."}
        self.assertTrue(await deliver(morning))
        self.assertEqual(self.model_calls, [])
        self.assertTrue(all(name == "list_matters" for name, _ in self.mcp_calls))

    async def test_diagnostic_chat_gets_one_deduplicated_answer(self):
        self.messages = [TEXT_MESSAGE]
        config = dict(CONFIG, chats=[{"conversation_id": CHAT, "diagnostic": True}])
        (self.home / "secretary.json").write_text(json.dumps(config))
        outcome = await self.one_pass()
        self.assertIn("answered 1", outcome)
        self.assertEqual(self.diag_replies, 1)
        self.assertEqual(self.mcp_calls[1], ("add_matter", {
            "title": "Позвонить маме", "due": secretary.parse_due("2027-01-01"),
            "source": TEXT_MESSAGE["message_id"]}))
        # the same message again: the claim holds, nothing is sent twice
        outcome = await self.one_pass()
        self.assertIn("answered 0", outcome)
        self.assertEqual(self.diag_replies, 1)

    async def test_telegram_reply_capability_is_checked(self):
        self.messages = [TEXT_MESSAGE]
        original = self.userio

        def denied(name, args):
            if name == "userio.messenger.capabilities":
                return {"operations": {"reply": {"supported": True, "allowed": False}}}
            return original(name, args)
        self.userio = denied
        outcome = await self.one_pass()
        self.assertIn("answered 0", outcome)
        self.assertEqual(self.drafts, {})
    async def test_a_group_or_foreign_chat_is_never_answered(self):
        self.messages = [TEXT_MESSAGE]
        self.chat = {"id": CHAT, "source": "telegram", "account_ref": "telegram:999",
                     "conversation_kind": "group"}
        outcome = await self.one_pass()
        self.assertEqual(self.drafts, {})
        self.assertIn("answered 0", outcome)

    async def test_history_is_skipped_without_start_at(self):
        self.messages = [TEXT_MESSAGE]
        state = {"chats": {CHAT: {"cursor": TEXT_MESSAGE["received_at"]}}}
        (self.home / "secretary-state.json").write_text(json.dumps(state))
        outcome = await self.one_pass()
        self.assertIn("answered 0", outcome)

    async def test_start_at_answers_the_waiting_messages(self):
        self.messages = [TEXT_MESSAGE]
        config = dict(CONFIG)
        config["chats"] = [dict(CONFIG["chats"][0], start_at=TEXT_MESSAGE["received_at"] - 1)]
        (self.home / "secretary.json").write_text(json.dumps(config))
        outcome = await self.one_pass()
        self.assertIn("answered 1", outcome)

    async def test_read_failure_keeps_the_chat_for_the_next_pass(self):
        self.messages = [TEXT_MESSAGE]
        self.failed_reads = True
        outcome = await self.one_pass()
        self.assertIn("failed 1", outcome)
        self.assertEqual(self.drafts, {})

    async def test_interrupted_claim_is_reconciled_and_answered_once(self):
        self.messages = [TEXT_MESSAGE]
        await self.one_pass()
        # simulate a crash after claiming but before marking the receipt
        note = json.loads((self.home / "secretary-claims").glob("*.json").__iter__().__next__().read_text())
        note["state"] = "claimed"
        entry = next((self.home / "secretary-claims").glob("*.json"))
        entry.write_text(json.dumps(note))
        (self.home / "secretary-state.json").unlink()
        outcome = await self.one_pass()
        self.assertIn("answered 0", outcome)
        self.assertEqual(len(self.drafts), 1)  # the delivered draft was confirmed, not sent again
        self.assertEqual(self.claims()[0]["state"], "sent")

    async def test_released_claim_goes_out_once_with_new_content(self):
        self.messages = [TEXT_MESSAGE]
        await self.one_pass()
        entry = next((self.home / "secretary-claims").glob("*.json"))
        note = json.loads(entry.read_text())
        note["state"] = "claimed"
        note["draft_id"] = None
        entry.write_text(json.dumps(note))
        self.model_answers = [MODEL_OK]
        (self.home / "secretary-state.json").unlink()
        self.messages = []
        self._chat_of_read = CHAT
        # the batch window no longer holds the message; the requeue is dropped
        outcome = await self.one_pass()
        self.assertIn("answered 0", outcome)
        self.assertEqual(len(self.drafts), 1)


    async def test_a_lost_prepare_answer_does_not_block_the_message(self):
        self.messages = [TEXT_MESSAGE]
        real = self.userio
        lost = []

        def lose_first_prepare(name, args):
            result = real(name, args)
            if name == "userio.messages.prepare" and not lost:
                lost.append(True)
                raise RuntimeError("UserIO request did not complete")
            return result

        self.userio = lose_first_prepare
        self.model_answers = [MODEL_OK, MODEL_OK.replace('"reply": "', '"reply": "Ещё раз: ')]
        self.assertIn("failed 1", await self.one_pass(start_at=None))
        await self.one_pass()
        self.assertEqual(self.claims()[0]["state"], "sent")

    async def test_a_pass_that_dies_after_releasing_a_claim_keeps_the_message(self):
        self.messages = [TEXT_MESSAGE]
        await self.one_pass()
        entry = next((self.home / "secretary-claims").glob("*.json"))
        note = json.loads(entry.read_text())
        note["state"], note["draft_id"] = "claimed", None
        entry.write_text(json.dumps(note))

        async def broken(name, args):
            raise RuntimeError("MCP is down")

        working, self.mcp = self.mcp, broken
        with self.assertRaises(RuntimeError):
            await self.one_pass()
        self.mcp = working
        self.assertIn(TEXT_MESSAGE["message_id"], self.state()["requeue"])


class TestPureHelpers(unittest.TestCase):
    def test_parse_due_accepts_dates_only(self):
        self.assertEqual(secretary.parse_due("2027-01-01"),
                         int(datetime(2027, 1, 1, tzinfo=timezone.utc).timestamp() * 1000))
        self.assertIsNone(secretary.parse_due("завтра"))
        self.assertIsNone(secretary.parse_due("2027-13-40"))
        self.assertIsNone(secretary.parse_due(None))

    def test_incoming_messages_sort_and_skip_outgoing(self):
        batch = {"messages": [OUTGOING, VOICE_MESSAGE, TEXT_MESSAGE,
                              {"received_at": "bad"}]}
        todo, newest = secretary.incoming_messages(batch)
        self.assertEqual([m["message_id"] for m in todo],
                         [TEXT_MESSAGE["message_id"], VOICE_MESSAGE["message_id"]])
        self.assertEqual(newest, OUTGOING["received_at"])

    def test_model_json_is_parsed_strictly(self):
        good = secretary.parse_model_reply(MODEL_OK, {"m1"})
        self.assertEqual(good["title"], "Позвонить маме")
        self.assertEqual(good["reply"], "Записал: позвонить маме 1 января.")
        self.assertIsNone(secretary.parse_model_reply("[]", {"m1"}))
        self.assertIsNone(secretary.parse_model_reply('{"reply": " "}', {"m1"}))
        self.assertIsNone(secretary.parse_model_reply('{"matter": {"title": ""}, "reply": "r"}', {"m1"}))
        no_ids = secretary.parse_model_reply('{"close": ["x"], "reply": "r"}', set())
        self.assertEqual(no_ids["close"], [])

    def test_fail_open_replies_name_what_happened(self):
        self.assertIn("расшифровать", secretary.kept_reply("voice").lower())
        self.assertIn("осталось в чате", secretary.kept_reply("model").lower())
        self.assertIn("сохранил", secretary.kept_reply(None).lower())

    def test_rest_dates_are_explicit_and_unrelated_talk_is_not_a_command(self):
        today = datetime(2026, 12, 30).date()
        self.assertEqual(secretary.rest_command("Отдыхаю до 5!", today).isoformat(), "2027-01-05")
        self.assertEqual(secretary.rest_command("Я отдыхаю до 31", today).isoformat(), "2026-12-31")
        self.assertIsNone(secretary.rest_command("Маяк отдыхает до 5", today))
        for text in ("Отдыхаю до 32", "Отдыхаю до 2020-01-01", "Отдыхаю до 2027-02-31"):
            self.assertEqual(secretary.rest_command(text, today), "invalid")
        self.assertEqual(secretary.rest_command("Возобнови утренние напоминания.", today), "resume")

    def test_model_route_fallback_only_for_transient_failures(self):
        routes = list(range(2))
        cases = [
            (HTTPError("https://example.invalid", 503, "", {}, None), True),
            (TimeoutError(), True),
            (URLError(TimeoutError()), True),
            (HTTPError("https://example.invalid", 401, "", {}, None), False),
        ]
        for error, retries in cases:
            with self.subTest(error=error), patch.object(
                    secretary, "_ask_route", side_effect=[error, "backup"],
            ) as ask, self.assertLogs("secretary", "WARNING"):
                if retries:
                    self.assertEqual(secretary.ask_model({"model_routes": routes}, "s", "u"), "backup")
                else:
                    with self.assertRaises(HTTPError):
                        secretary.ask_model({"model_routes": routes}, "s", "u")
                self.assertEqual(ask.call_count, 2 if retries else 1)

    def test_config_validation(self):
        with TemporaryDirectory() as raw:
            home = Path(raw)
            self.assertIsNone(secretary.load_config(home))
            (home / "secretary.json").write_text(json.dumps(CONFIG))
            self.assertEqual(secretary.load_config(home)["person"], PERSON)
            for broken in (
                dict(CONFIG, endpoint="http://userio.invalid"),
                dict(CONFIG, chats=[]),
                dict(CONFIG, chats=[{"conversation_id": "nope", "account_ref": ACCOUNT}]),
                dict(CONFIG, chats=[{"conversation_id": CHAT, "account_ref": "smtp:1"}]),
                dict(CONFIG, transcription={"base": "http://x", "model": "m", "key_file": "/k"}),
                dict(CONFIG, model_base="https://model.invalid/v1?x=1"),
                dict(CONFIG, model_routes=[]),
                dict(CONFIG, model_routes=[{"model_base": "https://example.invalid"}]),
            ):
                (home / "secretary.json").write_text(json.dumps(broken))
                with self.assertRaises(ValueError):
                    secretary.load_config(home)

    def test_claims_and_state_carry_no_message_text(self):
        home = Path(TemporaryDirectory().name)
        home.mkdir()
        self.assertTrue(secretary.claim_message(home, "telegram:1|p:3", CHAT, "text", 5))
        note = json.loads(secretary.claim_path(home, "telegram:1|p:3").read_text())
        self.assertEqual(note, {"message_id": "telegram:1|p:3", "chat": CHAT, "kind": "text",
                                "received_at": 5, "draft_id": None, "state": "claimed"})
        self.assertFalse(secretary.claim_message(home, "telegram:1|p:3", CHAT, "text", 5))
