"""python3 -m unittest discover gate"""

import unittest

import rules

FILE = """use a::b;

struct P {
    x: u8,
}

/// Says.
#[test]
fn one() {
    assert!(x());
}

#[test]
fn two() {
    if a {
        b();
    }
}
"""


class Levels(unittest.TestCase):
    def test_the_strictest_file_decides(self):
        self.assertEqual(rules.level(["README.md", "docs/a.md"]), ("ordinary", []))
        self.assertEqual(rules.level(["README.md", "src/engine.rs"])[0], "strict")
        for path, code in [("Cargo.lock", "dependency_changed"), ("gate/gate.py", "gate_changed"), ("x.sh", "unknown_file"), (".cargo/config.toml", "gate_changed"), ("docs/gate.md", "gate_changed")]:
            level, reasons = rules.level(["src/engine.rs", path])
            self.assertEqual((level, reasons[0]["code"]), ("person", code))


class Weakened(unittest.TestCase):
    def test_more_tests_are_fine(self):
        self.assertEqual(rules.weakened("tests/a.rs", FILE, FILE + "\n#[test]\nfn three() {\n    c();\n}\n"), [])
        self.assertEqual(rules.weakened("tests/a.rs", FILE, FILE.replace("use a::b;", "use a::{b, c};")), [])

    def test_a_line_less_or_more_in_an_old_test_is_not(self):
        for old, new in [("    assert!(x());\n", ""), ("    if a {", "    return;\n    if a {"), ("#[test]\nfn two", "#[test]\n#[ignore]\nfn two"), ("fn one", "fn uno"), ("x: u8", "x: u9")]:
            self.assertEqual(len(rules.weakened("tests/a.rs", FILE, FILE.replace(old, new))), 1, new)
        self.assertEqual(len(rules.weakened("tests/a.rs", FILE, None)), 3)
        self.assertEqual(len(rules.weakened("tests/a.rs", FILE, FILE + "macro_rules! assert {\n    () => {};\n}\n")), 1)

    def test_only_the_test_module_of_a_source_file_counts(self):
        source = lambda code, test: f"fn a() {{\n    {code}\n}}\n\n#[cfg(test)]\nmod tests {{\n    #[test]\n    fn t() {{\n        {test}\n    }}\n}}\n"
        self.assertEqual(rules.weakened("src/a.rs", source("1", "a();"), source("2", "a();")), [])
        self.assertEqual(len(rules.weakened("src/a.rs", source("1", "a();"), source("1", "b();"))), 1)

    def test_switches(self):
        self.assertEqual(len(rules.skips("a", ["#[allow(dead_code)]", "  #![expect(x)]", "#[cfg(not(test))]", "#[cfg(test)]", "allow(x)"])), 3)


class Hunks(unittest.TestCase):
    def test_places(self):
        found = rules.hunks("--- a\n+++ b\n@@ -1 +2,2 @@ fn x\n-old\n+// new\n+\n@@ -9,1 +11,0 @@\n-gone\n")
        self.assertEqual([(h["at"], h["count"], h["old"], h["new"]) for h in found], [(2, 2, ["old"], ["// new", ""]), (11, 0, ["gone"], [])])
        self.assertFalse(rules.says_nothing(found[0]))
        self.assertTrue(rules.says_nothing({"old": ["  // a"], "new": ["use a::b;", ""]}))


    def test_literals(self):
        line = 'a.0 == 1_0 && f("x 2", "", true) // 3'
        found = [new for _, old, new in rules.literals({"at": 4, "new": [line, "r\"5\" u8 2.5"]})]
        self.assertEqual(found, [line.replace("1_0", "11"), line.replace('""', '"x"'), line.replace("true", "false"), 'r"5" u8 3.5'])


