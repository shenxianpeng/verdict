import unittest

import tell


class Tell(unittest.TestCase):
    record = {"kind": "verdict", "commit": "abc", "result": "accepted"}

    def test_only_the_answer_to_this_commit(self):
        self.assertEqual(tell.checked(self.record, "abc", ["README.md"])["result"], "accepted")
        for wrong in [{"commit": "abd"}, {"result": "fine"}, {"kind": "release"}]:
            with self.assertRaises(ValueError):
                tell.checked({**self.record, **wrong}, "abc", [])

    def test_a_changed_workflow_cannot_accept_itself(self):
        record = tell.checked(self.record, "abc", [".github/workflows/gate.yml"])
        self.assertEqual((record["result"], record["workflow_changed"]), ("needs_approval", True))
        self.assertIn("a person has to look", tell.comment(record, "ACCEPTED\n"))

    def test_text_stays_text(self):
        record = tell.checked(self.record, "abc", [])
        self.assertTrue(all(line.startswith("    ") for line in tell.comment(record, "a\n@b\n```").splitlines()[2:]))
