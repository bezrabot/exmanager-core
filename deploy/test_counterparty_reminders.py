import unittest

from counterparty_reminders import request_id, review, validate_config


class CounterpartyRemindersTest(unittest.IsolatedAsyncioTestCase):
    async def test_decline_approve_repeat_and_close(self):
        config = {
            "person": "invented-watcher", "account_ref": "telegram:123",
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
        offered = []
        opened = True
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
                    "account_ref": "telegram:123", "conversation_kind": "direct",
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

        def no(message, chat):
            offered.append((message["text"], chat))
            return False

        self.assertEqual(await review(config, mcp, userio, no), 0)
        self.assertEqual(offered, [(draft["text"], "conv_invented")])
        self.assertEqual(calls, [])

        def close_while_reading(*_):
            nonlocal opened
            opened = False
            return True

        self.assertEqual(await review(config, mcp, userio, close_while_reading), 0)
        self.assertNotIn("userio.messages.prepare", calls)
        self.assertEqual(await review(config, mcp, userio, lambda *_: self.fail("closed draft")), 0)

        opened = True
        with self.assertRaisesRegex(RuntimeError, "book acknowledgement"):
            await review(config, mcp, userio, lambda *_: True)
        self.assertEqual(sent, [draft["text"]])
        self.assertEqual(await review(config, mcp, userio, lambda *_: True), 1)
        self.assertEqual(sent, [draft["text"]])
        self.assertEqual(calls.count("userio.messages.prepare"), 1)
        self.assertEqual(calls.count("userio.draft.reconcile_delivery"), 1)


class ReminderSettingsTest(unittest.TestCase):
    def test_only_a_configured_https_origin_and_existing_chat_ids_are_accepted(self):
        config = {"person": "invented-watcher", "endpoint": "https://userio.invalid",
                  "token_file": "/private/invented-token", "account_ref": "telegram:123",
                  "chats": {"invented-doer": "conv_invented"}}
        validate_config(config)
        for field, value in [("endpoint", "http://userio.invalid"),
                             ("account_ref", "telegram:0"), ("chats", {"invented-doer": "@invented"})]:
            with self.subTest(field=field), self.assertRaises(ValueError):
                validate_config({**config, field: value})

    def test_a_revised_letter_keeps_the_original_userio_request_id(self):
        draft = {"id": "invented", "reason": "ask:2026-12-29", "text": "old"}
        key = request_id("invented-watcher", draft)
        self.assertRegex(key, r"^[A-Za-z0-9_-]{16,80}$")
        self.assertEqual(key, request_id("invented-watcher", {**draft, "text": "new"}))
        self.assertNotEqual(key, request_id("invented-other", draft))
        self.assertNotEqual(key, request_id("invented-watcher", {**draft, "reason": "ask:2026-12-30"}))
