//! Validate both halves of the form at the daemon boundary. The frontend is
//! never trusted to manufacture the text of a button or an attachment path.
use super::*;
use gent_protocol::inbox::{Field, Kind};
use std::fmt::Write;

fn label(s: &str, limit: usize) -> bool {
    !s.trim().is_empty() && s.trim() == s && s.len() <= limit && !s.chars().any(char::is_control)
}

pub(super) fn validate(fields: &[Field]) -> Result<()> {
    ensure!(
        fields.len() <= 16 && fields.iter().filter(|f| f.kind == Kind::File).count() <= 4,
        "too many fields"
    );
    let mut keys = BTreeSet::new();
    for f in fields {
        ensure!(
            label(&f.id, 48)
                && f.id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                && keys.insert(&f.id)
                && label(&f.label, 256),
            "invalid or duplicate field"
        );
        ensure!(
            match f.kind {
                Kind::Single | Kind::Multiple =>
                    (1..=32).contains(&f.options.len())
                        && f.options.iter().all(|o| label(o, 256))
                        && f.options.iter().collect::<BTreeSet<_>>().len() == f.options.len(),
                _ => f.options.is_empty(),
            },
            "invalid field choices"
        );
        ensure!(
            f.kind == Kind::File || (!f.multiple && f.accept.is_empty()),
            "unexpected file settings"
        );
        ensure!(
            f.accept.len() <= 16
                && f.accept.iter().all(|s| label(s, 96)
                    && s.is_ascii()
                    && (s.starts_with('.') || s.contains('/'))
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"./*+-_".contains(&b))),
            "invalid file types"
        );
        ensure!(
            f.kind == Kind::Number || (f.unit.is_none() && f.min.is_none() && f.max.is_none()),
            "unexpected numeric settings"
        );
        ensure!(
            f.min.zip(f.max).is_none_or(|(a, b)| a <= b)
                && f.unit.as_ref().is_none_or(|s| label(s, 32)),
            "invalid numeric range or unit"
        );
    }
    Ok(())
}

fn accepted(f: &Field, name: &str, mime: &str) -> bool {
    f.accept.is_empty()
        || f.accept.iter().any(|t| {
            let t = t.to_ascii_lowercase();
            if t.starts_with('.') {
                name.to_ascii_lowercase().ends_with(&t)
            } else if let Some(prefix) = t.strip_suffix("/*") {
                mime.split_once('/')
                    .is_some_and(|(s, _)| s.eq_ignore_ascii_case(prefix))
            } else {
                mime.eq_ignore_ascii_case(&t)
            }
        })
}

fn value(f: &Field, v: &Value) -> Result<String> {
    let invalid = "answer does not match the requested input";
    let pick = |item: &Value| -> Result<String> {
        let s = item.as_str().context(invalid)?;
        ensure!(f.options.iter().any(|o| o == s), "{invalid}");
        Ok(s.to_owned())
    };
    Ok(match f.kind {
        Kind::YesNo => if v.as_bool().context(invalid)? {
            "Yes"
        } else {
            "No"
        }
        .into(),
        Kind::Single => pick(v)?,
        Kind::Multiple => {
            let a = v.as_array().context(invalid)?;
            ensure!(!a.is_empty() && a.len() <= f.options.len(), "{invalid}");
            let items = a.iter().map(pick).collect::<Result<Vec<_>>>()?;
            ensure!(
                items.iter().collect::<BTreeSet<_>>().len() == items.len(),
                "{invalid}"
            );
            items.join(", ")
        }
        Kind::Number => {
            let n = v.as_f64().context(invalid)?;
            ensure!(
                n.is_finite() && f.min.is_none_or(|m| n >= m) && f.max.is_none_or(|m| n <= m),
                "number outside allowed range"
            );
            f.unit
                .as_ref()
                .map_or_else(|| v.to_string(), |u| format!("{v} {u}"))
        }
        Kind::DateTime => {
            let s = v.as_str().context(invalid)?;
            ensure!(valid_date(s), "expected YYYY-MM-DDTHH:MM and a time zone");
            s.to_owned()
        }
        Kind::Text => {
            let s = v.as_str().context(invalid)?;
            ensure!(
                !s.trim().is_empty() && s.len() <= 16384 && !s.contains('\0'),
                "{invalid}"
            );
            s.to_owned()
        }
        Kind::File => anyhow::bail!("use the file picker"),
    })
}

