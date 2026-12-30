//! Original SQLite history engine for iOS, standalone Cargo and detached comparisons.
//! The production Blood library excludes this implementation.
#[cfg(target_os = "macos")]
use super::Original;
#[cfg(not(target_os = "macos"))]
use crate::archive::Archive as Original;
use crate::archive::{
    Chat, Content, Delivery, Message, OptionalExtension, Result, chat_from_row, params,
    status_from_rank, status_rank,
};

/// Outgoing rows a read or played receipt advances. `from_me = 1` selects the
/// `messages_outgoing_status` partial index, which seeks to the open statuses.
pub(crate) const ADVANCED_STATUSES: &str = "SELECT id FROM messages WHERE chat = ?1 AND from_me = 1 AND timestamp <= ?2 AND status > 0 AND status < ?3";

const CHAT_COLUMNS: &str =
    "c.id, c.name, c.kind, c.last_activity, c.unread, c.archived, c.pinned, c.muted_until,
                    m.from_me, m.sender_name, m.content, m.status, m.sender, c.participants, c.read_only,
                    c.started_here";

const CHAT_JOIN: &str = "FROM chats c
             LEFT JOIN messages m ON m.chat = c.id AND m.rowid = (
                 SELECT rowid FROM messages WHERE chat = c.id ORDER BY timestamp DESC, rowid DESC LIMIT 1
             )";

/// LIKE patterns and the optional FTS phrase for a search query. The index
/// folds only ASCII case, like SQLite's lower(), so the query is folded both
/// that way, to find text with capitals outside ASCII as typed, and fully, to
/// keep finding lowercase text from a capitalised query. FTS needs both folds
/// long enough for trigrams, or it would hide the other fold's matches.
pub(super) fn search_terms(needle: &str) -> ([String; 2], Option<String>) {
    let ascii = needle.to_ascii_lowercase();
    let unicode = needle.to_lowercase();
    let phrase = match (phrase(&ascii), phrase(&unicode)) {
        (Some(ascii), Some(unicode)) if ascii == unicode => Some(ascii),
        (Some(ascii), Some(unicode)) => Some(format!("{ascii} OR {unicode}")),
        _ => None,
    };
    ([like_pattern(&ascii), like_pattern(&unicode)], phrase)
}

/// A LIKE pattern matching `text` literally anywhere, escaped with `\`.
pub(crate) fn like_pattern(text: &str) -> String {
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

/// Quote the entire string as a literal FTS phrase, never as query syntax.
/// Trigrams need three Unicode characters. NUL follows SQLite LIKE's existing
/// behavior through the fallback path instead of being interpreted by FTS.
fn phrase(needle: &str) -> Option<String> {
    (needle.chars().count() >= 3 && !needle.contains('\0'))
        .then(|| format!("\"{}\"", needle.replace('"', "\"\"")))
}

impl Original {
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
}

impl Original {
    /// Called once for a newly filed outgoing message, before sending it.
    /// An empty/unknown audience cannot establish that everyone has read.
    pub fn snapshot_group_recipients(
        &self,
        chat: &str,
        id: &str,
        recipients: &[String],
    ) -> Result<()> {
        let transaction = self.connection.unchecked_transaction()?;
        transaction.query_row(
            "SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2 AND from_me = 1",
            params![chat, id],
            |row| row.get::<_, i64>(0),
        )?;
        for recipient in recipients {
            transaction.execute(
                "INSERT INTO group_receipts (chat, id, recipient, expected) VALUES (?1, ?2, ?3, 1)
                 ON CONFLICT(chat, id, recipient) DO UPDATE SET expected = 1",
                params![chat, id, recipient],
            )?;
        }
        transaction.commit()
    }

    /// Records only the named message: a group member reading a later message
    /// does not prove that all members read any earlier ones.
    pub fn group_receipt(
        &self,
        chat: &str,
        id: &str,
        recipient: &str,
        status: Delivery,
        at: i64,
    ) -> Result<bool> {
        if !matches!(
            status,
            Delivery::Delivered | Delivery::Read | Delivery::Played
        ) {
            return Ok(false);
        }
        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute(
            "INSERT INTO group_receipts (chat, id, recipient, status, delivered_at, read_at, played_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(chat, id, recipient) DO UPDATE SET
                status = MAX(status, excluded.status),
                delivered_at = COALESCE(MIN(delivered_at, excluded.delivered_at), delivered_at, excluded.delivered_at),
                read_at = COALESCE(MIN(read_at, excluded.read_at), read_at, excluded.read_at),
                played_at = COALESCE(MIN(played_at, excluded.played_at), played_at, excluded.played_at)",
            params![chat, id, recipient, status_rank(status), at,
                (status >= Delivery::Read).then_some(at),
                (status == Delivery::Played).then_some(at)],
        )?;
        let (rank, delivered_at, read_at, played_at): (
            Option<i64>,
            Option<i64>,
            Option<i64>,
            Option<i64>,
        ) = transaction.query_row(
            "SELECT MIN(status), MAX(delivered_at), MAX(read_at), MAX(played_at)
             FROM group_receipts WHERE chat = ?1 AND id = ?2 AND expected = 1",
            params![chat, id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        let aggregate = status_from_rank(rank.unwrap_or(0));
        let mut changed = false;
        if aggregate >= Delivery::Delivered {
            changed |=
                self.set_status(chat, id, Delivery::Delivered, delivered_at.unwrap_or(at))?;
        }
        if aggregate >= Delivery::Read {
            changed |= self.set_status(chat, id, Delivery::Read, read_at.unwrap_or(at))?;
        }
        if aggregate >= Delivery::Played {
            changed |= self.set_status(chat, id, Delivery::Played, played_at.unwrap_or(at))?;
        }
        transaction.commit()?;
        Ok(changed)
    }

    /// A privacy id and a phone number identify one person, not two readers.
    /// Runs inside put_lid's transaction alongside the conversation merge.
    pub(in crate::archive) fn merge_group_recipient(&self, lid: &str, pn: &str) -> Result<()> {
        self.connection.execute(
            "INSERT INTO group_receipts (chat, id, recipient, expected, status, delivered_at, read_at, played_at)
             SELECT chat, id, ?2, expected, status, delivered_at, read_at, played_at
             FROM group_receipts WHERE recipient = ?1
             ON CONFLICT(chat, id, recipient) DO UPDATE SET
                expected = MAX(expected, excluded.expected),
                status = MAX(status, excluded.status),
                delivered_at = COALESCE(MIN(delivered_at, excluded.delivered_at), delivered_at, excluded.delivered_at),
                read_at = COALESCE(MIN(read_at, excluded.read_at), read_at, excluded.read_at),
                played_at = COALESCE(MIN(played_at, excluded.played_at), played_at, excluded.played_at)",
            params![lid, pn],
        )?;
        self.connection
            .execute("DELETE FROM group_receipts WHERE recipient = ?1", [lid])?;
        Ok(())
    }
}

impl Original {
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
}
