use super::*;

// Follow only the reply's own branch, up to the nearest question. A question
// can itself be a reply to an ordinary post. Walk by primary key even when
// the parent is outside the page, and use UNION to stop malformed cycles.
const QUESTION_ANCESTOR: &str = "(
    WITH RECURSIVE chain(id,parent,asked) AS (
        SELECT substr(p.k,3),json_extract(p.doc,'$.reply_to'),
               p.deleted=0 AND (json_extract(p.doc,'$.question') OR p.card IS NOT NULL)
        WHERE json_extract(p.doc,'$.chat')=json_extract(m.doc,'$.chat')
          AND json_extract(p.doc,'$.thread')=json_extract(m.doc,'$.thread')
        UNION
        SELECT substr(x.k,3),json_extract(x.doc,'$.reply_to'),
               x.deleted=0 AND (json_extract(x.doc,'$.question') OR x.card IS NOT NULL)
        FROM chain c JOIN human_items x ON x.k='m/'||c.parent
        WHERE NOT c.asked AND json_extract(x.doc,'$.chat')=json_extract(m.doc,'$.chat')
          AND json_extract(x.doc,'$.thread')=json_extract(m.doc,'$.thread')
    )
    SELECT id FROM chain WHERE asked
)";

impl StoreSession<'_> {
    pub(super) fn docs(&self, glob: &str) -> Result<Vec<(i64, Doc)>> {
        let mut q = self
            .db
            .prepare("SELECT seq,doc FROM human_current WHERE k GLOB ?1 ORDER BY k")?;
        q.query_map([glob], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?
            .map(|row| {
                let (seq, s) = row?;
                Ok((seq, serde_json::from_str(&s)?))
            })
            .collect()
    }
    pub(super) fn human_settings(&self) -> Result<Value> {
        let catalog = self.tag_catalog()?;
        let revision = self.human_revision()?;
        let incomplete = self
            .db
            .prepare_cached("SELECT 1 FROM metadata WHERE key='human_overflow'")?
            .exists([])?;
        let (hosts, replicas) = self.human_hosts()?;
        Ok(
            json!({"incomplete":incomplete,"inbox":self.human_scope(),"revision":revision,"handling_revision":self.mark_revision(markers::HANDLING)?,"reaction_revision":self.mark_revision(markers::REACTIONS)?,"catch_all":self.catch_all()?,
            "question_replies":true,"default_prompt":DEFAULT_PROMPT,"tag_versions":catalog.versions,"tags":catalog.public_tags(),"colors":inbox::TAG_COLORS,"chats":catalog.chats,"hosts":hosts,"replicas":replicas}),
        )
    }
    pub(super) fn pending_questions(&self, chat: &str) -> Result<Vec<Value>> {
        let mut stmt=self.db.prepare("SELECT doc FROM human_items m WHERE k GLOB 'm/*' AND deleted=0 AND json_extract(doc,'$.chat')=?1 AND json_extract(doc,'$.question') AND json_extract(doc,'$.fingerprint') NOT LIKE 'secret:%'
        AND EXISTS(SELECT 1 FROM human_questions q WHERE q.seq=m.seq AND q.closed IS NULL AND q.manual IS NOT 1)
        UNION ALL SELECT entry FROM human_held WHERE chat=?1 LIMIT ?2")?;
        let mut entries = Vec::new();
        for r in stmt.query_map(params![chat, MAX_OPEN as i64], |r| r.get::<_, String>(0))? {
            let e: Value = serde_json::from_str(&r?)?;
            entries.push(json!({"message_id":e["id"],"question":e["text"].as_str().unwrap_or("").chars().take(180).collect::<String>()}));
        }
        Ok(entries)
    }
    pub(in crate::store) fn user_context(&self, chat: &str) -> Result<Value> {
        // Most chats are unconnected. Their per-step context should only
        // read their own routing record, outstanding questions and recent receipts.
        let enrolled = self.enrollment(chat)?.active();
        let away = self.catch_all()?;
        let mut context = json!({"enrolled":enrolled,"catch_all":away});
        if away || enrolled {
            let catalog = self.tag_catalog()?;
            let settings = catalog.chats.get(chat).cloned().unwrap_or_default();
            context["prompt"] = json!(if !settings.active() {
                "Catch-all is on. Send questions requiring human input with gent_user_post(question=true)."
            } else if settings.prompt.trim().is_empty() {
                DEFAULT_PROMPT
            } else {
                &settings.prompt
            });
            context["tags"] = json!(settings.tags);
            if settings.active() {
                context["chat_tag"] = json!(settings.chat_tag.map(|t| t.name));
            }
            let tags = catalog
                .public_tags()
                .into_iter()
                .map(|(k, v)| (k, &v.description))
                .collect::<BTreeMap<_, _>>();
            context["available_tags"] = json!(tags);
        }
        if let Some(feedback) = self.message_feedback(chat)? {
            context["message_feedback"] = feedback;
        }
        let pending = self.pending_questions(chat)?;
        if !pending.is_empty() {
            context["pending"] = json!(pending);
            context["reminder"] = json!(
                "If the user answered one of these questions here, call gent_user_resolve with its message_id. Leave unrelated or ambiguous questions open."
            );
        }
        Ok(context)
    }

    // Badges must cover the whole Inbox, even if the newest page is
    // filled with replies. Never return message contents in this projection.
    pub(super) fn human_overview(&self) -> Result<Value> {
        let catalog = self.tag_catalog()?;
        let mut query = self.db.prepare(
            "SELECT json_extract(m.doc,'$.chat'), json_extract(coalesce(t.doc,m.doc),'$.tags'),
                    (json_extract(m.doc,'$.question') OR m.card IS NOT NULL) AND
                    coalesce(NOT q.manual, q.closed IS NULL AND json_extract(m.doc,'$.question') AND
                     (m.card IS NULL OR (json_extract(m.doc,'$.at')>?1 AND NOT EXISTS
                       (SELECT 1 FROM secret_answers WHERE id=substr(m.k,3))))), r.k IS NULL
             FROM human_items m
             JOIN human_questions q ON q.seq=m.seq
             LEFT JOIN human_items r ON r.k='read/'||json_extract(m.doc,'$.id') AND r.unread=0
             LEFT JOIN human_items t ON t.k='retag/'||json_extract(m.doc,'$.id')
             WHERE m.k GLOB 'm/*' AND m.deleted=0 AND NOT json_extract(m.doc,'$.user')
               AND (r.k IS NULL OR json_extract(m.doc,'$.question') OR m.card IS NOT NULL)",
        )?;
        let mut rows = query.query([
            self.timestamp - gent_protocol::secret_handoff::ENTRY_LIFETIME_SECONDS as i64
        ])?;
        let (mut pending, mut unread) = (0, 0);
        let mut tags = BTreeMap::<String, usize>::new();
        let mut chats = BTreeMap::<String, usize>::new();
        while let Some(row) = rows.next()? {
            if row.get::<_, bool>(2)? {
                pending += 1;
            }
            if row.get::<_, bool>(3)? {
                unread += 1;
                let chat = row.get::<_, String>(0)?;
                if chats.len() < 2048 || chats.contains_key(&chat) {
                    *chats.entry(chat).or_default() += 1;
                }
                for name in serde_json::from_str::<Vec<String>>(&row.get::<_, String>(1)?)? {
                    if let Some(name) = catalog.display(&name) {
                        *tags.entry(name).or_default() += 1;
                    }
                }
            }
        }
        // An Inbox-only chat may have no native timestamp or other Gent mail.
        // Keep these dates owner-only. Reading or retagging never bumps them.
        let mut activity = self.db.prepare(
            "SELECT json_extract(doc,'$.chat'), max(json_extract(doc,'$.at')) AS latest
             FROM human_items WHERE k GLOB 'm/*' AND deleted=0 AND json_extract(doc,'$.at') BETWEEN ?1 AND ?2
             GROUP BY 1 ORDER BY latest DESC, 1 LIMIT 2048",
        )?;
        let recent = activity
            .query_map(params![self.timestamp - 86_400, self.timestamp + 60], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
        Ok(
            json!({"inbox":self.human_scope(),"pending":pending,"unread":unread,"tags":tags,"chats":chats,"recent":recent,
                "revision":self.human_revision()?, "handling_revision":self.mark_revision(markers::HANDLING)?}),
        )
    }

    pub(super) fn human_list(
        &self,
        query: Activity,
        thread: Option<String>,
        activity: bool,
    ) -> Result<Value> {
        let Activity {
            after,
            chat,
            tag,
            pending,
            handled,
            question_replies,
            roots,
            unread,
            search,
        } = query;
        ensure!(search.len() <= 1024, "search is too long");
        ensure!(!pending || handled.is_none(), "choose one question filter");
        // Preserve the pending-only CLI and agent contract. Desktop pages
        // each group separately so old requests cannot be buried by replies.
        let open = if pending {
            Some(true)
        } else {
            handled.map(|v| !v)
        };
        let catalog = self.tag_catalog()?;
        let (tag_chat, tag) = tag
            .map(|t| catalog.filter(&t))
            .transpose()?
            .unwrap_or_default();
        // The same conversations belong in a shared room whether collapsed
        // or inline. An agent replying to a one-off tag need not repeat it.
        // Search, unread and question filters still match individual posts.
        let room =
            !activity || (open.is_none() && !question_replies && !unread && search.is_empty());
        if let (Some(filter), Some(explicit)) = (&tag_chat, &chat) {
            ensure!(filter == explicit, "chat and tag filters disagree");
        }
        let chat = chat.or(tag_chat);
        // Page by the visible post itself. A reply updates the counter without
        // moving the root across a page boundary. If the original is missing,
        // show the first surviving message so the thread remains reachable.
        let (group, count, extra) = if roots {
            ensure!(
                open.is_none() && thread.is_none() && !unread && search.is_empty(),
                "incompatible thread filters"
            );
            (
                "JOIN (
                SELECT coalesce(max(CASE WHEN substr(x.k,3)=json_extract(x.doc,'$.thread')
                                        THEN x.seq END),min(x.seq)) AS root,
                       count(*) AS copies,
                       sum(NOT json_extract(x.doc,'$.user') AND y.seq IS NULL) AS unread
                FROM human_items x
                LEFT JOIN human_items y ON y.k='read/'||substr(x.k,3) AND y.unread=0
                WHERE x.k GLOB 'm/*' AND x.deleted=0
                GROUP BY json_extract(x.doc,'$.thread')
              ) g ON g.root=m.seq",
                "g.copies",
                "g.unread",
            )
        } else {
            ("", "1", "0")
        };
        let (ancestor, replies) = if question_replies {
            ensure!(
                open.is_none() && !roots && thread.is_none(),
                "incompatible question reply filters"
            );
            (
                QUESTION_ANCESTOR,
                "AND json_extract(m.doc,'$.reply_to') IS NOT NULL
                 AND NOT json_extract(m.doc,'$.question') AND m.card IS NULL
                 AND question_id IS NOT NULL",
            )
        } else {
            ("NULL", "")
        };
        let mut q=self.db.prepare(&format!("SELECT m.seq,m.doc,q.closed,r.seq IS NOT NULL,d.seq IS NOT NULL,m.card,
             q.manual,{count},{extra},a.reaction,p.seq,p.doc,p.deleted,{ancestor} AS question_id
         FROM human_items m {group}
         JOIN human_questions q ON q.seq=m.seq
         LEFT JOIN human_items p ON p.k='m/'||json_extract(m.doc,'$.reply_to')
         LEFT JOIN human_items r ON r.k='read/'||substr(m.k,3) AND r.unread=0
         LEFT JOIN human_items d ON d.k='received/'||substr(m.k,3)
         LEFT JOIN human_reactions a ON a.id=substr(m.k,3)
         WHERE m.k GLOB 'm/*' AND m.deleted=0 AND m.seq<?1
           AND (?2 IS NULL OR json_extract(m.doc,'$.thread')=?2)
           AND (?3 IS NULL OR json_extract(m.doc,'$.thread') IN
               (SELECT json_extract(x.doc,'$.thread') FROM human_items x LEFT JOIN human_items y ON y.k='retag/'||json_extract(x.doc,'$.id'),json_each(coalesce(y.doc,x.doc),'$.tags') t WHERE x.k GLOB 'm/*' AND x.deleted=0 AND t.value=?3))
           AND (?4 IS NULL OR (
                (json_extract(m.doc,'$.question') OR m.card IS NOT NULL) AND
                coalesce(NOT q.manual, q.closed IS NULL AND json_extract(m.doc,'$.question') AND
                 (m.card IS NULL OR (json_extract(m.doc,'$.at')>?9 AND NOT EXISTS
                    (SELECT 1 FROM secret_answers WHERE id=substr(m.k,3)))))=?4))
           AND (?5 IS NULL OR json_extract(m.doc,'$.chat')=?5)
           AND (?6=0 OR (r.k IS NULL AND NOT json_extract(m.doc,'$.user')))
           AND (?7='' OR instr(lower(json_extract(m.doc,'$.text')),lower(?7))>0
                      OR instr(lower(json_extract(m.doc,'$.name')),lower(?7))>0)
           AND (?8 IS NULL OR EXISTS (
                SELECT 1 FROM json_each(coalesce((SELECT doc FROM human_items
                WHERE k='retag/'||json_extract(m.doc,'$.id')),m.doc),'$.tags') t WHERE t.value=?8))
         {replies}
         ORDER BY m.seq DESC LIMIT 65"))?;
        let mut rows = q.query(params![
            after.unwrap_or(i64::MAX),
            thread,
            if room { tag.as_ref() } else { None },
            open,
            chat,
            unread,
            search,
            if room { None } else { tag.as_ref() },
            self.timestamp - gent_protocol::secret_handoff::ENTRY_LIFETIME_SECONDS as i64
        ])?;
        let mut messages = vec![];
        let mut next = None;
        let mut bytes = 0;
        let mut last = 0i64;
        while let Some(row) = rows.next()? {
            let body: String = row.get(1)?;
            let card: Option<String> = row.get(5)?;
            bytes += body.len() + card.as_ref().map_or(0, String::len);
            if messages.len() == 64 || bytes > MAX_FRAME_BYTES / 3 {
                next = Some(last);
                break;
            }
            last = row.get(0)?;
            let Doc::Entry(mut e) = serde_json::from_str(&body)? else {
                continue;
            };
            if let Some(Doc::Retag { tags, .. }) = self.human_doc(&format!("retag/{}", e.id))? {
                e.tags = tags;
            }
            let closed: Option<String> = row.get(2)?;
            let reason = match closed
                .as_deref()
                .map(serde_json::from_str::<Doc>)
                .transpose()?
            {
                Some(Doc::Closed { reason, .. }) => Some(reason),
                _ => None,
            };
            // Use the immediate parent even for nested replies. The local
            // sequence lets Desktop page to the original on demand without
            // issuing a second history query for each visible reference.
            let parent = row
                .get::<_, Option<String>>(11)?
                .map(|s| serde_json::from_str::<Doc>(&s))
                .transpose()?;
            let is_reply = matches!(&parent, Some(Doc::Entry(p)) if p.user);
            e.card = card;
            let secret = if e.private_entry() {
                let displayed = self.card_view(&mut e)?;
                e.question = displayed["state"] == "pending" && displayed["submitted"] != true;
                Some(displayed)
            } else {
                None
            };
            e.card = None;
            let alert = !e.user
                && (secret.is_none() || e.question)
                && inbox::notify(
                    e.tags.iter().filter_map(|t| catalog.shared.get(t)),
                    e.question,
                    is_reply,
                );
            let received = row.get::<_, bool>(4)?;
            let delivery = if e.user {
                Some(if received {
                    "delivered"
                } else if self.message_rejected(&e.id)? {
                    "refused"
                } else if e.at + EXCHANGE_TTL_SECONDS <= self.timestamp {
                    "expired"
                } else if self.inbox_arrived(&e.id, &e.chat)? {
                    "at_node"
                } else {
                    "pending"
                })
            } else {
                None
            };
            e.tags = e.tags.iter().filter_map(|t| catalog.display(t)).collect();
            let mut view = serde_json::to_value(&e)?;
            if let Some(tag) = catalog.chats.get(&e.chat).and_then(|c| c.chat_tag.as_ref()) {
                view["chat_tag"] = json!(tag.name);
            }
            let obj = view.as_object_mut().context("invalid message")?;
            if question_replies {
                obj.insert("question_id".into(), json!(row.get::<_, String>(13)?));
            }
            if activity && !roots && e.reply_to.is_some() {
                let preview = match parent {
                    Some(Doc::Entry(p))
                        if !row.get::<_, bool>(12)? && p.chat == e.chat && p.thread == e.thread =>
                    {
                        let text = if p.private_entry() {
                            "Gent Secrets"
                        } else {
                            // Do not cut a spoiler in half and expose its contents.
                            let end = p.text.floor_char_boundary(512.min(p.text.len()));
                            let prefix = &p.text[..end];
                            if end < p.text.len() && prefix.contains("||") {
                                prefix.split("||").next().unwrap_or_default()
                            } else {
                                prefix
                            }
                        };
                        json!({"id":p.id, "seq":row.get::<_, i64>(10)?,
                            "user":p.user, "name":p.name, "text":text})
                    }
                    _ => Value::Null,
                };
                obj.insert("parent".into(), preview);
            }
            if !e.user
                && let Some(reaction) = row.get::<_, Option<String>>(9)?
            {
                obj.insert("reaction".into(), json!(reaction));
            }
            let question = e.question || secret.is_some();
            let manual: Option<bool> = row.get(6)?;
            let handled = manual.unwrap_or(!e.question || reason.is_some());
            if question {
                obj.insert("handled".into(), json!(handled));
            }
            if roots {
                obj.insert("reply_count".into(), json!(row.get::<_, i64>(7)? - 1));
                obj.insert(
                    "unread_replies".into(),
                    json!(row.get::<_, i64>(8)? - i64::from(!e.user && !row.get::<_, bool>(3)?)),
                );
            }
            if let Some(secret) = secret {
                obj.insert("secret_entry".into(), secret);
            }
            obj.remove("fingerprint");
            obj.remove("type");
            obj.insert("seq".into(), json!(row.get::<_, i64>(0)?));
            obj.insert("read".into(), json!(e.user || row.get::<_, bool>(3)?));
            obj.insert("needs_input".into(), json!(question && !handled));
            obj.insert("resolution".into(), json!(reason));
            obj.insert(
                "notify".into(),
                json!(alert && reason.is_none() && (!question || !handled)),
            );
            obj.insert("delivery".into(), json!(delivery));
            messages.push(view);
        }
        Ok(json!({"messages":messages,"next":next}))
    }
}
