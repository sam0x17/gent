"""Run the local headless check with a size budget for its Cargo intermediates."""

from contextlib import ExitStack, contextmanager
import errno
import fcntl
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile


def uses_default_directories():
    if any(key in os.environ for key in (
        "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR",
    )):
        return False
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--no-deps", "--format-version", "1", "--locked", "--offline",
    ]))
    target = Path.cwd() / "target"
    return (not target.is_symlink()
            and metadata["target_directory"] == str(target)
            and metadata.get("build_directory") == str(target))


def open_check_lock(cache):
    marker = cache / ".gent-headless-check-v1.lock"
    cache.parent.mkdir(exist_ok=True)
    if not os.path.lexists(cache):
        # Publish the ownership marker and its directory together. All concurrent
        # first-time callers open the lock from the winning initialization.
        tmp = Path(tempfile.mkdtemp(dir=cache.parent, prefix=".gent-check-init-"))
        (tmp / marker.name).touch()
        try:
            os.rename(tmp, cache)
        except OSError as error:
            (tmp / marker.name).unlink()
            tmp.rmdir()
            if error.errno not in (errno.EEXIST, errno.ENOTEMPTY, errno.ENOTDIR):
                raise
    if cache.is_symlink() or marker.is_symlink() or not marker.is_file():
        return None
    return marker.open("r+b")


def mountpoints():
    if sys.platform.startswith("linux"):
        for line in Path("/proc/self/mountinfo").read_bytes().splitlines():
            field = line.split()[4]
            yield Path(os.fsdecode(re.sub(rb"\\([0-7]{3})", lambda m: bytes([int(m[1], 8)]), field)))
    elif sys.platform == "darwin":
        for line in subprocess.check_output(["/sbin/mount"]).splitlines():
            match = re.fullmatch(rb".+? on (/.*) \([^()]*\)", line)
            if not match:
                raise OSError("unrecognized mount table entry")
            yield Path(os.fsdecode(match[1]))
    else:
        raise OSError("mount table unavailable")


def contains_mount(cache):
    return any(path == cache.parent or path.is_relative_to(cache) for path in mountpoints())


def mount_id(fd):
    if sys.platform.startswith("linux"):
        for line in Path(f"/proc/self/fdinfo/{fd}").read_bytes().splitlines():
            if line.startswith(b"mnt_id:"):
                return int(line.split()[1])
        raise OSError("missing mount ID")
    return os.fstatvfs(fd).f_fsid


@contextmanager
def directory(path, parent=None):
    fd = os.open(path, os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
    try:
        yield fd
    finally:
        os.close(fd)


def remove_tree(parent, name, expected_mount):
    # Open each directory before checking its mount, and enumerate that same fd.
    # On Linux this also catches bind mounts attached after the mount-table check.
    with directory(name, parent) as fd:
        if mount_id(fd) != expected_mount:
            raise OSError("mount inside the check cache")
        with os.scandir(fd) as entries:
            for entry in entries:
                if entry.is_dir(follow_symlinks=False):
                    remove_tree(fd, entry.name, expected_mount)
                else:
                    os.unlink(entry.name, dir_fd=fd)
    os.rmdir(name, dir_fd=parent)


def trim_if_idle(cache, check_lock, budget):
    try:
        fcntl.flock(check_lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        # Device numbers alone miss bind mounts of the same filesystem.
        if contains_mount(cache):
            print("Skipping check cache cleanup across a mount.", file=sys.stderr)
            return
        if cache.resolve() != cache:
            return
        if not os.path.samestat(os.fstat(check_lock.fileno()), os.stat(check_lock.name)):
            return
        with ExitStack() as locks:
            # Cargo 1.98 and 1.100 take this lock in each active build profile.
            # Keep the lock inode in place for any Cargo already waiting on it.
            profiles = []
            expected_mount = mount_id(check_lock.fileno())
            for profile in [cache / "debug", *cache.glob("*/debug")]:
                lock = profile / ".cargo-build-lock"
                if lock.resolve() != lock or not lock.is_file():
                    continue
                if (profile / ".cargo-artifact-lock").exists():
                    continue
                fd = locks.enter_context(directory(profile))
                if mount_id(fd) != expected_mount:
                    return
                lock_fd = os.open(lock.name, os.O_RDWR | os.O_NOFOLLOW, dir_fd=fd)
                handle = locks.enter_context(os.fdopen(lock_fd, "r+b"))
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
                profiles.append(fd)
            if not profiles:
                return
            kib = int(subprocess.check_output(["du", "-skx", cache]).split()[0])
            if kib <= budget * 1024:
                return
            print(f"Check cache uses {kib / 1024:.1f} MiB (budget {budget} MiB). "
                  "Clearing idle check intermediates.", file=sys.stderr)
            # Split build-dir layouts used by the supported client toolchains.
            intermediates = {".fingerprint", "build", "deps", "incremental", "examples"}
            for fd in profiles:
                with os.scandir(fd) as entries:
                    for entry in entries:
                        if entry.name in intermediates and entry.is_dir(follow_symlinks=False):
                            remove_tree(fd, entry.name, expected_mount)
    except BlockingIOError:
        print("Check cache is busy. Deferring the size check.", file=sys.stderr)
    except (OSError, subprocess.CalledProcessError) as error:
        print(f"Check cache cleanup deferred ({error}).", file=sys.stderr)


def main(command):
    setting = os.environ.get("GENT_CHECK_CACHE_MIB", "8192")
    if setting == "off" or not uses_default_directories():
        os.execvp(command[0], command)
    if not setting.isascii() or not setting.isdecimal():
        sys.exit("GENT_CHECK_CACHE_MIB must be a nonnegative integer in MiB or 'off'.")
    budget = int(setting)
    # Cargo can skip file locking on Linux NFS mounts.
    if sys.platform.startswith("linux") and subprocess.check_output(
        ["stat", "-f", "-c", "%T", "."], text=True,
    ).strip().startswith("nfs"):
        os.execvp(command[0], command)
    cache = Path.cwd() / "target" / ".gent-check-cache"
    try:
        mounted = contains_mount(cache)
    except (OSError, subprocess.CalledProcessError) as error:
        print(f"Check cache mount information unavailable ({error}). Using Cargo defaults.", file=sys.stderr)
        os.execvp(command[0], command)
    if mounted:
        print("Mounted target or check cache. Using Cargo's configured directories.", file=sys.stderr)
        os.execvp(command[0], command)
    check_lock = open_check_lock(cache)
    if check_lock is None:
        print(f"Unrecognized check cache at {cache}. Using Cargo's configured directories.", file=sys.stderr)
        os.execvp(command[0], command)
    with check_lock:
        trim_if_idle(cache, check_lock, budget)
        fcntl.flock(check_lock, fcntl.LOCK_UN)
        try:
            # A surviving child can retain its shared lease even if the wrapper
            # exits. Use a separate open file description for exclusive cleanup.
            with open(check_lock.name, "r+b") as lease:
                fcntl.flock(lease, fcntl.LOCK_SH)
                env = {**os.environ, "CARGO_BUILD_BUILD_DIR": str(cache)}
                result = subprocess.run(command, env=env, pass_fds=(lease.fileno(),))
        finally:
            trim_if_idle(cache, check_lock, budget)
    return result.returncode if result.returncode >= 0 else 128 - result.returncode


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
