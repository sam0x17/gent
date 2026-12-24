//! A chat's carrier counts first admissions. Peers receive only aggregate
//! counters. Inbox posts and replies are already replicated separately.
use super::*;
use gent_protocol::directory::MessageVolume;

const DAY: i64 = 86_400;
const WEEK: i64 = 7 * DAY;
const MONTH: i64 = 30 * DAY;

pub(super) fn conversation(sender: &str, recipient: &str) -> bool {
    // Both directions of an Inbox thread already appear in human_items.
    // Exclude automated wakes and file check-ins as well.
    !matches!(sender, "gent-inbox" | "scheduler" | "gent-files") && recipient != "gent-inbox"
}

// The checkpoint includes the sends it will make durable. The live
// directory only includes them after WebCommit, including local arrivals.
const PENDING: &str = "SELECT g.revision,m.sender,m.recipient,r.node_id AS destination,
    json_extract(m.payload,'$.created_at') AS at
    FROM hosted_message_gates g JOIN messages m ON m.id=g.id
    JOIN agents s ON s.id=m.sender JOIN agents r ON r.id=m.recipient
    WHERE g.node=?1 AND s.provider NOT IN ('gent-inbox','scheduler','gent-files')
        AND r.provider!='gent-inbox'";

pub(super) fn checkpoint_query() -> String {
    format!(
        "WITH pending AS ({PENDING})
        SELECT agent,bucket,SUM(n),MAX(latest) FROM (
            SELECT * FROM chat_volume WHERE agent IN (SELECT id FROM agents WHERE node_id=?1)
            UNION ALL SELECT sender,at,1,at FROM pending
            UNION ALL SELECT recipient,at,1,at FROM pending WHERE destination=?1)
        GROUP BY agent,bucket"
    )
}

pub(super) fn migrate(db: &Connection, now: i64) -> Result<()> {
    if db.table_exists(None, "chat_volume")? {
        return Ok(());
    }
    db.execute_batch(
        "CREATE TABLE chat_volume(
            agent TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            bucket INTEGER NOT NULL CHECK(bucket>=0),
            n INTEGER NOT NULL CHECK(n>0), latest INTEGER NOT NULL CHECK(latest>=0),
            PRIMARY KEY(agent,bucket),CHECK(bucket=0 OR bucket=latest));
         CREATE INDEX chat_volume_expiry ON chat_volume(bucket) WHERE bucket>0;
         CREATE TABLE remote_volume(agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
            latest INTEGER NOT NULL,day INTEGER NOT NULL,week INTEGER NOT NULL,month INTEGER NOT NULL,total INTEGER NOT NULL);"
    )?;
    backfill(db, db, None, now)?;
    // Only lifetime *outbound* counts predate this feature. Seed the excess
    // over retained sends without attributing a made-up date to older traffic.
    db.execute(
        "INSERT INTO chat_volume(agent,bucket,n,latest)
         SELECT s.chat_id,0,s.messages-COUNT(m.id),0 FROM usage_senders s
         JOIN agents a ON a.id=s.chat_id LEFT JOIN messages m ON m.sender=a.id
         WHERE a.node_id=(SELECT value FROM metadata WHERE key='node')
         AND a.provider NOT IN ('gent-inbox','scheduler','gent-files')
         GROUP BY s.chat_id HAVING s.messages>COUNT(m.id)
         ON CONFLICT(agent,bucket) DO UPDATE SET n=n+excluded.n",
        [],
    )?;
    db.execute(
        "INSERT OR IGNORE INTO presence_requests SELECT peer FROM network_links",
        [],
    )?;
    Ok(())
}

fn count(db: &Connection, id: &str, at: i64, now: i64) -> Result<()> {
    let bucket = if at > now - MONTH { at } else { 0 };
    db.execute(
        "INSERT INTO chat_volume VALUES(?1,?2,1,?3)
        ON CONFLICT(agent,bucket) DO UPDATE SET n=n+1,latest=MAX(latest,excluded.latest)",
        params![id, bucket, at],
    )?;
    Ok(())
}

