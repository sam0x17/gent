use super::*;
use crate::messages::{
    Event,
    dashboard::{display_board, encode_board, update_board},
    wire::DASHBOARD_VERSION,
};
use gent_protocol::dashboard::{Board, Kind};

mod grant_route;
mod grants;
pub use grants::grant_verifier;
pub(in crate::store) mod publication;
mod static_html;

pub(super) fn schema(db: &Connection) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    let first_dashboard_schema = !tx.table_exists(None, "dashboards")?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS dashboards(agent TEXT PRIMARY KEY REFERENCES agents(id),revision INTEGER NOT NULL CHECK(revision>0),body TEXT,mutation TEXT);
    CREATE TABLE IF NOT EXISTS dashboard_sent(peer TEXT NOT NULL,agent TEXT NOT NULL, revision INTEGER NOT NULL,event TEXT NOT NULL,peer_key BLOB,PRIMARY KEY(peer,agent));
    CREATE TABLE IF NOT EXISTS hosted_dashboard_gates(agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,node TEXT NOT NULL,revision INTEGER NOT NULL);
    CREATE TRIGGER IF NOT EXISTS dashboard_forget_peer AFTER DELETE ON network_links BEGIN DELETE FROM dashboard_sent WHERE peer=OLD.peer;
        DELETE FROM metadata WHERE key='dashboard_discovery:' || OLD.peer; END;
    CREATE TRIGGER IF NOT EXISTS dashboard_forget_agent AFTER DELETE ON agents BEGIN DELETE FROM dashboard_sent WHERE agent=OLD.id; END;")?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS dashboard_times(
        agent TEXT PRIMARY KEY REFERENCES dashboards(agent) ON DELETE CASCADE,
        revision INTEGER NOT NULL, updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 1 AND 253402300799));
        CREATE TRIGGER IF NOT EXISTS dashboard_time_clear AFTER UPDATE OF revision ON dashboards
        WHEN OLD.revision != NEW.revision BEGIN DELETE FROM dashboard_times WHERE agent=OLD.agent; END;")?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS dashboard_refresh_requests(
        agent TEXT PRIMARY KEY REFERENCES dashboards(agent) ON DELETE CASCADE,
        revision INTEGER NOT NULL, message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE);
        CREATE VIEW IF NOT EXISTS dashboard_pending_refreshes AS
        SELECT r.agent,r.revision,e.expires_at FROM dashboard_refresh_requests r
        JOIN exchanges e ON e.id=r.message_id AND e.b=r.agent
        WHERE NOT EXISTS(SELECT 1 FROM messages m
            WHERE json_extract(m.payload,'$.exchange_id')=e.id AND m.sender=r.agent
            AND m.recipient=e.a AND json_extract(m.payload,'$.reply_to')=r.message_id);")?;
    static_html::schema(&tx)?;
    publication::schema(&tx)?;
    grants::schema(&tx)?;
    if !tx
        .prepare("SELECT 1 FROM pragma_table_info('dashboard_sent') WHERE name='peer_key'")?
        .exists([])?
    {
        // Existing cursors have no proof of the recipient's current key.
        tx.execute("ALTER TABLE dashboard_sent ADD COLUMN peer_key BLOB", [])?;
        tx.execute(
            "UPDATE network_events SET retire_after=NULL,announcement=1
             WHERE id IN (SELECT event FROM dashboard_sent)",
            [],
        )?;
    }
    if !tx
        .prepare("SELECT 1 FROM pragma_table_info('dashboard_sent') WHERE name='repair_group'")?
        .exists([])?
    {
        // Older send cursors predate link repair. Only peers already on a
        // committed successor may have lost a board covered by such a cursor.
        tx.execute_batch(
            "ALTER TABLE dashboard_sent ADD COLUMN repair_group BLOB;
             INSERT OR IGNORE INTO presence_requests(peer)
             SELECT l.peer FROM network_links l JOIN link_repair_ancestry a
               ON a.peer=l.peer AND a.successor_out=l.outgoing AND a.successor_in=l.incoming
             WHERE EXISTS(SELECT 1 FROM dashboard_sent s WHERE s.peer=l.peer);",
        )?;
    }
    if first_dashboard_schema {
        // Established pre-V9 links can be completely idle when this receiver
        // upgrades. Discover their capabilities once, even with no local board.
        tx.execute_batch("INSERT OR IGNORE INTO presence_requests SELECT peer FROM network_links;
            INSERT OR REPLACE INTO metadata SELECT 'dashboard_discovery:' || peer,hex(peer_key) FROM network_links;")?;
    }
    tx.commit()?;
    Ok(())
}

