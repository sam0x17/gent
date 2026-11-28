#[path = "src/desktop_build.rs"]
mod desktop_build;

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn git(root: &std::path::Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

// The first release cannot contain its own commit ID. Only the qualified
// baseline uses "self". Read its commit header directly, even in shallow Git
// installations. Other builds carry the qualified SHA as tracked source.
fn bootstrap_commit(root: &Path, head: Option<&str>) -> Option<String> {
    const BASE: &str = "49cf99a1d39e4bfa0f37c08636aea4e2e893cf97";
    let pin = include_str!("channel-v1-bootstrap.pin").trim();
    if pin == "self" {
        let object = git(
            root,
            &["--no-replace-objects", "cat-file", "commit", "HEAD"],
        )?;
        let header = object.split_once("\n\n")?.0;
        let mut parents = header
            .lines()
            .filter_map(|line| line.strip_prefix("parent "));
        return (parents.next() == Some(BASE) && parents.next().is_none())
            .then(|| head.map(str::to_owned))
            .flatten();
    }
    (pin.len() == 40
        && pin
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then(|| pin.to_owned())
}

fn build_desktop(revision: &str) {
    let source = Path::new("src/desktop/tauri");
    println!("cargo:rerun-if-changed={}", source.display());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => {
            let binary = desktop_build::build(
                source,
                &out.join("desktop-build"),
                &env::var("TARGET").unwrap(),
                revision,
            )
            .expect("building the macOS Gent Desktop companion");
            build_app(&out, &binary);
        }
        Ok("linux") => {
            // Source installs can rebuild the exact companion after the Cargo cache is gone.
            // Merely building the CLI must not invoke Tauri or require desktop headers.
            let files = desktop_build::sources(source).expect("enumerating desktop sources");
            let mut table = String::from("&[\n");
            let mut total = 0;
            for file in &files {
                let path = source.join(file).canonicalize().unwrap();
                total += fs::metadata(&path).unwrap().len();
                assert!(
                    files.len() <= 4096 && total <= 64 * 1024 * 1024,
                    "desktop source bundle exceeds its limit"
                );
                table.push_str(&format!(
                    "({:?}, include_bytes!({:?}) as &[u8]),\n",
                    file.to_str().unwrap(),
                    path.to_str().unwrap()
                ));
            }
            table.push_str("]\n");
            fs::write(out.join("gent_desktop_sources.rs"), table).unwrap();
        }
        _ => {}
    }
}

fn build_app(out: &Path, binary: &Path) {
    let app = out.join("Gent.app");
    if app.exists() {
        fs::remove_dir_all(&app).unwrap();
    }
    let contents = app.join("Contents");
    let bin = contents.join("MacOS");
    let resources = contents.join("Resources");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&resources).unwrap();
    let src = "src/desktop/notifications";
    println!("cargo:rerun-if-changed={src}");
    fs::copy(format!("{src}/Info.plist"), contents.join("Info.plist")).unwrap();
    fs::copy(binary, bin.join("GentDesktop")).expect("copy Tauri executable into the app bundle");

    let iconset = out.join("Inkling.iconset");
    fs::create_dir_all(&iconset).unwrap();
    for (name, pixels) in [
        ("16x16", 16),
        ("16x16@2x", 32),
        ("32x32", 32),
        ("32x32@2x", 64),
        ("128x128", 128),
        ("128x128@2x", 256),
        ("256x256", 256),
        ("256x256@2x", 512),
        ("512x512", 512),
    ] {
        let png = format!("branding/inkling-{pixels}.png");
        println!("cargo:rerun-if-changed={png}");
        fs::copy(png, iconset.join(format!("icon_{name}.png"))).unwrap();
    }
    let ok = Command::new("/usr/bin/iconutil")
        .args(["-c", "icns"])
        .arg(&iconset)
        .arg("-o")
        .arg(resources.join("Inkling.icns"))
        .status()
        .unwrap();
    assert!(ok.success(), "could not package the Inkling icon");
    let ok = Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-", "--timestamp=none"])
        .arg(&app)
        .status()
        .unwrap();
    assert!(ok.success(), "could not sign Gent Desktop");
}

// Git installations keep the workspace layout, including its own .git entry.
fn checkout_build(root: &Path) -> (Option<String>, bool) {
    let commit = git(root, &["rev-parse", "HEAD"]).filter(|s| valid_sha(s));
    let dirty =
        git(root, &["status", "--porcelain", "--untracked-files=normal"]).is_none_or(|status| {
            // Cargo writes this checkout marker after fetching a Git dependency.
            status.lines().any(|line| line != "?? .cargo-ok")
        });
    // Track source files as well as Git refs: a commit after a local build must
    // refresh provenance even when Rust source bytes have not changed.
    if let Some(files) = git(root, &["ls-files"]) {
        for path in files.lines() {
            println!("cargo:rerun-if-changed={}", root.join(path).display());
        }
    }
    for entry in ["HEAD", "index", "packed-refs"] {
        if let Some(path) = git(root, &["rev-parse", "--git-path", entry]) {
            println!("cargo:rerun-if-changed={}", root.join(path).display());
        }
    }
    if let Some(reference) = git(root, &["symbolic-ref", "-q", "HEAD"])
        && let Some(path) = git(root, &["rev-parse", "--git-path", &reference])
    {
        println!("cargo:rerun-if-changed={}", root.join(path).display());
    }
    (commit, dirty)
}

fn valid_sha(sha: &str) -> bool {
    sha.len() == 40
        && sha
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

// Cargo writes this file when packaging, and verifies the archive checksum
// against the registry index before extracting the sources for installation.
fn registry_build(manifest: &Path) -> Option<(String, bool)> {
    let cargo = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".cargo")))?;
    let sources = cargo.join("registry/src").canonicalize().ok()?;
    let expected = format!("gent-link-{}", env!("CARGO_PKG_VERSION"));
    if manifest.file_name()?.to_str()? != expected
        || manifest.parent()?.parent()? != sources
        || !manifest.join(".cargo-ok").is_file()
    {
        return None;
    }
    let file = manifest.join(".cargo_vcs_info.json");
    println!("cargo:rerun-if-changed={}", file.display());
    let vcs: serde_json::Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    if vcs["path_in_vcs"].as_str()? != "crates/gent-link" {
        return None;
    }
    let sha = vcs["git"]["sha1"].as_str()?;
    let dirty = match vcs["git"].get("dirty") {
        Some(value) => value.as_bool()?,
        None => false,
    };
    valid_sha(sha).then(|| (sha.to_owned(), dirty))
}

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .canonicalize()
        .unwrap();
    let root = manifest.ancestors().nth(2).unwrap_or(&manifest);
    let (commit, dirty) = if manifest.ends_with("crates/gent-link") && root.join(".git").exists() {
        checkout_build(root)
    } else {
        registry_build(&manifest).map_or((None, true), |(sha, dirty)| (Some(sha), dirty))
    };
    build_desktop(commit.as_deref().unwrap_or("unknown"));
    println!(
        "cargo:rustc-env=GENT_COMMIT={}",
        commit.as_deref().unwrap_or("unknown")
    );
    println!(
        "cargo:rustc-env=GENT_BOOTSTRAP_COMMIT={}",
        bootstrap_commit(root, commit.as_deref()).unwrap_or_default()
    );
    println!("cargo:rustc-env=GENT_DIRTY={dirty}");
    println!(
        "cargo:rustc-env=GENT_TARGET={}",
        env::var("TARGET").unwrap()
    );
}
