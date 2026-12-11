//! SQLite archive of chats, messages, contacts, and stickers.
//!
//! Each message keeps its raw protobuf because attachment download keys may be
//! needed long after history sync.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use crate::model::{Chat, ChatKind, Contact, Content, Delivery, LastMessage, Message};

#[path = "archive/disappearing.rs"]
mod disappearing;
#[path = "archive/identities.rs"]
mod identities;
#[path = "archive/receipts.rs"]
mod receipts;
#[path = "archive/search.rs"]
mod search;
pub use disappearing::DisappearingTimer;

/// Stable position in the missing-sticker queue, including equal timestamps.
#[derive(Clone, Debug)]
pub struct MissingSticker {
    pub chat: String,
    pub id: String,
    pub from_me: bool,
    pub timestamp: i64,
}

/// Recent phone sticker metadata, last-used time, and optional local file.
#[derive(Clone, Debug)]
pub struct PhoneSticker {
    pub hash: String,
    pub raw: Vec<u8>,
    pub last_used: i64,
    pub path: Option<std::path::PathBuf>,
}

/// Downloaded chat sticker with its last-seen time and source message.
#[derive(Clone, Debug)]
pub struct ArchivedSticker {
    pub last_used: i64,
    pub path: std::path::PathBuf,
    pub raw: Option<Vec<u8>>,
}

pub struct Archive {
    connection: Connection,
}

pub type Result<T> = std::result::Result<T, rusqlite::Error>;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS chats (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    last_activity INTEGER NOT NULL DEFAULT 0,
    unread INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0,
    muted_until INTEGER
);
CREATE TABLE IF NOT EXISTS messages (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    sender TEXT NOT NULL,
    sender_name TEXT,
    from_me INTEGER NOT NULL,
    timestamp INTEGER NOT NULL,
    content TEXT NOT NULL,
    status INTEGER NOT NULL DEFAULT 0,
    quoted TEXT,
    reactions TEXT NOT NULL DEFAULT '[]',
    edited INTEGER NOT NULL DEFAULT 0,
    raw BLOB,
    PRIMARY KEY (chat, id)
);
CREATE INDEX IF NOT EXISTS messages_by_time ON messages (chat, timestamp);
CREATE INDEX IF NOT EXISTS messages_by_window ON messages (chat, timestamp, id);
CREATE TABLE IF NOT EXISTS contacts (
    id TEXT PRIMARY KEY,
    full_name TEXT,
    push_name TEXT
);
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS lids (
    lid TEXT PRIMARY KEY,
    pn TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS chat_timers (
    chat TEXT PRIMARY KEY,
    seconds INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS stickers (
    hash TEXT PRIMARY KEY,
    raw BLOB NOT NULL,
    last_used INTEGER NOT NULL DEFAULT 0,
    weight REAL NOT NULL DEFAULT 0,
    path TEXT
);
CREATE TABLE IF NOT EXISTS group_receipts (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    recipient TEXT NOT NULL,
    expected INTEGER NOT NULL DEFAULT 0,
    status INTEGER NOT NULL DEFAULT 0,
    delivered_at INTEGER,
    read_at INTEGER,
    played_at INTEGER,
    PRIMARY KEY (chat, id, recipient)
);
CREATE INDEX IF NOT EXISTS messages_lid_sender ON messages (sender) WHERE sender LIKE '%@lid';
CREATE INDEX IF NOT EXISTS group_receipts_by_recipient ON group_receipts (recipient);
CREATE INDEX IF NOT EXISTS messages_stickers ON messages (from_me, timestamp, chat, id)
    WHERE CASE WHEN json_valid(content) THEN json_extract(content, '$.kind') END = 'sticker';
CREATE INDEX IF NOT EXISTS messages_outgoing_status ON messages (chat, status, timestamp) WHERE from_me = 1;
CREATE TRIGGER IF NOT EXISTS delete_group_receipts AFTER DELETE ON messages BEGIN
    DELETE FROM group_receipts WHERE chat = OLD.chat AND id = OLD.id;
END;
";

// Include both owners. A forward can reuse a received file. Keep the
// predicate identical to the partial index and tolerate unreadable rows.
const MEDIA_INDEX: &str = "CREATE INDEX IF NOT EXISTS messages_local_media
    ON messages (from_me, CASE WHEN json_valid(content) THEN json_extract(content,'$.media.path') END, chat, id)
    WHERE CASE WHEN json_valid(content) THEN json_extract(content,'$.media.path') END IS NOT NULL";
const LOCAL_MEDIA: &str = "SELECT from_me, CASE WHEN json_valid(content) THEN json_extract(content,'$.media.path') END, chat, id
    FROM messages WHERE CASE WHEN json_valid(content) THEN json_extract(content,'$.media.path') END IS NOT NULL";

// Both sticker queries repeat the `messages_stickers` partial index's
// condition verbatim, so SQLite reads only sticker rows instead of parsing the
// content of every message. The json_valid guard keeps an unreadable row from
// failing the index, and with it every insert.
const RECENT_STICKERS: &str =
    "SELECT json_extract(content, '$.media.path') AS path, MAX(timestamp), raw
     FROM messages
     WHERE CASE WHEN json_valid(content) THEN json_extract(content, '$.kind') END = 'sticker'
       AND path IS NOT NULL
     GROUP BY path
     ORDER BY 2 DESC
     LIMIT ?1";
const MISSING_STICKERS: &str = "SELECT chat, id, from_me, timestamp FROM messages
     WHERE CASE WHEN json_valid(content) THEN json_extract(content, '$.kind') END = 'sticker'
       AND json_extract(content, '$.media.path') IS NULL
       AND raw IS NOT NULL
       AND (?2 IS NULL OR (from_me, timestamp, chat, id) < (?2, ?3, ?4, ?5))
     ORDER BY from_me DESC, timestamp DESC, chat DESC, id DESC
     LIMIT ?1";

/// Outgoing rows a read or played receipt advances. `from_me = 1` selects the
/// `messages_outgoing_status` partial index, which seeks to the open statuses.
const ADVANCED_STATUSES: &str = "SELECT id FROM messages WHERE chat = ?1 AND from_me = 1 AND timestamp <= ?2 AND status > 0 AND status < ?3";

const CHAT_COLUMNS: &str =
    "c.id, c.name, c.kind, c.last_activity, c.unread, c.archived, c.pinned, c.muted_until,
                    m.from_me, m.sender_name, m.content, m.status, m.sender, c.participants, c.read_only,
                    c.started_here";

/// Adds columns introduced after the initial schema when missing.
const MIGRATIONS: &[(&str, &str, &str)] = &[
    ("messages", "thumbnail", "BLOB"),
    ("messages", "mentions", "TEXT NOT NULL DEFAULT '[]'"),
    ("chats", "participants", "TEXT NOT NULL DEFAULT '[]'"),
    ("chats", "read_only", "INTEGER NOT NULL DEFAULT 0"),
    ("messages", "forwarded", "INTEGER NOT NULL DEFAULT 0"),
    ("messages", "delivered_at", "INTEGER"),
    ("messages", "read_at", "INTEGER"),
    ("chats", "read_through", "INTEGER"),
    ("chats", "pending_read", "INTEGER"),
    ("chats", "started_here", "INTEGER NOT NULL DEFAULT 0"),
];
const CHAT_JOIN: &str = "FROM chats c
             LEFT JOIN messages m ON m.chat = c.id AND m.rowid = (
                 SELECT rowid FROM messages WHERE chat = c.id ORDER BY timestamp DESC, rowid DESC LIMIT 1
             )";

fn chat_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Chat> {
    let content: Option<String> = row.get(10)?;
    let last = match content {
        Some(content) => {
            let content: Content = serde_json::from_str(&content).unwrap_or(Content::Unsupported {
                what: "unreadable".into(),
            });
            Some(LastMessage {
                from_me: row.get(8)?,
                sender: row.get::<_, Option<String>>(12)?.unwrap_or_default(),
                sender_name: row.get(9)?,
                summary: content.summary(),
                full: content.full_summary(),
                status: status_from_rank(row.get(11)?),
            })
        }
        None => None,
    };
    let kind: String = row.get(2)?;
    let participants: String = row.get(13)?;
    Ok(Chat {
        id: row.get(0)?,
        name: row.get(1)?,
        kind: kind_from_name(&kind),
        last_activity: row.get(3)?,
        unread: row.get(4)?,
        archived: row.get(5)?,
        pinned: row.get(6)?,
        muted_until: row.get(7)?,
        last,
        participants: serde_json::from_str(&participants).unwrap_or_default(),
        read_only: row.get(14)?,
        started_here: row.get(15)?,
    })
}

fn status_rank(status: Delivery) -> i64 {
    match status {
        Delivery::None => 0,
        Delivery::Pending => 1,
        Delivery::Sent => 2,
        Delivery::Delivered => 3,
        Delivery::Read => 4,
        Delivery::Played => 5,
        Delivery::Failed => 6,
    }
}

/// LIKE patterns and the optional FTS phrase for a search query. The index
/// folds only ASCII case, like SQLite's lower(), so the query is folded both
/// that way, to find text with capitals outside ASCII as typed, and fully, to
/// keep finding lowercase text from a capitalised query. FTS needs both folds
/// long enough for trigrams, or it would hide the other fold's matches.
fn search_terms(needle: &str) -> ([String; 2], Option<String>) {
    let ascii = needle.to_ascii_lowercase();
    let unicode = needle.to_lowercase();
    let phrase = match (search::phrase(&ascii), search::phrase(&unicode)) {
        (Some(ascii), Some(unicode)) if ascii == unicode => Some(ascii),
        (Some(ascii), Some(unicode)) => Some(format!("{ascii} OR {unicode}")),
        _ => None,
    };
    ([like_pattern(&ascii), like_pattern(&unicode)], phrase)
}

/// A LIKE pattern matching `text` literally anywhere, escaped with `\`.
fn like_pattern(text: &str) -> String {
    format!(
        "%{}%",
        text.replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    )
}

/// Timestamp column for a remembered delivery stage.
fn stamp_column(status: Delivery) -> Option<&'static str> {
    match status {
        Delivery::Delivered => Some("delivered_at"),
        Delivery::Read | Delivery::Played => Some("read_at"),
        _ => None,
    }
}

fn status_from_rank(rank: i64) -> Delivery {
    match rank {
        1 => Delivery::Pending,
        2 => Delivery::Sent,
        3 => Delivery::Delivered,
        4 => Delivery::Read,
        5 => Delivery::Played,
        6 => Delivery::Failed,
        _ => Delivery::None,
    }
}

fn kind_name(kind: ChatKind) -> &'static str {
    match kind {
        ChatKind::Direct => "direct",
        ChatKind::Group => "group",
        ChatKind::Broadcast => "broadcast",
    }
}

fn kind_from_name(name: &str) -> ChatKind {
    match name {
        "group" => ChatKind::Group,
        "broadcast" => ChatKind::Broadcast,
        _ => ChatKind::Direct,
    }
}