impl StoreSession<'_> {
    fn board(&self, id: &str) -> Result<(u64, Option<Board>, Option<String>)> {
        require_pro(self.home, &self.config, "Dashboard access")?;
        let row = self
            .db
            .query_row(
                "SELECT revision,body,mutation FROM dashboards WHERE agent=?1",
                [id],
                |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?, r.get(2)?)),
            )
            .optional()?;
        match row {
            None => Ok((0, None, None)),
            Some((revision, body, op)) => Ok((
                revision,
                body.map(|s| serde_json::from_str(&s)).transpose()?,
                op,
            )),
        }
    }
    pub(super) fn dashboard_get(&self, who: &Agent) -> Result<Value> {
        let (revision, board, _) = self.board(&who.id)?;
        let board = board
            .map(|board| {
                let actions = publication::pin(&board).map(|_| {
                    board
                        .widgets
                        .iter()
                        .filter(|w| w.kind == Kind::Button)
                        .map(|w| json!({"id":w.id, "label":w.label, "message":w.value}))
                        .collect::<Vec<_>>()
                });
                let mut view = self.project_publication(&who.id, revision, board)?;
                if let Some(actions) = actions {
                    view["actions"] = actions.into();
                }
                Ok::<_, anyhow::Error>(view)
            })
            .transpose()?;
        Ok(json!({"revision":revision,"board":board}))
    }
    pub(super) fn dashboard_mutate(&self, who: &Agent, mut op: AgentOp) -> Result<Value> {
        let (revision, previous, last) = self.board(&who.id)?;
        // A retry through an older daemon sees the same define fingerprint.
        if let AgentOp::DashboardDefine { board, .. } = &mut op {
            encode_board(board)?;
        }
        let mut fingerprint = hash(&serde_json::to_string(&op)?);
        if last.as_ref() == Some(&fingerprint) {
            if matches!(op, AgentOp::DashboardPublish { .. }) {
                return self.publication_receipt(&who.id, revision);
            }
            return Ok(json!({"revision":revision}));
        }
        if matches!(
            op,
            AgentOp::DashboardUpdate { .. } | AgentOp::DashboardAttachHtml { .. }
        ) && self.publication_exists(&who.id, revision)?
        {
            anyhow::bail!("use gent_dashboard_publish to replace this HTML dashboard");
        }
        let mut publication = None;
        let mut attachment = None;
        let (expected, next) = match op {
            AgentOp::DashboardPublish {
                expected_revision,
                title,
                file_id,
                html,
                actions,
            } => {
                let html = self.publication_input(who, file_id, html)?;
                let digest = hash(&html);
                let board = publication::fallback(title, &digest, actions, previous.as_ref())?;
                if previous.as_ref() == Some(&board)
                    && self.publication_exists(&who.id, revision)?
                    && (expected_revision == revision
                        || revision.checked_sub(1) == Some(expected_revision))
                {
                    return self.publication_receipt(&who.id, revision);
                }
                publication = Some((digest, html));
                (expected_revision, Some(board))
            }
            AgentOp::DashboardDefine {
                expected_revision,
                board,
            } => (expected_revision, Some(board)),
            AgentOp::DashboardAttachHtml {
                expected_revision,
                file_id,
            } => {
                attachment = Some(file_id.to_string());
                (
                    expected_revision,
                    Some(previous.context("define a dashboard before attaching HTML")?),
                )
            }
            AgentOp::DashboardDelete { expected_revision } => (expected_revision, None),
            AgentOp::DashboardUpdate {
                expected_revision,
                mut values,
            } => {
                let board = update_board(
                    previous.context("define a dashboard before updating it")?,
                    &mut values,
                )?;
                fingerprint = hash(&serde_json::to_string(&AgentOp::DashboardUpdate {
                    expected_revision,
                    values,
                })?);
                if last.as_ref() == Some(&fingerprint) {
                    return Ok(json!({"revision":revision}));
                }
                (expected_revision, Some(board))
            }
            _ => unreachable!(),
        };
        ensure!(
            expected == revision,
            "dashboard revision conflict; read gent_dashboard_get"
        );
        let grant = if publication.is_some() {
            self.current_board_grant(&who.id)?
        } else {
            None
        };
        let revision = self.commit_board(who, revision, next.as_ref(), &fingerprint)?;
        if let Some((digest, html)) = &publication {
            self.save_publication(&who.id, revision, digest, html)?;
            if let Some(verifier) = grant {
                self.save_board_grant(&who.id, &verifier)?;
            }
        }
        if let Some(id) = attachment {
            self.attach_board_html(who, revision, &id)?;
        }
        self.sync_board()?;
        if publication.is_some() {
            return self.publication_receipt(&who.id, revision);
        }
        Ok(json!({"revision":revision}))
    }

    fn commit_board(
        &self,
        who: &Agent,
        revision: u64,
        board: Option<&Board>,
        fingerprint: &str,
    ) -> Result<u64> {
        let revision = revision.checked_add(1).context("revision exhausted")?;
        ensure!(
            revision <= MAX_REGISTRATION_GENERATION,
            "dashboard revision exhausted"
        );
        self.web_state_changed(&who.node_id)?;
        self.db.execute("INSERT INTO hosted_dashboard_gates SELECT ?1,node,revision FROM hosted_checkpoints
            WHERE node=?2 AND revision>durable ON CONFLICT(agent) DO UPDATE SET revision=excluded.revision",
            params![who.id,who.node_id])?;
        self.save_board(&who.id, revision, board, Some(fingerprint))?;
        if board.is_some() {
            self.save_board_time(&who.id, revision, self.timestamp)?;
        }
        Ok(revision)
    }

    fn save_board_time(&self, agent: &str, revision: u64, updated_at: i64) -> Result<()> {
        self.db.execute(
            "INSERT INTO dashboard_times(agent,revision,updated_at) VALUES(?1,?2,?3)
            ON CONFLICT(agent) DO NOTHING",
            params![agent, revision, updated_at],
        )?;
        Ok(())
    }

    fn sync_board(&self) -> Result<()> {
        let peers = self
            .db
            .prepare("SELECT peer,peer_key FROM network_links")?
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (peer, key) in peers {
            if network::active_peer(&self.state, &peer, &key, self.timestamp).is_ok() {
                match self.wire_version(&peer)? {
                    v if v >= DASHBOARD_VERSION => self.dashboard_sync(&peer, &key)?,
                    1 => self.defer_dashboard_sync(&peer)?,
                    _ => {}
                }
            }
        }
        Ok(())
    }
    fn save_board(
        &self,
        agent: &str,
        revision: u64,
        board: Option<&Board>,
        mutation: Option<&str>,
    ) -> Result<()> {
        self.db.execute("INSERT INTO dashboards VALUES(?1,?2,?3,?4) ON CONFLICT(agent) DO UPDATE SET revision=excluded.revision,body=excluded.body,mutation=excluded.mutation",params![agent,revision,board.map(serde_json::to_string).transpose()?,mutation])?;
        Ok(())
    }
    pub(super) fn dashboard_receive(
        &self,
        agent: &str,
        revision: u64,
        board: Option<Board>,
        html: Option<&str>,
        updated_at: Option<i64>,
    ) -> Result<()> {
        ensure!(
            (1..=MAX_REGISTRATION_GENERATION).contains(&revision),
            "invalid dashboard revision"
        );
        if let Some(b) = &board {
            b.validate().map_err(anyhow::Error::msg)?;
        }
        let digest = html
            .map(|html| publication::verify(board.as_ref(), html))
            .transpose()?;
        // A previous carrier can retain an edit which was never committed.
        // The caller verified the registration and the current remote carrier.
        if self
            .db
            .execute("DELETE FROM hosted_dashboard_gates WHERE agent=?1", [agent])?
            != 0
        {
            self.db
                .execute("DELETE FROM dashboards WHERE agent=?1", [agent])?;
            self.db
                .execute("DELETE FROM dashboard_sent WHERE agent=?1", [agent])?;
        }
        let (current, old, _) = self.board(agent)?;
        if revision > current {
            self.save_board(agent, revision, board.as_ref(), None)?;
        } else if revision == current {
            ensure!(old == board, "conflicting dashboard revision");
        }
        if revision >= current
            && board.is_some()
            && let Some(at) = updated_at
        {
            self.save_board_time(agent, revision, at)?;
        }
        if revision >= current
            && let (Some(digest), Some(html)) = (digest, html)
        {
            self.save_publication(agent, revision, digest, html)?;
        }
        Ok(())
    }
    pub(super) fn dashboard_sync(&self, peer: &str, key: &[u8]) -> Result<()> {
        if !crate::entitlements::paid(self.home, &self.config) {
            return Ok(());
        }
        // Include hosted conversations whose current signed carrier is this node.
        let local: Vec<_> = self
            .state
            .state()
            .nodes
            .keys()
            .filter(|node| self.local_node(node) && self.state.may_exchange_data(node))
            .collect();
        let version = self.wire_version(peer)?;
        let send_publications = version >= crate::messages::wire::PUBLICATION_VERSION;
        // NULL retains the original watermark semantics on ordinary links.
        // A completed cutover has a fresh, authenticated pair of MLS groups.
        let repair_group: Option<Vec<u8>> = self.db.query_row(
            "SELECT a.successor_out FROM network_links l LEFT JOIN link_repair_ancestry a
               ON a.peer=l.peer AND a.successor_out=l.outgoing AND a.successor_in=l.incoming
             WHERE l.peer=?1 AND l.peer_key=?2",
            params![peer, key],
            |r| r.get(0),
        )?;
        let mut query = self.db.prepare(
            "SELECT d.agent,d.revision,d.body,e.id IS NOT NULL AS pending,p.html,t.updated_at,
                CASE WHEN ?5 IS NOT NULL AND s.repair_group IS NOT ?5 AND s.peer_key=?3
                       AND e.peer=?1 AND e.cancelled=0 THEN e.body END
             FROM dashboards d LEFT JOIN dashboard_times t ON t.agent=d.agent AND t.revision=d.revision
             LEFT JOIN dashboard_publications p ON ?4 AND p.agent=d.agent AND p.revision=d.revision
             JOIN agents a ON a.id=d.agent LEFT JOIN dashboard_sent s ON s.peer=?1 AND s.agent=d.agent
             LEFT JOIN network_events e ON e.id=s.event
             WHERE a.node_id IN (SELECT value FROM json_each(?2)) AND a.revoked=0
               AND (s.peer_key IS NOT ?3 OR s.repair_group IS NOT ?5 OR d.revision>s.revision OR p.html IS NOT NULL AND s.publication=0)
             ORDER BY pending,d.agent LIMIT 9",
        )?;
        let records = query
            .query_map(
                params![
                    peer,
                    serde_json::to_string(&local)?,
                    key,
                    send_publications,
                    repair_group
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, u64>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, bool>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<i64>>(5)?,
                        r.get::<_, Option<Vec<u8>>>(6)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut deferred = false;
        for (index, (id, revision, body, pending, html, updated_at, waiting_record)) in
            records.into_iter().enumerate()
        {
            if index == 8 {
                deferred = true;
                break;
            }
            if pending {
                // The first fence already retired the old queue. A still-valid
                // event keeps its ID, progress and hosted durability gates.
                if let Some(bytes) = waiting_record
                    && self.queued_record_allowed(peer, &bytes)?
                {
                    self.db.execute(
                        "UPDATE dashboard_sent SET repair_group=?3 WHERE peer=?1 AND agent=?2",
                        params![peer, id, repair_group],
                    )?;
                }
                deferred = true;
                continue;
            }
            if version < crate::messages::wire::CHAT_MOVE_CAPABILITY
                && !self.chat_moves(&id)?.is_empty()
            {
                continue;
            }
            let published = html.is_some();
            let event = Event::Dashboard {
                html,
                agent: self.registration(&id)?,
                revision,
                board: body.map(|s| serde_json::from_str(&s)).transpose()?,
            };
            // The authenticated fragment ID carries the source publication time.
            // Older clients treat it as opaque and can still read the queued board.
            let event_id = updated_at.map_or_else(uuid::Uuid::new_v4, |at| {
                uuid::Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, at as u64, 0))
            });
            // queue() also installs hosted durability gates. Its optional
            // work must not roll back the chat mutation or incoming proof.
            self.db.execute_batch("SAVEPOINT dashboard_event")?;
            if let Err(error) = self.queue(peer, event_id, event, None) {
                self.db
                    .execute_batch("ROLLBACK TO dashboard_event; RELEASE dashboard_event")?;
                if !error.is::<network::retention::QueueFull>() {
                    return Err(error);
                }
                deferred = true;
                break;
            }
            self.db.execute(
                "INSERT INTO dashboard_sent(peer,agent,revision,event,peer_key,publication,repair_group)
                 VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(peer,agent) DO UPDATE SET
                   revision=excluded.revision,event=excluded.event,peer_key=excluded.peer_key,
                   publication=excluded.publication,repair_group=excluded.repair_group",
                params![peer,id,revision,event_id.to_string(),key,published,repair_group],
            )?;
            self.db.execute_batch("RELEASE dashboard_event")?;
        }
        if deferred {
            self.defer_dashboard_sync(peer)?;
        }
        Ok(())
    }

    fn defer_dashboard_sync(&self, peer: &str) -> Result<()> {
        // One durable request per peer. Presence honors the ordinary probe
        // interval and confirms the codec before retrying the latest boards.
        self.db
            .execute("INSERT OR IGNORE INTO presence_requests VALUES(?1)", [peer])?;
        Ok(())
    }
    pub(super) fn dashboards(&self, after: Option<&str>) -> Result<Value> {
        require_pro(self.home, &self.config, "Dashboard access")?;
        let members = self
            .state
            .state()
            .nodes
            .keys()
            .filter(|node| self.state.may_exchange_data(node))
            .collect::<Vec<_>>();
        let mut query = self.db.prepare(
            "SELECT a.id,a.name,d.revision,d.body,h.file,h.sha256,a.node_id,t.updated_at,
                    pending.agent IS NOT NULL FROM dashboards d
            LEFT JOIN dashboard_pending_refreshes pending ON pending.agent=d.agent AND pending.revision=d.revision AND pending.expires_at>?3
            LEFT JOIN dashboard_times t ON t.agent=d.agent AND t.revision=d.revision
            LEFT JOIN dashboard_html h ON h.agent=d.agent AND h.revision=d.revision
            JOIN agents a ON a.id=d.agent WHERE d.body IS NOT NULL AND a.revoked=0
            AND a.node_id IN (SELECT value FROM json_each(?2)) AND a.id>?1
            AND NOT EXISTS(SELECT 1 FROM hosted_dashboard_gates g WHERE g.agent=a.id)
            ORDER BY a.id LIMIT 33",
        )?;
        let mut records = query.query(params![
            after.unwrap_or(""),
            serde_json::to_string(&members)?,
            self.timestamp
        ])?;
        let mut rows = Vec::new();
        let mut next = None;
        let mut html_bytes = 0;
        let mut remote = BTreeMap::<String, Vec<String>>::new();
        while let Some(row) = records.next()? {
            // Leave room for 32 native boards and worst-case JSON escaping in the RPC frame.
            if rows.len() == 32 || html_bytes >= 512 * 1024 {
                next = rows
                    .last()
                    .and_then(|r: &Value| r["agent"].as_str())
                    .map(str::to_owned);
                break;
            }
            let board = serde_json::from_str::<Board>(&row.get::<_, String>(3)?)?;
            let agent: String = row.get(0)?;
            let mut board = self.project_publication(&agent, row.get(2)?, board)?;
            let published = board["html"].as_str().map(str::len);
            html_bytes += published.unwrap_or(0);
            if let Some(file) = row.get::<_, Option<String>>(4)? {
                let who = self.get_agent(&agent)?;
                if self.local_node(&who.node_id)
                    && let Ok((digest, html)) = self.board_html_file(&who, &file)
                    && digest == row.get::<_, String>(5)?
                {
                    html_bytes += html.len();
                    board["static_html"] = Value::String(html);
                }
            }
            let node: String = row.get(6)?;
            if published.is_none()
                && let Ok(host) = self.state.transport_host(&node)
                && host != self.identity.node.id()
            {
                remote.entry(host.into()).or_default().push(agent.clone());
            }
            let mut projected = json!({"agent":agent,"chat":row.get::<_,String>(1)?,"revision":row.get::<_,u64>(2)?,"updated_at":row.get::<_,Option<i64>>(7)?,"board":board});
            if row.get::<_, bool>(8)? {
                projected["refresh_pending"] = true.into();
            }
            rows.push(projected);
        }
        let mut page = json!({"rows":rows,"next":next});
        if !remote.is_empty() {
            page["remote_html_candidates"] = json!(remote);
        }
        Ok(page)
    }
    pub(super) fn dashboard_action(
        &mut self,
        id: &str,
        expected: u64,
        widget: Option<&str>,
        request_id: &str,
    ) -> Result<Value> {
        let (revision, board, _) = self.board(id)?;
        ensure!(
            revision == expected
                && !self.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM hosted_dashboard_gates WHERE agent=?1)",
                    [id],
                    |r| r.get::<_, bool>(0)
                )?,
            "dashboard changed; refresh before clicking"
        );
        let board = board.context("dashboard no longer available")?;
        let text = if let Some(key) = widget {
            let button = board
                .widgets
                .iter()
                .find(|w| w.id == key && w.kind == Kind::Button)
                .context("button no longer available")?;
            format!(
                "Dashboard action {} ({key}) selected in Gent Desktop:\n{}",
                button.label,
                button.value.as_str().context("invalid button")?
            )
        } else {
            format!(
                "Refresh requested in Gent Desktop. Board ID {id}, viewed revision {revision}, request ID {request_id}. \
                 Please update your dashboard with the latest available data. If it is already current, reply with the time of the latest observation."
            )
        };
        let sender =
            self.service_agent("desktop_callback_credential", "Gent Desktop", "desktop")?;
        let mut sent = self.send(
            &sender,
            id,
            request_id,
            text,
            vec![],
            SendContext::default(),
        )?;
        if widget.is_none() {
            let message = sent["message_id"]
                .as_str()
                .context("missing refresh message ID")?;
            // An idempotent retry must not replace a newer request for the same board.
            if sent["duplicate"] != true {
                self.db.execute(
                    "INSERT INTO dashboard_refresh_requests(agent,revision,message_id)
                    VALUES(?1,?2,?3) ON CONFLICT(agent) DO UPDATE SET
                    revision=excluded.revision,message_id=excluded.message_id",
                    params![id, revision, message],
                )?;
            }
            sent["refresh_pending"] = self.db.prepare(
                "SELECT 1 FROM dashboard_pending_refreshes WHERE agent=?1 AND revision=?2 AND expires_at>?3"
            )?.exists(params![id,revision,self.timestamp])?.into();
        }
        Ok(sent)
    }
}
