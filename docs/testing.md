# Development checks

Run the client checks from this checkout:

```sh
scripts/check.sh
```

Install a native C compiler/linker, Python 3.11 or newer, Bash, Zsh and Fish first. The active Rust toolchain needs `rustfmt`, Clippy and the `wasm32-unknown-unknown` target. CI pins Rust 1.100.0; use the same version to reproduce its checks:

```sh
rustup toolchain install 1.100.0 --profile minimal \
  --component rustfmt --component clippy --target wasm32-unknown-unknown
RUSTUP_TOOLCHAIN=1.100.0 scripts/check.sh
```

The script stops on failure and runs:

| Check | Coverage |
| --- | --- |
| Check cache regression tests | Size limits, failed builds, concurrent checks, active Cargo locks, caller overrides and preservation of binaries and receipts. Linux also exercises a bind mount when user namespaces are available. |
| `cargo fmt --all -- --check` | Formatting across the four client crates. |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Native library, binary, test and example targets. |
| Wasm Clippy with all features | Protocol and crypto libraries, independent of the private service repository. |
| `cargo test --workspace --locked` | Default unit, integration and documentation tests, at optimization level 1 with debug assertions and overflow checks enabled. |
| Native binary build | The `gent-link` package's `gent` executable. |
| CLI smoke | Readable results, JSON/verbose equivalence, terminal animation, pipes and color controls. |
| MCP smoke | Registration, permission isolation, text/images, replies, retries, restart recovery and ordered relay turns. |
| Host binding smoke | Synthetic Codex/Claude metadata and hooks, distinct conversations, reconnects and revocation. |
| Config editor smoke | Terminal editing, private drafts, concurrent writes, profile selection and explicit publication. |
| Shell smoke | Bash, Zsh and Fish startup/completion, literal paths, concurrent installers and preservation of unrelated edits. |

Rust commands keep `Cargo.lock` fixed. The smoke checks use disposable state and foreground processes; they need no accounts, model credentials or installed provider CLIs. They do not install a real OS service. Tests execute temporary fixtures, so `/tmp` and any custom `TMPDIR` must permit execution. The driver uses Cargo metadata to find the binary, so `CARGO_TARGET_DIR` is supported.

Four tests that require local account/relay Workers remain explicitly ignored in the default suite. Run those through the service fixtures in the private parent. Default CI also does not establish native systemd/launchd lifecycle, real provider behavior, hosted OAuth, remote storage, GUI/mobile support or release installation. Those have separate acceptance checks.

## Local build storage

The local headless `scripts/check.sh` keeps up to **8 GiB** of reusable Cargo
intermediates under `target/.gent-check-cache`. This includes native and Wasm
build output. Cargo still publishes the CLI at `target/debug/gent`. An ordinary
`cargo clean` removes the managed cache along with the rest of `target`.

Set `GENT_CHECK_CACHE_MIB` for a different retained size. For example,
`GENT_CHECK_CACHE_MIB=4096 scripts/check.sh` keeps a 4 GiB budget. Use `0` to
discard check intermediates after each run, or `off` to use Cargo's ordinary
directory layout. A build can exceed the budget while running. Before and after
each check, including a failed check, the driver measures allocated disk space.
If over budget it clears the idle Cargo intermediate directories together.
Lock files and cache metadata stay in place. Active checks, busy Cargo build
locks and mounted subtrees defer cleanup. After an interruption the next
headless check retries the size check.

