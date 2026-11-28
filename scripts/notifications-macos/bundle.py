"""Find the signed app produced by the macOS CLI build."""
import json
from pathlib import Path
import subprocess


ROOT = Path(__file__).resolve().parents[2]


def build_tray():
    build = subprocess.run(
        ["cargo", "build", "--locked", "-p", "gent-link", "--message-format=json-render-diagnostics"],
        cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    if build.returncode:
        raise RuntimeError(f"stage=build_failed status={build.returncode}")
    for line in build.stdout.splitlines():
        record = json.loads(line)
        if record["reason"] == "build-script-executed":
            executable = Path(record["out_dir"]) / "Gent.app/Contents/MacOS/GentDesktop"
            if executable.is_file():
                subprocess.run(["/usr/bin/codesign", "--verify", "--strict",
                                "-R=identifier link.gent.notifications", executable.parents[2]], check=True)
                return executable
    raise RuntimeError("Cargo did not produce the Gent tray bundle")
