import importlib.util
import json
from datetime import datetime, timedelta, timezone
from tempfile import TemporaryDirectory
import unittest
import urllib.error
from pathlib import Path


spec = importlib.util.spec_from_file_location("inner_loop", Path(__file__).with_name("inner-loop.py"))
inner_loop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(inner_loop)


class PromiseParsing(unittest.TestCase):
    def test_only_the_expected_response_can_finish_a_queued_message(self):
        self.assertEqual(inner_loop.promises("[]"), [])
        self.assertEqual(inner_loop.promises('["Send the invented draft"]'), ["Send the invented draft"])
        for invalid in ["not JSON", '{"promises":[]}', '[""]', "[42]"]:
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                inner_loop.promises(invalid)


class HeadlessSignIn(unittest.TestCase):
    url = "https://exmanager.invalid/authorize?state=s&code_challenge=invented"

    def test_the_invitation_consents_once_and_hands_the_code_to_the_loopback_listener(self):
        calls = []

        def open_url(request):
            calls.append(request)
            if request.full_url.startswith("https://"):
                raise urllib.error.HTTPError(request.full_url, 303, "See other", {
                    "Location": "http://127.0.0.1:3030/callback?code=invented&state=s",
                }, None)

        inner_loop.consent(open_url, self.url, "https://exmanager.invalid/signin#invented-key")
        self.assertEqual([(request.get_method(), request.full_url, request.get_header("Origin")) for request in calls], [
            ("POST", "https://exmanager.invalid/authorize", "https://exmanager.invalid"),
            ("GET", "http://127.0.0.1:3030/callback?code=invented&state=s", None),
        ])
        self.assertEqual(
            calls[0].data,
            b"invitation=https%3A%2F%2Fexmanager.invalid%2Fsignin%23invented-key&state=s&code_challenge=invented",
        )

    def test_a_refused_sign_in_never_reaches_the_listener(self):
        for status, location in ((400, "https://exmanager.invalid/signin"), (303, "https://else.invalid/cb?code=x")):
            calls = []

            def open_url(request):
                calls.append(request)
                raise urllib.error.HTTPError(request.full_url, status, "refused", {"Location": location}, None)

            with self.subTest(status=status), self.assertRaises(ValueError):
                inner_loop.consent(open_url, self.url, "https://exmanager.invalid/signin#spent")
            self.assertEqual(len(calls), 1)

    def test_the_journal_names_the_failed_sign_in_and_nothing_private(self):
        class AuthorizationRequiredError(Exception):
            pass

        line = inner_loop.failure_line(AuthorizationRequiredError("secret url and token"))
        self.assertIn("sign in again", line)
        self.assertNotIn("secret", line)
        line = inner_loop.failure_line(OSError("secret path"))
        self.assertIn("OSError", line)
        self.assertNotIn("secret", line)


def matter(id, title, *, due=None, waits=(), watcher="invented-orbit", state="open"):
    return {
        "id": id, "title": title, "due": due, "waits_for": waits, "watcher": watcher,
        "doer": f"person:{watcher}", "state": state, "open_sub_matters": 0,
    }


class MorningCopy(unittest.TestCase):
    def test_only_the_local_morning_of_an_invented_person_is_eligible(self):
        now = datetime(2026, 12, 31, 3, 0, tzinfo=timezone.utc)
        policy = {"person": "invented-orbit", "timezone": "Europe/Moscow"}
        self.assertEqual(inner_loop.preview_time(policy, now).hour, 6)
        self.assertIsNone(inner_loop.preview_time(policy, now + timedelta(hours=4)))
        with self.assertRaises(ValueError):
            inner_loop.preview_time({**policy, "person": "ordinary"}, now)

    def test_falls_back_to_waiting_advice_when_the_due_matter_is_blocked(self):
        now = datetime(2026, 12, 31, 7, tzinfo=timezone.utc)
        tasks = [matter("blocked", "Настроить маяк", due=int(now.timestamp() * 1000),
                        waits=["answer:invented-moon"])]
        first = inner_loop.morning_message(tasks, "invented-orbit", now, None)
        second = inner_loop.morning_message(
            tasks, "invented-orbit", now + timedelta(days=1), first,
        )
        self.assertIn("Настроить маяк", first["text"])
        self.assertIn("мешает", first["text"])
        self.assertNotEqual(first["text"], second["text"])
        self.assertIsNone(inner_loop.morning_message(tasks, "invented-other", now, None))


class MorningInbox(unittest.IsolatedAsyncioTestCase):
    async def test_two_mornings_use_live_list_and_retries_do_not_post_again(self):
        now = datetime(2026, 12, 31, 7, tzinfo=timezone.utc)
        def due(day):
            return int((now + timedelta(days=day)).timestamp() * 1000)
        tasks = [
            matter("map", "Сверить карту приливов", due=due(0)),
            matter("model", "Проверить макет маяка", due=due(1)),
            matter("labels", "Разобрать запасные ярлыки"),
            matter("closed", "Закрытое дело", state="done", due=due(-1)),
            matter("other", "Чужое дело", watcher="invented-moon", due=due(-1)),
        ]

        async def list_open(name, args):
            self.assertEqual((name, args), ("list_matters", {}))
            return {"matters": tasks}

        with TemporaryDirectory() as directory:
            home = Path(directory)
            policy = home / "morning-test.json"
            self.assertFalse(await inner_loop.post_test_morning(list_open, home, now))
            policy.write_text('{"person":"invented-orbit","timezone":"UTC"}')
            self.assertTrue(await inner_loop.post_test_morning(list_open, home, now))
            tasks.pop(0)
            tomorrow = now + timedelta(days=1)
            self.assertTrue(await inner_loop.post_test_morning(list_open, home, tomorrow))
            self.assertFalse(await inner_loop.post_test_morning(list_open, home, tomorrow))
            notes = [
                json.loads(path.read_text())["text"]
                for path in sorted((home / "morning-test-inbox").glob("*.json"))
            ]
            self.assertEqual(len(notes), 2)
            self.assertIn("Сверить карту приливов", notes[0])
            self.assertIn("Проверить макет маяка", notes[1])
            self.assertNotEqual(notes[0], notes[1])
            for note in notes:
                self.assertLessEqual(len(note), 240)
                self.assertNotIn("Чужое дело", note)
                self.assertNotIn("Закрытое дело", note)
                self.assertIn("«Разобрать запасные ярлыки» пока может подождать.", note)
            print("Two private test mornings (one note per day):", *notes, sep="\n")