impl Archive {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let connection = Connection::open(path)?;
        Self::prepare(connection)
    }

    pub fn in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(connection: Connection) -> Result<Self> {
        connection.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        connection.execute_batch(SCHEMA)?;
        for (table, column, definition) in MIGRATIONS {
            let exists = connection
                .prepare(&format!("PRAGMA table_info({table})"))?
                .query_map([], |row| row.get::<_, String>(1))?
                .any(|name| name.as_deref() == Ok(*column));
            if !exists {
                connection.execute_batch(&format!(
                    "ALTER TABLE {table} ADD COLUMN {column} {definition}"
                ))?;
            }
        }
        search::install(&connection)?;
        connection.set_prepared_statement_cache_capacity(64);
        Ok(Self { connection })
    }

    /// Creates a chat or replaces a phone-number title with a better name.
    pub fn upsert_chat(&self, chat: &Chat) -> Result<()> {
        self.connection.execute(
            "INSERT INTO chats (id, name, kind, last_activity, unread, archived, pinned, muted_until)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                last_activity = MAX(last_activity, excluded.last_activity),
                archived = excluded.archived,
                pinned = excluded.pinned,
                muted_until = excluded.muted_until",
            params![
                chat.id,
                chat.name,
                kind_name(chat.kind),
                chat.last_activity,
                chat.unread,
                chat.archived,
                chat.pinned,
                chat.muted_until,
            ],
        )?;
        Ok(())
    }

    /// Inserts a chat row only when missing.
    pub fn ensure_chat(&self, id: &str, name: &str) -> Result<()> {
        self.connection.execute(
            "INSERT OR IGNORE INTO chats (id, name, kind) VALUES (?1, ?2, ?3)",
            params![id, name, kind_name(ChatKind::from_id(id))],
        )?;
        Ok(())
    }

    /// Inserts a chat the user starts here, marking it as having no earlier
    /// history on the phone. An existing chat keeps its row and is not marked.
    pub fn start_chat(&self, id: &str, name: &str) -> Result<()> {
        self.connection.execute(
            "INSERT OR IGNORE INTO chats (id, name, kind, started_here) VALUES (?1, ?2, ?3, 1)",
            params![id, name, kind_name(ChatKind::from_id(id))],
        )?;
        Ok(())
    }

    /// Clears the started-here mark once history sync brings the chat.
    pub fn mark_synced(&self, id: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET started_here = 0 WHERE id = ?1 AND started_here <> 0",
            [id],
        )?;
        Ok(())
    }

    /// Updates group subject, members, and posting permission.
    pub fn set_group_info(
        &self,
        id: &str,
        name: Option<&str>,
        participants: &[String],
        read_only: bool,
    ) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET name = COALESCE(?2, name), participants = ?3, read_only = ?4 WHERE id = ?1",
            params![
                id,
                name,
                serde_json::to_string(participants).unwrap_or_else(|_| "[]".into()),
                read_only
            ],
        )?;
        Ok(())
    }

    pub fn rename_chat(&self, id: &str, name: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET name = ?2 WHERE id = ?1",
            params![id, name],
        )?;
        Ok(())
    }

    pub fn set_archived(&self, id: &str, archived: bool) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET archived = ?2 WHERE id = ?1",
            params![id, archived],
        )?;
        Ok(())
    }

    pub fn set_pinned(&self, id: &str, pinned: bool) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET pinned = ?2 WHERE id = ?1",
            params![id, pinned],
        )?;
        Ok(())
    }

    pub fn set_muted(&self, id: &str, until: Option<i64>) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET muted_until = ?2 WHERE id = ?1",
            params![id, until],
        )?;
        Ok(())
    }

    pub fn mark_read(&self, id: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET unread = 0,
             read_through = MAX(COALESCE(read_through, 0), last_activity) WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// A read on another device covers messages up to its position, not newer
    /// arrivals. Keep the position across restarts and history replays.
    pub fn mark_read_through(&self, id: &str, timestamp: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET read_through = MAX(COALESCE(read_through, 0), ?2),
             unread = MIN(unread, (SELECT COUNT(*) FROM messages
                 WHERE chat = ?1 AND from_me = 0
                 AND timestamp > MAX(COALESCE(read_through, 0), ?2))) WHERE id = ?1",
            params![id, timestamp],
        )?;
        Ok(())
    }

    /// A message id disambiguates rapid messages with the same second-level
    /// timestamp. A receipt for the first must leave the later messages unread.
    pub fn mark_read_to(&self, chat: &str, message: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET
             read_through = MAX(COALESCE(read_through, 0),
                 (SELECT timestamp FROM messages WHERE chat = ?1 AND id = ?2)),
             unread = MIN(unread, (SELECT COUNT(*) FROM messages m
                 JOIN messages boundary ON boundary.chat = m.chat AND boundary.id = ?2
                 WHERE m.chat = ?1 AND m.from_me = 0
                 AND (m.timestamp > boundary.timestamp
                      OR (m.timestamp = boundary.timestamp AND m.rowid > boundary.rowid))))
             WHERE id = ?1 AND EXISTS(SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2)",
            params![chat, message],
        )?;
        Ok(())
    }

    pub fn read_through(&self, id: &str) -> Result<Option<i64>> {
        self.connection
            .query_row(
                "SELECT read_through FROM chats WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map(Option::flatten)
    }

    pub fn queue_read_sync(&self, id: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET pending_read = read_through WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn pending_reads(&self) -> Result<Vec<(String, i64)>> {
        self.connection
            .prepare("SELECT id, pending_read FROM chats WHERE pending_read IS NOT NULL")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    }

    pub fn finish_read_sync(&self, id: &str, through: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET pending_read = NULL WHERE id = ?1 AND pending_read <= ?2",
            params![id, through],
        )?;
        Ok(())
    }

    /// Limit a phone snapshot to messages after any more recent read here.
    pub fn history_unread(&self, id: &str, unread: u32) -> Result<u32> {
        let Some(through) = self.read_through(id)? else {
            return Ok(unread);
        };
        let remaining: u32 = self.connection.query_row(
            "SELECT COUNT(*) FROM messages WHERE chat = ?1 AND from_me = 0 AND timestamp > ?2",
            params![id, through],
            |row| row.get(0),
        )?;
        Ok(unread.min(remaining))
    }

    pub fn set_unread(&self, id: &str, unread: u32) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET unread = ?2 WHERE id = ?1",
            params![id, unread],
        )?;
        Ok(())
    }

    /// Returns all chats with their latest message, newest first.
    pub fn chats(&self) -> Result<Vec<Chat>> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {CHAT_COLUMNS} {CHAT_JOIN} ORDER BY c.last_activity DESC"
        ))?;
        let rows = statement.query_map([], chat_from_row)?;
        rows.collect()
    }

    pub fn chat(&self, id: &str) -> Result<Option<Chat>> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {CHAT_COLUMNS} {CHAT_JOIN} WHERE c.id = ?1"
        ))?;
        statement.query_row(params![id], chat_from_row).optional()
    }

    pub fn bump_unread(&self, id: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET unread = unread + 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Returns recent incoming message ids and senders for read receipts.
    pub fn unread_incoming(&self, chat: &str, limit: u32) -> Result<Vec<(String, String)>> {
        let mut statement = self.connection.prepare(
            "SELECT id, sender FROM messages WHERE chat = ?1 AND from_me = 0
             AND timestamp >= COALESCE((SELECT read_through FROM chats WHERE id = ?1), -1)
             ORDER BY timestamp DESC, rowid DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![chat, i64::from(limit)], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        rows.collect()
    }

    /// Records an attachment's local path.
    pub fn set_media_path(&self, chat: &str, id: &str, path: &Path) -> Result<Option<Message>> {
        self.put_media_path(chat, id, Some(path))
    }

    /// Clears an attachment path so it can be downloaded again.
    pub fn clear_media_path(&self, chat: &str, id: &str) -> Result<Option<Message>> {
        self.put_media_path(chat, id, None)
    }

    fn put_media_path(&self, chat: &str, id: &str, path: Option<&Path>) -> Result<Option<Message>> {
        let Some(mut message) = self.message(chat, id)? else {
            return Ok(None);
        };
        let Some(media) = message.content.media_mut() else {
            return Ok(None);
        };
        media.path = path.map(Path::to_path_buf);
        self.set_content(chat, id, &message.content, message.edited)?;
        Ok(Some(message))
    }

    /// Received files with no outgoing reference. Compare filenames as well
    /// as paths because a container move is repaired one message at a time.
    pub fn received_media_paths(&self) -> Result<Vec<(String, String, std::path::PathBuf)>> {
        // Build once on first storage pressure. Unbounded desktop archives
        // never pay the migration or ongoing index maintenance cost.
        self.connection.execute_batch(MEDIA_INDEX)?;
        let mut statement = self.connection.prepare_cached(LOCAL_MEDIA)?;
        let mut rows = statement.query([])?;
        let mut protected = std::collections::HashSet::new();
        let mut received = Vec::new();
        while let Some(row) = rows.next()? {
            let path = std::path::PathBuf::from(row.get::<_, String>(1)?);
            if row.get::<_, bool>(0)? {
                if let Some(name) = path.file_name() {
                    protected.insert(name.to_owned());
                }
            } else {
                received.push((row.get(2)?, row.get(3)?, path));
            }
        }
        received.retain(|(_, _, path)| {
            path.file_name()
                .is_some_and(|name| !protected.contains(name))
        });
        Ok(received)
    }

    /// Returns all recorded attachment paths.
    pub fn media_paths(&self) -> Result<Vec<(String, String, std::path::PathBuf)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id, json_extract(content, '$.media.path') AS path
             FROM messages WHERE path IS NOT NULL",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                std::path::PathBuf::from(row.get::<_, String>(2)?),
            ))
        })?;
        rows.collect()
    }

    /// Stores a privacy id to phone-number mapping without JID domains.
    pub fn put_lid(&self, lid: &str, pn: &str) -> Result<()> {
        let transaction = self.connection.unchecked_transaction()?;
        self.connection.execute(
            "INSERT INTO lids (lid, pn) VALUES (?1, ?2) ON CONFLICT(lid) DO UPDATE SET pn = excluded.pn",
            params![lid, pn],
        )?;
        let from = format!("{lid}@lid");
        let into = format!("{pn}@s.whatsapp.net");
        self.merge_chat_identity(&from, &into)?;
        self.merge_group_recipient(&from, &into)?;
        transaction.commit()
    }

    pub fn lids(&self) -> Result<Vec<(String, String)>> {
        let mut statement = self.connection.prepare("SELECT lid, pn FROM lids")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect()
    }

    /// Upserts a message, preserves the furthest delivery state, and updates
    /// chat activity. `raw` contains attachment metadata.
    pub fn insert_message(&self, message: &Message, raw: Option<&[u8]>) -> Result<()> {
        self.write_message(message, raw)?;
        self.connection
            .prepare_cached(
                "UPDATE chats SET last_activity = MAX(last_activity, ?2) WHERE id = ?1",
            )?
            .execute(params![message.chat, message.timestamp])?;
        Ok(())
    }

    /// Atomically stores a bounded history batch and advances each chat once.
    /// Callers retain raw attachment metadata until the transaction commits.
    pub fn insert_messages<'a>(
        &self,
        messages: impl IntoIterator<Item = (&'a Message, Option<&'a [u8]>)>,
    ) -> Result<usize> {
        let transaction = self.connection.unchecked_transaction()?;
        let mut latest = std::collections::BTreeMap::<&str, i64>::new();
        let mut count = 0;
        for (message, raw) in messages {
            self.write_message(message, raw)?;
            latest
                .entry(&message.chat)
                .and_modify(|time| *time = (*time).max(message.timestamp))
                .or_insert(message.timestamp);
            count += 1;
        }
        for (chat, timestamp) in latest {
            self.connection
                .prepare_cached(
                    "UPDATE chats SET last_activity = MAX(last_activity, ?2) WHERE id = ?1",
                )?
                .execute(params![chat, timestamp])?;
        }
        transaction.commit()?;
        Ok(count)
    }

    fn write_message(&self, message: &Message, raw: Option<&[u8]>) -> Result<()> {
        self.connection.prepare_cached(
            "INSERT INTO messages (chat, id, sender, sender_name, from_me, timestamp, content, status, quoted, reactions, edited, raw, thumbnail, mentions, forwarded, delivered_at, read_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
             ON CONFLICT(chat, id) DO UPDATE SET
                sender_name = COALESCE(excluded.sender_name, sender_name),
                content = CASE
                    WHEN json_extract(messages.content, '$.kind') = 'revoked'
                    THEN messages.content
                    WHEN json_extract(excluded.content, '$.kind') = 'revoked'
                    THEN excluded.content
                    WHEN messages.edited > excluded.edited THEN messages.content
                    WHEN json_extract(excluded.content, '$.kind') = json_extract(messages.content, '$.kind')
                     AND json_extract(excluded.content, '$.media.path') IS NULL
                     AND json_extract(messages.content, '$.media.path') IS NOT NULL
                    THEN json_set(excluded.content, '$.media.path', json_extract(messages.content, '$.media.path'))
                    WHEN json_extract(excluded.content, '$.kind') = 'view_once'
                     AND json_extract(messages.content, '$.kind') = 'view_once'
                     AND json_extract(messages.content, '$.opened')
                    THEN json_set(excluded.content, '$.opened', json('true'))
                    ELSE excluded.content END,
                status = CASE WHEN excluded.status != 6 AND messages.status > excluded.status
                    THEN messages.status ELSE excluded.status END,
                quoted = COALESCE(excluded.quoted, quoted),
                reactions = (SELECT json_group_array(json(value)) FROM (
                    SELECT COALESCE((SELECT source.value FROM json_each(excluded.reactions) source
                        WHERE json_extract(source.value, '$.sender') = json_extract(kept.value, '$.sender')
                          AND COALESCE(json_extract(source.value, '$.sent_at'), 0)
                            > COALESCE(json_extract(kept.value, '$.sent_at'), 0)
                        LIMIT 1), kept.value) AS value
                    FROM json_each(messages.reactions) kept
                    UNION ALL SELECT value FROM json_each(excluded.reactions) source
                    WHERE NOT EXISTS (SELECT 1 FROM json_each(messages.reactions) kept
                        WHERE json_extract(kept.value, '$.sender') = json_extract(source.value, '$.sender')))),
                edited = MAX(messages.edited, excluded.edited),
                raw = COALESCE(excluded.raw, raw),
                thumbnail = COALESCE(excluded.thumbnail, thumbnail),
                mentions = CASE WHEN messages.edited > excluded.edited
                    THEN messages.mentions ELSE excluded.mentions END,
                forwarded = excluded.forwarded,
                delivered_at = COALESCE(delivered_at, excluded.delivered_at),
                read_at = COALESCE(read_at, excluded.read_at)",
        )?.execute(params![
                message.chat,
                message.id,
                message.sender,
                message.sender_name,
                message.from_me,
                message.timestamp,
                serde_json::to_string(&message.content).unwrap_or_default(),
                status_rank(message.status),
                message
                    .quoted
                    .as_ref()
                    .map(|quoted| serde_json::to_string(quoted).unwrap_or_default()),
                serde_json::to_string(&message.reactions).unwrap_or_default(),
                message.edited,
                raw,
                message.thumbnail.as_deref(),
                serde_json::to_string(&message.mentions).unwrap_or_default(),
                message.forwarded,
                message.delivered_at,
                message.read_at,
            ],
        )?;
        Ok(())
    }

    /// Returns up to `limit` messages before an optional timestamp/id boundary,
    /// in ascending order.
    pub fn messages(
        &self,
        chat: &str,
        before: Option<(i64, &str)>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        self.message_page(chat, before, limit, false, false)
    }

    /// iPhone windows use message IDs for deterministic ties in both UI and SQLite.
    pub fn message_window(
        &self,
        chat: &str,
        before: Option<(i64, &str)>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        self.message_page(chat, before, limit, false, true)
    }

    /// Returns the next local page after a timestamp/id boundary, oldest first.
    pub fn messages_after(
        &self,
        chat: &str,
        after: (i64, &str),
        limit: usize,
    ) -> Result<Vec<Message>> {
        self.message_page(chat, Some(after), limit, true, true)
    }

    fn message_page(
        &self,
        chat: &str,
        before: Option<(i64, &str)>,
        limit: usize,
        newer: bool,
        stable_ids: bool,
    ) -> Result<Vec<Message>> {
        let tie = if stable_ids { "id" } else { "rowid" };
        let boundary = if stable_ids {
            "?3"
        } else {
            "(SELECT rowid FROM messages WHERE chat = ?1 AND id = ?3)"
        };
        let comparison = if newer { ">" } else { "<" };
        let order = if newer { "ASC" } else { "DESC" };
        let mut statement = self.connection.prepare(&format!(
            "SELECT id, sender, sender_name, from_me, timestamp, content, status, quoted, reactions, edited, thumbnail, mentions, forwarded, delivered_at, read_at
             FROM messages
             WHERE chat = ?1 AND (timestamp {comparison} ?2 OR (timestamp = ?2 AND {tie} {comparison}
                 {boundary}))
             ORDER BY timestamp {order}, {tie} {order}
             LIMIT ?4"
        ))?;
        let (before_time, before_id) = before.unwrap_or((i64::MAX, ""));
        let rows =
            statement.query_map(params![chat, before_time, before_id, limit as i64], |row| {
                let content: String = row.get(5)?;
                let quoted: Option<String> = row.get(7)?;
                let reactions: String = row.get(8)?;
                let mentions: String = row.get(11)?;
                Ok(Message {
                    id: row.get(0)?,
                    chat: chat.to_owned(),
                    sender: row.get(1)?,
                    sender_name: row.get(2)?,
                    from_me: row.get(3)?,
                    timestamp: row.get(4)?,
                    content: serde_json::from_str(&content).unwrap_or(Content::Unsupported {
                        what: "unreadable".into(),
                    }),
                    status: status_from_rank(row.get(6)?),
                    delivered_at: row.get(13)?,
                    read_at: row.get(14)?,
                    quoted: quoted.and_then(|quoted| serde_json::from_str(&quoted).ok()),
                    reactions: serde_json::from_str(&reactions).unwrap_or_default(),
                    edited: row.get(9)?,
                    mentions: serde_json::from_str(&mentions).unwrap_or_default(),
                    forwarded: row.get(12)?,
                    thumbnail: row.get(10)?,
                })
            })?;
        let mut messages: Vec<Message> = rows.collect::<Result<_>>()?;
        if !newer {
            messages.reverse();
        }
        Ok(messages)
    }

    /// Searches visible message text, filenames, polls, contacts, and places.
    /// ASCII matching is case-insensitive. Other text matches as typed (the
    /// index folds only ASCII) or as typed lowercased.
    pub fn search_messages(&self, needle: &str, limit: usize) -> Result<Vec<Message>> {
        let (patterns, phrase) = search_terms(needle);
        if phrase.is_some() && limit > 0 && limit <= 256 {
            // Common terms can match most of a large archive. If the newest
            // 256 rows contain a full page, it is already the correct result;
            // avoid collecting and sorting every FTS match. Otherwise use FTS
            // across the entire archive, including older matches.
            let recent = self.search_rows(
                "AND rowid IN (SELECT rowid FROM messages ORDER BY timestamp DESC, rowid DESC LIMIT 256) AND ?3 IS NULL",
                &patterns, limit, None, None, None,
            )?;
            if recent.len() == limit {
                return Ok(recent);
            }
        }
        let candidates = if phrase.is_some() {
            "AND rowid IN (SELECT rowid FROM message_search WHERE message_search MATCH ?3)"
        } else {
            "AND ?3 IS NULL"
        };
        self.search_rows(candidates, &patterns, limit, phrase.as_deref(), None, None)
    }

    /// Searches one conversation, optionally within a half-open local-day range.
    /// Filtering happens before the result limit; older hits use the same FTS
    /// index as global search. An empty query browses all messages on a day.
    pub fn search_chat_messages(
        &self,
        chat: &str,
        needle: &str,
        day: Option<(i64, i64)>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        let (patterns, phrase) = search_terms(needle);
        let candidates = if phrase.is_some() {
            "AND rowid IN (SELECT rowid FROM message_search WHERE message_search MATCH ?3)"
        } else {
            "AND ?3 IS NULL"
        };
        self.search_rows(
            candidates,
            &patterns,
            limit,
            phrase.as_deref(),
            Some(chat),
            day,
        )
    }

    fn search_rows(
        &self,
        candidates: &str,
        patterns: &[String; 2],
        limit: usize,
        phrase: Option<&str>,
        chat: Option<&str>,
        day: Option<(i64, i64)>,
    ) -> Result<Vec<Message>> {
        let scope = if chat.is_some() {
            "AND chat = ?4"
        } else {
            "AND ?4 IS NULL"
        };
        let dates = if day.is_some() {
            "AND timestamp >= ?5 AND timestamp < ?6"
        } else {
            "AND ?5 IS NULL AND ?6 IS NULL"
        };
        let sql = format!(
            "SELECT chat, id, sender, sender_name, from_me, timestamp, content, status, quoted, reactions, edited, thumbnail, mentions, forwarded, delivered_at, read_at
             FROM messages WHERE json_valid(content)
                 AND (search_text LIKE ?1 ESCAPE '\\' OR search_text LIKE ?7 ESCAPE '\\')
                 {candidates} {scope} {dates}
             ORDER BY timestamp DESC, rowid DESC LIMIT ?2"
        );
        let mut statement = self.connection.prepare_cached(&sql)?;
        let rows = statement.query_map(
            params![
                patterns[0],
                limit as i64,
                phrase,
                chat,
                day.map(|d| d.0),
                day.map(|d| d.1),
                patterns[1]
            ],
            |row| {
                let chat: String = row.get(0)?;
                let content: String = row.get(6)?;
                let quoted: Option<String> = row.get(8)?;
                let reactions: String = row.get(9)?;
                let mentions: String = row.get(12)?;
                Ok(Message {
                    id: row.get(1)?,
                    chat,
                    sender: row.get(2)?,
                    sender_name: row.get(3)?,
                    from_me: row.get(4)?,
                    timestamp: row.get(5)?,
                    content: serde_json::from_str(&content).unwrap_or(Content::Unsupported {
                        what: "unreadable".into(),
                    }),
                    status: status_from_rank(row.get(7)?),
                    delivered_at: row.get(14)?,
                    read_at: row.get(15)?,
                    quoted: quoted.and_then(|quoted| serde_json::from_str(&quoted).ok()),
                    reactions: serde_json::from_str(&reactions).unwrap_or_default(),
                    edited: row.get(10)?,
                    mentions: serde_json::from_str(&mentions).unwrap_or_default(),
                    forwarded: row.get(13)?,
                    thumbnail: row.get(11)?,
                })
            },
        )?;
        let messages: Vec<Message> = rows.collect::<Result<_>>()?;
        Ok(messages)
    }

    /// Returns the newest `limit` messages at or after `from` and before
    /// `before`, ascending. A limited result stays contiguous with `before`,
    /// so a window joined onto it has no unloaded gap.
    pub fn messages_range(
        &self,
        chat: &str,
        from: i64,
        before: (i64, &str),
        limit: usize,
    ) -> Result<Vec<Message>> {
        let mut statement = self.connection.prepare(
            "SELECT id, sender, sender_name, from_me, timestamp, content, status, quoted, reactions, edited, thumbnail, mentions, forwarded, delivered_at, read_at
             FROM messages
             WHERE chat = ?1 AND timestamp >= ?2 AND (timestamp < ?3 OR (timestamp = ?3 AND rowid <
                 (SELECT rowid FROM messages WHERE chat = ?1 AND id = ?4)))
             ORDER BY timestamp DESC, rowid DESC
             LIMIT ?5",
        )?;
        let rows = statement.query_map(
            params![chat, from, before.0, before.1, limit as i64],
            |row| {
                let content: String = row.get(5)?;
                let quoted: Option<String> = row.get(7)?;
                let reactions: String = row.get(8)?;
                let mentions: String = row.get(11)?;
                Ok(Message {
                    id: row.get(0)?,
                    chat: chat.to_owned(),
                    sender: row.get(1)?,
                    sender_name: row.get(2)?,
                    from_me: row.get(3)?,
                    timestamp: row.get(4)?,
                    content: serde_json::from_str(&content).unwrap_or(Content::Unsupported {
                        what: "unreadable".into(),
                    }),
                    status: status_from_rank(row.get(6)?),
                    delivered_at: row.get(13)?,
                    read_at: row.get(14)?,
                    quoted: quoted.and_then(|quoted| serde_json::from_str(&quoted).ok()),
                    reactions: serde_json::from_str(&reactions).unwrap_or_default(),
                    edited: row.get(9)?,
                    mentions: serde_json::from_str(&mentions).unwrap_or_default(),
                    forwarded: row.get(12)?,
                    thumbnail: row.get(10)?,
                })
            },
        )?;
        let mut messages: Vec<Message> = rows.collect::<Result<_>>()?;
        messages.reverse();
        Ok(messages)
    }

    /// Returns downloaded chat stickers for the picker, newest first.
    pub fn recent_stickers(&self, limit: usize) -> Result<Vec<ArchivedSticker>> {
        let mut statement = self.connection.prepare(RECENT_STICKERS)?;
        let rows = statement.query_map(params![limit as i64], |row| {
            Ok(ArchivedSticker {
                last_used: row.get(1)?,
                path: std::path::PathBuf::from(row.get::<_, String>(0)?),
                raw: row.get(2)?,
            })
        })?;
        Ok(rows
            .flatten()
            .filter(|sticker| sticker.path.exists())
            .collect())
    }

    /// Returns undownloaded sticker messages, outgoing first and newest first.
    pub fn stickers_without_file(&self, limit: usize) -> Result<Vec<(String, String)>> {
        Ok(self
            .missing_sticker_page(limit, None)?
            .into_iter()
            .map(|row| (row.chat, row.id))
            .collect())
    }

    /// Pages past already attempted stickers without offset drift as files arrive.
    pub fn missing_sticker_page(
        &self,
        limit: usize,
        after: Option<&MissingSticker>,
    ) -> Result<Vec<MissingSticker>> {
        let mut statement = self.connection.prepare(MISSING_STICKERS)?;
        let rows = statement.query_map(
            params![
                limit as i64,
                after.map(|row| row.from_me),
                after.map(|row| row.timestamp),
                after.map(|row| &row.chat),
                after.map(|row| &row.id)
            ],
            |row| {
                Ok(MissingSticker {
                    chat: row.get(0)?,
                    id: row.get(1)?,
                    from_me: row.get(2)?,
                    timestamp: row.get(3)?,
                })
            },
        )?;
        rows.collect()
    }

    /// Upserts a recent phone sticker, preserving the latest use time.
    pub fn upsert_phone_sticker(
        &self,
        hash: &str,
        raw: &[u8],
        last_used: i64,
        weight: f32,
    ) -> Result<()> {
        self.connection.execute(
            "INSERT INTO stickers (hash, raw, last_used, weight) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(hash) DO UPDATE SET
                 raw = excluded.raw,
                 last_used = MAX(stickers.last_used, excluded.last_used),
                 weight = excluded.weight",
            params![hash, raw, last_used, weight as f64],
        )?;
        Ok(())
    }

    /// Returns recent phone stickers by latest use.
    pub fn phone_stickers(&self) -> Result<Vec<PhoneSticker>> {
        let mut statement = self.connection.prepare(
            "SELECT hash, raw, last_used, path FROM stickers
             ORDER BY last_used DESC, weight DESC
             LIMIT 120",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(PhoneSticker {
                hash: row.get(0)?,
                raw: row.get(1)?,
                last_used: row.get(2)?,
                path: row
                    .get::<_, Option<String>>(3)?
                    .map(std::path::PathBuf::from),
            })
        })?;
        rows.collect()
    }

    pub fn set_sticker_path(&self, hash: &str, path: &Path) -> Result<()> {
        self.connection.execute(
            "UPDATE stickers SET path = ?2 WHERE hash = ?1",
            params![hash, path.to_string_lossy()],
        )?;
        Ok(())
    }

    /// Returns raw messages for re-deriving fields in newer versions.
    pub fn rows_with_raw(&self) -> Result<Vec<(String, String, Vec<u8>)>> {
        let mut statement = self
            .connection
            .prepare("SELECT chat, id, raw FROM messages WHERE raw IS NOT NULL")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect()
    }

    /// Replaces protobuf-derived fields while preserving local file state.
    pub fn set_derived(
        &self,
        chat: &str,
        id: &str,
        content: &Content,
        mentions: &[crate::model::MentionRef],
        thumbnail: Option<&[u8]>,
        forwarded: bool,
    ) -> Result<()> {
        self.connection.execute(
            "UPDATE messages SET content = ?3, mentions = ?4, thumbnail = COALESCE(?5, thumbnail), forwarded = ?6
             WHERE chat = ?1 AND id = ?2",
            params![
                chat,
                id,
                serde_json::to_string(content).unwrap_or_default(),
                serde_json::to_string(mentions).unwrap_or_default(),
                thumbnail,
                forwarded
            ],
        )?;
        Ok(())
    }

    pub fn delete_message(&self, chat: &str, id: &str) -> Result<bool> {
        let deleted = self.connection.execute(
            "DELETE FROM messages WHERE chat = ?1 AND id = ?2",
            params![chat, id],
        )?;
        Ok(deleted > 0)
    }

    pub fn message(&self, chat: &str, id: &str) -> Result<Option<Message>> {
        let mut statement = self.connection.prepare(
            "SELECT sender, sender_name, from_me, timestamp, content, status, quoted, reactions, edited, thumbnail, mentions, forwarded, delivered_at, read_at
             FROM messages WHERE chat = ?1 AND id = ?2",
        )?;
        statement
            .query_row(params![chat, id], |row| {
                let content: String = row.get(4)?;
                let quoted: Option<String> = row.get(6)?;
                let reactions: String = row.get(7)?;
                let mentions: String = row.get(10)?;
                Ok(Message {
                    id: id.to_owned(),
                    chat: chat.to_owned(),
                    sender: row.get(0)?,
                    sender_name: row.get(1)?,
                    from_me: row.get(2)?,
                    timestamp: row.get(3)?,
                    content: serde_json::from_str(&content).unwrap_or(Content::Unsupported {
                        what: "unreadable".into(),
                    }),
                    status: status_from_rank(row.get(5)?),
                    delivered_at: row.get(12)?,
                    read_at: row.get(13)?,
                    quoted: quoted.and_then(|quoted| serde_json::from_str(&quoted).ok()),
                    reactions: serde_json::from_str(&reactions).unwrap_or_default(),
                    edited: row.get(8)?,
                    mentions: serde_json::from_str(&mentions).unwrap_or_default(),
                    forwarded: row.get(11)?,
                    thumbnail: row.get(9)?,
                })
            })
            .optional()
    }

    /// Returns the earliest message for phone-history requests.
    pub fn oldest(&self, chat: &str) -> Result<Option<Message>> {
        let id: Option<String> = self
            .connection
            .query_row(
                "SELECT id FROM messages WHERE chat = ?1 ORDER BY timestamp ASC, rowid ASC LIMIT 1",
                params![chat],
                |row| row.get(0),
            )
            .optional()?;
        match id {
            Some(id) => self.message(chat, &id),
            None => Ok(None),
        }
    }

    /// Returns a message's raw protobuf for attachment downloads.
    pub fn raw(&self, chat: &str, id: &str) -> Result<Option<Vec<u8>>> {
        self.connection
            .query_row(
                "SELECT raw FROM messages WHERE chat = ?1 AND id = ?2",
                params![chat, id],
                |row| row.get(0),
            )
            .optional()
            .map(Option::flatten)
    }

    /// Advances delivery state, except that `Failed` may replace it. Stores the
    /// first timestamp for each delivery stage. A delivery or read receipt for
    /// a failed message proves it went out, so it replaces `Failed`.
    pub fn set_status(&self, chat: &str, id: &str, status: Delivery, at: i64) -> Result<bool> {
        let rank = status_rank(status);
        let changed = if status == Delivery::Failed {
            self.connection.execute(
                "UPDATE messages SET status = ?3 WHERE chat = ?1 AND id = ?2",
                params![chat, id, rank],
            )?
        } else if let Some(column) = stamp_column(status) {
            self.connection.execute(
                &format!(
                    "UPDATE messages SET status = ?3, {column} = COALESCE({column}, ?4)
                     WHERE chat = ?1 AND id = ?2 AND (status < ?3 OR status = 6)"
                ),
                params![chat, id, rank, at],
            )?
        } else {
            self.connection.execute(
                "UPDATE messages SET status = ?3 WHERE chat = ?1 AND id = ?2 AND status < ?3",
                params![chat, id, rank],
            )?
        };
        Ok(changed > 0)
    }

    /// Marks outgoing messages that were still being sent when the previous
    /// session ended as failed, so they can be retried. Their send tasks did
    /// not survive the restart.
    pub fn fail_interrupted_sends(&self) -> Result<usize> {
        self.connection.execute(
            "UPDATE messages SET status = ?2 WHERE from_me = 1 AND status = ?1",
            params![
                status_rank(Delivery::Pending),
                status_rank(Delivery::Failed)
            ],
        )
    }

    /// Only an explicit retry can move an outgoing failure back to pending.
    pub fn retry_failed(&self, chat: &str, id: &str) -> Result<bool> {
        Ok(self.connection.execute(
            "UPDATE messages SET status = ?3 WHERE chat = ?1 AND id = ?2 AND from_me = 1 AND status = ?4 AND raw IS NOT NULL",
            params![chat, id, status_rank(Delivery::Pending), status_rank(Delivery::Failed)],
        )? > 0)
    }

    /// Advances outgoing messages through `timestamp` to `status` and returns changed ids.
    pub fn advance_statuses(
        &self,
        chat: &str,
        up_to: i64,
        status: Delivery,
        at: i64,
    ) -> Result<Vec<String>> {
        let rank = status_rank(status);
        let mut statement = self.connection.prepare(ADVANCED_STATUSES)?;
        let ids: Vec<String> = statement
            .query_map(params![chat, up_to, rank], |row| row.get(0))?
            .collect::<Result<_>>()?;
        if let Some(column) = stamp_column(status) {
            self.connection.execute(
                &format!(
                    "UPDATE messages SET status = ?3, {column} = COALESCE({column}, ?4)
                     WHERE chat = ?1 AND from_me = 1 AND timestamp <= ?2 AND status > 0 AND status < ?3"
                ),
                params![chat, up_to, rank, at],
            )?;
        } else {
            self.connection.execute(
                "UPDATE messages SET status = ?3 WHERE chat = ?1 AND from_me = 1 AND timestamp <= ?2 AND status > 0 AND status < ?3",
                params![chat, up_to, rank],
            )?;
        }
        Ok(ids)
    }

    pub fn set_content(
        &self,
        chat: &str,
        id: &str,
        content: &Content,
        edited: bool,
    ) -> Result<bool> {
        let changed = self.connection.execute(
            "UPDATE messages SET content = ?3, edited = ?4 WHERE chat = ?1 AND id = ?2",
            params![
                chat,
                id,
                serde_json::to_string(content).unwrap_or_default(),
                edited
            ],
        )?;
        Ok(changed > 0)
    }

    /// Replaces an edited text body or media caption and its mention metadata.
    pub fn set_edited_text(
        &self,
        chat: &str,
        id: &str,
        content: &Content,
        mentions: &[crate::model::MentionRef],
    ) -> Result<bool> {
        let changed = self.connection.execute(
            "UPDATE messages SET content = ?3, mentions = ?4, edited = 1 WHERE chat = ?1 AND id = ?2",
            params![
                chat,
                id,
                serde_json::to_string(content).unwrap_or_default(),
                serde_json::to_string(mentions).unwrap_or_default(),
            ],
        )?;
        Ok(changed > 0)
    }

    /// Puts back the content, mentions and edited flag a message had before
    /// a local edit or delete that could not be sent.
    pub fn restore_content(&self, chat: &str, id: &str, previous: &Message) -> Result<bool> {
        let changed = self.connection.execute(
            "UPDATE messages SET content = ?3, mentions = ?4, edited = ?5 WHERE chat = ?1 AND id = ?2",
            params![
                chat,
                id,
                serde_json::to_string(&previous.content).unwrap_or_default(),
                serde_json::to_string(&previous.mentions).unwrap_or_default(),
                previous.edited,
            ],
        )?;
        Ok(changed > 0)
    }

    /// The phone-number form of a privacy id whose mapping is known.
    fn phone_identity(&self, id: &str) -> Result<String> {
        let Some(lid) = id.strip_suffix("@lid") else {
            return Ok(id.to_owned());
        };
        let pn: Option<String> = self
            .connection
            .prepare_cached("SELECT pn FROM lids WHERE lid = ?1")?
            .query_row([lid], |row| row.get(0))
            .optional()?;
        Ok(pn.map_or_else(|| id.to_owned(), |pn| format!("{pn}@s.whatsapp.net")))
    }

    /// Upserts a reaction, or removes it when the emoji is empty. `sent_at` is
    /// when the reactor sent it, in milliseconds (zero when unknown); a change
    /// older than the reaction already stored for that person is ignored.
    pub fn set_reaction(
        &self,
        chat: &str,
        id: &str,
        sender: &str,
        from_me: bool,
        emoji: &str,
        sent_at: i64,
    ) -> Result<Option<Message>> {
        let Some(mut message) = self.message(chat, id)? else {
            return Ok(None);
        };
        // A reaction stored under a privacy id belongs to the same person once
        // its phone number is known, so it is replaced rather than repeated.
        let sender = if from_me {
            sender.to_owned()
        } else {
            self.phone_identity(sender)?
        };
        for reaction in &mut message.reactions {
            if !reaction.from_me {
                reaction.sender = self.phone_identity(&reaction.sender)?;
            }
        }
        if sent_at > 0
            && message
                .reactions
                .iter()
                .any(|reaction| reaction.sender == sender && reaction.sent_at > sent_at)
        {
            return Ok(Some(message));
        }
        let mut seen = std::collections::HashSet::new();
        message.reactions.reverse();
        message
            .reactions
            .retain(|reaction| reaction.sender != sender && seen.insert(reaction.sender.clone()));
        message.reactions.reverse();
        if !emoji.is_empty() {
            message.reactions.push(crate::model::Reaction {
                sender,
                from_me,
                emoji: emoji.to_owned(),
                sent_at,
            });
        }
        self.connection.execute(
            "UPDATE messages SET reactions = ?3 WHERE chat = ?1 AND id = ?2",
            params![
                chat,
                id,
                serde_json::to_string(&message.reactions).unwrap_or_default()
            ],
        )?;
        Ok(Some(message))
    }

    pub fn upsert_contact(&self, contact: &Contact) -> Result<()> {
        self.connection.execute(
            "INSERT INTO contacts (id, full_name, push_name) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET
                full_name = COALESCE(excluded.full_name, full_name),
                push_name = COALESCE(excluded.push_name, push_name)",
            params![contact.id, contact.full_name, contact.push_name],
        )?;
        Ok(())
    }

    /// Returns a contact by id.
    pub fn contact(&self, id: &str) -> Result<Option<Contact>> {
        self.connection
            .query_row(
                "SELECT id, full_name, push_name FROM contacts WHERE id = ?1",
                params![id],
                |row| {
                    Ok(Contact {
                        id: row.get(0)?,
                        full_name: row.get(1)?,
                        push_name: row.get(2)?,
                    })
                },
            )
            .optional()
    }

    pub fn contacts(&self) -> Result<Vec<Contact>> {
        let mut statement = self
            .connection
            .prepare("SELECT id, full_name, push_name FROM contacts")?;
        let rows = statement.query_map([], |row| {
            Ok(Contact {
                id: row.get(0)?,
                full_name: row.get(1)?,
                push_name: row.get(2)?,
            })
        })?;
        rows.collect()
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.connection
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.connection.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Clears all archived data during unlinking.
    pub fn clear(&self) -> Result<()> {
        // One transaction, so a failure part-way keeps the old data whole
        // instead of leaving a partial wipe.
        let transaction = self.connection.unchecked_transaction()?;
        self.connection.execute_batch(
            "DELETE FROM group_receipts; DELETE FROM messages; DELETE FROM chats; DELETE FROM contacts; DELETE FROM meta; DELETE FROM lids; DELETE FROM chat_timers; DELETE FROM stickers;",
        )?;
        transaction.commit()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Content;

    pub(super) fn message(chat: &str, id: &str, timestamp: i64, from_me: bool) -> Message {
        Message {
            id: id.into(),
            chat: chat.into(),
            sender: if from_me { "me@s.whatsapp.net" } else { chat }.into(),
            sender_name: None,
            from_me,
            timestamp,
            content: Content::text(format!("message {id}")),
            status: if from_me {
                Delivery::Pending
            } else {
                Delivery::None
            },
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    /// The `detail` lines of SQLite's plan for `sql`, with parameters unbound.
    pub(super) fn query_plan(archive: &Archive, sql: &str) -> String {
        let mut statement = archive
            .connection
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap();
        let mut rows = statement.raw_query();
        let mut details = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            details.push(row.get::<_, String>(3).unwrap());
        }
        details.join("\n")
    }

    #[test]
    fn only_a_new_chat_started_here_is_marked_until_history_sync() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("synced", "Synced").unwrap();
        archive.start_chat("synced", "Synced").unwrap();
        archive.start_chat("fresh", "Fresh").unwrap();
        archive.ensure_chat("fresh", "Renamed").unwrap();
        let marked = |id| archive.chat(id).unwrap().unwrap().started_here;
        assert!(!marked("synced"), "an existing chat has phone history");
        assert!(marked("fresh"));
        archive.mark_synced("fresh").unwrap();
        assert!(!marked("fresh"));
    }

    #[test]
    fn chat_search_filters_before_limiting_and_uses_half_open_days() {
        let archive = Archive::in_memory().unwrap();
        for chat in ["target", "other"] {
            archive.ensure_chat(chat, chat).unwrap();
        }
        for (id, stamp) in [("before", 99), ("start", 100), ("end", 199), ("after", 200)] {
            let mut row = message("target", id, stamp, false);
            row.content = Content::text("Heading\nFind the engine at 100% snake_case");
            archive.insert_message(&row, None).unwrap();
        }
        for index in 0..300 {
            let mut row = message("other", &format!("other-{index}"), 300 + index, false);
            row.content = Content::text("engine");
            archive.insert_message(&row, None).unwrap();
        }
        let search = |query, day, limit| {
            archive
                .search_chat_messages("target", query, day, limit)
                .unwrap()
                .into_iter()
                .map(|row| row.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(search("ENGINE", Some((100, 200)), 10), ["end", "start"]);
        assert_eq!(search("", Some((100, 200)), 1), ["end"]);
        assert_eq!(search("e", Some((100, 200)), 10), ["end", "start"]);
        assert_eq!(search("100%", None, 2), ["after", "end"]);
        assert_eq!(search("snake_case", None, 1), ["after"]);
        assert!(search("100&", None, 10).is_empty());
        assert_eq!(search("engine", None, 1), ["after"]);
    }

    #[test]
    fn search_finds_text_captions_and_file_names() {
        let archive = Archive::in_memory().expect("opens");
        archive
            .ensure_chat("1@s.whatsapp.net", "Ada")
            .expect("chat");
        let media = || crate::model::Media {
            mime: "application/pdf".into(),
            size: 1,
            width: None,
            height: None,
            path: None,
            state: crate::model::MediaState::Idle,
        };
        let mut plain = message("1@s.whatsapp.net", "m1", 10, false);
        plain.content = Content::text("The Difference Engine assembles");
        let mut caption = message("1@s.whatsapp.net", "m2", 20, true);
        caption.content = Content::Document {
            media: media(),
            file_name: "Notes on the Engine.pdf".into(),
            caption: Some("progress at 100% now".into()),
            pages: None,
        };
        let mut other = message("1@s.whatsapp.net", "m3", 30, false);
        other.content = Content::text("Nothing of note");
        for row in [&plain, &caption, &other] {
            archive.insert_message(row, None).expect("insert");
        }
        // Match body and filename case-insensitively, newest first.
        let hits = archive.search_messages("ENGINE", 10).expect("search");
        let ids: Vec<&str> = hits.iter().map(|hit| hit.id.as_str()).collect();
        assert_eq!(ids, vec!["m2", "m1"]);
        // Escape LIKE wildcards from the search query.
        let hits = archive.search_messages("100%", 10).expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "m2");
        assert!(
            archive
                .search_messages("100&", 10)
                .expect("search")
                .is_empty(),
            "the percent sign was matched literally"
        );
        assert!(
            archive
                .search_messages("zebra", 10)
                .expect("search")
                .is_empty()
        );
        // Apply the result limit.
        let hits = archive.search_messages("e", 1).expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "m3", "newest first");
    }

    #[test]
    fn search_finds_capitals_outside_ascii_as_typed_and_lowercase_text() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("1@s.whatsapp.net", "A").unwrap();
        for (id, timestamp, text) in [
            ("m1", 10, "Über Москва Çfarë"),
            ("m2", 20, "über москва çfarë"),
        ] {
            let mut row = message("1@s.whatsapp.net", id, timestamp, false);
            row.content = Content::text(text);
            archive.insert_message(&row, None).unwrap();
        }
        for (needle, expected) in [
            // Previously only the lowercase copy was found.
            ("Über", vec!["m2", "m1"]),
            ("über", vec!["m2"]),
            ("Москва", vec!["m2", "m1"]),
            ("Çfarë", vec!["m2", "m1"]),
            // Too short for trigrams: the LIKE-only path.
            ("Üb", vec!["m2", "m1"]),
        ] {
            let ids = |hits: Vec<Message>| hits.into_iter().map(|hit| hit.id).collect::<Vec<_>>();
            assert_eq!(
                ids(archive.search_messages(needle, 10).unwrap()),
                expected,
                "query {needle:?}"
            );
            assert_eq!(
                ids(archive
                    .search_chat_messages("1@s.whatsapp.net", needle, None, 10)
                    .unwrap()),
                expected,
                "chat query {needle:?}"
            );
        }
    }

    #[test]
    fn substring_index_matches_the_original_query_for_literal_and_unicode_text() {
        let archive = Archive::in_memory().unwrap();
        let texts = [
            "The Difference Engine",
            "100% snake_case C:\\files",
            "say \"hello\" OR world",
            "你好世界 café CAFÉ",
            "a\nb",
            "A😀B and 🧑‍💻",
            "",
            "a%_b",
            "Über Москва",
            "über москва",
        ];
        for (i, text) in texts.iter().enumerate() {
            let mut row = message("chat", &i.to_string(), i as i64, false);
            row.content = Content::text(*text);
            archive.insert_message(&row, None).unwrap();
        }
        archive.connection.execute(
            "INSERT INTO messages(chat,id,sender,from_me,timestamp,content) VALUES ('chat','invalid','sender',0,100,'invalid json')", [],
        ).unwrap();
        for needle in [
            "eng",
            "ENGINE",
            "gin",
            "100%",
            "_",
            "%_",
            "C:\\",
            "\"hello\"",
            "OR",
            "你好",
            "好世界",
            "café",
            "CAFÉ",
            "😀",
            "🧑‍💻",
            "a\nb",
            "",
            "a%_b",
            "missing",
            "a\0b",
            "Über",
            "ÜBER",
            "über",
            "Москва",
            "москва",
        ] {
            // The index folds ASCII only; a query matches either fold of itself.
            let ascii = like_pattern(&needle.to_ascii_lowercase());
            let unicode = like_pattern(&needle.to_lowercase());
            let expected: Vec<String> = archive
                .connection
                .prepare(
                    "SELECT id FROM messages WHERE json_valid(content) AND lower(
                    coalesce(json_extract(content, '$.text'), '') || char(10) ||
                    coalesce(json_extract(content, '$.caption'), '') || char(10) ||
                    coalesce(json_extract(content, '$.file_name'), '') || char(10) ||
                    coalesce(json_extract(content, '$.question'), '') || char(10) ||
                    coalesce(json_extract(content, '$.display_name'), '') || char(10) ||
                    coalesce(json_extract(content, '$.name'), '')) LIKE ?1 ESCAPE '\\'
                    OR json_valid(content) AND lower(
                    coalesce(json_extract(content, '$.text'), '') || char(10) ||
                    coalesce(json_extract(content, '$.caption'), '') || char(10) ||
                    coalesce(json_extract(content, '$.file_name'), '') || char(10) ||
                    coalesce(json_extract(content, '$.question'), '') || char(10) ||
                    coalesce(json_extract(content, '$.display_name'), '') || char(10) ||
                    coalesce(json_extract(content, '$.name'), '')) LIKE ?2 ESCAPE '\\'
                    ORDER BY timestamp DESC, rowid DESC LIMIT 50",
                )
                .unwrap()
                .query_map([ascii, unicode], |row| row.get(0))
                .unwrap()
                .collect::<Result<_>>()
                .unwrap();
            let actual: Vec<_> = archive
                .search_messages(needle, 50)
                .unwrap()
                .into_iter()
                .map(|row| row.id)
                .collect();
            assert_eq!(actual, expected, "query {needle:?}");
        }
    }

    #[test]
    fn recent_search_fast_path_preserves_order_and_finds_older_hits() {
        let archive = Archive::in_memory().unwrap();
        let rows: Vec<_> = (0..600)
            .map(|i| {
                let mut row = message("chat", &i.to_string(), i / 2, false);
                row.content = Content::text(if i < 10 { "older parcel" } else { "ordinary" });
                row
            })
            .collect();
        archive
            .insert_messages(rows.iter().map(|row| (row, None)))
            .unwrap();
        let common = archive.search_messages("ordinary", 50).unwrap();
        assert_eq!(common.len(), 50);
        assert_eq!(common[0].id, "599");
        assert_eq!(common[49].id, "550");
        let old = archive.search_messages("parcel", 50).unwrap();
        assert_eq!(
            old.len(),
            10,
            "partial recent results must not hide older hits"
        );
        assert_eq!(old[0].id, "9");
        assert_eq!(archive.search_messages("ordinary", 300).unwrap().len(), 300);
    }

    #[test]
    fn search_index_tracks_edits_replays_deletion_and_clear() {
        let archive = Archive::in_memory().unwrap();
        let mut row = message("chat", "one", 1, false);
        row.content = Content::text("original text");
        archive
            .insert_message(&row, Some(b"attachment keys"))
            .unwrap();
        archive
            .set_edited_text("chat", "one", &Content::text("updated text"), &[])
            .unwrap();
        assert!(archive.search_messages("original", 10).unwrap().is_empty());
        assert_eq!(archive.search_messages("updated", 10).unwrap().len(), 1);
        // A replay of the original keeps the newer edit.
        archive.insert_message(&row, None).unwrap();
        assert_eq!(archive.search_messages("updated", 10).unwrap().len(), 1);
        assert_eq!(
            archive.raw("chat", "one").unwrap(),
            Some(b"attachment keys".to_vec())
        );
        // A replay of an unedited row replaces its indexed body.
        archive.delete_message("chat", "one").unwrap();
        archive.insert_message(&row, None).unwrap();
        row.content = Content::text("replayed text");
        archive.insert_message(&row, None).unwrap();
        assert!(archive.search_messages("original", 10).unwrap().is_empty());
        assert_eq!(archive.search_messages("replayed", 10).unwrap().len(), 1);
        archive.delete_message("chat", "one").unwrap();
        assert!(archive.search_messages("replayed", 10).unwrap().is_empty());
        archive.insert_message(&row, None).unwrap();
        archive.clear().unwrap();
        assert!(archive.search_messages("replayed", 10).unwrap().is_empty());
        archive
            .connection
            .execute(
                "INSERT INTO message_search(message_search, rank) VALUES ('integrity-check', 1)",
                [],
            )
            .unwrap();
    }

    #[test]
    fn a_reaction_replaces_the_same_persons_privacy_id_reaction() {
        let archive = Archive::in_memory().unwrap();
        let group = "123-456@g.us";
        archive.ensure_chat(group, "Group").unwrap();
        archive
            .insert_message(&message(group, "m", 10, false), None)
            .unwrap();
        archive
            .set_reaction(group, "m", "111@lid", false, "+1", 0)
            .unwrap();
        archive
            .set_reaction(group, "m", "333@s.whatsapp.net", false, "wow", 0)
            .unwrap();
        archive.put_lid("111", "222").unwrap();
        let updated = archive
            .set_reaction(group, "m", "222@s.whatsapp.net", false, "heart", 0)
            .unwrap()
            .unwrap();
        let reactions = |message: &Message| {
            message
                .reactions
                .iter()
                .map(|reaction| (reaction.sender.clone(), reaction.emoji.clone()))
                .collect::<Vec<_>>()
        };
        let pair = |sender: &str, emoji: &str| (sender.to_owned(), emoji.to_owned());
        let expected = [
            pair("333@s.whatsapp.net", "wow"),
            pair("222@s.whatsapp.net", "heart"),
        ];
        assert_eq!(reactions(&updated), expected);
        assert_eq!(
            reactions(&archive.message(group, "m").unwrap().unwrap()),
            expected
        );
        // Removing it by either identity leaves the other person's reaction.
        let removed = archive
            .set_reaction(group, "m", "111@lid", false, "", 0)
            .unwrap()
            .unwrap();
        assert_eq!(reactions(&removed), [pair("333@s.whatsapp.net", "wow")]);
    }

    #[test]
    fn refiling_a_message_keeps_deletes_edits_and_reactions() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("chat", "Test").unwrap();
        let original = message("chat", "deleted", 10, false);
        archive.insert_message(&original, None).unwrap();
        archive
            .set_content("chat", "deleted", &Content::Revoked, false)
            .unwrap();
        archive.insert_message(&original, None).unwrap();
        assert_eq!(
            archive.message("chat", "deleted").unwrap().unwrap().content,
            Content::Revoked
        );

        // An edit and its mentions survive a replay of the original.
        let original = message("chat", "edited", 20, false);
        archive.insert_message(&original, None).unwrap();
        let mentions = vec![crate::model::MentionRef {
            user: "123".into(),
            id: "123@s.whatsapp.net".into(),
        }];
        archive
            .set_edited_text("chat", "edited", &Content::text("fixed @123"), &mentions)
            .unwrap();
        archive.insert_message(&original, None).unwrap();
        let saved = archive.message("chat", "edited").unwrap().unwrap();
        assert_eq!(saved.content, Content::text("fixed @123"));
        assert!(saved.edited);
        assert_eq!(saved.mentions, mentions);
        // A delete still wins over an edit.
        let deleted = Message {
            content: Content::Revoked,
            ..original
        };
        archive.insert_message(&deleted, None).unwrap();
        assert_eq!(
            archive.message("chat", "edited").unwrap().unwrap().content,
            Content::Revoked
        );

        // Reactions on a stand-in survive its decryption; new senders merge.
        let mut stub = message("chat", "stub", 30, false);
        stub.content = Content::Unsupported {
            what: "waiting".into(),
        };
        archive.insert_message(&stub, None).unwrap();
        archive
            .set_reaction("chat", "stub", "a@s.whatsapp.net", false, "+1", 0)
            .unwrap();
        archive
            .set_reaction("chat", "stub", "b@s.whatsapp.net", false, "heart", 0)
            .unwrap();
        let mut real = message("chat", "stub", 30, false);
        archive.insert_message(&real, Some(b"keys")).unwrap();
        let saved = archive.message("chat", "stub").unwrap().unwrap();
        assert_eq!(saved.content, real.content);
        assert!(!saved.edited);
        let reactions = |message: Message| {
            message
                .reactions
                .into_iter()
                .map(|reaction| (reaction.sender, reaction.emoji))
                .collect::<Vec<_>>()
        };
        let pair = |sender: &str, emoji: &str| (sender.to_owned(), emoji.to_owned());
        assert_eq!(
            reactions(saved),
            [
                pair("a@s.whatsapp.net", "+1"),
                pair("b@s.whatsapp.net", "heart")
            ]
        );
        real.reactions = ["a@s.whatsapp.net", "c@s.whatsapp.net"]
            .map(|sender| crate::model::Reaction {
                sender: sender.into(),
                from_me: false,
                emoji: "older".into(),
                sent_at: 0,
            })
            .into();
        archive.insert_message(&real, None).unwrap();
        assert_eq!(
            reactions(archive.message("chat", "stub").unwrap().unwrap()),
            [
                pair("a@s.whatsapp.net", "+1"),
                pair("b@s.whatsapp.net", "heart"),
                pair("c@s.whatsapp.net", "older")
            ]
        );
    }

    #[test]
    fn the_newer_of_two_reactions_by_one_person_wins() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("chat", "Test").unwrap();
        let reacted = |pairs: &[(&str, &str, i64)]| {
            let mut row = message("chat", "m", 10, false);
            row.reactions = pairs
                .iter()
                .map(|(sender, emoji, sent_at)| crate::model::Reaction {
                    sender: (*sender).into(),
                    from_me: false,
                    emoji: (*emoji).into(),
                    sent_at: *sent_at,
                })
                .collect();
            row
        };
        let stored = || {
            archive
                .message("chat", "m")
                .unwrap()
                .unwrap()
                .reactions
                .into_iter()
                .map(|reaction| (reaction.sender, reaction.emoji, reaction.sent_at))
                .collect::<Vec<_>>()
        };
        let row = |sender: &str, emoji: &str, sent_at: i64| {
            (sender.to_owned(), emoji.to_owned(), sent_at)
        };
        // "a" has a dated reaction, "b" one from before send times were kept.
        archive
            .insert_message(&reacted(&[("a", "+1", 2000), ("b", "old", 0)]), None)
            .unwrap();

        // A replay with a newer reaction corrects the stored one; a dated one
        // replaces an undated one; a new person is added.
        archive
            .insert_message(
                &reacted(&[("a", "heart", 3000), ("b", "wow", 500), ("c", "new", 100)]),
                None,
            )
            .unwrap();
        assert_eq!(
            stored(),
            [
                row("a", "heart", 3000),
                row("b", "wow", 500),
                row("c", "new", 100)
            ]
        );

        // An older snapshot, or one without send times, changes nothing, and a
        // re-filed message with no reactions keeps them all.
        archive
            .insert_message(&reacted(&[("a", "stale", 2500), ("b", "undated", 0)]), None)
            .unwrap();
        archive.insert_message(&reacted(&[]), None).unwrap();
        assert_eq!(
            stored(),
            [
                row("a", "heart", 3000),
                row("b", "wow", 500),
                row("c", "new", 100)
            ]
        );

        // A live change or removal older than the stored reaction is ignored;
        // a newer one applies.
        archive
            .set_reaction("chat", "m", "a", false, "late", 2900)
            .unwrap();
        archive
            .set_reaction("chat", "m", "a", false, "", 2900)
            .unwrap();
        assert_eq!(stored()[0], row("a", "heart", 3000));
        archive
            .set_reaction("chat", "m", "c", false, "", 200)
            .unwrap();
        archive
            .set_reaction("chat", "m", "a", false, "fire", 4000)
            .unwrap();
        assert_eq!(stored(), [row("b", "wow", 500), row("a", "fire", 4000)]);
    }

    #[test]
    fn existing_archive_gets_a_search_index_without_losing_raw_messages() {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(SCHEMA).unwrap();
        connection.execute("INSERT INTO messages(chat,id,sender,from_me,timestamp,content,raw) VALUES ('chat','old','sender',0,1,?1,?2)",
            params![serde_json::to_string(&Content::text("archived engine")).unwrap(), b"raw keys".as_slice()]).unwrap();
        let archive = Archive::prepare(connection).unwrap();
        assert_eq!(archive.search_messages("engine", 50).unwrap()[0].id, "old");
        assert_eq!(
            archive.raw("chat", "old").unwrap(),
            Some(b"raw keys".to_vec())
        );
        let reopened = Archive::prepare(archive.connection).unwrap();
        assert_eq!(reopened.search_messages("engine", 50).unwrap().len(), 1);
    }

    #[test]
    fn history_batch_is_atomic_and_preserves_delivery_and_raw_metadata() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("chat", "Test").unwrap();
        let mut first = message("chat", "one", 10, true);
        first.status = Delivery::Read;
        archive
            .insert_messages([(&first, Some(b"keys".as_slice()))])
            .unwrap();
        first.status = Delivery::Sent;
        archive.insert_messages([(&first, None)]).unwrap();
        let saved = archive.message("chat", "one").unwrap().unwrap();
        assert_eq!(saved.status, Delivery::Read);
        assert_eq!(archive.raw("chat", "one").unwrap(), Some(b"keys".to_vec()));
        archive.connection.execute_batch("CREATE TRIGGER reject_bad BEFORE INSERT ON messages WHEN new.id = 'bad' BEGIN SELECT RAISE(ABORT, 'test failure'); END;").unwrap();
        let second = message("chat", "two", 20, true);
        let bad = message("chat", "bad", 30, true);
        assert!(
            archive
                .insert_messages([(&second, None), (&bad, None)])
                .is_err()
        );
        assert!(archive.message("chat", "two").unwrap().is_none());
        assert_eq!(archive.chat("chat").unwrap().unwrap().last_activity, 10);
        assert!(archive.search_messages("two", 10).unwrap().is_empty());
    }

    #[test]
    fn migrations_add_columns_to_an_older_archive() {
        let connection = Connection::open_in_memory().expect("opens");
        connection
            .execute_batch(
                "CREATE TABLE chats (id TEXT PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL,
                    last_activity INTEGER NOT NULL DEFAULT 0, unread INTEGER NOT NULL DEFAULT 0,
                    archived INTEGER NOT NULL DEFAULT 0, pinned INTEGER NOT NULL DEFAULT 0, muted_until INTEGER);
                 INSERT INTO chats (id, name, kind) VALUES ('1@s.whatsapp.net', 'A', 'direct');",
            )
            .expect("old schema");
        let archive = Archive::prepare(connection).expect("migrates");
        let chats = archive.chats().expect("chats");
        assert_eq!(chats.len(), 1);
        assert!(chats[0].participants.is_empty());
        assert!(!chats[0].read_only);
        let mut with_thumbnail = message("1@s.whatsapp.net", "m1", 1, false);
        with_thumbnail.thumbnail = Some(vec![1, 2, 3]);
        archive
            .insert_message(&with_thumbnail, None)
            .expect("insert");
        assert_eq!(
            archive
                .message("1@s.whatsapp.net", "m1")
                .expect("read")
                .expect("exists")
                .thumbnail,
            Some(vec![1, 2, 3])
        );
        assert_eq!(
            archive
                .oldest("1@s.whatsapp.net")
                .expect("oldest")
                .map(|m| m.id),
            Some("m1".into())
        );
    }

    #[test]
    fn group_info_is_kept() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1-2@g.us";
        archive.ensure_chat(chat, "Group").expect("chat");
        archive
            .set_group_info(
                chat,
                Some("Rust Berlin"),
                &["a@s.whatsapp.net".into()],
                true,
            )
            .expect("info");
        let row = archive.chat(chat).expect("chat").expect("exists");
        assert_eq!(row.name, "Rust Berlin");
        assert_eq!(row.participants, vec!["a@s.whatsapp.net"]);
        assert!(row.read_only);
        archive
            .set_group_info(chat, None, &[], false)
            .expect("info");
        assert_eq!(
            archive.chat(chat).expect("chat").expect("exists").name,
            "Rust Berlin"
        );
    }

    #[test]
    fn chats_order_by_activity_and_carry_their_last_message() {
        let archive = Archive::in_memory().expect("opens");
        let a = "1@s.whatsapp.net";
        let b = "2@s.whatsapp.net";
        archive.ensure_chat(a, "A").expect("chat");
        archive.ensure_chat(b, "B").expect("chat");
        archive
            .insert_message(&message(a, "m1", 100, false), None)
            .expect("insert");
        archive
            .insert_message(&message(b, "m2", 200, true), None)
            .expect("insert");
        archive
            .insert_message(&message(a, "m3", 150, false), None)
            .expect("insert");
        let chats = archive.chats().expect("chats");
        assert_eq!(chats[0].id, b);
        assert_eq!(
            chats[0].last.as_ref().map(|last| last.summary.as_str()),
            Some("message m2")
        );
        assert_eq!(
            chats[0].last.as_ref().map(|last| last.status),
            Some(Delivery::Pending)
        );
        assert_eq!(chats[1].id, a);
        assert_eq!(chats[1].last_activity, 150);
        assert_eq!(
            chats[1].last.as_ref().map(|last| last.summary.as_str()),
            Some("message m3")
        );
    }

    #[test]
    fn a_saved_name_keeps_the_push_name_beside_it() {
        let archive = Archive::in_memory().expect("opens");
        let id = "491700000001@s.whatsapp.net";
        archive
            .upsert_contact(&Contact {
                id: id.into(),
                full_name: None,
                push_name: Some("~slavic".into()),
            })
            .expect("stores");
        archive
            .upsert_contact(&Contact {
                id: id.into(),
                full_name: Some("Slavic".into()),
                push_name: None,
            })
            .expect("renames");
        let stored = archive.contact(id).expect("reads").expect("exists");
        assert_eq!(stored.full_name.as_deref(), Some("Slavic"));
        assert_eq!(stored.push_name.as_deref(), Some("~slavic"));
        assert!(
            archive
                .contact("nobody@s.whatsapp.net")
                .expect("reads")
                .is_none()
        );
    }

    #[test]
    fn replay_and_batched_history_keep_local_files_without_reviving_deleted_media() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("archive.db");
        let chat = "fixture@g.us";
        {
            let archive = Archive::open(&file).unwrap();
            archive.ensure_chat(chat, "Fixture").unwrap();
            for kind in ["image", "video", "audio", "document", "sticker"] {
                let mut row = message(chat, kind, 100, false);
                row.content = serde_json::from_value(serde_json::json!({
                    "kind":kind, "media":{"mime":"application/octet-stream","size":123,"path":null},
                    "caption":"Fixture", "seconds":1, "gif":false, "voice_note":false,
                    "animated":false, "file_name":"fixture.bin", "pages":null
                }))
                .unwrap();
                archive.insert_message(&row, Some(b"original")).unwrap();
                archive
                    .set_media_path(chat, kind, Path::new("/fixture/cached file.bin"))
                    .unwrap();
                archive.insert_message(&row, None).unwrap();
                archive.insert_messages([(&row, None)]).unwrap();
                assert_eq!(
                    archive
                        .message(chat, kind)
                        .unwrap()
                        .unwrap()
                        .content
                        .media()
                        .unwrap()
                        .path
                        .as_deref(),
                    Some(Path::new("/fixture/cached file.bin"))
                );
                assert_eq!(
                    archive.raw(chat, kind).unwrap().as_deref(),
                    Some(&b"original"[..])
                );
            }
        }
        let archive = Archive::open(&file).unwrap();
        let mut row = archive.message(chat, "image").unwrap().unwrap();
        assert!(row.content.media().unwrap().path.is_some());
        row.content.media_mut().unwrap().path = Some("/fixture/replacement.jpg".into());
        archive.insert_message(&row, None).unwrap();
        assert_eq!(
            archive
                .message(chat, "image")
                .unwrap()
                .unwrap()
                .content
                .media()
                .unwrap()
                .path,
            Some("/fixture/replacement.jpg".into())
        );
        row.content = Content::Revoked;
        archive.insert_messages([(&row, None)]).unwrap();
        assert_eq!(
            archive.message(chat, "image").unwrap().unwrap().content,
            Content::Revoked
        );
    }

    #[test]
    fn statuses_only_move_forward() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        archive
            .insert_message(&message(chat, "m1", 100, true), None)
            .expect("insert");
        assert!(
            archive
                .set_status(chat, "m1", Delivery::Read, 500)
                .expect("status")
        );
        assert!(
            !archive
                .set_status(chat, "m1", Delivery::Delivered, 600)
                .expect("status")
        );
        let stored = archive.message(chat, "m1").expect("read").expect("exists");
        assert_eq!(stored.status, Delivery::Read);
        assert_eq!(stored.read_at, Some(500));
        assert_eq!(stored.delivered_at, None);
        // History replay must not lower an existing Read state.
        archive
            .insert_message(&message(chat, "m1", 100, true), None)
            .expect("insert");
        assert_eq!(
            archive
                .message(chat, "m1")
                .expect("read")
                .expect("exists")
                .status,
            Delivery::Read
        );
        assert!(
            archive
                .set_status(chat, "m1", Delivery::Failed, 700)
                .expect("status")
        );
    }

    #[test]
    fn only_own_failed_messages_with_payload_can_be_retried_once() {
        let archive = Archive::in_memory().unwrap();
        let chat = "fixture@g.us";
        archive.ensure_chat(chat, "Fixture").unwrap();
        for (id, own, raw) in [
            ("own", true, Some(&[1_u8][..])),
            ("incoming", false, Some(&[1_u8][..])),
            ("missing", true, None),
        ] {
            let mut row = message(chat, id, 1, own);
            row.status = Delivery::Failed;
            archive.insert_message(&row, raw).unwrap();
        }
        assert!(!archive.retry_failed(chat, "incoming").unwrap());
        assert!(!archive.retry_failed(chat, "missing").unwrap());
        assert!(archive.retry_failed(chat, "own").unwrap());
        assert_eq!(
            archive.message(chat, "own").unwrap().unwrap().status,
            Delivery::Pending
        );
        assert!(!archive.retry_failed(chat, "own").unwrap());
        assert_eq!(archive.raw(chat, "own").unwrap().unwrap(), [1]);
    }

    #[test]
    fn a_read_receipt_covers_everything_before_it() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        for (id, timestamp) in [("m1", 100), ("m2", 200), ("m3", 300)] {
            archive
                .insert_message(&message(chat, id, timestamp, true), None)
                .expect("insert");
        }
        archive
            .insert_message(&message(chat, "theirs", 250, false), None)
            .expect("insert");
        let changed = archive
            .advance_statuses(chat, 200, Delivery::Read, 400)
            .expect("advance");
        assert_eq!(changed, vec!["m1", "m2"]);
        let messages = archive.messages(chat, None, 10).expect("messages");
        let statuses: Vec<Delivery> = messages.iter().map(|message| message.status).collect();
        assert_eq!(
            statuses,
            vec![
                Delivery::Read,
                Delivery::Read,
                Delivery::None,
                Delivery::Pending
            ]
        );
        assert_eq!(messages[0].read_at, Some(400));
    }

    #[test]
    fn interrupted_sends_fail_and_a_later_receipt_still_counts() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("chat", "Test").unwrap();
        // `message(.., true)` is a pending outgoing row.
        archive
            .insert_message(&message("chat", "pending", 10, true), Some(b"keys"))
            .unwrap();
        archive
            .insert_message(&message("chat", "stalled", 11, true), Some(b"keys"))
            .unwrap();
        let mut sent = message("chat", "sent", 12, true);
        sent.status = Delivery::Sent;
        archive.insert_message(&sent, None).unwrap();
        archive
            .insert_message(&message("chat", "incoming", 13, false), None)
            .unwrap();
        assert_eq!(archive.fail_interrupted_sends().unwrap(), 2);
        let status = |id: &str| archive.message("chat", id).unwrap().unwrap().status;
        assert_eq!(status("pending"), Delivery::Failed);
        assert_eq!(status("sent"), Delivery::Sent);
        assert_eq!(status("incoming"), Delivery::None);
        // A read of a later message proves nothing about a failed one...
        archive
            .advance_statuses("chat", 20, Delivery::Read, 30)
            .unwrap();
        assert_eq!(status("pending"), Delivery::Failed);
        // ...but a receipt naming it does.
        assert!(
            archive
                .set_status("chat", "pending", Delivery::Delivered, 31)
                .unwrap()
        );
        assert_eq!(status("pending"), Delivery::Delivered);
        // An explicit retry still sends the other one again.
        assert!(archive.retry_failed("chat", "stalled").unwrap());
        assert_eq!(status("stalled"), Delivery::Pending);
    }

    #[test]
    fn advance_statuses_seeks_open_outgoing_rows() {
        let archive = Archive::in_memory().unwrap();
        let plan = query_plan(&archive, ADVANCED_STATUSES);
        assert!(plan.contains("messages_outgoing_status"), "{plan}");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").unwrap();
        for (id, timestamp, status) in [
            ("read", 100, Delivery::Read),
            ("delivered", 200, Delivery::Delivered),
            ("sent", 300, Delivery::Sent),
            ("later", 500, Delivery::Sent),
        ] {
            archive
                .insert_message(&message(chat, id, timestamp, true), Some(b"raw"))
                .unwrap();
            archive.set_status(chat, id, status, timestamp).unwrap();
        }
        for (id, timestamp) in [("theirs", 150), ("newer", 250)] {
            archive
                .insert_message(&message(chat, id, timestamp, false), None)
                .unwrap();
        }
        let mut changed = archive
            .advance_statuses(chat, 400, Delivery::Read, 450)
            .unwrap();
        changed.sort();
        assert_eq!(changed, ["delivered", "sent"]);
        let row = |id| archive.message(chat, id).unwrap().unwrap();
        assert_eq!(
            (row("read").status, row("read").read_at),
            (Delivery::Read, Some(100))
        );
        for id in ["delivered", "sent"] {
            assert_eq!(
                (row(id).status, row(id).read_at),
                (Delivery::Read, Some(450))
            );
        }
        assert_eq!(
            (row("later").status, row("later").read_at),
            (Delivery::Sent, None)
        );
        for id in ["theirs", "newer"] {
            assert_eq!(row(id).status, Delivery::None);
        }
    }

    #[test]
    fn iphone_windows_page_both_ways_with_nonmonotonic_ids_and_deleted_boundary() {
        let archive = Archive::in_memory().unwrap();
        let chat = "fixture@lid";
        archive.ensure_chat(chat, "Fixture").unwrap();
        for id in ["z", "a", "k", "b", "x"] {
            archive
                .insert_message(&message(chat, id, 100, false), None)
                .unwrap();
        }
        let page = archive.message_window(chat, None, 2).unwrap();
        assert_eq!(
            page.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["x", "z"]
        );
        let older = archive.message_window(chat, Some((100, "x")), 2).unwrap();
        assert_eq!(
            older.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["b", "k"]
        );
        archive.delete_message(chat, "k").unwrap();
        let newer = archive.messages_after(chat, (100, "k"), 2).unwrap();
        assert_eq!(
            newer.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["x", "z"]
        );
    }

    #[test]
    fn paging_walks_backwards_in_time() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        for index in 0..10 {
            archive
                .insert_message(
                    &message(chat, &format!("m{index}"), 100 + index, false),
                    None,
                )
                .expect("insert");
        }
        let newest = archive.messages(chat, None, 3).expect("messages");
        assert_eq!(
            newest.iter().map(|m| m.timestamp).collect::<Vec<_>>(),
            vec![107, 108, 109]
        );
        let older = archive
            .messages(chat, Some((107, "m7")), 3)
            .expect("messages");
        assert_eq!(
            older.iter().map(|m| m.timestamp).collect::<Vec<_>>(),
            vec![104, 105, 106]
        );
    }

    #[test]
    fn paging_keeps_every_message_of_a_second() {
        // Cover messages sharing one timestamp across page boundaries.
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        archive
            .insert_message(&message(chat, "before", 99, false), None)
            .expect("insert");
        for index in 0..5 {
            archive
                .insert_message(&message(chat, &format!("a{index}"), 100, false), None)
                .expect("insert");
        }
        let first = archive.messages(chat, None, 3).expect("messages");
        assert_eq!(
            first.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["a2", "a3", "a4"]
        );
        let oldest = &first[0];
        let second = archive
            .messages(chat, Some((oldest.timestamp, &oldest.id)), 3)
            .expect("messages");
        assert_eq!(
            second.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["before", "a0", "a1"],
            "the rest of the second comes next, not the message before it alone"
        );
        let range = archive
            .messages_range(chat, 100, (100, "a2"), 10)
            .expect("range");
        assert_eq!(
            range.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["a0", "a1"]
        );
    }

    #[test]
    fn ranges_and_deletion() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        for index in 0..6 {
            archive
                .insert_message(
                    &message(chat, &format!("m{index}"), 100 + index, false),
                    None,
                )
                .expect("insert");
        }
        let range = archive
            .messages_range(chat, 102, (105, "m5"), 10)
            .expect("range");
        assert_eq!(
            range.iter().map(|m| m.timestamp).collect::<Vec<_>>(),
            vec![102, 103, 104]
        );
        let limited = archive
            .messages_range(chat, 100, (105, "m5"), 3)
            .expect("range");
        assert_eq!(
            limited.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["m2", "m3", "m4"],
            "a limited range keeps the rows next to its upper bound"
        );
        assert!(archive.delete_message(chat, "m3").expect("delete"));
        assert!(!archive.delete_message(chat, "m3").expect("delete"));
        assert!(archive.message(chat, "m3").expect("read").is_none());
    }

    #[test]
    fn reactions_replace_per_sender() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        archive
            .insert_message(&message(chat, "m1", 100, false), None)
            .expect("insert");
        archive
            .set_reaction(chat, "m1", chat, false, "👍", 0)
            .expect("react");
        let updated = archive
            .set_reaction(chat, "m1", chat, false, "❤️", 0)
            .expect("react")
            .expect("exists");
        assert_eq!(updated.reactions.len(), 1);
        assert_eq!(updated.reactions[0].emoji, "❤️");
        let removed = archive
            .set_reaction(chat, "m1", chat, false, "", 0)
            .expect("react")
            .expect("exists");
        assert!(removed.reactions.is_empty());
    }

    #[test]
    fn unread_counts_and_incoming_ids_track_the_other_side() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        archive
            .insert_message(&message(chat, "m1", 100, false), None)
            .expect("insert");
        archive.bump_unread(chat).expect("bump");
        archive
            .insert_message(&message(chat, "mine", 150, true), None)
            .expect("insert");
        archive
            .insert_message(&message(chat, "m2", 200, false), None)
            .expect("insert");
        archive.bump_unread(chat).expect("bump");
        assert_eq!(archive.chat(chat).expect("chat").expect("exists").unread, 2);
        let ids: Vec<String> = archive
            .unread_incoming(chat, 2)
            .expect("ids")
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(ids, vec!["m2", "m1"]);
        archive.mark_read(chat).expect("read");
        assert_eq!(archive.chat(chat).expect("chat").expect("exists").unread, 0);
    }

    #[test]
    fn read_positions_and_pending_sync_survive_reopening_the_archive() {
        let dir = std::env::temp_dir().join(format!("whatsapp-read-test-{}", std::process::id()));
        let path = dir.join("archive.db");
        let _ = std::fs::remove_dir_all(&dir);
        let chat = "1@s.whatsapp.net";
        {
            let archive = Archive::open(&path).unwrap();
            archive.ensure_chat(chat, "A").unwrap();
            archive
                .insert_message(&message(chat, "a", 100, false), None)
                .unwrap();
            archive.bump_unread(chat).unwrap();
            archive.mark_read(chat).unwrap();
            archive.queue_read_sync(chat).unwrap();
        }
        {
            let archive = Archive::open(&path).unwrap();
            assert_eq!(archive.read_through(chat).unwrap(), Some(100));
            assert_eq!(archive.pending_reads().unwrap(), vec![(chat.into(), 100)]);
            archive
                .insert_message(&message(chat, "b", 200, false), None)
                .unwrap();
            archive.bump_unread(chat).unwrap();
            archive.mark_read(chat).unwrap();
            archive.queue_read_sync(chat).unwrap();
            archive.finish_read_sync(chat, 100).unwrap();
            assert_eq!(
                archive.pending_reads().unwrap(),
                vec![(chat.into(), 200)],
                "an old completion must not lose the next read"
            );
            archive.finish_read_sync(chat, 200).unwrap();
            assert!(archive.pending_reads().unwrap().is_empty());
            archive.clear().unwrap();
            assert!(archive.read_through(chat).unwrap().is_none());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn media_paths_are_written_into_the_content() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        let mut picture = message(chat, "p1", 100, false);
        picture.content = Content::Image {
            caption: None,
            media: crate::model::Media {
                mime: "image/jpeg".into(),
                size: 10,
                width: None,
                height: None,
                path: None,
                state: Default::default(),
            },
        };
        archive.insert_message(&picture, None).expect("insert");
        let updated = archive
            .set_media_path(chat, "p1", Path::new("/tmp/p1.jpg"))
            .expect("set")
            .expect("exists");
        assert_eq!(
            updated.content.media().and_then(|media| media.path.clone()),
            Some(std::path::PathBuf::from("/tmp/p1.jpg"))
        );
        let reread = archive.message(chat, "p1").expect("read").expect("exists");
        assert_eq!(reread.content, updated.content);
    }

    #[test]
    fn raw_bytes_survive_a_replay_without_them() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        archive
            .insert_message(&message(chat, "m1", 100, false), Some(&[1, 2, 3]))
            .expect("insert");
        archive
            .insert_message(&message(chat, "m1", 100, false), None)
            .expect("insert");
        assert_eq!(archive.raw(chat, "m1").expect("raw"), Some(vec![1, 2, 3]));
    }
}

