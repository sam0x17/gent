"""Opt-in proof with a disposable LaunchAgent and a temporary user crontab entry."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def table():
    result = subprocess.run(["/usr/bin/crontab", "-l"], env={**os.environ, "LC_ALL": "C"},
                            capture_output=True, timeout=10)
    if result.returncode == 0:
        return result.stdout
    assert result.returncode == 1 and b"no crontab for " in result.stderr
    return b""


def main(source):
    assert sys.platform == "darwin"
    root = Path(tempfile.mkdtemp(prefix="gent-boot-", dir="/private/tmp"))
    binary = root / "Pat's Gent"
    home = root / "Test node"
    shutil.copy2(source, binary)
    before = table()

    def daemon(*args):
        raw = subprocess.check_output([binary, "--home", home, "--json", "daemon", *args], timeout=70)
        return json.loads(raw)

    try:
        installed = daemon("install", "--local", "boot-check")
        service = installed["service"]
        assert service["startup"]["trigger"] == "boot", service["startup"]
        marker = b"# Gent boot " + service["label"].encode() + b" "
        full = table()
        assert full.startswith(before) and full.count(marker) == 1
        header, job = full[len(before):].splitlines()
        assert header.startswith(marker)
        # Run only the job generated for the disposable profile, skipping the delay.
        prefix = b"@reboot /bin/sleep 30 && "
        assert job.startswith(prefix) and str(root).encode() in job

        def trigger():
            env = {key: os.environ[key] for key in ("HOME", "USER", "LOGNAME")}
            env.update(PATH="/usr/bin:/bin", SHELL="/bin/sh")
            subprocess.run(["/bin/sh", "-c", job[len(prefix):].decode()], env=env, check=True, timeout=60)

        pid = installed["daemon"]["pid"]
        assert pid and daemon("install")["daemon"]["pid"] == pid and table() == full
        trigger()
        assert daemon("status")["daemon"]["pid"] == pid
        assert daemon("boot", "off")["service"]["startup"]["trigger"] == "login"
        assert daemon("install")["daemon"]["pid"] == pid and table() == before
        assert not daemon("stop")["daemon"]["running"]
        trigger()
        assert not daemon("boot", "on")["daemon"]["running"] and table() == full
        trigger()
        started = daemon("status")
        assert started["daemon"]["managed"] and started["daemon"]["pid"] != pid
        assert started["service"]["startup"]["trigger"] == "boot"
        print("Default hook, repeat install, opt-out, delayed job and headless start passed")
    finally:
        removed = daemon("uninstall")
        assert not removed["service"]["installed"] and not removed["daemon"]["running"]
        assert table() == before
        shutil.rmtree(root)
        print("Removed disposable service and verified the original crontab byte for byte")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