fn valid_date(s: &str) -> bool {
    let Some((date, zone)) = s.split_once(' ') else {
        return false;
    };
    if !label(zone, 80)
        || !zone
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-_+:".contains(&b))
        || !date.is_ascii()
        || date.len() != 16
        || &date[4..5] != "-"
        || &date[7..8] != "-"
        || &date[10..11] != "T"
        || &date[13..14] != ":"
    {
        return false;
    }
    let parse = |s: &str| s.parse::<u32>().unwrap_or(u32::MAX);
    let y = parse(&date[..4]);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match parse(&date[5..7]) {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    (1..=9999).contains(&y)
        && (1..=days).contains(&parse(&date[8..10]))
        && parse(&date[11..13]) < 24
        && parse(&date[14..]) < 60
}

pub(super) fn render(
    session: &StoreSession<'_>,
    sender: &Agent,
    fields: &[Field],
    text: &str,
    answers: &BTreeMap<String, Value>,
    files: &BTreeMap<String, Vec<String>>,
) -> Result<(String, Vec<String>)> {
    if answers.is_empty() && files.is_empty() {
        ensure!(
            !text.trim().is_empty(),
            "write a reply or complete the form"
        );
        return Ok((text.into(), vec![]));
    }
    ensure!(
        answers.len() + files.len() == fields.len(),
        "complete the form or use free text"
    );
    let mut out = String::new();
    let mut ids = Vec::new();
    for f in fields {
        if fields.len() > 1 || f.kind == Kind::File {
            write!(&mut out, "{} — ", f.label)?;
        }
        if f.kind == Kind::File {
            let chosen = files.get(&f.id).context("missing attachment")?;
            ensure!(
                !chosen.is_empty()
                    && (f.multiple || chosen.len() == 1)
                    && ids.len() + chosen.len() <= 4,
                "invalid file count"
            );
            let mut names = vec![];
            for id in chosen {
                let grant = session.accessible_file(sender, id)?;
                let descriptor = grant.descriptor();
                ensure!(
                    accepted(f, &descriptor.name, &descriptor.media_type),
                    "file type does not match the request"
                );
                ids.push(id.clone());
                names.push(format!("#{} {}", ids.len(), descriptor.name));
            }
            out.push_str(&names.join(", "));
        } else {
            out.push_str(&value(f, answers.get(&f.id).context("missing field")?)?);
        }
        out.push('\n');
    }
    if !text.trim().is_empty() {
        out.push_str(text);
    }
    Ok((out.trim_end().to_owned(), ids))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn controls() {
        let f = |kind: &str| {
            serde_json::from_value::<Field>(json!({"id":"go","label":"Go?","kind":kind})).unwrap()
        };
        let yes = f("yes_no");
        assert_eq!(value(&yes, &json!(false)).unwrap(), "No");
        assert!(value(&yes, &Value::Null).is_err());
        assert!(validate(&[yes.clone(), yes]).is_err());
        let mut field = f("multiple");
        field.options = vec!["Linux".into(), "Mac".into()];
        assert_eq!(
            value(&field, &json!(["Mac", "Linux"])).unwrap(),
            "Mac, Linux"
        );
        assert!(value(&field, &json!(["Linux", "Linux"])).is_err());
        field.kind = Kind::Single;
        assert!(value(&field, &json!("unknown")).is_err());
        let mut n = f("number");
        n.min = Some(1.);
        n.max = Some(10.);
        n.unit = Some("s".into());
        assert_eq!(value(&n, &json!(3)).unwrap(), "3 s");
        assert!(value(&n, &json!(0)).is_err());
        assert!(valid_date("2028-02-29T11:00 America/New_York"));
        assert!(!valid_date("2027-02-29T11:00 UTC"));
        assert!(!valid_date("2027-01-01T24:10"));
        assert_eq!(value(&f("text"), &json!("Hi")).unwrap(), "Hi");
        let mut files = f("file");
        files.accept = vec![".pdf".into(), "image/*".into()];
        assert!(accepted(&files, "notes.PDF", "application/octet-stream"));
        assert!(accepted(&files, "shot.png", "image/png"));
        assert!(!accepted(&files, "shot.png.txt", "text/plain"));
    }
}
