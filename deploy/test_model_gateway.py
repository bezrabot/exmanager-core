import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

from model_gateway import Gateway, GatewayStop, report, token_total
from test_inner_loop import inner_loop


class Reviewer:
    def __init__(self, totals):
        self.totals = iter(totals)
        self.calls = 0
        self.usage_accumulator = SimpleNamespace(turns=[])

    async def send(self, message):
        assert "matter" not in json.loads(message)
        self.calls += 1
        self.usage_accumulator.turns.append(SimpleNamespace(total=next(self.totals)))
        return "[]"


class SpendAndLimits(unittest.IsolatedAsyncioTestCase):
    async def test_two_people_run_the_loop_with_one_limit_and_a_redacted_admin_report(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "settings.json").write_text(json.dumps({
                "administrator": "invented-admin",
                "people": {
                    "alpha": {"key": "fixture-alpha", "token_limit": 8},
                    "beta": {"key": "fixture-beta", "token_limit": 100},
                },
            }))
            shared = ["alpha", "shared-id"]
            secret = ["alpha", "secret-id"]
            models = [Reviewer([3, 5]), Reviewer([7])]
            output = io.StringIO()
            for person, model, matters in [
                ("alpha", models[0], [shared, secret, secret]),
                ("beta", models[1], [shared]),
            ]:
                messages = [{"link": str(i), "matter": matter} for i, matter in enumerate(matters)]

                async def mcp(_client, tool, args):
                    if args:
                        messages[:] = [row for row in messages if row["link"] != args["link"]]
                        return {"reviewed": True}
                    return {"person": person, "messages": messages[:]}

                with Gateway(root) as gateway, patch.object(inner_loop, "call", mcp):
                    with contextlib.redirect_stdout(output):
                        completed = await inner_loop.review(None, model, gateway, f"fixture-{person}")
                    self.assertEqual(completed, person == "beta")
                self.assertEqual(len(messages), int(person == "alpha"))

            self.assertEqual([model.calls for model in models], [2, 1])
            self.assertIn("The model token limit is reached. No more model calls were made.", output.getvalue())
            with Gateway(root) as gateway:
                visible = [{"watcher": "alpha", "id": "shared-id", "title": "Shared fixture",
                            "shared_with": ["beta", "invented-admin"]}]
                admin = gateway.report("invented-admin", visible, administrator=True)
                self.assertEqual(admin["people"], {"alpha": 8, "beta": 7})
                self.assertEqual(admin["matters"], [{"id": "shared-id", "title": "Shared fixture", "tokens": 10}])
                self.assertEqual(admin["private_matters"], 5)
                self.assertNotIn("secret-id", json.dumps(admin))
                print("Two loop runs: alpha=8, beta=7, shared matter=10, private matters=5; model calls=2+1.")
                print("The model token limit is reached. No more model calls were made.")

    def test_usage_must_be_reported_by_the_model(self):
        self.assertEqual(token_total([SimpleNamespace(total=4), SimpleNamespace(total=6)]), 10)
        self.assertIsNone(token_total([]))
        self.assertIsNone(token_total([SimpleNamespace(total=None)]))

    def test_report_collapses_revoked_shares_and_separates_unassigned_tokens(self):
        rows = [("alpha", "alpha", "hidden", 2, 0), ("alpha", "alpha", "other", 3, 0),
                ("beta", None, None, 4, 1)]
        visible = [{"watcher": "alpha", "id": "hidden", "title": "Not shared", "shared_with": []}]
        self.assertEqual(report(rows, visible, administrator=True), {
            "people": {"alpha": 5, "beta": 4}, "matters": [], "private_matters": 5,
            "without_matter": 4, "unconfirmed_runs": 1,
        })

    async def test_unconfirmed_run_survives_restart_and_can_be_reconciled(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "settings.json").write_text(json.dumps({
                "people": {"alpha": {"key": "fixture-alpha", "token_limit": 8}},
            }))
            missing_usage = Reviewer([None])
            with Gateway(root) as gateway:
                with self.assertRaisesRegex(GatewayStop, "does not have the model gateway key"):
                    await gateway.send(missing_usage, "alpha", "fixture-beta", {"link": "invented"})
                self.assertEqual(missing_usage.calls, 0)
                with self.assertRaisesRegex(GatewayStop, "did not report token usage"):
                    await gateway.send(missing_usage, "alpha", "fixture-alpha", {"link": "invented"})

            reviewer = Reviewer([3])
            with Gateway(root) as gateway:
                with self.assertRaisesRegex(GatewayStop, "unconfirmed usage"):
                    await gateway.send(reviewer, "alpha", "fixture-alpha", {"link": "invented"})
                self.assertEqual(reviewer.calls, 0)
                gateway.resolve(gateway.unconfirmed()[0]["id"], 0)
                await gateway.send(reviewer, "alpha", "fixture-alpha", {"link": "invented"})
                self.assertEqual(reviewer.calls, 1)
                self.assertEqual(gateway.unconfirmed(), [])
