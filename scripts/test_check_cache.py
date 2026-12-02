"""Exercise the check cache with a dependency-free, disposable Cargo project."""

from concurrent.futures import ThreadPoolExecutor
import fcntl
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest


DRIVER = Path(__file__).with_name("check_cache.py").resolve()


def cargo_fixture_parent():
    # Cargo also discovers configuration above its working directory. TMPDIR
    # can be inside a checkout that redirects every build to a shared target.
    for candidate in (tempfile.gettempdir(), "/tmp", "/var/tmp"):
        root = Path(candidate).resolve()
        if root.is_dir() and not any(
            (parent / ".cargo" / name).is_file()
            for parent in (root, *root.parents) for name in ("config.toml", "config")
        ):
            return root
    raise RuntimeError("No temporary directory outside inherited Cargo configuration")


class CheckCacheTest(unittest.TestCase):
    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory(dir=cargo_fixture_parent())))
        self.target = self.work / "target"
        self.cache = self.target / ".gent-check-cache"
        self.build = self.cache / "debug/build"
        # Keep rustup's selected toolchain. The fixture owns its Cargo home,
        # directories, profiles and compiler flags even inside the managed gate.
        self.env = {
            key: value for key, value in os.environ.items()
            if not key.startswith(("CARGO_", "RUSTC_", "RUSTDOC_"))
            and key not in ("CARGO", "RUSTC", "RUSTDOC", "RUSTFLAGS", "RUSTDOCFLAGS")
        }
        self.env["CARGO_HOME"] = str(self.work / "cargo-home")
        (self.work / "src").mkdir()
        (self.work / "Cargo.toml").write_text('[workspace]\n[package]\nname="probe"\nversion="0.1.0"\nedition="2024"\n')
        (self.work / "src/main.rs").write_text('fn main() { println!("ok"); }')
        subprocess.run(["cargo", "generate-lockfile", "--offline"], check=True, cwd=self.work, env=self.env)

    def run_check(self, mib, *cmd, **env):
        return subprocess.run([sys.executable, DRIVER, *cmd], cwd=self.work, capture_output=True,
                              env={**self.env, "GENT_CHECK_CACHE_MIB": str(mib), **env})

    def check_ok(self, mib, *cmd, **env):
        result = self.run_check(mib, *cmd, **env)
        self.assertEqual(result.returncode, 0, result.stderr.decode())
        return result.stdout

    def test_size_failure_and_cargo_clean(self):
        self.check_ok(8192, "cargo", "build", "--locked", "--offline")
        self.assertTrue(self.build.is_dir())
        receipt = self.target / "proof.txt"
        receipt.write_text("keep")
        (self.build / "link-to-target").symlink_to(self.target, target_is_directory=True)
        self.check_ok(8192, "true")
        self.assertTrue((self.build / "link-to-target").is_symlink())
        (self.build / "large").write_bytes(b"x" * (2 * 1024**2))
        self.check_ok(1, "true")
        self.assertFalse(self.build.exists())

        result = self.run_check(0, "sh", "-ec", "cargo build --locked --offline && exit 23")
        self.assertEqual(result.returncode, 23, result.stderr.decode())
        self.assertFalse(self.build.exists())
        (self.work / "src/main.rs").write_text('compile_error!("deliberate failure");')
        result = self.run_check(0, "cargo", "build", "--locked", "--offline")
        self.assertEqual(result.returncode, 101, result.stderr.decode())
        self.assertFalse(self.build.exists())
        self.assertEqual(subprocess.check_output([self.target / "debug/probe"]), b"ok\n")
        self.assertEqual(receipt.read_text(), "keep")
        subprocess.run(["cargo", "clean", "--locked", "--offline"], check=True, cwd=self.work, env=self.env)
        self.assertFalse(self.cache.exists())

    def test_concurrent_initialization_and_locks(self):
        with ThreadPoolExecutor(max_workers=8) as pool:
            results = list(pool.map(lambda _: self.check_ok(0, "printenv", "CARGO_BUILD_BUILD_DIR"), range(8)))
        self.assertEqual(set(results), {os.fsencode(self.cache) + b"\n"})
        self.check_ok(8192, "cargo", "build", "--locked", "--offline")
        with (self.cache / ".gent-headless-check-v1.lock").open("r+b") as other_check:
            fcntl.flock(other_check, fcntl.LOCK_SH)
            self.check_ok(0, "true")
            self.assertTrue(self.build.is_dir())

        (self.work / "build.rs").write_text("""
            fn main() {
                std::fs::write("building", "").unwrap();
                for _ in 0..600 {
                    if std::path::Path::new("finish").exists() { return; }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                panic!("timed out");
            }
        """)
        env = {**self.env, "CARGO_BUILD_BUILD_DIR": str(self.cache)}
        with subprocess.Popen(["cargo", "build", "--locked", "--offline"], cwd=self.work, env=env) as cargo:
            try:
                deadline = time.monotonic() + 45
                while not (self.work / "building").exists():
                    self.assertIsNone(cargo.poll())
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(0.05)
                self.check_ok(0, "true")
                self.assertTrue(self.build.is_dir())
            finally:
                (self.work / "finish").touch()
        self.assertEqual(cargo.returncode, 0)
        self.check_ok(0, "true")
        self.assertFalse(self.build.exists())

    def test_caller_directories_and_foreign_cache(self):
        for key in ("CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"):
            self.check_ok(0, "true", **{key: str(self.work / "external")})
        (self.work / ".cargo").mkdir()
        config = self.work / ".cargo/config.toml"
        for key in ("target-dir", "build-dir"):
            config.write_text(f'[build]\n{key} = "external"\n')
            self.check_ok(0, "true")
        config.unlink()
        self.check_ok("off", "true")
        self.assertFalse(self.cache.exists())
        self.cache.mkdir(parents=True)
        receipt = self.cache / "receipt"
        receipt.touch()
        self.check_ok(0, "sh", "-ec", 'test -z "${CARGO_BUILD_BUILD_DIR+x}"')
        self.assertTrue(receipt.exists())

    @unittest.skipUnless(sys.platform.startswith("linux") and shutil.which("unshare"), "Linux mount namespaces")
    def test_same_device_mount(self):
        isolate = ["unshare", "-Urnm"]
        probe_mount = [*isolate, "sh", "-ec", "mount --make-rprivate / && mount --bind . ."]
        if subprocess.run(probe_mount, cwd=self.work, capture_output=True).returncode:
            self.skipTest("unprivileged bind mounts unavailable")
        self.check_ok(8192, "cargo", "build", "--locked", "--offline")
        (self.work / "outside").mkdir()
        (self.work / "outside/receipt").touch()
        # Attach the bind mount during the wrapped command, after the initial
        # size check, so cleanup on exit encounters a real mounted subtree.
        cmd = """
            mount --make-rprivate /
            export GENT_CHECK_CACHE_MIB=1
            "$1" "$2" sh -ec '
                build="$CARGO_BUILD_BUILD_DIR/debug/build"
                mkdir "$build/mounted"
                mount --bind outside "$build/mounted"
                test "$(stat -c %d outside)" = "$(stat -c %d "$build")"
                dd if=/dev/zero of="$build/payload" bs=1M count=2 status=none
            '
            test -f outside/receipt
            test -f target/.gent-check-cache/debug/build/payload
        """
        # Leave the cache below the entry budget when the check starts.
        self.check_ok(0, "true")
        self.build.mkdir()
        subprocess.run([*isolate, "sh", "-ec", cmd, "sh", sys.executable, DRIVER],
                       check=True, cwd=self.work, env=self.env)


if __name__ == "__main__":
    unittest.main()
