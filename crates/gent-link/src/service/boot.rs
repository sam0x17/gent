//! A per-user macOS boot trigger. launchd still owns the daemon, its lifetime
//! and its logs. The job only starts this profile if launchd hasn't done so.
use super::{Kind, Platform, Service, Spec, managed_file};
use anyhow::{Context, Result, ensure};
use managed_file::Snapshot;
use sha2::{Digest, Sha256};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

const CRONTAB: &str = "/usr/bin/crontab";
const TIMEOUT: Duration = Duration::from_secs(5);
const DISABLED: &str = "disabled\n";

fn preference(home: &Path) -> Result<Snapshot> {
    let file = Snapshot::read(&home.join("daemon-boot-disabled"))?;
    file.private()?;
    ensure!(
        file.text.as_deref().is_none_or(|s| s == DISABLED),
        "unexpected Gent boot setting"
    );
    Ok(file)
}

pub(crate) fn requested(home: &Path) -> Result<bool> {
    Ok(preference(home)?.text.is_none())
}

fn quote(path: &Path) -> Result<String> {
    let text = path.to_str().context("invalid boot path")?;
    // Cron splits at percent signs even inside shell quotes.
    ensure!(
        !text.contains('%') && !text.chars().any(char::is_control),
        "macOS boot paths cannot contain % or control characters"
    );
    Ok(shlex::try_quote(text)?.into_owned())
}

fn job(spec: &Spec) -> Result<Vec<u8>> {
    let line = format!(
        "@reboot /bin/sleep 30 && {} --home {} daemon start-at-boot >/dev/null 2>&1\n",
        quote(&spec.binary)?,
        quote(&spec.home)?
    );
    ensure!(line.len() < 1000, "Gent boot command too long for cron");
    Ok(format!(
        "# Gent boot {} {:x}\n{line}",
        spec.label(),
        Sha256::digest(&line)
    )
    .into_bytes())
}

// Keep arbitrary bytes in other jobs. Only replace a single unchanged,
// marked pair, including when the installed binary has moved.
fn edit(table: &[u8], label: &str, desired: &[u8]) -> Result<Vec<u8>> {
    let prefix = format!("# Gent boot {label} ");
    let mut lines = table.split_inclusive(|b| *b == b'\n');
    let mut out = Vec::new();
    let command = desired.split_inclusive(|b| *b == b'\n').nth(1);
    let mut found = false;
    while let Some(line) = lines.next() {
        if let Some(saved) = line.strip_prefix(prefix.as_bytes()) {
            let command = lines.next().context("incomplete Gent boot entry")?;
            ensure!(
                !found
                    && command.starts_with(b"@reboot ")
                    && saved == format!("{:x}\n", Sha256::digest(command)).as_bytes(),
                "Gent boot entry edited or duplicated, review crontab -e"
            );
            out.extend_from_slice(desired);
            found = true;
        } else {
            ensure!(
                Some(line) != command,
                "unmarked Gent boot entry, review crontab -e"
            );
            out.extend_from_slice(line);
        }
    }
    if !found && !desired.is_empty() {
        ensure!(
            table.is_empty() || table.ends_with(b"\n"),
            "incomplete crontab, review crontab -e"
        );
        out.extend_from_slice(desired);
    }
    Ok(out)
}