fn backfill(dest: &Connection, source: &Connection, node: Option<&str>, now: i64) -> Result<()> {
    let committed = if node.is_none() {
        "AND m.id NOT IN (SELECT id FROM hosted_message_gates)"
    } else {
        ""
    };
    let mut query = source.prepare(&format!(
        "SELECT s.id,r.id,s.provider,json_extract(m.payload,'$.created_at'),
           s.credential_hash!='remote:'||s.id AND (?1 IS NULL OR s.node_id=?1),
           r.credential_hash!='remote:'||r.id AND (?1 IS NULL OR r.node_id=?1),r.provider
         FROM messages m JOIN agents s ON m.sender=s.id JOIN agents r ON m.recipient=r.id
         WHERE json_type(m.payload,'$.created_at')='integer'
           AND json_extract(m.payload,'$.created_at')>=0 {committed}",
    ))?;
    let mut rows = query.query([node])?;
    while let Some(row) = rows.next()? {
        if !conversation(row.get_ref(2)?.as_str()?, row.get_ref(6)?.as_str()?) {
            continue;
        }
        let at = row.get::<_, i64>(3)?;
        let sender = row.get_ref(0)?.as_str()?;
        let recipient = row.get_ref(1)?.as_str()?;
        if row.get::<_, bool>(4)? {
            count(dest, sender, at, now)?;
        }
        if row.get::<_, bool>(5)? && sender != recipient {
            count(dest, recipient, at, now)?;
        }
    }
    Ok(())
}

pub(super) fn import_hosted(
    dest: &Connection,
    source: &Connection,
    node: &str,
    saved: bool,
) -> Result<()> {
    dest.execute(
        "DELETE FROM chat_volume WHERE agent IN (SELECT id FROM agents WHERE node_id=?1)",
        [node],
    )?;
    if !saved {
        return backfill(dest, source, Some(node), now());
    }
    let mut q = source.prepare(
        "SELECT agent,bucket,n,latest FROM chat_volume
        WHERE agent IN (SELECT id FROM agents WHERE node_id=?1)",
    )?;
    let mut rows = q.query([node])?;
    let mut insert = dest.prepare("INSERT INTO chat_volume VALUES(?1,?2,?3,?4)")?;
    while let Some(r) = rows.next()? {
        insert.execute(params![
            r.get_ref(0)?.as_str()?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?
        ])?;
    }
    Ok(())
}

/// The checkpoint replaces only the web chat's history. Native arrivals
/// after the checkpoint remain admitted on this carrier.
pub(super) fn restore_arrivals(db: &Connection, node: &str) -> Result<()> {
    let mut query = db.prepare(
        "SELECT r.id,s.provider,r.provider,json_extract(m.payload,'$.created_at')
         FROM messages m JOIN agents s ON m.sender=s.id JOIN agents r ON m.recipient=r.id
         WHERE r.node_id=?1 AND m.id NOT IN web_restore_messages
           AND m.id NOT IN (SELECT id FROM hosted_message_gates)",
    )?;
    let mut rows = query.query([node])?;
    let now = now();
    while let Some(row) = rows.next()? {
        if conversation(row.get_ref(1)?.as_str()?, row.get_ref(2)?.as_str()?) {
            count(db, row.get_ref(0)?.as_str()?, row.get(3)?, now)?;
        }
    }
    Ok(())
}

fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<MessageVolume> {
    Ok(MessageVolume {
        latest: row.get(0)?,
        day: row.get(1)?,
        week: row.get(2)?,
        month: row.get(3)?,
        total: row.get(4)?,
    })
}

