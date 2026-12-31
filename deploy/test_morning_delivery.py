import json
import unittest
from datetime import datetime, timezone
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import AsyncMock, Mock

from morning_delivery import post_morning

NOW = datetime(2026, 12, 31, 4, tzinfo=timezone.utc)
PERSON = "invented-owner"
CHAT = "conv_invented_test"
CONFIG = {
    "person": PERSON, "timezone": "Europe/Moscow", "endpoint": "https://userio.invalid",
    "token_file": "/private/token", "account_ref": "telegram:123",
    "conversation_id": CHAT,
}
MESSAGE = {"id": "invented-matter", "voice": 0, "text": "Test morning."}


class TestChat(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.home = Path(directory.name)
        (self.home / "morning-delivery.json").write_text(json.dumps(CONFIG))
        self.view = AsyncMock(return_value={"person": PERSON, "matters": []})
        self.copy = Mock(return_value=MESSAGE)
        self.draft = {"id": "test-draft", "conversation_id": CHAT, "body": MESSAGE["text"]}
        self.calls = []
        self.prepared = dict(self.draft)
        self.chat = {"id": CHAT, "source": "telegram", "account_ref": CONFIG["account_ref"],
                     "conversation_kind": "direct"}
        self.sent = False
        self.lost = False

    def connector(self, config, name, args):
        self.calls.append(name)
        self.assertEqual(config["account_ref"], CONFIG["account_ref"])
        if name == "userio.messenger.capabilities":
            return {"operations": {"reply": {"supported": True, "allowed": True}}}
        if name == "userio.channels.read":
            self.assertEqual(args, {"chat_id": CHAT, "history_limit": 1, "include_images": False})
            return {"ok": True, "chat": self.chat}
        if name == "userio.messages.prepare":
            self.assertEqual(args["conversation_id"], CHAT)
            self.assertEqual(args["text"], MESSAGE["text"])
            return {"ok": True, "conversation_id": self.prepared.get("conversation_id"),
                    "draft_id": self.prepared.get("id"), "body": self.prepared.get("body"),
                    "expected_attachments": self.prepared.get("attachment_upload_ids", [])}
        if name == "userio.messages.send":
            self.assertFalse(self.sent)
            self.assertEqual(args, {"draft_id": "test-draft", "confirm": True,
                                    "expected_text": MESSAGE["text"], "expected_chat_id": CHAT,
                                    "expected_attachments": []})
            self.sent = True
            if self.lost:
                raise TimeoutError
            return {"ok": True, "draft": {**self.draft, "sent": True, "receipt": "telegram:test"}}
        if name == "userio.draft.status":
            return {"ok": True, "draft": {
                **self.draft, "status": "approved", "receipt": "telegram:test",
            }}
        self.fail(f"Unexpected tool {name}")

    async def deliver(self):
        return await post_morning(self.view, self.home, NOW, self.copy, self.connector)

    async def test_exact_test_chat_gets_one_message(self):
        self.assertTrue(await self.deliver())
        self.assertFalse(await self.deliver())
        self.assertEqual(self.calls.count("userio.messages.send"), 1)

    async def test_wrong_chat_or_changed_copy_is_never_sent(self):
        for changed in ({"conversation_id": "conv_invented_other"}, {"body": "Changed."}):
            self.prepared = {**self.draft, **changed}
            with self.assertRaises(RuntimeError):
                await self.deliver()
        self.assertFalse(self.sent)

    async def test_group_or_wrong_account_is_never_prepared(self):
        original = self.chat
        for changed in ({"conversation_kind": "group"}, {"account_ref": "telegram:456"}):
            self.chat = {**original, **changed}
            with self.assertRaises(RuntimeError):
                await self.deliver()
        self.assertNotIn("userio.messages.prepare", self.calls)

    async def test_wrong_sign_in_does_not_contact_userio(self):
        self.view.return_value["person"] = "invented-other"
        with self.assertRaises(ValueError):
            await self.deliver()
        self.assertEqual(self.calls, [])

    async def test_lost_send_is_read_back_without_a_second_send(self):
        self.lost = True
        with self.assertRaises(TimeoutError):
            await self.deliver()
        self.assertTrue(await self.deliver())
        self.assertFalse(await self.deliver())
        self.assertEqual(self.calls.count("userio.messages.send"), 1)
        self.assertEqual(self.calls.count("userio.draft.status"), 1)
