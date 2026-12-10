use super::*;

#[test]
fn named_codes_bind_both_labels_and_reject_relabeling_or_downgrading() {
    let code = Code::named("personal", "sam-laptop").unwrap();
    let text = code.expose();
    assert!(text.starts_with("gent2-personal.sam-laptop."));
    let restored = Code::parse(&text).unwrap();
    assert_eq!(restored.names(), Some(("personal", "sam-laptop")));
    let sealed = code
        .seal("account", "cluster-id", 42, true, b"invitation")
        .unwrap();
    assert_eq!(
        &*restored
            .open("account", "cluster-id", 42, true, &sealed)
            .unwrap(),
        b"invitation"
    );
    for changed in [
        text.replace("personal", "work"),
        text.replace("sam-laptop", "server"),
        format!("gent1-{}", text.rsplit('.').next().unwrap()),
    ] {
        let changed = Code::parse(&changed).unwrap();
        assert_ne!(changed.id(), code.id());
        assert!(
            changed
                .open("account", "cluster-id", 42, true, &sealed)
                .is_err()
        );
    }
}

#[test]
fn names_round_trip_unicode_and_shell_characters_without_ambiguous_delimiters() {
    for (cluster, node) in [
        ("My cluster", "laptop.v2"),
        ("été", "$(secret);'\"`\\"),
        (&"a".repeat(128), &"é".repeat(64)),
    ] {
        let code = Code::named(cluster, node).unwrap();
        let text = code.expose();
        assert!(
            text.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.%".contains(&c))
        );
        assert_eq!(Code::parse(&text).unwrap().names(), Some((cluster, node)));
        assert!(text.len() <= 1024);
    }
    for value in [
        "gent2-a.b.secret",
        "gent2-a..secret",
        "gent2-%61.b.secret",
        "gent2-%FF.b.secret",
        "gent2-%0A.b.secret",
    ] {
        assert!(Code::parse(value).is_err());
    }
}

// Deterministic fixture with a leading '-' and a zero nonce. The two legacy
// vectors were computed independently with Node's ChaCha20-Poly1305.
const SECRET: &str = "-AECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

#[test]
fn published_codes_keep_their_addresses_and_capsules() {
    for (prefix, id, packet) in [
        (
            "gent1-",
            "e7e4dfee6d8183ecb64c8e437379ffe8a1b3c961e78f11a78b7465fd6498398a",
            "AAAAAAAAAAAAAAAAXO74VtGdQ9j9tGYUardkW0DcxaHQ4Mw",
        ),
        (
            "gent2-personal.laptop.",
            "f4ba2a2b3fef0abae05d8ec48c1c909ba8314f5d4503b038edc0cbe3d917c8aa",
            "AAAAAAAAAAAAAAAAXO74VtGdQxWv0nc5SZURqaQyhn5aicU",
        ),
    ] {
        let code = Code::parse(&format!("{prefix}{SECRET}")).unwrap();
        assert_eq!(code.id(), id);
        assert_eq!(
            *code.open("account", "cluster", 42, true, packet).unwrap(),
            b"fixture"
        );
    }
}

#[test]
fn abbreviation_recovers_only_the_registered_named_code() {
    use gent_protocol::service::pairing::{AbbreviatedRecord, Record};

    let text = format!("gent2-My%20cluster.laptop%2Eone.{SECRET}");
    let named = Code::parse(&text).unwrap();
    let bare = || Code::parse(SECRET).unwrap();
    let alias = named
        .abbreviation("account", "cluster", "offer", 42)
        .unwrap();
    assert_eq!(bare().expose().as_str(), SECRET);
    assert_eq!(bare().id(), alias.id);
    for full in [&text, &format!("gent1-{SECRET}")] {
        assert_ne!(Code::parse(full).unwrap().id(), alias.id);
    }
    let mut result = AbbreviatedRecord {
        record: Record {
            id: named.id(),
            cluster_id: "cluster".into(),
            invitation_id: "offer".into(),
            created_at: 42,
            expires_at: 942,
            capsule: named
                .seal("account", "cluster", 42, true, b"signed invitation fixture")
                .unwrap(),
        },
        encrypted_labels: alias.encrypted_labels,
    };
    let restored = bare().resolve_labels("account", &result).unwrap();
    assert_eq!(restored.expose().as_str(), text);
    assert_eq!(
        *restored
            .open("account", "cluster", 42, true, &result.record.capsule)
            .unwrap(),
        b"signed invitation fixture"
    );
    assert!(
        bare()
            .open("account", "cluster", 42, true, &result.record.capsule)
            .is_err()
    );
    assert!(bare().resolve_labels("other account", &result).is_err());
    for mutate in [
        |r: &mut Record| {
            r.id = Code::parse(&format!("gent2-Other.laptop.{SECRET}"))
                .unwrap()
                .id()
        },
        |r: &mut Record| r.cluster_id.push('x'),
        |r: &mut Record| r.invitation_id.push('x'),
        |r: &mut Record| r.created_at += 1,
    ] {
        let old = result.record.clone();
        mutate(&mut result.record);
        assert!(bare().resolve_labels("account", &result).is_err());
        result.record = old;
    }
    result.encrypted_labels.clone_from(&result.record.capsule);
    assert!(bare().resolve_labels("account", &result).is_err());
}

#[test]
fn abbreviation_requires_all_256_bits_in_canonical_base64url() {
    for prefix in ["-", "--", "gent1-", "gent2-"] {
        let raw = format!("{prefix}{}", "A".repeat(43 - prefix.len()));
        assert!(Code::parse(&raw).unwrap().is_abbreviated());
    }
    for bad in [
        SECRET[..42].to_owned(),
        format!("{SECRET}="),
        format!("{}9", &SECRET[..42]),
        format!("!{}", &SECRET[1..]),
    ] {
        assert!(Code::parse(&bad).is_err());
    }
}
