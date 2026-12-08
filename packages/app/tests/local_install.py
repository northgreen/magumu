"""真实 Linux 发布物的本地安装、原子升级与安全卸载回归。"""

import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

APP = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(APP))
from unittest import mock

import install as installer
from release_inventory import verify, write_manifest

RELEASE = os.environ.get("MAGUMU_TEST_RELEASE")


@unittest.skipUnless(RELEASE, "请用 MAGUMU_TEST_RELEASE 指定真实发布物")
class LocalInstall(unittest.TestCase):
    """所有测试通过临时目录拥有自身产物，保持用户数据与共享构建原样。"""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="magumu install 测试 ")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.prefix = self.root / "user prefix with spaces"
        self.caller = self.root / "unrelated cwd"
        self.caller.mkdir()
        assert RELEASE is not None
        self.release = Path(RELEASE).resolve()
        verify(self.release)
        self.installer = self.release / "installer/install.py"
        for name in (
            "install.py",
            "installation_validation.py",
            "release_inventory.py",
            "distribution_build.py",
            "distribution_freshness.py",
            "distribution_contract.py",
        ):
            self.assertEqual(
                (self.release / "installer" / name).read_bytes(),
                (APP / name).read_bytes(),
                "请重新冻结发布物，使安装验收运行当前实现",
            )
        self.environment = {
            **os.environ,
            "HOME": str(self.root / "private home"),
            "XDG_CONFIG_HOME": str(self.root / "config"),
            "XDG_STATE_HOME": str(self.root / "state"),
            "XDG_CACHE_HOME": str(self.root / "cache"),
        }
        for key in ("MAGUMU_CONFIG", "MAGUMU_LOG"):
            self.environment.pop(key, None)

    def invoke(
        self, command="install", release=None, prefix=None, destdir="", success=True
    ):
        """从异目录执行真实安装入口并核对显式错误类型。"""
        arguments = [
            sys.executable,
            str(self.installer),
            command,
            "--prefix",
            str(prefix or self.prefix),
            "--destdir",
            str(destdir),
        ]
        if command == "install":
            arguments.extend(["--release", str(release or self.release)])
        result = subprocess.run(
            arguments,
            check=False,
            cwd=self.caller,
            env=self.environment,
            text=True,
            capture_output=True,
            timeout=90,
        )
        if success:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("DistributionError:", result.stderr)
        return result

    def current(self, prefix=None):
        """读取当前真实发布代次。"""
        return (prefix or self.prefix) / "lib/magumu/current"

    def test_real_prefix_spaces_reinstall_and_uninstall(self):
        self.invoke()
        current = self.current()
        initial = current.resolve()
        self.assertTrue((initial / "magumu-diagram-worker").is_file())
        self.assertEqual(verify(initial), verify(self.release))
        result = subprocess.run(
            [
                str(self.prefix / "bin/magumu"),
                "--headless",
                "--memory",
                "--no-log",
                "--prompt",
                "installation check",
            ],
            check=False,
            cwd=self.caller,
            env=self.environment,
            text=True,
            capture_output=True,
            timeout=30,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("NoAvailableModel", result.stderr)
        self.invoke()
        self.assertNotEqual(initial, current.resolve())
        self.assertTrue(initial.is_dir())
        # 卸载保持所有清单外数据，包括同一 PREFIX 中的用户文件。
        protected = []
        for relative in (
            "config/keys.json",
            "state/history.jsonl",
            "state/knowledge.db",
            "user prefix with spaces/notes",
        ):
            path = self.root / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"user-owned\x00secret")
            protected.append(path)
        self.invoke("uninstall")
        self.invoke("uninstall")
        self.assertFalse(current.exists())
        self.assertFalse((self.prefix / "bin/magumu").is_symlink())
        for path in protected:
            self.assertEqual(path.read_bytes(), b"user-owned\x00secret")

    def candidate(self):
        """复制独立候选，测试从未改动共享发布源。"""
        path = self.root / "candidate"
        shutil.copytree(self.release, path)
        return path

    def test_installed_pty_http_and_adjacent_worker(self):
        self.invoke()
        result = subprocess.run(
            [sys.executable, str(APP / "tests/pty_packaged_diagram.py")],
            check=False,
            cwd=self.caller,
            env={
                **self.environment,
                "MAGUMU_BIN": str(self.prefix / "bin/magumu"),
            },
            text=True,
            capture_output=True,
            timeout=90,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("邻接worker", result.stdout)

    def test_uninstall_waits_for_real_application_shutdown(self):
        import presentation_terminal as support

        self.invoke()
        workspace = self.root / "live application"
        workspace.mkdir()
        config = {
            "roles": [{"name": "reader", "system_prompt": "local", "tools": []}],
            "providers": [],
        }
        with mock.patch.object(support, "BINARY", self.prefix / "bin/magumu"):
            terminal = support.Terminal(workspace, config)
            try:
                terminal.until(
                    lambda: "Builder" in terminal.visible(), "安装宿主运行租约"
                )
                failed = self.invoke("uninstall", success=False)
                self.assertIn("InstallationBusy", failed.stderr)
                self.assertTrue((self.prefix / "bin/magumu").is_file())
                terminal.close()
                self.invoke("uninstall")
                self.assertFalse((self.prefix / "bin/magumu").is_symlink())
            finally:
                terminal.dispose()

    def test_installed_external_lua_model_executes_real_request(self):
        self.invoke()
        release = self.current().resolve()
        executable = release / "magumu"
        host_digest = hashlib.sha256(executable.read_bytes()).hexdigest()
        runtime_path = release / "components/lua-runtime.json"
        runtime = json.loads(runtime_path.read_text())
        runtime["path"] = str((runtime_path.parent / runtime["path"]).resolve())
        self.assertEqual(Path(runtime["path"]).parent, release / "modules")
        model_path = release / "components/model.json"
        model = json.loads(model_path.read_text())
        model["path"] = str((model_path.parent / model["path"]).resolve())
        config = self.caller / "lua.json"
        config.write_text(
            json.dumps(
                {
                    "roles": [
                        {"name": "reader", "system_prompt": "local", "tools": []}
                    ],
                    "providers": [],
                    "components": [model, runtime],
                }
            )
        )
        result = subprocess.run(
            [
                str(self.prefix / "bin/magumu"),
                "--headless",
                "--memory",
                "--no-log",
                "--config",
                str(config),
                "--prompt",
                "installed lua",
            ],
            cwd=self.caller,
            env=self.environment,
            check=False,
            text=True,
            capture_output=True,
            timeout=30,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout)["result"], "Lua组件模型已完成请求")
        self.assertEqual(
            hashlib.sha256(executable.read_bytes()).hexdigest(), host_digest
        )

    def test_corrupt_upgrade_keeps_running_version(self):
        self.invoke()
        old = self.current().resolve()
        candidate = self.candidate()
        with (candidate / "magumu").open("ab") as stream:
            stream.write(b"corruption")
        self.invoke(release=candidate, success=False)
        self.assertEqual(self.current().resolve(), old)
        self.assertEqual(verify(old), verify(self.release))

    def test_executable_failure_after_checksum_keeps_old_version(self):
        self.invoke()
        old = self.current().resolve()
        candidate = self.candidate()
        (candidate / "magumu").write_text("#!/bin/sh\nexit 77\n")
        write_manifest(candidate, verify(self.release)["modules"])
        failed = self.invoke(release=candidate, success=False)
        self.assertIn("候选宿主运行校验失败", failed.stderr)
        self.assertEqual(self.current().resolve(), old)
        self.assertEqual(len(list(old.parent.iterdir())), 1)

    def test_pointer_sync_failure_rolls_back_old_release(self):
        self.invoke()
        old = self.current().resolve()
        synchronize = installer.sync_directory

        def fail_after_switch(path):
            if path == self.current().parent and self.current().resolve() != old:
                raise OSError("injected directory sync failure")
            synchronize(path)

        with (
            mock.patch.object(installer, "sync_directory", fail_after_switch),
            self.assertRaisesRegex(OSError, "injected"),
        ):
            installer.install(self.release, self.prefix)
        self.assertEqual(self.current().resolve(), old)
        self.assertEqual(len(list(old.parent.iterdir())), 1)

    def test_checksum_valid_bad_worker_protocol_keeps_old_release(self):
        self.invoke()
        old = self.current().resolve()
        candidate = self.candidate()
        (candidate / "magumu-diagram-worker").write_text(
            "#!/bin/sh\nprintf 'NEXT-DIAGRAM/2\\nOK\\nStart Finish\\n'\n"
        )
        write_manifest(candidate, verify(self.release)["modules"])
        failed = self.invoke(release=candidate, success=False)
        self.assertIn("候选 worker 协议校验失败", failed.stderr)
        self.assertEqual(self.current().resolve(), old)

    def test_checksum_valid_bad_abi_and_bad_major_keep_old_release(self):
        self.invoke()
        old = self.current().resolve()
        candidate = self.candidate()
        original = verify(self.release)
        module = original["modules"][0]
        artifact = candidate / module["path"]
        content = artifact.read_bytes()
        artifact.write_bytes(b"invalid-native-library")
        write_manifest(candidate, original["modules"])
        failed = self.invoke(release=candidate, success=False)
        self.assertIn("候选模块 ABI 校验失败", failed.stderr)
        self.assertEqual(self.current().resolve(), old)
        artifact.write_bytes(content)
        modules = json.loads(json.dumps(original["modules"]))
        modules[0]["interface"]["major"] += 1
        write_manifest(candidate, modules)
        failed = self.invoke(release=candidate, success=False)
        self.assertIn("候选模块 ABI 校验失败", failed.stderr)
        self.assertIn("需要", failed.stderr)
        self.assertEqual(self.current().resolve(), old)

    def test_uninstall_preserves_extra_directory(self):
        self.invoke()
        extra = self.current().resolve() / "user-directory"
        extra.mkdir()
        self.invoke("uninstall", success=False)
        self.assertTrue(extra.is_dir())
        self.assertTrue((self.prefix / "bin/magumu").is_file())

    def parallel_operations(self, commands):
        """两个进程竞争同一安装锁，退出前始终排空自己的子进程。"""
        processes = []
        try:
            for command in commands:
                arguments = [
                    sys.executable,
                    str(self.installer),
                    command,
                    "--prefix",
                    str(self.prefix),
                ]
                if command == "install":
                    arguments.extend(["--release", str(self.release)])
                processes.append(
                    subprocess.Popen(
                        arguments,
                        cwd=self.caller,
                        env=self.environment,
                        text=True,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                    )
                )
            for process in processes:
                stdout, stderr = process.communicate(timeout=120)
                self.assertEqual(process.returncode, 0, stdout + stderr)
        finally:
            for process in processes:
                if process.poll() is None:
                    process.kill()
                process.communicate(timeout=5)

    def test_parallel_installers_publish_complete_generations(self):
        self.invoke()
        initial = self.current().resolve()
        self.parallel_operations(("install", "install"))
        self.assertNotEqual(initial, self.current().resolve())
        releases = list(initial.parent.iterdir())
        self.assertEqual(len(releases), 3)
        for release in releases:
            self.assertEqual(verify(release), verify(self.release))

    def test_uninstall_and_reinstall_share_one_lock_inode(self):
        self.invoke()
        lock = self.current().parent / "install.lock"
        inode = lock.stat().st_ino
        self.parallel_operations(("uninstall", "install"))
        self.assertEqual(lock.stat().st_ino, inode)
        if self.current().is_symlink():
            self.assertEqual(verify(self.current().resolve()), verify(self.release))
            self.assertTrue((self.prefix / "bin/magumu").is_file())
        else:
            self.assertFalse((self.prefix / "bin/magumu").is_symlink())

    def test_destdir_and_make_thin_entry(self):
        staging = self.root / "destdir with spaces"
        prefix = Path("/opt/magumu prefix")
        environment = {
            **self.environment,
            "PREFIX": str(prefix),
            "DESTDIR": str(staging),
            "RELEASE": str(self.release),
        }
        for command in ("install", "uninstall"):
            result = subprocess.run(
                ["make", "-f", str(APP.parents[1] / "Makefile"), command],
                check=False,
                cwd=self.caller,
                env=environment,
                text=True,
                capture_output=True,
                timeout=90,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            installed = staging / prefix.relative_to("/")
            if command == "install":
                self.assertTrue((installed / "bin/magumu").is_file())
                target = os.readlink(installed / "bin/magumu")
                self.assertFalse(target.startswith(str(staging)))
            else:
                self.assertFalse((installed / "bin/magumu").exists())

    def test_foreign_binary_and_symlink_prefix_are_preserved(self):
        (self.prefix / "bin").mkdir(parents=True)
        binary = self.prefix / "bin/magumu"
        binary.write_text("user executable")
        self.invoke(success=False)
        self.assertEqual(binary.read_text(), "user executable")
        alias = self.root / "prefix alias"
        alias.symlink_to(self.prefix, target_is_directory=True)
        self.invoke(prefix=alias, success=False)
        self.assertEqual(binary.read_text(), "user executable")

    def test_uninstall_preserves_modified_installed_files(self):
        self.invoke()
        binary = self.current().resolve() / "config.example.json"
        binary.write_text("user customization")
        self.invoke("uninstall", success=False)
        self.assertEqual(binary.read_text(), "user customization")
        self.assertTrue((self.prefix / "bin/magumu").is_file())

    def test_manifest_traversal_and_symlink_resource_are_rejected(self):
        candidate = self.candidate()
        manifest = candidate / "release-manifest.json"
        document = json.loads(manifest.read_text())
        document["files"]["../escape"] = {
            "sha256": hashlib.sha256(b"").hexdigest(),
            "size": 0,
            "mode": 0o644,
        }
        manifest.write_text(json.dumps(document))
        self.invoke(release=candidate, success=False)
        manifest.write_bytes((self.release / manifest.name).read_bytes())
        resource = candidate / "config.example.json"
        resource.unlink()
        resource.symlink_to(self.release / "config.example.json")
        self.invoke(release=candidate, success=False)
        self.assertFalse(self.current().exists())


if __name__ == "__main__":
    unittest.main()