async fn read() -> Result<Vec<u8>> {
    let output = timeout(
        TIMEOUT,
        Command::new(CRONTAB)
            .env("LC_ALL", "C")
            .arg("-l")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("reading user crontab timed out")??;
    if !output.status.success() {
        let error = output
            .stderr
            .strip_prefix(b"crontab: ")
            .unwrap_or(&output.stderr);
        ensure!(
            output.status.code() == Some(1)
                && output.stdout.is_empty()
                && error.starts_with(b"no crontab for ")
                && error.split_inclusive(|b| *b == b'\n').count() == 1,
            "cannot read user crontab, check crontab -l"
        );
    }
    Ok(output.stdout)
}

async fn write(table: &[u8]) -> Result<()> {
    timeout(TIMEOUT, async {
        let mut child = Command::new(CRONTAB)
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        child
            .stdin
            .take()
            .context("missing crontab input")?
            .write_all(table)
            .await?;
        ensure!(
            child.wait().await?.success(),
            "macOS declined the Gent boot entry, check crontab -l"
        );
        Ok(())
    })
    .await
    .context("writing user crontab timed out")?
}

impl Service {
    pub(super) fn supports_boot_hook(&self) -> bool {
        self.manager.platform == Platform::Launchd && self.kind == Kind::Daemon
    }

    // The caller holds the service lock. Serialize across profiles too.
    pub(super) async fn sync_boot(&self, desired: Option<&Spec>) -> Result<()> {
        let folder = self.path.parent().context("missing LaunchAgents folder")?;
        let _lock = managed_file::lock(&folder.join(".gent-boot.lock"))?;
        let job = desired.map(job).transpose()?.unwrap_or_default();
        let old = read().await?;
        let new = edit(&old, &self.manager.label, &job)?;
        if old != new {
            ensure!(
                read().await? == old,
                "user crontab changed, retry the Gent boot setting"
            );
            write(&new).await?;
            ensure!(
                read().await? == new,
                "could not verify Gent boot setting, check crontab -l"
            );
        }
        Ok(())
    }

    pub(super) async fn boot_active(&self, spec: &Spec) -> Result<bool> {
        let table = read().await?;
        let installed = edit(&table, &self.manager.label, &[])? != table;
        if !requested(&self.home)? {
            ensure!(
                !installed,
                "stale Gent boot entry, retry gent daemon boot off"
            );
            return Ok(false);
        }
        ensure!(
            installed && edit(&table, &self.manager.label, &job(spec)?)? == table,
            "Gent boot entry missing or outdated, retry gent daemon boot on"
        );
        Ok(true)
    }

    pub(super) async fn configure_boot(&self, spec: &Spec, change: Option<bool>) -> Result<()> {
        let file = preference(&self.home)?;
        let enable = change.unwrap_or(file.text.is_none());
        self.sync_boot(enable.then_some(spec)).await?;
        if change.is_some() && enable != file.text.is_none() {
            if enable {
                file.remove()?
            } else {
                file.write(DISABLED)?
            }
        }
        Ok(())
    }

    pub(super) async fn install_boot(&self, spec: &Spec) {
        if self.supports_boot_hook()
            && let Err(error) = self.configure_boot(spec, None).await
        {
            eprintln!("Gent startup before login: {error:#}. Check gent daemon status.");
        }
    }
}

pub(crate) async fn verify(home: &Path) -> Result<()> {
    let service = Service::new(home).await?;
    let spec = service
        .installed()?
        .context("Install the daemon to enable startup at boot.")?;
    service.boot_active(&spec).await?;
    Ok(())
}

pub(crate) async fn set(home: &Path, enabled: bool) -> Result<()> {
    let service = Service::new(home).await?;
    ensure!(
        service.supports_boot_hook(),
        "Gent boot hooks are available on macOS only"
    );
    let _lock = service.lock()?;
    let spec = service
        .installed()?
        .context("install the Gent daemon first")?;
    service.configure_boot(&spec, Some(enabled)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_owned_boot_entries_change_and_edited_jobs_survive() -> Result<()> {
        let mut a = Spec::new(
            Platform::Launchd,
            "/Users/Pat's Mac/.gent".into(),
            "/path to/gent".into(),
        )?;
        let b = Spec::new(Platform::Launchd, "/other".into(), "/opt/gent".into())?;
        let original = b"# unrelated \xff\n@reboot echo unchanged\n";
        let first = edit(original, &a.label(), &job(&a)?)?;
        assert!(String::from_utf8_lossy(&first).contains("'/path to/gent' --home "));
        let new_job = job(&a)?;
        let unmarked = new_job.split_inclusive(|b| *b == b'\n').nth(1).unwrap();
        assert!(edit(unmarked, &a.label(), &new_job).is_err());
        let both = edit(&first, &b.label(), &job(&b)?)?;
        assert_eq!(edit(&both, &a.label(), &job(&a)?)?, both);
        a.binary = "/new/gent".into();
        let upgraded = edit(&both, &a.label(), &job(&a)?)?;
        assert_ne!(both, upgraded);
        let other = edit(&upgraded, &a.label(), &[])?;
        assert_eq!(other, edit(original, &b.label(), &job(&b)?)?);
        assert_eq!(edit(&other, &b.label(), &[])?, original);
        let mut edited = both.clone();
        edited[original.len() + job(&a)?.len() - 8] ^= 1;
        assert!(edit(&edited, &a.label(), &[]).is_err());
        assert!(edit(&[first.as_slice(), &first].concat(), &a.label(), &[]).is_err());
        a.binary = "/home/100%/gent".into();
        assert!(job(&a).is_err());
        Ok(())
    }

    #[test]
    fn boot_defaults_on_and_respects_saved_choice() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        assert!(requested(root)?);
        preference(root)?.write(DISABLED)?;
        assert!(!requested(root)?);
        preference(root)?.remove()?;
        assert!(requested(root)?);
        Ok(())
    }
}
