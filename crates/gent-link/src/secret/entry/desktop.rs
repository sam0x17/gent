//! Mirror a native request into Inbox. The only data collected from the
//! daemon is a sealed age envelope for this exact registered destination.
use super::*;
use age::secrecy::ExposeSecret;
use gent_protocol::secret_handoff::EntryAction;
use std::{collections::BTreeSet, sync::Mutex};

fn operation(action: EntryAction) -> OwnerOp {
    OwnerOp::SecretEntry {
        action: Box::new(action),
    }
}

pub(super) fn available(record: &Record, time: u64) -> bool {
    match record.current(time) {
        State::Pending => true,
        State::Entering => record.terminal_open,
        _ => false,
    }
}

pub(super) async fn update(home: &Path, r: &Record) {
    if r.ready.is_none() {
        let _ = fs::remove_file(home.join("secret-entry-keys").join(&r.request_id));
    }
    let _ = crate::owner(
        home,
        operation(EntryAction::State {
            chat: r.chat_id.clone(),
            request_id: r.request_id.clone(),
            state: r.state,
        }),
    )
    .await;
}

// Direct transfers use the prepared receiver's public key end to end.
// A local recipient needs a private identity that survives MCP reconnects.
fn destination(home: &Path, r: &Record, new: bool) -> Result<Ready> {
    if let Some(ready) = &r.ready {
        return Ok(ready.clone());
    }
    let keys = home.join("secret-entry-keys");
    config::private_dir(&keys)?;
    let path = keys.join(&r.request_id);
    let key = if new {
        let time = now()?;
        for item in fs::read_dir(&keys)? {
            let item = item?;
            if let Some(id) = item.file_name().to_str()
                && issued(id.strip_suffix(".watch").unwrap_or(id))
                    .is_ok_and(|t| t + LIFETIME <= time)
            {
                let _ = fs::remove_file(item.path());
            }
        }
        let key = x25519::Identity::generate();
        files::publish(&path, |f| {
            f.write_all(key.to_string().expose_secret().as_bytes())
        })?;
        key
    } else {
        identity_key(&path)?
    };
    let local = Endpoint {
        node_id: r.node_id.clone(),
        node_name: r.node_name.clone(),
        chat_id: r.chat_id.clone(),
        chat_name: r.chat_name.clone(),
        generation: r.registration_generation,
    };
    Ok(Ready {
        collector: local.clone(),
        recipient: local,
        public_key: key.to_public().to_string(),
        cluster_id: r.cluster_id.clone(),
        request_id: r.request_id.clone(),
        purpose: r.purpose.clone(),
    })
}

fn identity_key(path: &Path) -> Result<x25519::Identity> {
    std::str::from_utf8(&files::read(path, 256, true)?)?
        .parse()
        .ok()
        .context("private entry unavailable")
}

static WATCHING: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
struct Watch(PathBuf);
impl Drop for Watch {
    fn drop(&mut self) {
        WATCHING.lock().expect("watch lock").remove(&self.0);
    }
}

pub(super) async fn watch(
    home: &Path,
    dir: &Path,
    r: &Record,
    new: bool,
    prompt: Option<EntryPrompt>,
) -> Result<()> {
    let path = dir.join(&r.request_id);
    if WATCHING.lock().expect("watch lock").contains(&path) {
        return Ok(());
    }
    let ready = publish(home, r, new, prompt).await?;
    // Only a confirmed publication may satisfy a concurrent status poll.
    // Publish itself is idempotent, but we need just one collector.
    if !WATCHING.lock().expect("watch lock").insert(path.clone()) {
        return Ok(());
    }
    let guard = Watch(path);
    let (home, dir) = (home.to_owned(), dir.to_owned());
    tokio::spawn(async move {
        let _guard = guard;
        let _ = collect(&home, &dir, ready).await;
    });
    Ok(())
}

pub(super) async fn publish(
    home: &Path,
    r: &Record,
    new: bool,
    prompt: Option<EntryPrompt>,
) -> Result<Ready> {
    let ready = destination(home, r, new)?;
    crate::owner(
        home,
        operation(EntryAction::Publish {
            route: None,
            ready: ready.clone(),
            prompt,
        }),
    )
    .await?;
    Ok(ready)
}

pub(super) async fn collect(home: &Path, dir: &Path, ready: Ready) -> Result<()> {
    let path = home.join("secret-entry-keys").join(&ready.request_id);
    // A reconnect, a second MCP process or the compatibility helper can
    // observe the same publication. Only one polls for the sealed answer.
    let keys = home.join("secret-entry-keys");
    config::private_dir(&keys)?;
    let _guard = managed_file::lock_for(
        &keys.join(format!("{}.watch", ready.request_id)),
        Duration::ZERO,
    )?;
    let mut entering = false;
    loop {
        let r = Record::load(dir, &ready.request_id)?;
        let time = now()?;
        if !available(&r, time) {
            // A terminal can finish while Publish is still in flight.
            // Reconcile its final receipt or an abandoned prompt's expiry.
            if r.current(time) == State::Entering {
                // Older terminal helpers do not publish their own receipts.
                if !entering {
                    update(home, &r).await;
                    entering = true;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            let mut final_record = r;
            final_record.state = final_record.current(time);
            update(home, &final_record).await;
            return Ok(());
        }
        if let Ok(Value::String(armor)) = crate::owner(
            home,
            operation(EntryAction::Collect {
                pipe: false,
                ready: ready.clone(),
            }),
        )
        .await
        {
            ensure!(
                destination(home, &r, false)? == ready,
                "private request changed"
            );
            let key = if r.ready.is_none() {
                Some(identity_key(&path)?)
            } else {
                None
            };
            let mut claimed = claim(dir, &r, false)?;
            update(home, &claimed).await;
            let result = deliver(home, &claimed, armor, key.as_ref()).await.map(Some);
            return finish(home, dir, &mut claimed, &result).await;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
