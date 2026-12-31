import unittest

import numpy as np
from worker import keys_for, mean_pool, rank


class SearchTests(unittest.TestCase):
    def test_padding_does_not_affect_unit_vectors(self):
        actual = mean_pool(np.array([[[3., 4.], [5., 0.]]]), np.array([[1, 0]]))
        np.testing.assert_allclose(actual, [[.6, .8]])

    def test_rank_is_descending_stable_and_limited(self):
        actual = rank(list("abcdef"), np.array([[0], [1], [1], [1], [1], [1]]), np.array([1]))
        self.assertEqual(actual, list("bcdef"))

    def test_cache_depends_on_model_and_text_not_record_id(self):
        doc = {"id": "one", "text": "a"}
        self.assertEqual(keys_for(b"m1", [doc]), keys_for(b"m1", [dict(doc, id="two")]))
        self.assertNotEqual(keys_for(b"m1", [doc]), keys_for(b"m2", [doc]))
        self.assertNotEqual(keys_for(b"m1", [doc]), keys_for(b"m1", [dict(doc, text="b")]))
