import importlib.util
import unittest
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
