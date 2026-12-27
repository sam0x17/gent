//! Quip owns the profile and its approval flag. Gent owns one chat-scoped
//! server definition, recorded with the same journal as the other adapters.
use super::*;
use serde::de::IntoDeserializer;
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::MetadataExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use toml_edit::{DocumentMut, Item, Table, TableLike};

const POINTER: &str = "/mcp/servers/gent";
const INITIAL: &str = "# Created by Gent for Quip.\nschema_version = 1\nrevision = 0\n\n[execution]\nmode = \"journal_only\"\n";
const MAX_BYTES: usize = 8 * 1024 * 1024;

pub(super) fn directory(explicit: Option<PathBuf>, user: Option<&Path>) -> Result<PathBuf> {
    let override_dir = explicit.or_else(|| {
        std::env::var_os("QUIP_CONFIG_HOME")
            .or_else(|| std::env::var_os("STRAPON_CONFIG_HOME"))
            .map(PathBuf::from)
    });
    let directory = match override_dir {
        Some(path) => path,
        None => default_directory(user.context("cannot locate Quip settings; pass --config-dir")?)?,
    };
    ensure!(
        !directory.as_os_str().is_empty(),
        "empty Quip config directory"
    );
    // RuntimePaths canonicalizes existing directory aliases; the settings
    // file itself is always opened as an owned, private, unlinked file.
    match fs::canonicalize(&directory) {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == ErrorKind::NotFound => normalize(&directory),
        Err(error) => Err(error.into()),
    }
}

fn default_directory(home: &Path) -> Result<PathBuf> {
    let quip = home.join(".quip");
    let legacy = home.join(".strapon");
    if !home.join(".local/share/quip/binding.json").try_exists()?
        && (home
            .join(".local/share/strapon/binding.json")
            .try_exists()?
            || (!quip.join("settings.toml").try_exists()?
                && legacy.join("settings.toml").try_exists()?))
    {
        Ok(legacy)
    } else {
        Ok(quip)
    }
}

