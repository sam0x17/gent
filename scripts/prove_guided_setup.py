#!/usr/bin/env python3
"""Opt-in PTY setup proof with disposable services and host configuration.

Uses the real systemd/launchd manager and optionally an isolated native Codex
server. Makes no model calls and never changes the real host integrations.
"""
import argparse
import errno
import json
import os
from pathlib import Path
import pty
import select
import shlex
import shutil
import subprocess
import tempfile
import time
import tomllib


def terminal(command, env, replies):
    master, slave = pty.openpty()
    output = bytearray()
    seen = []
    process = None
    try:
        process = subprocess.Popen(command, stdin=slave, stdout=slave, stderr=slave, env=env)
        os.close(slave)
        slave = None
        deadline = time.monotonic() + 150
        while time.monotonic() < deadline:
            if select.select([master], [], [], .05)[0]:
                try:
                    data = os.read(master, 65536)
                except OSError as error:
                    if error.errno == errno.EIO:
                        break
                    raise
                if not data:
                    break
                output.extend(data)
                text = output.decode(errors="replace")
                for prompt, reply in replies.items():
                    if prompt in text and prompt not in seen:
                        seen.append(prompt)
                        os.write(master, reply)
            elif process.poll() is not None:
                break
        else:
            raise AssertionError("setup prompt timed out: " + output.decode(errors="replace"))
        return process.wait(timeout=5), output.decode(errors="replace"), seen
    finally:
        if process is not None and process.poll() is None:
            process.kill()
            process.wait()
        os.close(master)
        if slave is not None:
            os.close(slave)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--codex", type=Path)
    parser.add_argument("--quip", type=Path, help="Use a real Quip CLI in the isolated profile")
    args = parser.parse_args()
    os.umask(0o077)
    root = Path(tempfile.mkdtemp(prefix="gent-guided-")).resolve()
    print("Private proof output: " + str(root), flush=True)
    home = root / "node"
    user = root / "user"
    user.mkdir()
    env = dict(os.environ, HOME=str(user), CODEX_HOME=str(root / "codex"),
               CLAUDE_CONFIG_DIR=str(root / "claude"), QUIP_CONFIG_HOME=str(root / "Quip's profile"),
               QUIP_HOME=str(root / "quip-state"), SHELL="/bin/zsh", TERM="dumb")
    env.pop("XDG_CONFIG_HOME", None)
    env.pop("ZDOTDIR", None)
    env.pop("GENT_HOME", None)
    base = [str(args.binary.resolve()), "--home", str(home)]
    availability = "Is this node always connected?"
    quip_prompt = "Set up Gent for Quip (chat-scoped MCP)?"
    prompts = ["Set up Gent for Codex CLI?", "Set up Gent for Codex in VS Code?",
               "Set up Gent for Claude Code (CLI and VS Code)?", quip_prompt]
    replies = {p: b"n\n" for p in prompts}
    replies[quip_prompt] = b"\n"  # Exercise the default opt-out.
    replies.update({availability: b"n\n", "Enable startup before login?": b"n\n", "Install shell PATH and completions?": b"n\n",
                    "Make all supported chats on this system discoverable by Gent?": b"n\n"})

    def cli(*args):
        result = subprocess.run(base + ["--json", *args], env=env, capture_output=True,
                                text=True, check=True, timeout=60)
        return json.loads(result.stdout)

    def run(name, arguments, answers, expected):
        code, text, seen = terminal(base + arguments, env, answers)
        (root / (name + ".log")).write_text(text)
        assert code == expected, text
        assert text.count(availability) == int(availability in seen)
        return text, seen

    native = False
    try:
        text, seen = run("fresh", ["setup", "--local", "guided-proof"], replies, 0)
        assert all(p in seen for p in prompts)
        assert all(p + (" [y/N]" if p == quip_prompt else " [Y/n]") in text for p in seen if p != availability)
        default = "[y/N]" if "looks like a laptop" in text else "[Y/n]"
        assert availability in seen and f"{availability} {default}" in text
        assert "web connector" in text
        assert cli("node", "availability")["availability"] == "occasional"
        assert text.index(availability) < text.index("Gent daemon is running.") < text.index(prompts[0])
        assert cli("daemon", "status")["daemon"]["running"]
        identity = (home / "identity.key").read_bytes()
        assert not Path(env["CODEX_HOME"]).exists() and not Path(env["CLAUDE_CONFIG_DIR"]).exists()

        assert not Path(env["QUIP_CONFIG_HOME"]).exists()

        # A failed native startup must not hide the remaining integration prompts.
        fakebin = root / "bin"
        fakebin.mkdir()
        fake = fakebin / "codex"
        fake.write_text("#!/bin/sh\necho 'fixture startup unavailable' >&2\nexit 9\n")
        fake.chmod(0o700)
        # First simulate an enable failure after a successful scope probe.
        quip = fakebin / "quip"
        fixture = """#!/usr/bin/env python3
import os, sys, tomllib
from pathlib import Path
if sys.argv[1] == "--state-dir":
    _, _, state, config_opt, config, *cmd = sys.argv
    assert (config_opt, cmd) == ("--config-dir", ["mcp", "list"])
    assert Path(state).parent == Path(config).parent == Path.cwd() and not Path(state).exists()
else:
    config = os.environ["QUIP_CONFIG_HOME"]
    assert sys.argv[1:] == ["--config-dir", config, "mcp", "enable", "gent"]
path = Path(config) / "settings.toml"
entry = tomllib.loads(path.read_text())["mcp"]["servers"]["gent"]
assert entry["connection_scope"] == "chat" and entry["enabled"] is False
if sys.argv[1] == "--config-dir":
    if "FAIL_ENABLE" in os.environ:
        sys.exit(1)
    path.write_text(path.read_text().replace("enabled = false", "enabled = true"))
"""
        quip.write_text(fixture)
        quip.chmod(0o700)
        env["PATH"] = str(fakebin) + os.pathsep + env["PATH"]
        env["FAIL_ENABLE"] = "1"
        only_quip = {**replies, quip_prompt: b"y\n"}
        failed, seen = run("quip-retry", ["setup"], only_quip, 3)
        assert "mcp enable gent" in failed and "Install shell PATH and completions?" in seen
        assert cli("integration", "status", "quip")["state"] == "approval_required"
        del env["FAIL_ENABLE"]
        if args.quip:
            quip.unlink()
            quip.symlink_to(args.quip.resolve())
        # Neither a normal install, default No nor unattended setup should
        # turn a previously disabled server back on.
        assert cli("integration", "install", "quip")["state"] == "approval_required"
        run("quip-skip-disabled", ["setup"], replies, 0)
        run("quip-unattended", ["setup", "--no-input"], {}, 0)
        assert not cli("integration", "status", "quip")["enabled"]
        selected = dict(replies, **{p: b"y\n" for p in prompts})
        selected[availability] = b"\n"
        selected["Install shell PATH and completions?"] = b"y\n"
        text, seen = run("partial", ["setup"], selected, 3)
        assert availability + " [y/N]" in text
        assert cli("node", "availability")["effective"] == "occasional"
        assert all(p in seen for p in prompts) and "gent integration start codex" in text
        assert cli("daemon", "status")["daemon"]["running"]
        assert cli("integration", "status", "codex")["state"] == "configured"
        assert cli("integration", "status", "claude-code")["state"] == "configured"
        status = cli("integration", "status", "quip")
        assert status["state"] == "configured" and status["enabled"]
        assert "mcp enable gent" not in text and "gent_register with provider quip" in text
        entry = tomllib.loads(Path(status["server_config"]).read_text())["mcp"]["servers"]["gent"]
        assert entry["args"] == ["--home", str(home), "mcp", "serve", "--host", "quip"]
        assert entry["executable"] == base[0] and entry["cwd"] == str(home)
        manual = cli("integration", "config", "quip")["mcp"]["servers"]["gent"]
        assert entry == {"enabled": True, **manual}
        approved = Path(status["server_config"]).read_bytes()
        run("quip-idempotent", ["setup"], only_quip, 0)
        assert Path(status["server_config"]).read_bytes() == approved
        assert "gent shell" in (user / ".zshrc").read_text()
        assert (home / "identity.key").read_bytes() == identity

        if args.codex:
            fake.write_text("#!/bin/sh\nexec " + shlex.quote(str(args.codex.resolve())) + ' "$@"\n')
            native = True
            run("native-retry", ["setup"], selected, 0)
            assert cli("integration", "status", "codex", "--live")["runtime"]["connected"]

        snapshots = {p: p.read_bytes() for directory in (user, Path(env["CODEX_HOME"]), Path(env["CLAUDE_CONFIG_DIR"]), Path(env["QUIP_CONFIG_HOME"]))
                     for p in directory.rglob("*") if p.is_file() and p.suffix in (".toml", ".json", ".zshrc")}
        for name, arguments in [("no-input", ["setup", "--no-input"]),
                                ("json", ["setup", "--json"]),
                                ("verbose", ["setup", "--verbose"])]:
            text, seen = run(name, arguments, {}, 0)
            assert not seen and not any(p in text for p in replies)
            assert cli("node", "availability")["availability"] == "occasional"
        text, seen = run("decline-existing", ["daemon", "install", "--availability", "always"], replies, 0)
        assert availability not in seen and cli("node", "availability")["effective"] == "always"
        assert all(p in seen for p in prompts)
        assert all(p.read_bytes() == data for p, data in snapshots.items())
        assert (home / "identity.key").read_bytes() == identity

        cancelled = dict(replies)
        cancelled[prompts[0]] = b"\x04"
        text, _ = run("interrupted", ["setup"], cancelled, 1)
        assert availability + " [Y/n]" in text
        assert cli("daemon", "status")["daemon"]["running"]
        assert (home / "identity.key").read_bytes() == identity
        run("resume", ["setup"], replies, 0)
        assert not tomllib.loads((home / "config.toml").read_text())["discovery"]["enabled"]
        discovery = "Make all supported chats on this system discoverable by Gent?"
        for name, reply, default, enabled in [("enable", b"\n", "[Y/n]", True),
                                               ("keep", b"\n", "[Y/n]", True),
                                               ("disable", b"n\n", "[Y/n]", False)]:
            answers = dict(replies)
            answers[discovery] = reply
            text, seen = run("discovery-" + name, ["setup"], answers, 0)
            assert discovery in seen and discovery + " " + default in text
            assert tomllib.loads((home / "config.toml").read_text())["discovery"]["enabled"] == enabled
            assert (home / "identity.key").read_bytes() == identity

        profile = env["QUIP_CONFIG_HOME"]
        env["QUIP_CONFIG_HOME"] = str(root / "other-quip-profile")
        refreshed = cli("integration", "refresh")
        quip_entries = [t for t in refreshed["entries"] if t["host"] == "quip"]
        assert len(quip_entries) == 1 and quip_entries[0]["directory"] == profile
        assert quip_entries[0]["state"] == "current" and not Path(env["QUIP_CONFIG_HOME"]).exists()
        env["QUIP_CONFIG_HOME"] = profile
        assert cli("integration", "uninstall", "quip")["state"] == "absent"
        settings = Path(status["server_config"])
        if settings.exists():  # Quip owns its settings revision after enabling.
            assert "gent" not in tomllib.loads(settings.read_text()).get("mcp", {}).get("servers", {})
        env["QUIP_CONFIG_HOME"] = str(root / "brand new profile")
        try:
            run("quip-first-yes", ["setup"], only_quip, 0)
            assert cli("integration", "status", "quip")["enabled"]
            assert cli("integration", "uninstall", "quip")["state"] == "absent"
        finally:
            env["QUIP_CONFIG_HOME"] = profile
    finally:
        # Stop discovery before its native server so it cannot restart that server.
        try:
            cli("daemon", "uninstall")
        finally:
            if native:
                subprocess.run([str(args.codex.resolve()), "app-server", "daemon", "stop"],
                               env=env, check=True, capture_output=True, timeout=30)
    # Retain private logs; runtime state and host configuration are disposable.
    for directory in (home, user, Path(env["CODEX_HOME"]), Path(env["CLAUDE_CONFIG_DIR"]),
                      Path(env["QUIP_CONFIG_HOME"]), Path(env["QUIP_HOME"]), root / "brand new profile"):
        deadline = time.monotonic() + 10
        while directory.exists():
            try:
                shutil.rmtree(directory)
            except FileNotFoundError:
                continue
            except OSError as error:
                # Native plugin-fetch subprocesses may finish after server shutdown.
                if error.errno != errno.ENOTEMPTY or time.monotonic() >= deadline:
                    raise
                time.sleep(.1)
    print("PASS: guided prompts, availability before startup, daemon readiness, every integration, partial failure/retry, shell hooks, cancellation, revisiting discovery, identity retention and noninteractive setup", flush=True)


if __name__ == "__main__":
    main()