impl StoreSession<'_> {
    pub(super) fn commit_web_volume(&self, node: &str, revision: u64) -> Result<()> {
        let mut q = self.db.prepare(&format!("{PENDING} AND g.revision<=?2"))?;
        let mut rows = q.query(params![node, revision])?;
        while let Some(r) = rows.next()? {
            let at = r.get(4)?;
            self.count_message(r.get_ref(1)?.as_str()?, at)?;
            if self.local_node(r.get_ref(3)?.as_str()?) {
                self.count_message(r.get_ref(2)?.as_str()?, at)?;
            }
        }
        Ok(())
    }

    pub(super) fn count_message(&self, id: &str, at: i64) -> Result<()> {
        count(self.db, id, at, self.timestamp)?;
        self.request_volume_sync()
    }

    fn request_volume_sync(&self) -> Result<()> {
        // Multiple messages can arrive in the same second. A date-only
        // change detector cannot announce all such updates.
        self.db.execute(
            "INSERT OR IGNORE INTO presence_requests SELECT peer FROM wire_peers
            WHERE version>=?1 AND peer IN (SELECT peer FROM network_links)",
            [crate::messages::wire::CHAT_VOLUME_CAPABILITY],
        )?;
        Ok(())
    }

    pub(super) fn advance_volume(&self) -> Result<()> {
        // Recompute the rolling counters on the next proof when a message
        // crosses a window boundary, even for an otherwise idle chat.
        let last: i64 = self.db.query_row(
            "SELECT COALESCE((SELECT CAST(value AS INTEGER)
            FROM metadata WHERE key='volume_check'),0)",
            [],
            |r| r.get(0),
        )?;
        if self.timestamp - last < 60 {
            return Ok(());
        }
        self.db.execute(
            "INSERT OR REPLACE INTO metadata VALUES('volume_check',?1)",
            [self.timestamp],
        )?;
        for duration in [DAY, WEEK, MONTH] {
            let due: bool = self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_volume WHERE bucket>0
                AND bucket>?1 AND bucket<=?2)",
                params![last - duration, self.timestamp - duration],
                |r| r.get(0),
            )?;
            if due {
                self.request_volume_sync()?;
                break;
            }
        }
        self.db.execute(
            "INSERT INTO chat_volume SELECT agent,0,SUM(n),MAX(latest) FROM chat_volume
            WHERE bucket>0 AND bucket<=?1 GROUP BY agent ON CONFLICT(agent,bucket)
            DO UPDATE SET n=n+excluded.n,latest=MAX(latest,excluded.latest)",
            [self.timestamp - MONTH],
        )?;
        self.db.execute(
            "DELETE FROM chat_volume WHERE bucket>0 AND bucket<=?1",
            [self.timestamp - MONTH],
        )?;
        Ok(())
    }

    pub(super) fn local_volume(&self, id: &str) -> Result<Option<MessageVolume>> {
        // A wake alone leaves a Gent date. Explicit zero distinguishes it
        // from a legacy peer which can only report dates.
        Ok(self
            .db
            .prepare_cached(
                "SELECT COALESCE(MAX(latest),0),COALESCE(SUM(n*(bucket>?2)),0),
                 COALESCE(SUM(n*(bucket>?3)),0),COALESCE(SUM(n*(bucket>?4)),0),
                 COALESCE(SUM(n),0) FROM chat_volume WHERE agent=?1
                 HAVING COUNT(*)>0 OR EXISTS(SELECT 1 FROM chat_message_dates
                    WHERE agent=?1 AND kind='gent')",
            )?
            .query_row(
                params![
                    id,
                    self.timestamp - DAY,
                    self.timestamp - WEEK,
                    self.timestamp - MONTH
                ],
                read,
            )
            .optional()?)
    }

    pub(super) fn accept_volume(&self, id: &str, v: MessageVolume) -> Result<()> {
        ensure!(
            v.latest >= 0
                && v.day <= v.week
                && v.week <= v.month
                && v.month <= v.total
                && (v.total > 0 || v.latest == 0)
                && v.total < (1 << 53),
            "invalid chat volume"
        );
        // Given an identical lifetime count, elapsed time can only reduce
        // the rolling counts. Delayed announcements cannot inflate them.
        self.db.execute(
            "INSERT INTO remote_volume VALUES(?1,?2,?3,?4,?5,?6)
            ON CONFLICT(agent) DO UPDATE SET latest=excluded.latest,day=excluded.day,
            week=excluded.week,month=excluded.month,total=excluded.total
            WHERE excluded.total>total OR (excluded.total=total AND excluded.latest=latest
                AND excluded.day<=day AND excluded.week<=week AND excluded.month<=month)",
            params![id, v.latest, v.day, v.week, v.month, v.total],
        )?;
        Ok(())
    }

    pub(super) fn chat_volume(&self, agent: &Agent) -> Result<Option<MessageVolume>> {
        if self.local_node(&agent.node_id) {
            self.local_volume(&agent.id)
        } else {
            Ok(self
                .db
                .prepare_cached(
                    "SELECT latest,day,week,month,total FROM remote_volume WHERE agent=?1",
                )?
                .query_row([&agent.id], read)
                .optional()?)
        }
    }

    pub(super) fn inbox_volumes(&self) -> Result<BTreeMap<String, MessageVolume>> {
        if self
            .authorize_registration_admin(self.identity.node.id())
            .is_err()
        {
            return Ok(BTreeMap::new());
        }
        let mut q = self.db.prepare(
            "SELECT MAX(at),SUM(at>?1),SUM(at>?2),SUM(at>?3),COUNT(*),chat
            FROM (SELECT json_extract(doc,'$.chat') chat,json_extract(doc,'$.at') at
                FROM human_items WHERE k GLOB 'm/*') WHERE at>0 AND at<=?4 GROUP BY chat",
        )?;
        Ok(q.query_map(
            params![
                self.timestamp - DAY,
                self.timestamp - WEEK,
                self.timestamp - MONTH,
                self.timestamp + 60
            ],
            |row| Ok((row.get(5)?, read(row)?)),
        )?
        .collect::<rusqlite::Result<_>>()?)
    }
}
