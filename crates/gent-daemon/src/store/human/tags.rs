//! A chat tag filters by immutable chat ID. Shared tags keep their original
//! keys on disk so old posts, retags and alerts survive the change to slugs.
use super::*;
use gent_protocol::inbox::{ChatTag, TAG_COLORS, tag_token};

// The lowest clock accepted by Inbox replication. Concurrent chat creations
// converge by node ID, while owner edits and deletions always sort later.
pub(super) const CREATE_CLOCK: i64 = 1;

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

// Original tags use the name as their assignment key. A new tag that reuses
// a deleted name must never adopt historical assignments or notification rules.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Lifetime {
    Removed,
    Fresh(Uuid),
}

#[derive(Default)]
pub(super) struct Catalog {
    pub versions: BTreeMap<String, String>,
    definitions: BTreeMap<String, (String, Option<Lifetime>)>,
    removed: BTreeSet<String>,
    pub shared: BTreeMap<String, Tag>,
    pub chats: BTreeMap<String, Enrollment>,
    names: BTreeMap<String, String>,
    keys: BTreeMap<String, String>,
    owners: BTreeMap<String, String>,
}

impl Catalog {
    pub fn display(&self, key: &str) -> Option<String> {
        self.names.get(key).cloned()
    }

    pub fn save_tag(&self, input: &str, settings: Tag) -> Result<Doc> {
        let name = token(input)?;
        ensure!(
            !self.owners.contains_key(&name),
            "that hashtag belongs to a chat"
        );
        let (name, lifetime) = if let Some(record) = self.definitions.get(&name) {
            record.clone()
        } else {
            ensure!(self.shared.len() < 128, "too many inbox tags");
            let lifetime = self
                .removed
                .contains(&name)
                .then(|| Lifetime::Fresh(Uuid::new_v4()));
            (name, lifetime)
        };
        Ok(Doc::Tag {
            name,
            settings,
            lifetime,
        })
    }

