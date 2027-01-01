import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from telegram_reminders import pass_reminders


CONFIG = {
    "person": "invented-owner", "account_ref": "telegram:123",
    "conversation_id": "conv_invented_saved", "bot_ref": "456",
    "proof_request_id": "invented-smoke", "start_at_ms": 100,
    "facade_command": ["/invented/userio-mcp-facade"],
}
REMINDER = {"id": "m1", "reason": "due:2027-01-01", "to": CONFIG["person"], "at": 100}
MATTER = {"id": "m1", "watcher": CONFIG["person"], "state": "open", "revision": "rev1",
          "title": "Проверить макет маяка", "open_sub_matters": 0}


class TelegramReminders(unittest.IsolatedAsyncioTestCase):
    async def test_lost_receipt_then_tap_and_replay(self):
        with TemporaryDirectory() as path:
            home = Path(path)
            (home / "telegram-reminders.json").write_text(json.dumps(CONFIG))
            matter = dict(MATTER)
            edits, applied = [], set()
            receipts = {"invented-smoke": "11"}
            events = []
            sends = []

            async def exmanager(name, args):
                if name == "list_matters":
                    return {"person": CONFIG["person"]}
                if name == "reminder_inbox":
                    return {"reminders": [REMINDER, {**REMINDER, "id": "old", "at": 99}]}
                if name == "read_matter":
                    self.assertEqual(args, {"id": "m1"})
                    return dict(matter)
                self.assertEqual(name, "change_matter")
                action = args["reminder_tap"]
                if action not in applied:
                    self.assertEqual(args["if_revision"], "rev1")
                    self.assertEqual(args["state"], "done")
                    applied.add(action)
                    edits.append(args)
                    matter.update(state="done", revision="rev2")
                    raise RuntimeError("answer lost after commit")
                return {"changed": []}

            def userio(config, args):
                self.assertEqual(args["chat_id"], CONFIG["conversation_id"])
                self.assertEqual(args["account_ref"], CONFIG["account_ref"])
                mode, key = args["mode"], args.get("request_id")
                result = {"chat_id": args["chat_id"], "request_id": key}
                if mode == "poll":
                    return {**result, "events": [x for i, x in enumerate(events, 1)
                                                  if i > args["cursor"]], "next_cursor": len(events)}
                if mode == "status":
                    if key not in receipts:
                        return {**result, "status": "not_sent"}
                    return {**result, "status": "sent", "message_ref": receipts[key],
                            "via_bot_ref": "456", "peer_ref": "123"}
                self.assertEqual(mode, "send")
                self.assertIn(MATTER["title"], args["text"])
                self.assertEqual([b["id"] for b in args["buttons"]], ["done", "later"])
                sends.append(key)
                receipts[key] = "22"
                raise RuntimeError("send reply lost")

            with self.assertRaises(RuntimeError):
                await pass_reminders(exmanager, home, userio)
            await pass_reminders(exmanager, home, userio)
            self.assertEqual(len(sends), 1)
            correct = {"actor_ref": "123", "button_id": "done", "request_id": sends[0],
                       "message_ref": "22", "event_id": "tap-1"}
            events.extend([{**correct, "actor_ref": "999"}, {**correct, "message_ref": "other"},
                           correct, correct])
            with self.assertRaises(RuntimeError):
                await pass_reminders(exmanager, home, userio)
            await pass_reminders(exmanager, home, userio)
            matter.update(MATTER)  # Normal undo must not give an old tap another turn.
            await pass_reminders(exmanager, home, userio)
            self.assertEqual((len(sends), len(edits), matter["state"]), (1, 1, "open"))

    async def test_cannot_send_without_a_receipt_for_saved_messages(self):
        with TemporaryDirectory() as path:
            home = Path(path)
            (home / "telegram-reminders.json").write_text(json.dumps(CONFIG))
            async def exmanager(name, args):
                self.assertEqual(name, "list_matters")
                return {"person": CONFIG["person"]}
            def userio(config, args):
                self.assertEqual(args["mode"], "status")
                return {"status": "sent", "chat_id": args["chat_id"],
                        "request_id": args["request_id"], "message_ref": "11",
                        "via_bot_ref": "456", "peer_ref": "999"}
            with self.assertRaises(RuntimeError):
                await pass_reminders(exmanager, home, userio)


class Decisions(unittest.TestCase):
    def test_only_the_watched_open_version_without_open_children_is_eligible(self):
        from telegram_reminders import eligible

        self.assertTrue(eligible(MATTER, CONFIG["person"]))
        for changes in ({"state": "done"}, {"watcher": "invented-other"},
                        {"open_sub_matters": 1}, {"revision": None}):
            self.assertFalse(eligible({**MATTER, **changes}, CONFIG["person"]))

    def test_binding_and_keys_are_exact(self):
        from telegram_reminders import message_ref, reference, settings, tap_action

        self.assertEqual(settings(CONFIG), CONFIG)
        for key, invalid in (("account_ref", "telegram:0"), ("start_at_ms", True),
                             ("facade_command", ["relative"]), ("facade_command", ["/bad\x00path"])):
            with self.assertRaises(ValueError):
                settings({**CONFIG, key: invalid})
        self.assertEqual(reference(["a", "b"]), reference(["a", "b"]))
        self.assertNotEqual(reference(["a", "b"]), reference(["a,b"]))
        receipt = {"status": "sent", "chat_id": CONFIG["conversation_id"],
                   "request_id": "proof", "peer_ref": "123", "via_bot_ref": "456", "message_ref": "11"}
        self.assertEqual(message_ref(receipt, CONFIG, "proof"), "11")
        with self.assertRaises(RuntimeError):
            message_ref(receipt, CONFIG, "not-proof")
        event = {"actor_ref": "123", "message_ref": "11", "event_id": "invented", "button_id": "later"}
        self.assertEqual(tap_action(event, {"message": "11"}, "123"), "later")
        self.assertIsNone(tap_action(event, {"message": "11", "disposition": "done"}, "123"))


class FacadeBoundary(unittest.TestCase):
    def test_stdio_sends_json_lines_and_requires_a_scoped_reply(self):
        from types import SimpleNamespace
        from unittest.mock import patch
        from telegram_reminders import facade

        args = {"mode": "status", "request_id": "invented"}
        def process(command, *, input, **options):
            self.assertEqual(command, CONFIG["facade_command"])
            init, notification, call = map(json.loads, input.splitlines())
            self.assertEqual((init["method"], notification["method"], call["method"]),
                             ("initialize", "notifications/initialized", "tools/call"))
            self.assertEqual(call["params"], {"name": "message_buttons", "arguments": args})
            return SimpleNamespace(stdout=json.dumps({"id": call["id"], "result": {
                "structuredContent": {"ok": True, "account_ref": "telegram:123",
                                      "operation": "message.buttons", "result": {"status": "not_sent"}}
            }}))

        with patch("telegram_reminders.subprocess.run", side_effect=process):
            self.assertEqual(facade(CONFIG, args), {"status": "not_sent"})
            with self.assertRaises(RuntimeError):
                facade({**CONFIG, "account_ref": "telegram:999"}, args)
