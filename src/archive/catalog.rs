//! Original archive schema, migrations and typed statements for iOS and
//! standalone Cargo. Also compiled into the detached comparison fixture.
#[cfg(target_os = "macos")]
use super::Original as Archive;
#[cfg(not(target_os = "macos"))]
use crate::archive::Archive;
use crate::archive::{Connection, Field, Result, params};
#[path = "identities.rs"]
mod identities;
#[path = "search.rs"]
mod search;

pub(in crate::archive) const SCHEMA: &str = "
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
pub(in crate::archive) const LOCAL_MEDIA: &str = "SELECT from_me, CASE WHEN json_valid(content) THEN json_extract(content,'$.media.path') END, chat, id
    FROM messages WHERE CASE WHEN json_valid(content) THEN json_extract(content,'$.media.path') END IS NOT NULL";

// Both sticker queries repeat the `messages_stickers` partial index's
// condition verbatim, so SQLite reads only sticker rows instead of parsing the
// content of every message. The json_valid guard keeps an unreadable row from
// failing the index, and with it every insert.
pub(in crate::archive) const RECENT_STICKERS: &str =
    "SELECT json_extract(content, '$.media.path') AS path, MAX(timestamp), raw
     FROM messages
     WHERE CASE WHEN json_valid(content) THEN json_extract(content, '$.kind') END = 'sticker'
       AND path IS NOT NULL
     GROUP BY path
     ORDER BY 2 DESC
     LIMIT ?1";
pub(in crate::archive) const MISSING_STICKERS: &str =
    "SELECT chat, id, from_me, timestamp FROM messages
     WHERE CASE WHEN json_valid(content) THEN json_extract(content, '$.kind') END = 'sticker'
       AND json_extract(content, '$.media.path') IS NULL
       AND raw IS NOT NULL
       AND (?2 IS NULL OR (from_me, timestamp, chat, id) < (?2, ?3, ?4, ?5))
     ORDER BY from_me DESC, timestamp DESC, chat DESC, id DESC
     LIMIT ?1";

/// Adds columns introduced after the initial schema when missing.
pub(in crate::archive) const MIGRATIONS: &[(&str, &str, &str)] = &[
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

impl Archive {
    pub(in crate::archive) fn prepare(connection: Connection) -> Result<Self> {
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
}

pub(in crate::archive) fn template(key: Field) -> Result<&'static str> {
    Ok(match key{
        Field::UpsertChat => "INSERT INTO chats (id, name, kind, last_activity, unread, archived, pinned, muted_until)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                last_activity = MAX(last_activity, excluded.last_activity),
                archived = excluded.archived,
                pinned = excluded.pinned,
                muted_until = excluded.muted_until",
        Field::EnsureChat => "INSERT OR IGNORE INTO chats (id, name, kind) VALUES (?1, ?2, ?3)",
        Field::StartChat => "INSERT OR IGNORE INTO chats (id, name, kind, started_here) VALUES (?1, ?2, ?3, 1)",
        Field::Synced => "UPDATE chats SET started_here = 0 WHERE id = ?1 AND started_here <> 0",
        Field::Group => "UPDATE chats SET name = COALESCE(?2, name), participants = ?3, read_only = ?4 WHERE id = ?1",
        Field::Rename => "UPDATE chats SET name = ?2 WHERE id = ?1",
        Field::Archived => "UPDATE chats SET archived = ?2 WHERE id = ?1",
        Field::Pinned => "UPDATE chats SET pinned = ?2 WHERE id = ?1",
        Field::Muted => "UPDATE chats SET muted_until = ?2 WHERE id = ?1",
        Field::MediaIndex => MEDIA_INDEX,
        Field::LocalMedia => LOCAL_MEDIA,
        Field::MediaPaths => "SELECT chat, id, json_extract(content, '$.media.path') AS path
             FROM messages WHERE path IS NOT NULL",
        Field::Lids => "SELECT lid, pn FROM lids",
        Field::RecentStickers => RECENT_STICKERS,
        Field::MissingStickers => MISSING_STICKERS,
        Field::UpsertSticker => "INSERT INTO stickers (hash, raw, last_used, weight) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(hash) DO UPDATE SET
                 raw = excluded.raw,
                 last_used = MAX(stickers.last_used, excluded.last_used),
                 weight = excluded.weight",
        Field::PhoneStickers => "SELECT hash, raw, last_used, path FROM stickers
             ORDER BY last_used DESC, weight DESC
             LIMIT 120",
        Field::StickerPath => "UPDATE stickers SET path = ?2 WHERE hash = ?1",
        Field::RawRows => "SELECT chat, id, raw FROM messages WHERE raw IS NOT NULL",
        Field::Derived => "UPDATE messages SET content = ?3, mentions = ?4, thumbnail = COALESCE(?5, thumbnail), forwarded = ?6
             WHERE chat = ?1 AND id = ?2",
        Field::Delete => "DELETE FROM messages WHERE chat = ?1 AND id = ?2",
        Field::Raw => "SELECT raw FROM messages WHERE chat = ?1 AND id = ?2",
        Field::Content => "UPDATE messages SET content = ?3, edited = ?4 WHERE chat = ?1 AND id = ?2",
        Field::Edit => "UPDATE messages SET content = ?3, mentions = ?4, edited = 1 WHERE chat = ?1 AND id = ?2",
        Field::Restore => "UPDATE messages SET content = ?3, mentions = ?4, edited = ?5 WHERE chat = ?1 AND id = ?2",
        Field::Resolve => "SELECT pn FROM lids WHERE lid = ?1",
        Field::Reactions => "UPDATE messages SET reactions = ?3 WHERE chat = ?1 AND id = ?2",
        Field::UpsertContact => "INSERT INTO contacts (id, full_name, push_name) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET
                full_name = COALESCE(excluded.full_name, full_name),
                push_name = COALESCE(excluded.push_name, push_name)",
        Field::Contact => "SELECT id, full_name, push_name FROM contacts WHERE id = ?1",
        Field::Contacts => "SELECT id, full_name, push_name FROM contacts",
        Field::Meta => "SELECT value FROM meta WHERE key = ?1",
        Field::SetMeta => "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        Field::Clear => "DELETE FROM group_receipts; DELETE FROM messages; DELETE FROM chats; DELETE FROM contacts; DELETE FROM meta; DELETE FROM lids; DELETE FROM chat_timers; DELETE FROM stickers;",
        Field::Timer => "SELECT seconds, updated_at FROM chat_timers WHERE chat = ?1",
        Field::SetTimer => "INSERT INTO chat_timers (chat, seconds, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(chat) DO UPDATE SET seconds = excluded.seconds,
                 updated_at = excluded.updated_at
             WHERE excluded.updated_at >= chat_timers.updated_at",
        Field::TimerSource => "SELECT timestamp, CASE WHEN length(raw) <= 262144 THEN raw END
                 FROM messages WHERE chat = ?1 AND from_me = 0 AND forwarded = 0
                 ORDER BY timestamp DESC, rowid DESC LIMIT 1",
        Field::PendingBody => "UPDATE messages SET raw = ?3 WHERE chat = ?1 AND id = ?2
                 AND from_me = 1 AND status = ?4",
    })
}