class Again(unittest.TestCase):
    def answers(self, *steps, account="a", topic="t"):
        """Each step is the errors of one answer; None is one that does not count."""
        records, last = [], None
        for time, step in enumerate(steps):
            if step == "release":
                records.append({"kind": "release", "account": account, "topic": topic})
                continue
            seen, last = rules.count(records, account, topic, [{"fingerprint": f} for f in step or ""], time)
            records.append({"kind": "verdict", "account": account, "topic": topic, "time": time, "counts": step is not None, "seen": seen, "stopped": last})
        return last, records

    def test_three_in_a_row(self):
        self.assertIsNone(self.answers("x", "x")[0])
        self.assertEqual(self.answers("x", "xy", "x")[0], {"rule": "topic", "fingerprint": "x"})
        self.assertIsNone(self.answers("x", "x", "y", "x")[0])
        self.assertIsNone(self.answers("x", "x", "", "x")[0])
        self.assertIsNone(self.answers("x", "x", "release", "x")[0])

    def test_what_does_not_count_changes_nothing(self):
        self.assertEqual(self.answers("x", None, "x", None, "x")[0]["rule"], "topic")

    def test_fewer_places_are_progress(self):
        self.assertIsNone(self.answers("xxxx", "xxx", "xx", "x")[0])
        self.assertEqual(self.answers("xx", "xx", "xx")[0]["rule"], "topic")

    def test_another_topic_does_not_help_for_long(self):
        _, records = self.answers("x", "x")
        for number in range(2):
            seen, stopped = rules.count(records, "a", f"n{number}", [{"fingerprint": "x"}], 9)
            self.assertIsNone(stopped)
            records.append({"kind": "verdict", "account": "a", "topic": f"n{number}", "time": 9, "counts": True, "seen": seen})
        self.assertEqual(rules.count(records, "a", "n", [{"fingerprint": "x"}], 9)[1], {"rule": "agent_day", "fingerprint": "x"})
        self.assertIsNone(rules.count(records, "b", "n", [{"fingerprint": "x"}], 9)[1])
        self.assertIsNone(rules.count(records, "a", "n", [{"fingerprint": "x"}], 9 + rules.DAY)[1])

    def test_another_name_does_not_help(self):
        records = []
        for number in range(3):
            seen, stopped = rules.count(records, "a", "t", [{"fingerprint": "x"}], number)
            records.append({"kind": "verdict", "agent": f"n{number}", "account": "a", "topic": "t", "time": number, "counts": True, "seen": seen, "stopped": stopped})
        self.assertEqual(stopped["rule"], "topic")
        self.assertTrue(rules.stopped_before(records, "t"))

    def test_another_name_and_another_branch_do_not_help_for_long(self):
        records = []
        for number in range(5):
            self.assertIsNone(records and records[-1]["stopped"] or None)
            seen, stopped = rules.count(records, "a", f"t{number}", [{"fingerprint": "x"}], number)
            records.append({"kind": "verdict", "agent": f"n{number}", "account": "a", "topic": f"t{number}", "time": number, "counts": True, "seen": seen, "stopped": stopped})
        self.assertEqual(stopped["rule"], "agent_day")

    def test_a_stop_stays_until_it_is_released(self):
        _, records = self.answers("x", "x", "x")
        self.assertTrue(rules.stopped_before(records, "t"))
        self.assertFalse(rules.stopped_before(records, "u"))
        records.append({"kind": "release", "account": "a", "topic": "t"})
        self.assertFalse(rules.stopped_before(records, "t"))

    def test_a_moved_line_is_the_same(self):
        self.assertEqual(rules.fingerprint("src/a.rs:4:5", "got 17"), rules.fingerprint("src/a.rs:9:1", "got 3"))
        self.assertEqual(rules.fingerprint("t", 'log "a78692c3b7" in /var/tmp/.tmpDe/x'), rules.fingerprint("t", 'log "0ff2c91d33" in /var/tmp/.tmpZQ/x'))
        self.assertNotEqual(rules.fingerprint("t", "defaced"), rules.fingerprint("t", "effaced"))
        self.assertNotEqual(rules.fingerprint("src/a.rs:4", "x"), rules.fingerprint("src/b.rs:4", "x"))


if __name__ == "__main__":
    unittest.main()