CI and the desktop check use their existing build locations. Explicit target
or build directory environment overrides and Cargo configurations that select
another directory are exempt. Ordinary `cargo build` and `cargo test` in the
client workspace use line-table debug info and disable incremental compilation
by default. They have no size limit. For full local variable debugging, set
`CARGO_PROFILE_DEV_DEBUG=2` or `CARGO_PROFILE_TEST_DEBUG=2`. Cargo's built-in
automatic cleanup covers downloaded registry and Git data. [Cargo cache configuration](https://doc.rust-lang.org/cargo/reference/config.html#global-caches)

## Goal recovery

With Codex 0.170.0 on `PATH`, run the following from the client checkout. The tests launch isolated app-servers and loopback providers. They cover quota recovery, continuation of an idle goal, and a provider failure followed by successful queued turns. They also check that a user interruption, a new foreground turn, or an explicit block takes precedence over recovery.

```sh
cargo test --locked -p gent-link installed_codex_ -- --ignored
```

With Node.js on `PATH`, run the Claude Code adapter proof. A synthetic host loads the installed plugin and drives its hooks through the native Gent bridge and a disposable daemon.

```sh
cargo test --locked -p gent-link babysitter_installed_plugin_and_native_transcript -- --ignored
```

The private parent also includes a live Claude Code test. From the parent checkout, run `python3 scripts/prove_claude_babysitter.py --gent gent/target/debug/gent` with Claude Code on `PATH`. It creates a disposable goal, returns a provider error over loopback, and checks Claude's transcript for the resumed turn and completed goal.

## GitHub Actions

The `Linux checks` workflow runs on pushes to `main`, pull requests and manual dispatch. The headless client and graphical checks run in separate Ubuntu 24.04 jobs. Superseded runs on the same ref are cancelled. It validates the workflow with checksum-pinned actionlint and the driver with ShellCheck before running `scripts/check.sh`.

Checkout and dependency-cache actions use commit pins. The job has read-only repository permissions, does not persist checkout credentials and needs no repository secrets. It caches downloaded Cargo dependencies; compiled targets are rebuilt. Native debug information and incremental compilation are disabled to limit runner disk use. Update the toolchain/action pins deliberately, then run the checks before committing.

This repository has no macOS Actions job. Test on a Mac deliberately over SSH. Any future macOS workflow must use only `workflow_dispatch`, without push, pull-request, schedule or automatic workflow chaining. The shared check script defaults to two Rust test threads because parallel fixtures open many independent node databases in one process. For direct Cargo tests, use `RUST_TEST_THREADS=2 cargo test --workspace --locked`. No raised file-descriptor limit is required. Developers can override the thread count when their environment supports more concurrent fixtures.

The private parent has separate Worker and native-tool workspaces; this client workflow does not check them or fetch the parent. Their formatting, strict Clippy and service tests remain separate checks.

## Desktop companion

Linux CI stages the bundled Tauri workspace, checks formatting, runs locked Clippy and tests, and builds the CLI and presenter. The graphical smoke opens Gent Desktop on Xvfb using a private D-Bus session and Openbox. Through WebKit’s accessibility tree, the smoke verifies first-run setup, publishes and revises an HTML board with a synthetic MCP chat, requests a refresh, hides and restores the board, then deletes it. It renames local, remote and hosted nodes, checks persisted settings, reads Stats and About, and reopens and quits the companion through its launcher and tray.

Install the desktop build packages listed in [Desktop](desktop.md) along with `python3-pyatspi at-spi2-core libglib2.0-bin dbus-x11 xvfb xauth xdotool x11-utils openbox fonts-dejavu-core`, then run:

```sh
scripts/check.sh --desktop-linux
```

On a Mac with the Xcode command-line tools, run the signed bundle, Finder binding, upgrade and native notification regression tests:

```sh
cargo test --locked -p gent-link desktop::notification_app::tests
cargo test --locked -p gent-link auth::notifications::macos_tests
```

For a rendered WebKit check, use a disposable macOS Aqua login. Run the following from the checkout, or pass `--app /path/to/Gent.app` to test an existing candidate:

```sh
python3 scripts/notifications-macos/smoke_gui.py
```

The smoke copies the signed app to a temporary location, opens its setup and Dashboard windows, reopens the tray through Launch Services, and checks that each presenter exits when its supervisor pipe closes. It uses synthetic supervisor input. macOS can remember permission choices and app registrations in the test login.

To check mini-panel focus in the Mac login, publish a board, bring TextEdit to the front and click the Gent menu-bar icon once. With the pointer still on the icon, press Space. It should activate the panel’s focused close button and leave the TextEdit document untouched. Repeat on the next open to cover reuse of the hidden panel.

In a disposable Aqua login with Accessibility access, run `python3 scripts/notifications-macos/check_gui.py --tray-focus --app /path/to/Gent.app` to exercise the first keypress, the first dashboard click and click-away while a dashboard read is pending.

### macOS notification attribution

In a logged-in Mac terminal, run `python3 scripts/notifications-macos/check_gui.py` from the client checkout. It copies the signed candidate into a disposable folder under `~/Applications`, launches it through Launch Services, and exchanges fixture data on private pipes. The check leaves an existing `~/Applications/Gent.app` alone. Account publication, the watcher and the daemon stay offline throughout the check.

Record the `launch`, `location` and `stage` lines. They distinguish the GUI handshake, Launch Services’ preferred bundle match, notification authorization, submission and replay. If macOS prompts, record which app is named. After acceptance, check the sender and Inkling icon above **Gent local sender check**, then leave the entry in Notification Center during replay. Focus and alert style can suppress a banner after acceptance.

To compare launch methods on the exact same bundle URL, pass `--launch both`. This tries Launch Services first and direct execution second, including when the first launch fails. Repeat with `--launch both --location build` to compare against the Cargo build location. Compare the executable SHA-256 across runs. macOS may retain permission and bundle registrations between runs; each run uses a new local notice ID.

## Automatic update acceptance

Run `python3 scripts/prove_updates.py --cache /absolute/path/to/disposable-cache`
on Linux or deliberately on a Mac. This builds real Git revisions with Cargo
in an isolated installation and uses two persistent MCP clients. It checks
unchanged/disabled versions, build failure, disabling during compilation,
moving the stable tag during a build, atomic activation, image/message/reply
continuity, startup rollback, explicit retry and notification eligibility.
The fixture puts its Cargo home, Git checkouts, installation and target
directories inside a temporary subdirectory of `--cache`. It reuses the
existing Cargo registry when available. The Gent home lives under `/tmp` to
keep its Unix socket path short. The proof checks third-party dependency reuse
while changing daemon code between revisions, then verifies zero retention
after a Cargo failure.

The `test-updates` feature permits only a local `file:///` release repository
and an isolated installation root. Production builds reject these candidates.
Notification delivery is recorded in the fixture instead of displaying test
notifications. The proof never changes the live cluster or the real stable tag.
The default Rust suite separately verifies accepted-request draining, binary
replacement, journal recovery, file ownership and bounded subprocesses.
