"""Offline checks. Synthetic identities never leave the mocked fleet response."""
import json
import subprocess
import unittest
from unittest.mock import patch

import compatibility as page
import compatibility_probe as probe


class PublicLedger(unittest.TestCase):
    def setUp(self):
        self.env = page.read("environments.json")
        self.data = page.read("validations.json")

    def test_no_implicit_pass(self):
        self.data["observations"][0].pop("preview", None)
        text = page.render(self.env, self.data)
        self.assertIn(" | Pass | — | Pass | Pass | Pass |", text)

    def test_earlier_installation_is_separate_from_live_release(self):
        data = {"client": "1.0.1", "releases": {"1.0.0": "a" * 40, "1.0.1": "b" * 40},
                "observations": [
                    {"environment": env["id"], "systems": 1, "date": "2026-12-30",
                     "release": version, "context": context}
                    for env, version, context in zip(self.env[:2], ["1.0.0", "1.0.1"],
                                                     ["previous", "peer"])
                ]}
        text = page.render(self.env[:2], data)
        self.assertIn("aaaaaaaa)) · 1 in earlier evidence", text)
        self.assertIn("bbbbbbbb)) · 1 in the live pass", text)
        self.assertNotIn("0 in the live pass", text)

    def test_rejects_unknown_fields_and_unsafe_values(self):
        for change in [{"hostname": "sample"}, {"os": "sample"},
                       {"id": "sample"}, {"desktop": "name.invalid"},
                       {"version": ".".join(["192", "0", "2", "1"])}, {"version": "13\n| bad |"}]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                page.render([{**self.env[0], **change}, *self.env[1:]], self.data)

    def test_rejects_ambiguous_or_unverified_records(self):
        rows = self.data["observations"]
        for change in [{"systems": True}, {"systems": 0}, {"date": "2026-02-30"},
                       {"environment": rows[1]["environment"]}, {"release": "99.99.99"},
                       {"address": "example.invalid"}, {"display": "present"}]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                page.validate(self.env, {**self.data, "observations": [{**rows[0], **change}, *rows[1:]]})
        with self.assertRaises(ValueError):
            page.validate(self.env, {**self.data, "observations": rows[1:]})
        with self.assertRaises(ValueError):
            json.loads('{"systems": 1, "systems": 2}', object_pairs_hook=page.unique)

    def test_invalid_release_pin(self):
        self.data["releases"][self.data["client"]] = "https://example.invalid"
        with self.assertRaises(ValueError):
            page.validate(self.env, self.data)

    def test_candidate_is_distinct_from_its_base_release(self):
        row = self.data["observations"][0]
        row["candidate"] = "f" * 40
        text = page.render(self.env, self.data)
        self.assertIn("dev · `ffffffff`", text)
        self.assertIn("Unpublished `ffffffff` · 1 in the live pass", text)
        row["candidate"] = self.data["releases"][row["release"]]
        with self.assertRaises(ValueError):
            page.validate(self.env, self.data)


def response(host="sample", rows=None):
    return {"host": host, "response": {"kind": "query_result", "domain": probe.DOMAINS["display"],
                                       "rows": [] if rows is None else rows}}


class ReadOnlyProbe(unittest.TestCase):
    def test_boundaries_and_private_metadata(self):
        envelope = {"results": [response(), response("second", [{"serial": "private"}])],
                    "failures": [{"host": "third", "kind": "policy_denied", "message": "private"},
                                 {"host": "fourth", "kind": "capability_unavailable"}]}
        _, counts = probe.summarize("display", envelope)
        self.assertEqual(counts, {"pass": 1, "empty": 1, "denied": 1, "unavailable": 1})

    def test_no_incomplete_or_duplicate_results(self):
        for envelope in [
            {"results": [], "failures": []},
            {"results": [response(), response()], "failures": []},
            {"results": [response()], "failures": [{"host": "sample", "kind": "policy_denied"}]},
            {"results": [response()], "failures": [], "skipped_hosts": ["other"]},
        ]:
            with self.assertRaises(ValueError):
                probe.summarize("display", envelope)

    def test_wrong_resource_and_live_write_do_not_pass(self):
        self.assertEqual(probe.classify("metric", response()["response"]), "fail")
        receipt = {"kind": "namespace_receipt", "namespace": "system.host.name", "dry_run": False}
        self.assertEqual(probe.classify("preview", receipt), "fail")
        self.assertEqual(probe.COMMANDS["preview"][:3], ["plan", "set", "hostname"])

    @patch("compatibility_probe.subprocess.run")
    def test_roster_changes_and_missing_members(self, run):
        def result(host):
            return subprocess.CompletedProcess([], 0, stdout=json.dumps(
                {"results": [response(host)], "failures": []}))
        run.side_effect = [result("first"), result("second")]
        with self.assertRaises(ValueError):
            probe.collect("s2", "all")
        run.side_effect = [result("first")]
        with self.assertRaises(ValueError):
            probe.collect("s2", "all", 2)


if __name__ == "__main__":
    unittest.main()
