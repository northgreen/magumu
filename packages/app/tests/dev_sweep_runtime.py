"""真实Cargo/sweep仅运行于自动回收的临时target。"""

import json
import os
import random
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import dev_maintenance as maintenance
from distribution_freshness import BuildFreshness
from distribution_build import cargo_metadata, build


class Runtime(unittest.TestCase):
    def test_generated_cold_hot_chain_release_and_incremental(self):
        tool = maintenance.check_tools()
        with tempfile.TemporaryDirectory(prefix="magumu-sweep-runtime-") as tmp:
            root = Path(tmp)
            token = str(random.getrandbits(48))
            host, module, dependency = [
                n + token for n in ("host", "mod", "dep")
            ]
            (root / "Cargo.toml").write_text(
                '[workspace]\nresolver="3"\nmembers=['
                + ','.join(json.dumps("packages/" + n)
                           for n in (host, module, dependency))
                + ']\n[profile.dev]\ndebug=0\n', encoding="utf-8",
            )
            for name in (host, module, dependency):
                directory = root / "packages" / name
                (directory / "src").mkdir(parents=True)
                manifest = '[package]\nname="' + name + '"\n'
                manifest += 'version="0.0.0"\nedition="2024"\n'
                if name == dependency:
                    manifest += '[features]\nextra=[]\n'
                    code = 'pub fn value()->u64 { 42 }\n'
                    filename = "lib.rs"
                else:
                    if name == module:
                        manifest += '[lib]\ncrate-type=["cdylib"]\n'
                    manifest += '[dependencies]\n' + dependency + '={path="../'
                    manifest += dependency + '"'
                    manifest += ',features=["extra"]' if name == module else ''
                    manifest += '}\n'
                    code = ('pub fn value()->u64 {' + dependency + '::value()}')
                    filename = "lib.rs"
                    if name == host:
                        code = 'fn main(){println!("{}",' + dependency
                        code += '::value());}\n'
                        filename = "main.rs"
                (directory / "Cargo.toml").write_text(manifest)
                (directory / "src" / filename).write_text(code)
            specification = {
                "format": 2, "build_targets": [
                    {"package": host, "kind": "bin", "name": host},
                    {"package": module, "kind": "lib", "name": module},
                ], "binaries": [host], "modules": [{
                    "name": module, "role": "fixture", "interface": {
                        "namespace": "fixture", "name": "module", "major": 1,
                    },
                }], "module_manifests": [], "resources": [],
                "documents": [], "generated": [],
            }
            (root / "packages/app").mkdir(parents=True)
            (root / "packages/app/distribution.json").write_text(
                json.dumps(specification)
            )
            target = root / "target"
            with patch.dict(os.environ, {"CARGO_TARGET_DIR": str(target)}):
                subprocess.run(["cargo", "test", "-p", host, "--no-run"],
                               cwd=root, check=True)
                metadata = cargo_metadata(root)
                owner = BuildFreshness(root, "debug", metadata)
                with owner.lock():
                    first = build(root, "dev", locked=owner, unified=True,
                                  collect_artifacts=True)
                artifacts = {Path(f) for a in first for f in a["filenames"]}
                release = target / "release" / "retained"
                release.parent.mkdir()
                release.write_bytes(os.urandom(50))
                release_bytes = release.read_bytes()
                stale = target / "release/.fingerprint/stale-1234567890abcdef"
                stale.mkdir(parents=True)
                (stale / "lib-stale").write_bytes(os.urandom(8))
                os.utime(stale / "lib-stale", ns=(0, 0))
                for directory in ("deps", "build"):
                    (target / "release" / directory).mkdir()
                old_release = target / "release/deps/stale-1234567890abcdef"
                old_release.write_bytes(os.urandom(40))
                old_release_bytes = old_release.read_bytes()
                before = set((target / "debug/.fingerprint").iterdir())
                for group in before:
                    for path in group.iterdir():
                        os.utime(path, ns=(0, path.stat().st_mtime_ns))
                incremental = set((target / "debug/incremental").iterdir())
                for _ in range(2):
                    # 此target属于本fixture，其他工作区的Cargo与其无关。
                    with patch.object(maintenance, "check_cargo_processes"):
                        maintenance.maintain_target(root, tool, False)
                    self.assertTrue(all(p.is_file() for p in artifacts))
                    self.assertEqual(release.read_bytes(), release_bytes)
                    self.assertEqual(old_release.read_bytes(),
                                     old_release_bytes)
                    self.assertTrue(all(p.exists() for p in incremental))
                after = set((target / "debug/.fingerprint").iterdir())
                self.assertTrue(before - after, "旧测试指纹应已回收")
                with owner.lock():
                    hot = build(root, "dev", locked=owner, unified=True,
                                collect_artifacts=True)
                self.assertTrue(hot)
                self.assertTrue(all(a["fresh"] for a in hot))
                support = [a for a in hot if a["target"]["name"] == dependency]
                self.assertTrue(support)
                self.assertTrue(all("extra" in a["features"] for a in support))


if __name__ == "__main__":
    unittest.main()
