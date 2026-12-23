//! A chat tag filters by immutable chat ID. Shared tags keep their original
//! keys on disk so old posts, retags and alerts survive the change to slugs.
use super::*;
use gent_protocol::inbox::{ChatTag, TAG_COLORS, tag_token};

pub(super) fn validate_color(color: &str) -> Result<()> {
    ensure!(TAG_COLORS.contains(&color), "unknown Inbox tag color");
    Ok(())
}

pub(super) fn split_style(mut doc: Doc) -> (Doc, Option<String>) {
    let patch = match &mut doc {
        Doc::Chat { enrollment, .. } => enrollment
            .chat_tag
            .take()
            .map(|tag| json!({"enrollment":{"chat_tag":tag}})),
        Doc::Tag { settings, .. } => settings
            .color
            .take()
            .map(|color| json!({"settings":{"color":color}})),
        _ => None,
    };
    (doc, patch.map(|v| v.to_string()))
}

fn token(name: &str) -> Result<String> {
    tag_token(name).context("use a hashtag with lowercase letters, digits and single dashes")
}

fn slug(name: &str) -> String {
    let parts = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    let mut base = parts.join("-").to_ascii_lowercase();
    base.truncate(64);
    if base.is_empty() {
        "tag".into()
    } else {
        base.trim_end_matches('-').into()
    }
}

pub(super) struct Catalog {
    pub shared: BTreeMap<String, Tag>,
    pub chats: BTreeMap<String, Enrollment>,
    names: BTreeMap<String, String>,
    keys: BTreeMap<String, String>,
    owners: BTreeMap<String, String>,
}

impl Catalog {
    pub fn display(&self, key: &str) -> String {
        self.names.get(key).cloned().unwrap_or_else(|| slug(key))
    }

    pub fn shared_key(&self, input: &str) -> Result<String> {
        let name = token(input)?;
        ensure!(
            !self.owners.contains_key(&name),
            "that hashtag belongs to a chat"
        );
        Ok(self.keys.get(&name).cloned().unwrap_or(name))
    }

    pub fn resolve(&self, names: &[String]) -> Result<Vec<String>> {
        let mut keys = Vec::new();
        for name in names {
            let key = self.shared_key(name)?;
            ensure!(self.shared.contains_key(&key), "unknown shared Inbox tag");
            keys.push(key);
        }
        valid_tags(&keys)?;
        Ok(keys)
    }

    pub fn filter(&self, name: &str) -> Result<(Option<String>, Option<String>)> {
        let name = token(name)?;
        if let Some(id) = self.owners.get(&name) {
            Ok((Some(id.clone()), None))
        } else {
            Ok((None, Some(self.shared_key(&name)?)))
        }
    }

    pub fn public_tags(&self) -> BTreeMap<String, &Tag> {
        self.shared
            .iter()
            .map(|(key, v)| (self.display(key), v))
            .collect()
    }

    fn unique(&self, base: &str, suffix: &str) -> String {
        let available = |s: &str| !self.keys.contains_key(s) && !self.owners.contains_key(s);
        if available(base) {
            return base.into();
        }
        let head = base[..base.len().min(43)].trim_end_matches('-');
        let stem = format!("{head}-{suffix}");
        let mut name = stem.clone();
        let mut n = 1;
        while !available(&name) {
            n += 1;
            name = format!("{stem}-{n}");
        }
        name
    }

    fn inferred(&self, chat: &str, name: &str, disabled: bool) -> ChatTag {
        ChatTag {
            name: self.unique(&slug(name), &chat[..8]),
            color: TAG_COLORS[chat.as_bytes()[0] as usize % TAG_COLORS.len()].into(),
            disabled,
        }
    }

    pub fn prepare_chat(&self, chat: &str, name: &str, enrollment: &mut Enrollment) -> Result<()> {
        if let Some(tag) = &mut enrollment.chat_tag {
            tag.name = token(&tag.name)?;
            ensure!(
                !self.keys.contains_key(&tag.name)
                    && self.owners.get(&tag.name).is_none_or(|owner| owner == chat),
                "that hashtag is already in use"
            );
        } else {
            let disabled = enrollment.tags.is_empty();
            let mut tag = self
                .chats
                .get(chat)
                .and_then(|c| c.chat_tag.clone())
                .unwrap_or_else(|| self.inferred(chat, name, disabled));
            tag.disabled = disabled;
            enrollment.chat_tag = Some(tag);
        }
        Ok(())
    }
}

impl StoreSession<'_> {
    pub(super) fn tag_catalog(&self) -> Result<Catalog> {
        let mut c = Catalog {
            shared: self.tag_settings()?,
            chats: BTreeMap::new(),
            names: BTreeMap::new(),
            keys: BTreeMap::new(),
            owners: BTreeMap::new(),
        };
        // General owns #general even when a legacy name normalizes to it.
        for key in std::iter::once(GENERAL).chain(
            c.shared
                .keys()
                .map(String::as_str)
                .filter(|k| *k != GENERAL),
        ) {
            let name = c.unique(&slug(key), &hash(key)[..8]);
            c.names.insert(key.into(), name.clone());
            c.keys.insert(name, key.into());
        }
        let mut rows = self.docs("chat/*")?;
        // Explicit choices win over generated names. Concurrent collisions
        // are disambiguated in stable chat ID order on every replica.
        rows.sort_by_key(
            |d| matches!(d, Doc::Chat { enrollment, .. } if enrollment.chat_tag.is_none()),
        );
        for doc in rows {
            let Doc::Chat {
                chat,
                mut enrollment,
            } = doc
            else {
                continue;
            };
            let tag = if let Some(mut tag) = enrollment.chat_tag.take() {
                tag.name = c.unique(&tag.name, &chat[..8]);
                tag
            } else {
                let name = self
                    .get_agent(&chat)
                    .map_or_else(|_| format!("chat-{}", &chat[..8]), |a| a.name);
                c.inferred(&chat, &name, enrollment.tags.is_empty())
            };
            c.owners.insert(tag.name.clone(), chat.clone());
            enrollment.chat_tag = Some(tag);
            enrollment.tags = enrollment.tags.iter().map(|k| c.display(k)).collect();
            c.chats.insert(chat, enrollment);
        }
        Ok(c)
    }
}
