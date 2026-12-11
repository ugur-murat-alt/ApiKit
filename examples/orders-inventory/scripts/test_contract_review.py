"""Reject unrelated changes when reviewing the known reference metadata omission."""

import copy
import hashlib
import unittest
from unittest.mock import patch

import verify_contract as review


class HeaderCorrectionReview(unittest.TestCase):
    def setUp(self):
        # Use a small test-only baseline; the real gate pins the actual Git base
        # snapshot, whose raw oasdiff result is retained in the workflow artifact.
        self.base = b'{"test-only-baseline":true}\n'
        self.hash_patch = patch.object(review, "PRE_HEADER_SNAPSHOT", hashlib.sha256(self.base).hexdigest())
        self.hash_patch.start()
        self.addCleanup(self.hash_patch.stop)
        self.document = {"paths": {"/v1/orders": {"post": {
            "parameters": [copy.deepcopy(review.HEADER_PARAMETER)],
        }}}}
        self.report = {
            "command": "contract.breaking", "report_version": 1,
            "tool": "oasdiff", "tool_version": "1.42.0", "fail_on": "ERR",
            "exit_code": 1, "ok": False, "compatible": False,
            "findings": [dict(review.HEADER_FINDING)],
        }

    def test_review_preserves_raw_incompatible_result(self):
        before = copy.deepcopy(self.report)
        result = review.review_existing_header(review.REVIEWED_BASE_COMMIT, self.base, self.document, self.report)
        self.assertFalse(result["tool_compatible"])
        self.assertEqual(self.report, before)

    def test_observed_unrelated_nullable_regression_is_not_accepted(self):
        self.report["findings"].append({
            "id": "request-parameter-became-not-nullable", "level": 3,
            "operation": "GET", "operationId": "listProducts", "path": "/v1/products",
            "text": "the `query` request parameter `min_price` became not nullable",
        })
        with self.assertRaises(AssertionError):
            review.review_existing_header(review.REVIEWED_BASE_COMMIT, self.base, self.document, self.report)

    def test_changed_base_requires_new_review(self):
        with self.assertRaises(AssertionError):
            review.review_existing_header(review.REVIEWED_BASE_COMMIT, self.base + b" ", self.document, self.report)

    def test_new_base_runtime_requires_new_review(self):
        with self.assertRaises(AssertionError):
            review.review_existing_header("0" * 40, self.base, self.document, self.report)

    def test_other_required_header_is_not_accepted(self):
        self.report["findings"][0]["text"] = "added the new required `header` request parameter `x-other`"
        with self.assertRaises(AssertionError):
            review.review_existing_header(review.REVIEWED_BASE_COMMIT, self.base, self.document, self.report)

    def test_narrower_header_contract_is_not_accepted(self):
        self.document["paths"]["/v1/orders"]["post"]["parameters"][0]["schema"]["maxLength"] = 64
        with self.assertRaises(AssertionError):
            review.review_existing_header(review.REVIEWED_BASE_COMMIT, self.base, self.document, self.report)

    def test_tool_failure_is_not_a_reviewed_correction(self):
        self.report["exit_code"] = 3
        with self.assertRaises(AssertionError):
            review.review_existing_header(review.REVIEWED_BASE_COMMIT, self.base, self.document, self.report)


if __name__ == "__main__":
    unittest.main()