pub(super) fn private_directory(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => ensure!(
            meta.is_dir() && files::owned_not_world_writable(&meta) && meta.mode() & 0o077 == 0,
            "Quip requires a private configuration directory owned by this user: {}",
            path.display()
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn fragment(spec: &Spec) -> Result<Value> {
    let mut entry = spec
        .fragments(Host::Quip)?
        .pointer(POINTER)
        .cloned()
        .context("missing Quip MCP configuration")?;
    // Quip defaults an omitted enabled leaf to false. Write it explicitly
    // on installation and compare the two forms as the same definition.
    entry["enabled"] = false.into();
    Ok(entry)
}

struct Settings {
    snapshot: Snapshot,
    doc: DocumentMut,
    entry: Option<Value>,
    enabled: bool,
}

impl Settings {
    fn read(path: &Path) -> Result<Self> {
        private_directory(path.parent().context("missing Quip config directory")?)?;
        let snapshot = Snapshot::read(path)?;
        snapshot
            .private()
            .context("Quip requires private settings")?;
        let text = snapshot.text.as_deref().unwrap_or(INITIAL);
        ensure!(
            text.len() <= MAX_BYTES,
            "Quip settings exceed the size limit"
        );
        let doc: DocumentMut = text
            .parse()
            .map_err(|_| anyhow::anyhow!("invalid TOML in Quip settings"))?;
        ensure!(
            doc.get("schema_version").and_then(Item::as_integer) == Some(1)
                && doc
                    .get("revision")
                    .and_then(Item::as_integer)
                    .is_some_and(|v| v >= 0)
                && doc
                    .get("execution")
                    .and_then(|item| item.get("mode"))
                    .and_then(Item::as_str)
                    .is_some(),
            "Quip settings need schema_version = 1, revision and execution.mode; inspect settings.toml with Quip"
        );
        let mut table = Some(doc.as_table() as &dyn TableLike);
        for key in ["mcp", "servers"] {
            table = table
                .and_then(|t| t.get(key))
                .map(|item| {
                    item.as_table_like()
                        .context("Quip mcp.servers must be a table")
                })
                .transpose()?;
        }
        let mut entry = table
            .and_then(|t| t.get("gent"))
            .map(|item| {
                let value = item
                    .clone()
                    .into_value()
                    .map_err(|_| anyhow::anyhow!("invalid Quip Gent entry"))?;
                Value::deserialize(value.into_deserializer())
                    .map_err(|_| anyhow::anyhow!("invalid Quip Gent entry"))
            })
            .transpose()?;
        let mut enabled = false;
        if let Some(entry) = &mut entry {
            let obj = entry
                .as_object_mut()
                .context("Quip Gent entry must be a table")?;
            enabled = obj
                .get("enabled")
                .map(|v| {
                    v.as_bool()
                        .context("Quip enabled flag must be true or false")
                })
                .transpose()?
                .unwrap_or(false);
            // The generated definition is disabled. Compare managed fields
            // independently of an approval, including an omitted false flag.
            obj.insert("enabled".into(), false.into());
        }
        Ok(Self {
            snapshot,
            doc,
            entry,
            enabled,
        })
    }

    fn set(mut self, target: Option<&Value>, remove_default: bool) -> Result<Edit> {
        if self.entry.as_ref() == target {
            let text = self.snapshot.text.clone();
            return Ok(Edit {
                snapshot: self.snapshot,
                text,
                executable: false,
            });
        }
        let mut table: &mut dyn TableLike = self.doc.as_table_mut();
        for key in ["mcp", "servers"] {
            if !table.contains_key(key) {
                let mut child = Table::new();
                child.set_implicit(true);
                table.insert(key, Item::Table(child));
            }
            table = table
                .get_mut(key)
                .and_then(Item::as_table_like_mut)
                .context("Quip mcp.servers must be a table")?;
        }
        if let Some(target) = target {
            ensure!(
                table.contains_key("gent") || table.len() < 16,
                "Quip permits 16 configured MCP servers; this profile is full"
            );
            let mut generated = toml_edit::ser::to_document(&json!({"gent": target}))?;
            let entry = generated
                .remove("gent")
                .context("missing Quip server definition")?
                .into_table()
                .map_err(|_| anyhow::anyhow!("invalid generated Quip definition"))?;
            // Use a server table so previously implicit [mcp.servers] stays
            // implicit. Inline parents convert the child to inline TOML.
            table.insert("gent", Item::Table(entry));
        } else {
            table.remove("gent");
        }
        let text = self.doc.to_string();
        ensure!(
            text.len() <= MAX_BYTES,
            "Quip settings exceed the size limit"
        );
        // Restore absence only for the exact default document that Gent
        // created. Keep revisions, comments and all later user settings.
        let text = (!remove_default || text != INITIAL).then_some(text);
        Ok(Edit {
            snapshot: self.snapshot,
            text,
            executable: false,
        })
    }
}

pub(super) fn edit(
    layout: &Layout,
    before: Option<&Spec>,
    after: Option<&Spec>,
    recovery: bool,
) -> Result<Edit> {
    let settings = Settings::read(&layout.server)?;
    let remove_default = before.is_some_and(|s| s.quip_created_settings) && after.is_none();
    let before = before.map(fragment).transpose()?;
    let after = after.map(fragment).transpose()?;
    matches_entry(
        settings.entry.as_ref(),
        before.as_ref(),
        after.as_ref(),
        recovery,
        &layout.server,
    )?;
    settings.set(after.as_ref(), remove_default)
}

// Older Quip parsers reject connection_scope even on disabled entries, invalidating the
// entire MCP table. Ask the selected CLI to parse only a synthetic profile.
pub(super) fn check_support(spec: &Spec) -> Result<PathBuf> {
    let binary = super::super::executable::resolve(Host::Quip)?;
    probe(&binary, spec, Duration::from_secs(5))?;
    Ok(binary)
}

fn probe(binary: &Path, spec: &Spec, timeout: Duration) -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("config/settings.toml");
    let entry = fragment(spec)?;
    Settings::read(&path)?.set(Some(&entry), false)?.apply()?;
    // mcp list calls SettingsStore::load directly. It neither connects to a
    // daemon nor starts an enabled server. Only its parse status is needed.
    let status = run(
        Command::new(binary)
            .env_clear()
            .env("HOME", root.path())
            .current_dir(root.path())
            .arg("--state-dir")
            .arg(root.path().join("state"))
            .arg("--config-dir")
            .arg(path.parent().unwrap())
            .args(["mcp", "list"]),
        timeout,
    )?;
    ensure!(
        status.success(),
        "Quip at {} could not read a disabled chat-scoped MCP definition. Install a Quip build with chat-scoped MCP support, then retry.",
        binary.display()
    );
    Ok(())
}

fn run(command: &mut Command, timeout: Duration) -> Result<std::process::ExitStatus> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("start Quip")?;
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            child.wait()?;
            anyhow::bail!("Quip timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

// Only an explicit Yes in the interactive wizard reaches this step. Quip
// takes settings.lock itself, so finish the install transaction first.
pub(super) fn enable(layout: &Layout, spec: &Spec, binary: &Path, timeout: Duration) -> Result<()> {
    let (record, state) = layout.read()?;
    let settings = Settings::read(&layout.server)?;
    ensure!(
        state.pending.is_none()
            && state
                .installed
                .as_ref()
                .is_some_and(|saved| saved.home == spec.home && saved.binary == spec.binary)
            && settings.entry == Some(fragment(spec)?)
            && executable(&spec.binary),
        "Quip installation changed before enablement. Review the Gent entry in Quip settings."
    );
    record.verify()?;
    settings.snapshot.verify()?;
    if settings.enabled {
        return Ok(());
    }
    let status = run(
        Command::new(binary)
            .arg("--config-dir")
            .arg(&layout.directory)
            .args(["mcp", "enable", "gent"]),
        timeout,
    );
    record.verify()?;
    let current = Settings::read(&layout.server)?;
    ensure!(
        current.entry == settings.entry,
        "Quip's Gent definition changed during setup. Review it in Quip settings."
    );
    current.snapshot.verify()?;
    let retry = || {
        format!(
            "Gent was installed. To enable it, run {}.",
            enable_command(layout)
        )
    };
    let status = status.with_context(retry)?;
    ensure!(status.success() && current.enabled, "{}", retry());
    Ok(())
}

fn enable_command(layout: &Layout) -> String {
    let dir = super::super::shell_arg(&layout.directory.to_string_lossy());
    format!("quip --config-dir {dir} mcp enable gent")
}

fn executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.mode() & 0o111 != 0)
}

