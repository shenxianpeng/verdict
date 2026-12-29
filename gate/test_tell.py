import unittest

import rules
import tell


class Tell(unittest.TestCase):
    record = {"kind": "verdict", "commit": "abc", "result": "accepted", "counts": True, "seen": {}, "stopped": None}
    pull = {"number": 7, "body": "Why\r\n\r\nAgent: one\r\n", "user": {"login": "someone"}, "head": {"ref": "topic"}}

    def checked(self, files=(), **more):
        return tell.checked({**self.record, **more}, "abc", self.pull, files)

    def test_only_the_answer_to_this_commit(self):
        self.assertEqual(self.checked(["README.md", ""])["result"], "accepted")
        for wrong in [{"commit": "abd"}, {"result": "fine"}, {"kind": "release"}]:
            with self.assertRaises(ValueError):
                self.checked(**wrong)

    def test_only_an_answer_that_can_be_counted(self):
        good = {"seen": 1, "places": 1, "progress": False}
        record = self.checked(seen={"gate1:a": good}, stopped={"rule": "topic", "fingerprint": "gate1:a"})
        rules.count([record], "someone", "topic", [{"fingerprint": "gate1:a"}], record["time"])
        for wrong in [{"counts": None}, {"seen": None}, {"seen": {"a": 1}}, {"seen": {"a": {**good, "places": "1"}}}, {"stopped": {}}, {"stopped": "no"}]:
            with self.assertRaises(ValueError):
                self.checked(**wrong)
        with self.assertRaises(ValueError):
            tell.checked({k: v for k, v in self.record.items() if k != "counts"}, "abc", self.pull, [])
        with self.assertRaises(ValueError):
            tell.checked([], "abc", self.pull, [])

    def test_who_and_when_come_from_github(self):
        record = self.checked(agent="another", account="another", topic="another", time="never")
        self.assertEqual((record["agent"], record["account"], record["topic"], record["pull"]), ("one", "someone", "topic", 7))
        self.assertIsInstance(record["time"], int)
        for body in [None, "Agent: ", "An Agent: x"]:
            self.assertEqual(tell.agent_of({**self.pull, "body": body}), "someone")

    def test_a_changed_workflow_cannot_accept_itself(self):
        record = self.checked([".github/workflows/gate.yml", ""])
        self.assertEqual((record["result"], record["workflow_changed"]), ("needs_approval", True))
        self.assertIn("a person has to look", tell.comment(record, "ACCEPTED\n"))

    def test_text_stays_text(self):
        record = self.checked()
        self.assertTrue(all(line.startswith("    ") for line in tell.comment(record, "a\n@b\n```").splitlines()[2:]))
