import unittest

from counterparty_reminders import (
    deliver_approved, explicit_yes, question, replies_by_question, request_id, validate_config,
)


class CounterpartyRemindersTest(unittest.IsolatedAsyncioTestCase):
    async def test_superseded_draft_and_retry_use_the_original_delivery(self):
        config = {
            "person": "invented-watcher", "account_ref": "telegram:123", "watcher_peer_id": "456",
            "chats": {"invented-doer": "conv_invented"},
        }
        draft = {
            "id": "invented-matter", "reason": "ask:2026-12-29",
            "text": "Подскажите, пожалуйста, когда ждать вымышленную посылку?",
            "confirm_by": config["person"], "to": "invented-doer", "due": 1,
        }
        status = {"state": "absent"}
        calls = []
        sent = []
        opened = False
        lost_book_write = True

        async def mcp(tool, args):
            nonlocal opened, lost_book_write
            if tool == "what_to_say_now":
                self.assertTrue(args["counterparty_drafts"])
                return {"person": config["person"], "drafts": [draft] if opened else []}
            self.assertEqual(tool, "occasion")
            if args["action"] == "claim":
                return {"speak": True}
            self.assertEqual(args["action"], "said")
            self.assertEqual(args["text"], draft["text"])
            if lost_book_write:
                lost_book_write = False
                raise RuntimeError("invented missing book acknowledgement")
            opened = False
            return {"recorded": True}

        def userio(tool, args):
            nonlocal status
            calls.append(tool)
            if tool == "userio.channels.read":
                self.assertEqual(args["chat_id"], "conv_invented")
                return {"ok": True, "chat": {
                    "id": "conv_invented", "source": "telegram",
                    "account_ref": "telegram:123", "conversation_kind": "direct", "peer_id": "789",
                }}
            if tool == "userio.draft.status":
                return {"ok": True, "draft": status}
            if tool == "userio.messages.prepare":
                self.assertEqual(args["text"], draft["text"])
                self.assertFalse(args.get("notify"))
                status = {"state": "present", "id": "draft_invented",
                          "conversation_id": "conv_invented", "body": args["text"],
                          "status": "proposed", "attachment_upload_ids": []}
                return {"ok": True, "draft": status}
            if tool == "userio.messages.send":
                self.assertEqual(args, {
                    "draft_id": "draft_invented", "confirm": True,
                    "expected_chat_id": "conv_invented", "expected_text": draft["text"],
                    "expected_attachments": [],
                })
                sent.append(args["expected_text"])
                status = {**status, "status": "sending"}
                raise RuntimeError("invented lost send response")
            self.assertEqual(tool, "userio.draft.reconcile_delivery")
            status = {**status, "status": "approved", "receipt": "invented-receipt"}
            return {"ok": True, "resolution": "delivered"}

        async def deliver():
            return await deliver_approved(config, mcp, userio, draft, "conv_invented")

        self.assertFalse(await deliver())
        self.assertEqual(calls, [])

        opened = True
        with self.assertRaisesRegex(RuntimeError, "book acknowledgement"):
            await deliver()
        self.assertEqual(sent, [draft["text"]])
        self.assertTrue(await deliver())
        self.assertEqual(sent, [draft["text"]])
        self.assertEqual(calls.count("userio.messages.prepare"), 1)
        self.assertEqual(calls.count("userio.draft.reconcile_delivery"), 1)


class ReminderSettingsTest(unittest.TestCase):
    def test_only_the_watchers_configured_private_chat_is_accepted(self):
        config = {"person": "invented-watcher", "endpoint": "https://userio.invalid",
                  "token_file": "/private/invented-token", "account_ref": "telegram:123",
                  "secretary_chat": "conv_invented_watcher", "watcher_peer_id": "456",
                  "chats": {"invented-doer": "conv_invented_outside"}}
        secretary = {**config, "chats": [{"conversation_id": "conv_invented_watcher",
                                         "account_ref": "telegram:123"}]}
        validate_config(config, secretary)
        for field, value in [("endpoint", "https://other.invalid"), ("person", "invented-other"),
                             ("secretary_chat", "conv_not_configured"), ("watcher_peer_id", "abc"),
                             ("account_ref", "telegram:0"), ("chats", {"invented-doer": "@invented"}),
                             ("chats", {"invented-doer": "conv_invented_watcher"})]:
            with self.subTest(field=field), self.assertRaises(ValueError):
                validate_config({**config, field: value}, secretary)

    def test_question_identifies_the_exact_text_and_destination(self):
        config = {"person": "invented-watcher", "endpoint": "https://userio.invalid",
                  "account_ref": "telegram:123", "secretary_chat": "conv_invented_watcher",
                  "watcher_peer_id": "456"}
        draft = {"id": "invented", "reason": "ask:2026-12-29", "to": "invented-doer", "text": "old"}
        key, body = question(config, draft, "conv_invented_outside")
        self.assertRegex(key, r"^[A-Za-z0-9_-]{16,80}$")
        self.assertIn("\nold\n", body)
        self.assertNotEqual(key, question(config, {**draft, "text": "new"}, "conv_invented_outside")[0])
        self.assertNotEqual(key, question(config, draft, "conv_invented_other")[0])

    def test_only_a_reply_from_the_pinned_peer_in_the_same_chat_answers(self):
        config = {"account_ref": "telegram:123", "secretary_chat": "conv_invented",
                  "watcher_peer_id": "456"}
        prompt = "Отправить письмо контрагенту? Вымышленный черновик."

        def message(number, text, *, author="456", chat="conv_invented", parent="10"):
            return {"text": text, "author": {"id": author}, "source": {
                "message_id": f"invented-{number}", "provider_message_id": str(number),
                "direction": "outgoing" if number == 10 else "incoming", "channel": "telegram",
                "peer_id": "456", "conversation_kind": "direct", "account_ref": "telegram:123",
                "conversation_id": chat, "reply_to_provider_message_id": parent,
            }}

        outgoing = message(10, prompt, author="123", parent="")
        not_answers = [message(11, "да", author="789"), message(12, "да", chat="conv_other"),
                       message(13, "да", parent=""), message(14, "да", parent="9")]
        self.assertEqual(replies_by_question(config, [outgoing, *not_answers]), ({}, set()))
        decline = message(15, "нет")
        newer = message(16, "да")
        self.assertEqual(replies_by_question(config, [outgoing, newer, decline, *not_answers]),
                         ({prompt: decline}, {"invented-15", "invented-16"}))

    def test_only_unedited_text_yes_is_consent(self):
        self.assertTrue(explicit_yes({"text": "Да"}))
        for message in [{"text": "да", "edited_at": 1}, {"text": "да", "media": [{}]},
                        {"text": "да!"}, {"text": "не да"}, {"text": ""}, {}]:
            with self.subTest(message=message):
                self.assertFalse(explicit_yes(message))

    def test_a_revised_letter_keeps_the_original_userio_request_id(self):
        draft = {"id": "invented", "reason": "ask:2026-12-29", "text": "old"}
        key = request_id("invented-watcher", draft)
        self.assertRegex(key, r"^[A-Za-z0-9_-]{16,80}$")
        self.assertEqual(key, request_id("invented-watcher", {**draft, "text": "new"}))
        self.assertNotEqual(key, request_id("invented-other", draft))
        self.assertNotEqual(key, request_id("invented-watcher", {**draft, "reason": "ask:2026-12-30"}))