pub(super) fn inspect(
    layout: &Layout,
    spec: Option<&Spec>,
    home: &Path,
    mut result: Value,
) -> Result<Value> {
    let settings = Settings::read(&layout.server)?;
    let exact = settings.entry == spec.map(fragment).transpose()?;
    result["state"] = json!(match (exact, spec, settings.enabled) {
        (false, _, _) => "conflict",
        (true, None, _) => "absent",
        (_, _, false) => "approval_required",
        (_, _, true) => "configured",
    });
    if let Some(spec) = spec {
        result["gent_home"] = json!(spec.home);
        result["current_home"] = json!(spec.home == home);
        let available = executable(&spec.binary);
        result["binary_available"] = json!(available);
        result["enabled"] = settings.enabled.into();
        result["delivery"] = json!({
            "mode": "wake",
            "state": if !exact || !available { "blocked" } else if settings.enabled { "configured_unverified" } else { "approval_required" },
            "conversation_verified": false
        });
        let dir = super::super::shell_arg(
            layout
                .directory
                .to_str()
                .context("Quip directory must be UTF-8")?,
        );
        result["next"] = if !exact {
            "Inspect the edited Gent definition in Quip settings before changing this installation."
                .into()
        } else if !available {
            "Reinstall the Quip integration from the Gent executable you want to use.".into()
        } else if !settings.enabled {
            format!("To approve Gent, run {}. In a chat where Quip permits Gent tools, call gent_register with provider quip.", enable_command(layout)).into()
        } else {
            format!("In a chat where Quip permits Gent tools, call gent_register with provider quip. Check its connection with quip --config-dir {dir} mcp status gent.").into()
        };
    }
    Ok(result)
}

/// Read-only gate for background delivery to this exact profile. Recheck the
/// record and host snapshot after inspection to detect an overlapping change.
pub(crate) fn quip_installed(home: &Path, directory: &Path) -> Result<bool> {
    let home = normalize(home)?;
    let layout = Layout::resolve(Host::Quip, Some(directory.into()))?;
    let (record, state) = layout.read()?;
    let Some(spec) = state.installed else {
        return Ok(false);
    };
    if spec.home != home || state.pending.is_some() || !executable(&spec.binary) {
        return Ok(false);
    }
    let settings = Settings::read(&layout.server)?;
    let active = settings.enabled && settings.entry == Some(fragment(&spec)?);
    settings.snapshot.verify()?;
    record.verify()?;
    Ok(active)
}

#[cfg(test)]
mod tests;
