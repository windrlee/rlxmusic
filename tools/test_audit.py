"""Offline regression checks for adapter and license review tools."""
import io
import json
import unittest
from zipfile import ZipFile
from unittest.mock import patch

from pathlib import Path
from tempfile import TemporaryDirectory

from desktop_deps import check_graph
from desktop_notices import mpl_sources, digest, usage
from mac_review import check_links, app_files
from portable_review import inspect_imports, portable_zip, shader_evidence, native_env
from release_scope import verify_payload, artifact_checks, blockers, verify_notices, BINARY, TARGETS
from platforms import audit
from sources import route, provenance


class AuditTests(unittest.TestCase):
    def test_distribution_scopes(self):
        source = {"upstream": {"status": "approved"}}
        packages = {t: {k: {"status":"approved", "evidence":"fixture"} for k in BINARY} for t in TARGETS}
        packages["windows"]["sdk"]["status"] = "blocked"
        self.assertEqual(blockers(source, {}), [])
        self.assertEqual(blockers(source, packages, "linux"), [])
        self.assertEqual(blockers(source, packages, "windows"), ["windows/sdk"])
        self.assertEqual(blockers(source, packages, "all"), ["windows/sdk"])
        source["upstream"]["status"] = "blocked"
        self.assertEqual(blockers(source, packages, "linux"), ["upstream"])
        del packages["linux"]["notices"]
        with self.assertRaises(ValueError):
            blockers(source, packages, "linux")

    def test_notice_scope(self):
        policy = 'docs/source-policy.md'
        record = {'mg': {'status': 'notice', 'notice': policy + '#mg'}}
        verify_notices(record, [policy])
        with self.assertRaises(ValueError):
            verify_notices(record, [])
        with patch('release_scope.Path.read_text', side_effect=[policy, '## empty']):
            with self.assertRaises(ValueError):
                verify_notices(record, [policy])
        self.assertEqual(blockers(record, {}), [])
        packages = {t: {k: {'status':'approved', 'evidence':'fixture'} for k in BINARY} for t in TARGETS}
        self.assertEqual(blockers(record, packages, 'linux'), ['usage/mg'])
        with self.assertRaises(ValueError):
            verify_notices({'kw': {'status':'notice', 'notice':policy+'#kw'}}, [policy])

    def test_wy_attribution(self):
        policy = 'docs/source-policy.md'
        record = {'wy': {'status':'notice', 'notice':policy+'#wy'}}
        paths = [policy, 'NOTICE', 'licenses/Binaryify-MIT.txt']
        verify_notices(record, paths)
        for missing in paths:
            with self.assertRaises(ValueError):
                verify_notices(record, [p for p in paths if p != missing])
        self.assertEqual(blockers(record, {}), [])

    def test_shared_scope_preserves_unresolved_members(self):
        records = {key: {'status':'blocked'} for key in ('kw','kg','tx')}
        self.assertEqual(blockers(records, {}), ['tme-distribution(kw/kg/tx)'])
        records['kg']['status'] = 'approved'
        self.assertEqual(blockers(records, {}), ['tme-distribution(kw/tx)'])

    def test_source_decision_alone_does_not_clear_package(self):
        records = {key: {'status':'known-risk', 'notice':'docs/source-policy.md#tme'}
                   for key in ('kw', 'kg', 'tx')}
        paths = ['README.md', 'docs/source-policy.md']
        verify_notices(records, paths)
        packages = {t: {k: {'status':'approved', 'evidence':'fixture'} for k in BINARY} for t in TARGETS}
        self.assertEqual(blockers(records, {}), [])
        for target in (*TARGETS, 'all'):
            self.assertEqual(blockers(records, packages, target), ['tme-distribution(kw/kg/tx)'])
        records['tx']['status'] = 'blocked'
        self.assertEqual(blockers(records, {}), ['tme-distribution(tx)'])
        with self.assertRaises(ValueError):
            verify_notices({'privacy':records['kw']}, paths)
        with self.assertRaises(ValueError):
            verify_notices(records, paths[1:])
        with patch('release_scope.Path.read_text', side_effect=['TME docs/source-policy.md#tme', '']):
            with self.assertRaises(ValueError):
                verify_notices(records, paths)
        del records['kw']['notice']
        with self.assertRaises(ValueError):
            verify_notices(records, paths)
        self.assertEqual(blockers(records, {}), ['tme-distribution(kw/tx)'])

    def test_disclosures_keep_platform_checks(self):
        records = json.loads(Path("docs/review.json").read_text(encoding="utf-8"))
        verify_notices(records, ["README.md", "docs/source-policy.md", "NOTICE", "licenses/Binaryify-MIT.txt"])
        packages = {t: {k: {"status":"approved", "evidence":"fixture"} for k in BINARY} for t in TARGETS}
        self.assertEqual(blockers(records, packages, "all"), [])
        packages["linux"]["runtime"]["status"] = "blocked"
        self.assertEqual(blockers(records, packages, "all"), ["linux/runtime"])
        records["kw"]["status"] = "blocked"
        self.assertIn("tme-distribution(kw)", blockers(records, packages, "all"))
        with self.assertRaises(ValueError):
            verify_notices(records, ["README.md", "docs/source-policy.md", "NOTICE", "licenses/Binaryify-MIT.txt"])

    def test_payload_disclosure(self):
        for target in TARGETS:
            mac = target.startswith("macos")
            root = "RLxMusic Community.app/Contents/Resources/" if mac else "RLxMusic/"
            for valid in (True, False):
                inner = io.BytesIO()
                with ZipFile(inner, "w") as z:
                    z.writestr("使用说明.txt", usage() if valid else b"")
                    for item in ("LICENSE", "NOTICE", "licenses/Binaryify-MIT.txt",
                                 "licenses/LX-AM-NOTICE.txt", "licenses/LX-Desktop-supplement.txt"):
                        z.write(item)
                outer = io.BytesIO()
                with ZipFile(outer, "w") as z:
                    z.writestr(root + ("Usage.txt" if mac else "README.txt"), usage())
                    z.writestr(root + "ThirdPartyNotices.zip", inner.getvalue())
                if valid:
                    verify_payload(outer, target, current=True)
                else:
                    with self.assertRaises(ValueError):
                        verify_payload(outer, target, current=True)

    def test_optional_service_only_excluded_for_reviewed_default(self):
        packages = {t: {k: {"status":"approved", "evidence":"fixture"} for k in BINARY} for t in TARGETS}
        source = {"bili":{"status":"notice"}}
        target = packages["macos-arm"]
        target["artifact"]["mode"] = "default"
        self.assertEqual(blockers(source, packages, "macos-arm"), ["usage/bili"])
        target["notices"]["bili_included"] = False
        self.assertEqual(blockers(source, packages, "macos-arm"), [])
        self.assertEqual(blockers(source, packages, "all"), ["usage/bili"])
        target["artifact"]["mode"] = "bili"
        self.assertEqual(blockers(source, packages, "macos-arm"), ["usage/bili"])

    def test_package_approvals_bind_to_archive(self):
        record = dict(status="blocked", file="test.zip", sha256=digest(b"fixture"))
        packages = {"linux": {"artifact":record, "sdk":{"status":"approved"}}}
        self.assertEqual(artifact_checks(packages, "linux", None), ["linux/archive-required"])
        with TemporaryDirectory() as root:
            archive = Path(root) / "test.zip"
            archive.write_bytes(b"fixture")
            self.assertEqual(artifact_checks(packages, "linux", Path(root)), [])
            archive.write_bytes(b"changed")
            self.assertEqual(artifact_checks(packages, "linux", Path(root)), ["linux/archive-mismatch"])
            record["file"] = "../test.zip"
            self.assertEqual(artifact_checks(packages, "linux", Path(root)), ["linux/archive-name"])

    def test_mpl_sources_use_locked_bytes(self):
        key = ("example", "1.0")
        row = dict(license_route="MPL-2.0", sha256_or_git_commit=digest(b"fixture"),
                   source="https://static.crates.io/crates/example/example-1.0.crate")
        with TemporaryDirectory() as root:
            path = Path(root) / "index" / "example-1.0.crate"
            path.parent.mkdir()
            for data in (None, b"wrong"):
                if data:
                    path.write_bytes(data)
                with self.assertRaises(ValueError):
                    mpl_sources([key], {key:row}, Path(root))
            path.write_bytes(b"fixture")
            self.assertEqual(mpl_sources([key], {key:row}, Path(root)),
                             {"mpl/example-1.0.crate": b"fixture"})
            row["source"] = "https://example.invalid/archive"
            with self.assertRaises(ValueError):
                mpl_sources([key], {key:row}, Path(root))

    def test_windows_shaders(self):
        with TemporaryDirectory() as tmp:
            folder = Path(tmp)
            source = b"example\n"
            (folder / "shaders.sha256").write_text(digest(source))
            binary = b""
            for module in ("quad", "opaque_quad", "shadow", "path_tile", "underline",
                           "monochrome_sprite", "subpixel_sprite", "polychrome_sprite"):
                for stage in ("vs", "ps"):
                    path = folder / f"{module}_{stage}.cso"
                    data = b"DXBC" + path.name.encode().ljust(32)
                    path.write_bytes(data)
                    binary += data
            result = shader_evidence(folder, b"example\r\n", binary)
            self.assertEqual(len(result["embedded"]), 16)
            with self.assertRaises(ValueError):
                shader_evidence(folder, b"different", binary)
            with self.assertRaises(ValueError):
                shader_evidence(folder, source, binary[:-1])

    def test_native_preflight(self):
        with patch("portable_review.shutil.which", return_value=None):
            with self.assertRaisesRegex(ValueError, "Missing tools"):
                native_env("linux", "objdump")

    def test_portable_imports(self):
        win = "file format pei-x86-64\n  DLL Name: KERNEL32.dll\n"
        linux = "file format elf64-x86-64\n NEEDED   libc.so.6\n"
        self.assertEqual(inspect_imports("windows", win), ["KERNEL32.dll"])
        self.assertEqual(inspect_imports("linux", linux), ["libc.so.6"])
        for target, sample in [("windows", linux), ("linux", win), ("linux", linux+" RUNPATH /tmp"),
                               ("windows", win+" DLL Name: ../x.dll"), ("linux", linux.splitlines()[0])]:
            with self.assertRaises(ValueError):
                inspect_imports(target, sample)

    def test_portable_archive(self):
        with TemporaryDirectory() as root:
            files = {k:b"fixture" for k in ["LICENSE","NOTICE","README.txt","ThirdPartyNotices.zip","rlxmusic"]}
            output = Path(root) / "sample.zip"
            portable_zip(output, files, "rlxmusic")
            with self.assertRaises(FileExistsError):
                portable_zip(output, files, "rlxmusic")
            files["cache.db"] = b"fixture"
            with self.assertRaises(ValueError):
                portable_zip(output, files, "rlxmusic")
            with self.assertRaises(ValueError):
                app_files(Path(root))

    def test_mac_runtime_libraries(self):
        line = "/usr/lib/libSystem.B.dylib (compatibility version 1.0.0, current version 1.0.0)"
        self.assertEqual(check_links([line]), ["/usr/lib/libSystem.B.dylib"])
        for case in ([], ["@rpath/libtest.dylib"], ["/usr/lib/../third.dylib"], ["/opt/libtest.dylib"]):
            with self.assertRaises(ValueError):
                check_links(case)

    def test_desktop_modes(self):
        base = {("rlxmusic", "0")}
        optional = base | {("bili-dl", "0")}
        check_graph(base, "default")
        for mode in ("bili", "bili-metadata"):
            check_graph(optional, mode)
            with self.assertRaises(SystemExit):
                check_graph(base, mode)
        for keys in (optional, base | {("libfuzzer-sys", "0")}):
            with self.assertRaises(SystemExit):
                check_graph(keys, "default")

    def test_neutral_fields(self):
        self.assertEqual(audit('{"vip": 0, "userid":"0", "dfid":"-"}', "test"), set())

    def test_nonanonymous_fields(self):
        for line in ('("mid", "fixture-123")', '"userid": 123456', '"vip": 1', '"guid": "fixture"'):
            with self.subTest(line=line), self.assertRaises(SystemExit):
                audit(line, "test")

    def test_transport(self):
        with self.assertRaises(SystemExit):
            audit('"http://example.invalid"', "test")
        self.assertEqual(audit('"https://example.invalid:443/path"', "test"), {"example.invalid:443"})

    def test_combined_license(self):
        self.assertEqual(route("(MIT OR Apache-2.0) AND Unicode-3.0"), "Apache-2.0 AND Unicode-3.0")
        self.assertEqual(route("BSD-3-Clause/MIT"), "BSD-3-Clause")
        with self.assertRaises(SystemExit):
            route("MIT OR Unknown")
        with self.assertRaises(SystemExit):
            route("MIT AND Unknown")

    def test_unpinned_origin(self):
        with self.assertRaises(SystemExit):
            provenance({"name":"example", "source":"git+https://github.com/example/example"})


if __name__ == "__main__":
    unittest.main()
