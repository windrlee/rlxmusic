"""Offline tests only. All GitHub traffic is replaced by an in-memory draft."""
import hashlib
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import draft


class DraftTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.dir = Path(temp.name)
        self.v = draft.version()
        self.tag = "v" + self.v
        self.commit = "a" * 40
        self.repo = dict(visibility="public", fork=False, default_branch="main")
        self.release = None
        env = patch.dict(os.environ, GITHUB_ACTIONS="true", GITHUB_REF="refs/heads/main",
                         GITHUB_SHA=self.commit, DRAFT_ID="42", GITHUB_OUTPUT=str(self.dir / "output"))
        env.start()
        self.addCleanup(env.stop)
        mock = patch.object(draft, "api", side_effect=self.api)
        mock.start()
        self.addCleanup(mock.stop)

    def api(self, route, payload=None, upload=False):
        if route == "":
            return self.repo
        if route == "/commits/main":
            return {"sha": self.commit}
        if route == "/git/matching-refs/tags/" + self.tag:
            return []
        if route.startswith("/releases?"):
            return [self.release] if self.release else []
        if route == "/releases":
            self.assertIsNone(self.release)
            self.assertIs(payload["draft"], True)
            self.release = dict(payload, id=42, assets=[])
            return self.release
        if route == "/releases/42":
            self.assertIsNone(payload)
            return self.release
        self.assertTrue(upload)
        self.assertTrue(route.startswith("/releases/42/assets?name="))
        item = dict(name=route.split("=")[1], size=len(payload), state="uploaded",
                    digest="sha256:" + hashlib.sha256(payload).hexdigest())
        self.release["assets"].append(item)
        return item

    def build(self, target):
        archive, installer, audit = draft.filenames(target, self.v)
        report = dict(commit=self.commit, target=draft.TARGETS[target], version=self.v)
        for name, key in [(archive, "sha256"), (installer, "installer_sha256")]:
            data = name.encode()
            (self.dir / name).write_bytes(data)
            report[key] = hashlib.sha256(data).hexdigest()
        (self.dir / audit).write_text(json.dumps(report))
        draft.main(["upload", target, str(self.dir)])

    def test_all_platforms_and_retry(self):
        draft.main(["prepare"])
        draft.main(["prepare"])
        for target in draft.TARGETS:
            self.build(target)
        self.build("windows")
        draft.main(["finish"])
        draft.main(["finish"])
        self.assertEqual(len(self.release["assets"]), 13)
        self.assertTrue(self.release["draft"])
        self.assertEqual(self.release["assets"][-1]["name"], "SHA256SUMS")

    def test_no_publication_or_wrong_target(self):
        draft.main(["prepare"])
        for field, value in [("draft", False), ("target_commitish", "b"*40)]:
            with patch.dict(self.release, {field:value}), self.assertRaises(ValueError):
                draft.main(["prepare"])

    def test_private_or_fork(self):
        for field, value in [("visibility", "private"), ("fork", True)]:
            with patch.dict(self.repo, {field:value}), self.assertRaises(SystemExit):
                draft.main(["prepare"])
        self.assertIsNone(self.release)

    def test_mismatched_tag(self):
        with patch.dict(os.environ, GITHUB_REF="refs/tags/v999"), self.assertRaises(ValueError):
            draft.main(["prepare"])

    def test_partial_or_modified_assets(self):
        draft.main(["prepare"])
        self.build("linux")
        with self.assertRaises(ValueError):
            draft.main(["finish"])
        self.release["assets"][0]["digest"] = None
        with self.assertRaises(ValueError):
            self.build("linux")
        self.assertEqual(len(self.release["assets"]), 3)


if __name__ == "__main__":
    unittest.main()
