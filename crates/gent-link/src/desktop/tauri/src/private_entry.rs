//! Seal inside the authorized Desktop presenter. The supervisor, Inbox
//! RPC, logs and notifications must never receive the password field.
use serde_json::Value;
use zeroize::Zeroizing;

pub(crate) fn seal(value: Value) -> Result<String, &'static str> {
    const INVALID: &str = "Private input unavailable";
    let Value::Array(mut fields) = value else {
        return Err(INVALID);
    };
    let Some(Value::String(value)) = fields.pop() else {
        return Err(INVALID);
    };
    let input = Zeroizing::new(value);
    let [Value::String(key)] = fields.as_slice() else {
        return Err(INVALID);
    };
    if input.trim().is_empty()
        || input.len() > 32768
        || !input.bytes().all(|b| (32..=126).contains(&b))
    {
        return Err(INVALID);
    }
    let recipient = crate::recipient::parse_recipient(key).map_err(|_| INVALID)?;
    age::encrypt_and_armor(&recipient, input.as_bytes()).map_err(|_| INVALID)
}

// Never send a viewer identity to the daemon, supervisor or WebView.
// An OS-level restart loses it. Polls within the same window can reuse it.
use age::x25519::Identity;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
struct Viewer {
    key: Identity,
    expires: u64,
}
static VIEWERS: LazyLock<Mutex<HashMap<String, Viewer>>> = LazyLock::new(Default::default);
const CLOSED: &str = "Private value unavailable";
fn now() -> Result<u64, &'static str> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| CLOSED)?
        .as_secs())
}

pub(crate) fn viewer_key(value: Value) -> Result<String, &'static str> {
    let (id, expires): (String, u64) = serde_json::from_value(value).map_err(|_| CLOSED)?;
    let time = now()?;
    if id.len() != 36
        || !id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        || expires <= time
        || expires > time + 360
    {
        return Err(CLOSED);
    }
    let mut keys = VIEWERS.lock().map_err(|_| CLOSED)?;
    keys.retain(|_, v| v.expires > time);
    if let Some(saved) = keys.get(&id) {
        if saved.expires != expires {
            return Err(CLOSED);
        }
        return Ok(saved.key.to_public().to_string());
    }
    if keys.len() >= 16 {
        return Err(CLOSED);
    }
    let key = Identity::generate();
    let public = key.to_public().to_string();
    keys.insert(id.clone(), Viewer { expires, key });
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(expires - time));
        if let Ok(mut keys) = VIEWERS.lock()
            && keys.get(&id).is_some_and(|v| v.expires == expires)
        {
            keys.remove(&id);
        }
    });
    Ok(public)
}

pub(crate) fn open(value: Value) -> Result<String, &'static str> {
    let (id, armor): (String, String) = serde_json::from_value(value).map_err(|_| CLOSED)?;
    if armor.len() > 65536 || !armor.starts_with("-----BEGIN AGE ENCRYPTED FILE-----") {
        return Err(CLOSED);
    }
    let keys = VIEWERS.lock().map_err(|_| CLOSED)?;
    let time = now()?;
    let viewer = keys.get(&id).filter(|v| v.expires > time).ok_or(CLOSED)?;
    let bytes = Zeroizing::new(age::decrypt(&viewer.key, armor.as_bytes()).map_err(|_| CLOSED)?);
    if !(1..=32768).contains(&bytes.len()) || bytes.contains(&0) {
        return Err(CLOSED);
    }
    std::str::from_utf8(&bytes)
        .map(str::to_owned)
        .map_err(|_| CLOSED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn viewer_is_request_bound_and_expires() {
        let id = "00000000-0000-4000-8000-000000000001";
        let other = "00000000-0000-4000-8000-000000000002";
        let t = now().unwrap();
        let key = viewer_key(json!([id, t + 25])).unwrap();
        assert_eq!(viewer_key(json!([id, t + 25])).unwrap(), key);
        assert!(viewer_key(json!([id, t + 26])).is_err());
        viewer_key(json!([other, t + 25])).unwrap();
        let armor = seal(json!([key, "test-view-only"])).unwrap();
        assert!(open(json!([other, armor])).is_err());
        assert_eq!(open(json!([id, armor])).unwrap(), "test-view-only");
        VIEWERS.lock().unwrap().get_mut(id).unwrap().expires = t;
        assert!(open(json!([id, armor])).is_err());
        assert!(viewer_key(json!([id, t])).is_err());
    }

    #[test]
    fn seal_validates_before_returning_only_an_envelope() {
        let key = age::x25519::Identity::generate();
        let public = key.to_public().to_string();
        let value = "synthetic-test-input";
        let sealed = seal(json!([public, value])).unwrap();
        assert!(!sealed.contains(value));
        assert_eq!(
            age::decrypt(&key, sealed.as_bytes()).unwrap(),
            value.as_bytes()
        );
        for bad in ["", "   ", "line\nbreak", "a\tb", &"x".repeat(32769)] {
            assert!(seal(json!([public, bad])).is_err());
        }
        assert!(seal(json!(["invalid", value])).is_err());
    }
}