#[cfg(test)]
mod sticker_tests {
    use super::*;
    use crate::model::{Content, Delivery, Media, MediaState};

    #[test]
    fn missing_sticker_pages_skip_a_failed_frontier_and_keep_equal_timestamp_rows() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("fixture@g.us", "Fixture").unwrap();
        for index in 0..50 {
            let mut row = sticker("fixture@g.us", &format!("sticker-{index:03}"), 100, None);
            row.from_me = index % 2 == 0;
            archive.insert_message(&row, Some(b"raw")).unwrap();
        }
        // These 40 could all fail without changing the archive. The next page
        // must still reach the remaining ten, including all equal timestamps.
        let first = archive.missing_sticker_page(40, None).unwrap();
        let second = archive.missing_sticker_page(40, first.last()).unwrap();
        assert_eq!((first.len(), second.len()), (40, 10));
        let ids: std::collections::HashSet<_> =
            first.iter().chain(&second).map(|row| &row.id).collect();
        assert_eq!(ids.len(), 50);
        // Completed downloads disappearing ahead of the cursor cannot skip rows.
        for row in first.iter().take(15) {
            archive
                .set_media_path(&row.chat, &row.id, Path::new("/fixture/downloaded.webp"))
                .unwrap();
        }
        assert_eq!(
            archive
                .missing_sticker_page(40, first.last())
                .unwrap()
                .iter()
                .map(|row| &row.id)
                .collect::<Vec<_>>(),
            second.iter().map(|row| &row.id).collect::<Vec<_>>()
        );
        assert!(
            archive
                .missing_sticker_page(40, second.last())
                .unwrap()
                .is_empty()
        );
    }

    fn sticker(chat: &str, id: &str, timestamp: i64, path: Option<&str>) -> Message {
        Message {
            id: id.into(),
            chat: chat.into(),
            sender: chat.into(),
            sender_name: None,
            from_me: false,
            timestamp,
            content: Content::Sticker {
                media: Media {
                    mime: "image/webp".into(),
                    size: 10,
                    width: Some(512),
                    height: Some(512),
                    path: path.map(std::path::PathBuf::from),
                    state: MediaState::Idle,
                },
                animated: false,
            },
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    #[test]
    fn clearing_the_archive_forgets_phone_stickers() {
        let archive = Archive::in_memory().expect("opens");
        archive
            .upsert_phone_sticker("aa", b"one", 100, 0.5)
            .expect("stored");
        archive.clear().expect("clears");
        assert!(archive.phone_stickers().expect("lists").is_empty());
    }

    #[test]
    fn a_failed_clear_leaves_the_archive_untouched() {
        let archive = Archive::in_memory().expect("opens");
        archive.put_lid("lid1", "491700000001").expect("stored");
        archive
            .upsert_phone_sticker("aa", b"one", 100, 0.5)
            .expect("stored");
        archive
            .connection
            .execute_batch(
                "CREATE TRIGGER block_wipe BEFORE DELETE ON stickers BEGIN SELECT RAISE(ABORT, 'blocked'); END;",
            )
            .expect("trigger");
        assert!(archive.clear().is_err());
        assert_eq!(archive.phone_stickers().expect("lists").len(), 1);
        let lids: i64 = archive
            .connection
            .query_row("SELECT COUNT(*) FROM lids", [], |row| row.get(0))
            .unwrap();
        assert_eq!(lids, 1);
    }

    #[test]
    fn phone_stickers_keep_the_latest_use_and_their_file() {
        let archive = Archive::in_memory().expect("opens");
        archive
            .upsert_phone_sticker("aa", b"one", 100, 0.5)
            .expect("stored");
        archive
            .upsert_phone_sticker("bb", b"two", 300, 0.1)
            .expect("stored");
        // Older repeated use does not lower the last-used time.
        archive
            .upsert_phone_sticker("aa", b"one", 50, 0.9)
            .expect("stored");
        let list = archive.phone_stickers().expect("lists");
        assert_eq!(
            list.iter().map(|s| s.hash.as_str()).collect::<Vec<_>>(),
            ["bb", "aa"]
        );
        assert_eq!(list[1].last_used, 100);
        assert!(list.iter().all(|s| s.path.is_none()));
        archive
            .set_sticker_path("aa", Path::new("/tmp/aa.webp"))
            .expect("filed");
        let list = archive.phone_stickers().expect("lists");
        assert_eq!(list[1].path.as_deref(), Some(Path::new("/tmp/aa.webp")));
    }

    #[test]
    fn unfetched_stickers_are_listed_for_the_picker_and_fetched_ones_are_not() {
        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("a@s.whatsapp.net", "A").expect("chat");
        archive
            .insert_message(&sticker("a@s.whatsapp.net", "s1", 10, None), Some(b"raw"))
            .expect("inserted");
        archive
            .insert_message(
                &sticker("a@s.whatsapp.net", "s2", 20, Some("/nowhere/s2.webp")),
                Some(b"raw"),
            )
            .expect("inserted");
        let missing = archive.stickers_without_file(10).expect("lists");
        assert_eq!(
            missing,
            vec![("a@s.whatsapp.net".to_owned(), "s1".to_owned())]
        );
        // Exclude missing local files.
        assert!(archive.recent_stickers(10).expect("lists").is_empty());
    }

    #[test]
    fn sticker_queries_use_the_sticker_index() {
        let archive = Archive::in_memory().unwrap();
        for sql in [RECENT_STICKERS, MISSING_STICKERS] {
            let plan = super::tests::query_plan(&archive, sql);
            assert!(plan.contains("messages_stickers"), "{plan}");
        }
    }

    #[test]
    fn indexed_sticker_queries_list_files_newest_first_beside_unreadable_rows() {
        let archive = Archive::in_memory().unwrap();
        let chat = "a@s.whatsapp.net";
        archive.ensure_chat(chat, "A").unwrap();
        archive
            .connection
            .execute(
                "INSERT INTO messages (chat, id, sender, from_me, timestamp, content)
                 VALUES (?1, 'broken', ?1, 0, 50, 'invalid json')",
                [chat],
            )
            .unwrap();
        let folder = std::env::temp_dir().join(format!(
            "whatsapp-sticker-index-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&folder).unwrap();
        let older = folder.join("older.webp");
        let newer = folder.join("newer.webp");
        for file in [&older, &newer] {
            std::fs::write(file, b"webp").unwrap();
        }
        for (id, timestamp, path) in [("s1", 10, &older), ("s2", 30, &newer), ("s3", 20, &older)] {
            let row = sticker(chat, id, timestamp, path.to_str());
            archive.insert_message(&row, Some(b"raw")).unwrap();
        }
        archive
            .insert_message(&sticker(chat, "missing", 40, None), Some(b"raw"))
            .unwrap();
        let recent = archive.recent_stickers(10).unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(
            recent
                .iter()
                .map(|sticker| (sticker.path.clone(), sticker.last_used))
                .collect::<Vec<_>>(),
            [(newer, 30), (older, 20)]
        );
        assert_eq!(
            archive.stickers_without_file(10).unwrap(),
            [(chat.to_owned(), "missing".to_owned())]
        );
    }
}

#[cfg(test)]
mod media_path_tests {
    use super::*;
    use crate::model::{Content, Delivery, Media, MediaState};

    fn picture(id: &str) -> Message {
        Message {
            id: id.into(),
            chat: "a@s.whatsapp.net".into(),
            sender: "a@s.whatsapp.net".into(),
            sender_name: None,
            from_me: false,
            timestamp: 1,
            content: Content::Image {
                media: Media {
                    mime: "image/jpeg".into(),
                    size: 10,
                    width: None,
                    height: None,
                    path: None,
                    state: MediaState::Idle,
                },
                caption: None,
            },
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    #[test]
    fn media_budget_uses_a_partial_index_and_excludes_forwarded_files() {
        let archive = Archive::in_memory().unwrap();
        let mut original = picture("received");
        original.content.media_mut().unwrap().path = Some("/now/media/p1.jpg".into());
        archive.insert_message(&original, None).unwrap();
        assert_eq!(archive.received_media_paths().unwrap().len(), 1);
        let plan = super::tests::query_plan(&archive, LOCAL_MEDIA);
        assert!(plan.contains("messages_local_media"), "{plan}");
        let mut forward = original.clone();
        forward.from_me = true;
        forward.forwarded = true;
        forward.chat = "other@g.us".into();
        forward.id = "sent".into();
        archive.insert_message(&forward, None).unwrap();
        assert!(archive.received_media_paths().unwrap().is_empty());
        archive
            .set_media_path(&forward.chat, &forward.id, Path::new("/old/media/p1.jpg"))
            .unwrap();
        assert!(archive.received_media_paths().unwrap().is_empty());
        archive
            .clear_media_path(&forward.chat, &forward.id)
            .unwrap();
        assert_eq!(archive.received_media_paths().unwrap().len(), 1);
    }

    #[test]
    fn attachment_paths_can_be_listed_moved_and_forgotten() {
        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("a@s.whatsapp.net", "A").expect("chat");
        archive
            .insert_message(&picture("p1"), None)
            .expect("inserted");
        assert!(archive.media_paths().expect("lists").is_empty());
        archive
            .set_media_path("a@s.whatsapp.net", "p1", Path::new("/old/media/p1.jpg"))
            .expect("filed");
        let listed = archive.media_paths().expect("lists");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].2, Path::new("/old/media/p1.jpg"));
        archive
            .clear_media_path("a@s.whatsapp.net", "p1")
            .expect("cleared");
        assert!(archive.media_paths().expect("lists").is_empty());
    }
}
