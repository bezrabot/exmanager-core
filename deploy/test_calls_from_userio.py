import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import calls_from_userio as connector

PERSON = "invented-owner"
ACCOUNT = "invented-userio-account"
MID = "11111111-2222-5333-8444-555555555555"
ORIGIN = "https://userio.invalid"
SOURCE = ORIGIN + "/telemost?id=" + MID
TEXT = "I will send the draft tomorrow."


def meeting(state="recorded", transcription="ready", owner=ACCOUNT):
    return {"ok": True, "meeting": {
        "id": MID, "owner": owner, "status": state, "tracks": [
            {"index": 1, "bytes": 200, "archived": True, "started_offset": 0.0,
             "transcription_status": transcription, "transcripts": [
                 {"offset": 0.0, "text": TEXT}]},
        ],
    }}


class CallImport(unittest.TestCase):
    def test_waits_for_complete_final_transcript(self):
        for result in (meeting("recording"), meeting(transcription=None)):
            self.assertIsNone(connector.finished_transcript(result, MID, ACCOUNT))
        self.assertEqual(connector.finished_transcript(meeting(), MID, ACCOUNT),
                         f"Track 1 at 0s: {TEXT}")
        self.assertEqual(connector.finished_transcript(meeting("no_audio"), MID, ACCOUNT), "")
        with self.assertRaises(ValueError):
            connector.finished_transcript(meeting(owner="invented-other-account"), MID, ACCOUNT)
        with self.assertRaises(ValueError):
            connector.finished_transcript(meeting(transcription="failed"), MID, ACCOUNT)
        partial = meeting()
        partial["meeting"]["partial"] = True
        with self.assertRaises(ValueError):
            connector.finished_transcript(partial, MID, ACCOUNT)

    def test_consent_before_any_read_and_retry_after_failed_import(self):
        with tempfile.TemporaryDirectory() as root:
            data = Path(root)
            vault = data / "private" / PERSON
            vault.mkdir(parents=True)
            path = vault / "calls-userio.json"
            config = {
                "person": PERSON, "userio_owner": ACCOUNT, "endpoint": ORIGIN,
                "token_file": "/invented/token", "model_base": "https://model.invalid/v1",
                "model": "fixture",
                "meetings": {MID: {"participants_consented": False}},
            }

            def run():
                path.write_text(json.dumps(config), encoding="utf-8")
                return connector.run_pass(data, PERSON, "fixture-binary")

            def intake(args, **kwargs):
                if args[1] == "chats":
                    return type("Result", (), {"returncode": 0, "stdout": ""})()
                transcript = Path(args[args.index("--transcript") + 1])
                self.assertEqual(transcript.parent, vault)
                self.assertEqual(transcript.read_text(), f"Track 1 at 0s: {TEXT}")
                self.assertEqual(args[args.index("--source") + 1], SOURCE)
                self.assertEqual(args[args.index("--consent") + 1], "yes")
                self.assertEqual(args[args.index("--model-base") + 1], config["model_base"])
                return type("Result", (), {"returncode": fails[0], "stdout": "found 1"})()

            fails = [1]
            with (patch.object(connector.userio_reader, "call", return_value=meeting()) as read,
                  patch.object(connector.subprocess, "run", side_effect=intake) as handoff):
                self.assertEqual(run(), (0, 0, 0))
                config["meetings"][MID]["participants_consented"] = True
                self.assertEqual(run(), (0, 0, 0))
                read.assert_not_called()
                handoff.assert_not_called()
                config["userio_stt_verified"] = True
                read.return_value = meeting("recording")
                self.assertEqual(run(), (0, 1, 0))
                read.return_value = meeting()
                self.assertEqual(run(), (0, 0, 1))
                fails[0] = 0
                self.assertEqual(run(), (1, 0, 0))
                self.assertEqual(run(), (0, 0, 0))
                self.assertEqual(read.call_count, 3)
                read.assert_called_with(config, "userio.meetings.telemost.get", {"meeting_id": MID})
                self.assertFalse(list(vault.glob(".userio-transcript-*")))

    def test_approval_is_explicit_and_scoped_to_canonical_meeting_ids(self):
        self.assertEqual(connector.approved_meetings({MID: {"participants_consented": True}}), [MID])
        self.assertEqual(connector.approved_meetings({MID: {"participants_consented": "yes"}}), [])
        with self.assertRaises(ValueError):
            connector.approved_meetings({"../other": {"participants_consented": True}})

    def test_only_credential_free_https_origins(self):
        self.assertEqual(connector.https_url(ORIGIN + "/", origin=True), ORIGIN)
        for url in ("http://userio.invalid", "https://user:pass@userio.invalid",
                    ORIGIN + "?token=private", ORIGIN + "#x", ORIGIN + "/another",
                    ORIGIN + "\\another", "https://userio.inva\nlid"):
            with self.assertRaises(ValueError):
                connector.https_url(url, origin=True)
        self.assertEqual(connector.https_url("https://model.invalid/v1"),
                         "https://model.invalid/v1")

    def test_done_marker_is_bound_to_source_and_owner(self):
        marker = connector.receipt(SOURCE, ACCOUNT)
        self.assertEqual(len(marker), 64)
        self.assertNotEqual(marker, connector.receipt(SOURCE, "invented-other"))
        self.assertNotEqual(marker, connector.receipt(ORIGIN + "/telemost?id=other", ACCOUNT))
