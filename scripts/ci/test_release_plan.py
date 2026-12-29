import json
from pathlib import Path
import tempfile
import unittest
from xml.etree.ElementTree import ParseError

import release_plan as p
import verify_packages as packages

BASE = "3ab2c650b80a4adf49e84d1b82d6e923902a8ada"
LEDGER = p.ROOT / "release-evidence"
ENV = json.loads((LEDGER / "environments.json").read_text())


class Planner(unittest.TestCase):
    def test_reports(self):
        for case in ('<testcase name="a"/><testcase name="a"/>', '<testcase name="a"><failure/><skipped/></testcase>',
                     '<testcase name="a" status="ignored"/>', '<testcase/>', '<testcase name="a">failed</testcase>',
                     '<testcase name="bad">'):
            with self.assertRaises((ValueError, ParseError)):
                p.junit(("<testsuite>"+case+"</testsuite>").encode())
        with self.assertRaises(ValueError):
            p.junit(b'<testsuite tests="2"><testcase name="a"/></testsuite>')
        self.assertEqual(p.junit(b'<testsuite><testcase name="a"><error/></testcase></testsuite>'), {"a":"failed"})

    def test_dependencies(self):
        for suite, names in p.inventory().items():
            if suite == p.LOCKED:
                continue
            for name in names:
                self.assertTrue(p.relevant("unknown/build", suite, name))
                self.assertEqual(p.relevant(p.WRITER, suite, name), name in (p.NETWORK, p.RECOVERY))
                self.assertEqual(p.relevant("mac-mlx/Package.swift", suite, name), suite == "mac")
                self.assertEqual(p.relevant(p.STORE_QUESTIONS, suite, name),
                                 name.startswith("store-") or name in ("Store", "endurance"))

    def test_a_locked_pc_check_is_owed_by_the_final_release_only(self):
        # It needs a signed installer, and a candidate is signed after its tag.
        name = "sqlite-on-a-locked-pc"
        self.assertEqual(p.inventory()[p.LOCKED], [name])
        self.assertTrue(p.relevant("src-tauri/src/actors/native_sqlite.rs", p.LOCKED, name))
        self.assertFalse(p.relevant("src-tauri/tauri.conf.json", p.LOCKED, name))
        good = dict(status="passed", enforced=True, sample_answer="matched reference",
                    own_file_answer="matched reference", blocked_programs=0, source_sha256="0"*64)
        self.assertEqual(p.verify_report(p.LOCKED, {name: good}), {name: "passed"})
        for change in (dict(enforced=False), dict(blocked_programs=1), dict(own_file_answer="wrong")):
            with self.assertRaises(ValueError):
                p.verify_report(p.LOCKED, {name: good | change})
        with tempfile.TemporaryDirectory() as tmp:
            both = p.plan(Path(tmp), BASE, {p.LOCKED: [name], "gpu_matrix": [], "windows": [], "mac": []}, ENV)
        self.assertTrue(both["ready"])
        self.assertFalse(both["ready_for_final"])

    def test_writing_is_advisory(self):
        required = p.inventory()["gpu_matrix"]
        self.assertIn(p.NETWORK, required)
        self.assertIn(p.RECOVERY, required)
        self.assertNotIn(p.QUALITY, required)
        self.assertTrue(p.relevant(p.WRITER, "gpu_matrix", p.QUALITY))
        self.assertTrue(p.relevant(p.WRITER, "gpu_matrix", p.RECOVERY))
        change = "100644 blob 61217c9f443f8977add86818b819a571cca23bd5"
        self.assertEqual(p.prose_input(change, "gpu_matrix", p.NETWORK), change)
        self.assertEqual(p.prose_input(change, "gpu_matrix", p.RECOVERY), change)
        self.assertNotEqual(p.prose_input(change, "mac", "smoke"), change)
        self.assertEqual(p.prose_input("unknown", "mac", "smoke"), "unknown")

    def test_partial_and_failure(self):
        suite = "gpu_matrix"
        build = json.loads((LEDGER/"builds.json").read_text())[BASE]
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)

            def attempt(name, day, child="", binary=build["windows"]):
                return p.record(folder, suite, BASE, binary, ENV[suite],
                                "https://github.com/PlugableTechnologies/plugable-chat/actions/runs/"+str(build["ci"]),
                                f"2020-12-0{day}T00:00:00Z", f'<testsuite><testcase name="{name}">{child}</testcase></testsuite>')

            def replay():
                return p.plan(folder, BASE, p.inventory(), ENV)

            self.assertFalse(replay()["ready"])
            attempt("crash-capture", 1)
            with self.assertRaises(ValueError):
                attempt(p.NETWORK, 1, binary="0"*64)
            attempt(p.NETWORK, 1)
            attempt(p.NETWORK, 2, "<failure/>")
            self.assertEqual(replay()["scenarios"][suite+"/"+p.NETWORK]["decision"], "blocked")
            path = attempt(p.NETWORK, 3)
            self.assertNotIn(p.NETWORK, replay()["run"][suite])
            self.assertNotIn("crash-capture", replay()["run"][suite])
            self.assertIn(p.NETWORK, p.plan(folder, BASE, p.inventory(), {})["run"][suite])
            attempt(p.NETWORK, 3, "<skipped/>")
            self.assertIn(p.NETWORK, replay()["run"][suite])
            path.write_text("{}")
            with self.assertRaises(ValueError):
                replay()

    def test_history(self):
        catalog = p.inventory()
        history = p.load_attempts(LEDGER/"attempts", catalog, p.git("rev-parse","HEAD").decode().strip())
        observed = sorted(history["gpu_matrix",p.NETWORK])
        self.assertEqual([status for _,status,_,_ in observed[:3]], ["passed","failed","failed"])
        self.assertEqual(p.decide(observed[:3], ENV["gpu_matrix"], {}, "gpu_matrix", p.NETWORK)[0], "blocked")
        self.assertEqual(p.inputs(observed[1][2]["commit"], "gpu_matrix", "crash-capture"),
                         p.inputs(BASE, "gpu_matrix", "crash-capture"))

    def test_skip_does_not_erase_failure(self):
        a = [(1, "failed", {}, "first"), (2, "skipped", {}, "second")]
        result = p.decide(a, {}, {}, "clean_host_cpu", "crash-capture")
        self.assertTrue(result[1].startswith("failed"))

    def test_platform_retry(self):
        tag = "v1.0.0-rc3"
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            def emit(platform):
                manifest, names = packages.expected(tag)[platform]
                folder = root/(platform+"-signed")
                folder.mkdir()
                for name in names:
                    (folder/name).write_bytes(b"package")
                (folder/manifest).write_text("".join(p.digest(b"package")+"  "+n+"\n" for n in names))
                if platform != "windows":
                    for name in names | {manifest}:
                        (folder/(name+".sigstore.json")).write_bytes(b"bundle")

            emit("windows")
            emit("linux")
            seen = []
            with self.assertRaises(FileNotFoundError):
                packages.verify(root, tag, seen.append)
            emit("macos")
            packages.verify(root, tag, seen.append)
            self.assertEqual(seen[:2], seen[2:4])
            with self.assertRaises(ValueError):
                packages.verify(root, tag+"1", seen.append)
            seen[0].write_bytes(b"changed")
            with self.assertRaises(ValueError):
                packages.verify(root, tag, seen.append)

    def test_package_checksums_in_any_order(self):
        # Identical fake packages share one hash, which hid a comparison that only
        # passed when hash order happened to equal name order (v1.0.0-rc3).
        tag = "v1.0.0-rc3"
        for reverse in (False, True):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                for platform, (manifest, names) in packages.expected(tag).items():
                    folder = root/(platform+"-signed")
                    folder.mkdir()
                    contents = sorted((str(i).encode() for i in range(len(names))), key=p.digest, reverse=reverse)
                    lines = []
                    for name, content in zip(sorted(names), contents):
                        (folder/name).write_bytes(content)
                        lines.append(p.digest(content)+"  "+name)
                    end = "\r\n" if platform == "windows" else "\n"
                    (folder/manifest).write_bytes("".join(line+end for line in lines).encode())
                    if platform != "windows":
                        for name in names | {manifest}:
                            (folder/(name+".sigstore.json")).write_bytes(b"bundle")
                self.assertEqual(len(packages.verify(root, tag, lambda path: None)), 15)
                first, second = sorted(packages.expected(tag)["windows"][1])
                folder = root/"windows-signed"
                swapped = (folder/first).read_bytes()
                (folder/first).write_bytes((folder/second).read_bytes())
                (folder/second).write_bytes(swapped)
                with self.assertRaisesRegex(ValueError, "checksum mismatch for windows"):
                    packages.verify(root, tag, lambda path: None)


if __name__ == "__main__":
    unittest.main()
