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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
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