    fn shared_key(&self, input: &str) -> Result<String> {
        let name = token(input)?;
        ensure!(
            !self.owners.contains_key(&name),
            "that hashtag belongs to a chat"
        );
        Ok(self.keys.get(&name).cloned().unwrap_or_default())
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
            // An unknown or deleted hashtag must not match stale assignments.
            Ok((None, Some(self.shared_key(&name)?)))
        }
    }

    pub fn public_tags(&self) -> BTreeMap<String, &Tag> {
        self.keys
            .iter()
            .map(|(name, key)| (name.clone(), &self.shared[key]))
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
    pub(super) fn conversation_tag(&self, catalog: &Catalog, target: &Agent) -> Result<()> {
        let mut enrollment = Enrollment::default();
        catalog.prepare_chat(&target.id, &target.name, &mut enrollment)?;
        let doc = Doc::Chat {
            chat: target.id.clone(),
            enrollment,
        };
        // A concurrent owner edit must win over a first automatic tag. After
        // explicit deletion a fresh owner send can start a new conversation.
        if self.human_doc(&doc.key()?)?.is_none() {
            self.merge_item(doc, CREATE_CLOCK, self.identity.node.id())?;
        } else {
            self.human_put(doc)?;
        }
        Ok(())
    }

    pub(super) fn create_shared_tag(
        &self,
        chat: &str,
        input: &str,
        description: String,
        color: Option<String>,
    ) -> Result<Value> {
        ensure!(
            self.enrollment(chat)?.active(),
            "only chats enrolled in Gent Inbox can create shared tags"
        );
        let name = token(input)?;
        ensure!(
            description.len() <= 512 && !description.chars().any(char::is_control),
            "use a single-line tag description of at most 512 UTF-8 bytes"
        );
        if let Some(color) = &color {
            validate_color(color)?;
        }
        let catalog = self.tag_catalog()?;
        if catalog.keys.contains_key(&name) {
            return Ok(json!({"name":name,"created":false}));
        }
        // A retry after owner deletion cannot recreate the tag.
        ensure!(
            !catalog.removed.contains(&name),
            "only the Inbox owner can recreate a deleted tag"
        );
        let doc = catalog.save_tag(
            &name,
            Tag {
                description,
                color,
                ..Tag::default()
            },
        )?;
        let created = self.merge_item(doc, CREATE_CLOCK, self.identity.node.id())?;
        if created {
            self.sync_human()?;
        }
        Ok(json!({"name":name,"created":created}))
    }

    // Local sequence changes on every accepted replacement, including a
    // delete/recreate with identical settings. Unrelated posts do not affect it.
    pub(super) fn tag_version(&self, seq: i64) -> String {
        format!("{}:{seq}", self.identity.node.id())
    }

    pub(super) fn delete_tag(
        &self,
        input: &str,
        chat: Option<String>,
        expected: &str,
    ) -> Result<Doc> {
        let name = token(input)?;
        let catalog = self.tag_catalog()?;
        ensure!(
            name != "general",
            "The built-in #general tag cannot be deleted."
        );
        ensure!(
            catalog.versions.get(&name).is_some_and(|v| v == expected)
                && catalog.owners.get(&name) == chat.as_ref(),
            "This tag changed. Refresh Inbox and review it again."
        );
        if let Some(chat) = chat {
            // The empty, unstyled record also disconnects on earlier versions.
            // Unlike a paused chat it retains no prompt, tag or name reservation.
            return Ok(Doc::Chat {
                chat,
                enrollment: Enrollment::default(),
            });
        }
        let (name, _) = catalog.definitions.get(&name).context(UNAVAILABLE)?;
        Ok(Doc::Tag {
            name: name.clone(),
            settings: Tag::default(),
            lifetime: Some(Lifetime::Removed),
        })
    }

    pub(super) fn tag_catalog(&self) -> Result<Catalog> {
        let mut c = Catalog::default();
        // General owns #general even when a legacy name normalizes to it.
        c.shared.insert(GENERAL.into(), Tag::default());
        c.names.insert(GENERAL.into(), "general".into());
        c.keys.insert("general".into(), GENERAL.into());
        c.definitions
            .insert("general".into(), (GENERAL.into(), None));
        for (seq, doc) in self.docs("tag/*")? {
            let Doc::Tag {
                name: raw,
                settings,
                lifetime,
            } = doc
            else {
                continue;
            };
            if raw == GENERAL {
                c.shared.insert(raw, settings);
                continue;
            }
            let key = match lifetime {
                Some(Lifetime::Removed) => {
                    c.removed.insert(raw);
                    continue;
                }
                Some(Lifetime::Fresh(id)) => format!("@{id}"),
                None => raw.clone(),
            };
            let name = c.unique(&slug(&raw), &hash(&raw)[..8]);
            c.versions.insert(name.clone(), self.tag_version(seq));
            c.definitions.insert(name.clone(), (raw, lifetime));
            c.names.insert(key.clone(), name.clone());
            c.keys.insert(name, key.clone());
            c.shared.insert(key, settings);
        }
        let mut rows = self.docs("chat/*")?;
        // Explicit choices win over generated names. Concurrent collisions
        // are disambiguated in stable chat ID order on every replica.
        rows.sort_by_key(
            |(_, d)| matches!(d, Doc::Chat { enrollment, .. } if enrollment.chat_tag.is_none()),
        );
        for (seq, doc) in rows {
            let Doc::Chat {
                chat,
                mut enrollment,
            } = doc
            else {
                continue;
            };
            if enrollment == Enrollment::default() {
                continue;
            }
            let tag = if let Some(mut tag) = enrollment.chat_tag.take() {
                tag.name = c.unique(&tag.name, &chat[..8]);
                tag
            } else {
                let name = self
                    .get_agent(&chat)
                    .map_or_else(|_| format!("chat-{}", &chat[..8]), |a| a.name);
                c.inferred(&chat, &name, enrollment.tags.is_empty())
            };
            c.versions.insert(tag.name.clone(), self.tag_version(seq));
            c.owners.insert(tag.name.clone(), chat.clone());
            enrollment.chat_tag = Some(tag);
            enrollment.tags = enrollment
                .tags
                .iter()
                .filter_map(|k| c.display(k))
                .collect();
            c.chats.insert(chat, enrollment);
        }
        Ok(c)
    }
}
