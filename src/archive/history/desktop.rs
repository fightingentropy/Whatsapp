//! SQLite adapter for the Blood history controller. Statements contain fixed
//! text only. All user values are bound with SQLite's typed parameter API.
use crate::archive::{
    Archive, Chat, Content, Delivery, Message, OptionalExtension, Result, chat_from_row, params,
    status_from_rank, status_rank,
};
use rusqlite::{CachedStatement, Error, Params, Row};

#[repr(u32)]
#[derive(Clone, Copy)]
pub(super) enum Op {
    Older = 1,
    Window,
    Newer,
    Range,
    Single,
    Oldest,
    Search,
    Chats,
    Conversation,
    Status,
    Advancing,
    Advance,
    Interrupt,
    Retry,
    Mark,
    Through,
    UpTo,
    Position,
    Queue,
    Pending,
    Finish,
    Unread,
    Set,
    Bump,
    Incoming,
    Outgoing,
    Expect,
    Receipt,
    Progress,
    #[cfg(feature = "demo")]
    Merge,
    #[cfg(feature = "demo")]
    Remove,
    Insert = 32,
    Activity,
}
use Op::*;

const REVERSE: u32 = 1;
const PROBE: u32 = 2;
const MATCH: u32 = 4;
const STAMP: u32 = 8;
const DONE: u32 = 16;

use super::engine;

impl Archive {
    pub(super) fn query(
        &self,
        op: Op,
        flags: u32,
        limit: usize,
        rows: Option<usize>,
    ) -> Result<(Option<CachedStatement<'_>>, u32)> {
        let mut buf = [0u8; 768];
        let plan = (engine()?.history_query)(
            op as u32,
            flags,
            limit as u64,
            rows.map_or(u64::MAX, |n| n as u64),
            buf.as_mut_ptr(),
            buf.len(),
        );
        let n = plan as u32 as usize;
        let actions = (plan >> 32) as u32;
        if actions == DONE && n == 0 && (rows.is_some() || matches!(op, Receipt)) {
            return Ok((None, actions));
        }
        let sql = buf
            .get(..n)
            .filter(|s| !s.is_empty())
            .and_then(|s| std::str::from_utf8(s).ok())
            .ok_or(Error::InvalidQuery)?;
        Ok((Some(self.connection.prepare_cached(sql)?), actions))
    }
    fn plan(&self, op: Op, flags: u32) -> Result<(CachedStatement<'_>, u32)> {
        let (stmt, actions) = self.query(op, flags, 0, None)?;
        Ok((stmt.ok_or(Error::InvalidQuery)?, actions))
    }
    fn stmt(&self, op: Op) -> Result<CachedStatement<'_>> {
        Ok(self.plan(op, 0)?.0)
    }

    fn page(&self, op: Op, bindings: impl Params) -> Result<Vec<Message>> {
        let (mut statement, actions) = self.plan(op, 0)?;
        let mut page = statement
            .query_map(bindings, decode)?
            .collect::<Result<Vec<_>>>()?;
        if actions & REVERSE != 0 {
            page.reverse()
        }
        Ok(page)
    }

    pub fn messages(
        &self,
        chat: &str,
        before: Option<(i64, &str)>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        let (time, id) = before.unwrap_or((i64::MAX, ""));
        self.page(Older, params![chat, time, id, limit as i64])
    }
    pub fn message_window(
        &self,
        chat: &str,
        before: Option<(i64, &str)>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        let (time, id) = before.unwrap_or((i64::MAX, ""));
        self.page(Window, params![chat, time, id, limit as i64])
    }
    pub fn messages_after(
        &self,
        chat: &str,
        after: (i64, &str),
        limit: usize,
    ) -> Result<Vec<Message>> {
        self.page(Newer, params![chat, after.0, after.1, limit as i64])
    }
    pub fn messages_range(
        &self,
        chat: &str,
        from: i64,
        before: (i64, &str),
        limit: usize,
    ) -> Result<Vec<Message>> {
        self.page(Range, params![chat, from, before.0, before.1, limit as i64])
    }
    pub fn message(&self, chat: &str, id: &str) -> Result<Option<Message>> {
        self.stmt(Single)?.query_row([chat, id], decode).optional()
    }
    pub fn oldest(&self, chat: &str) -> Result<Option<Message>> {
        self.stmt(Oldest)?.query_row([chat], decode).optional()
    }

    pub fn search_messages(&self, needle: &str, limit: usize) -> Result<Vec<Message>> {
        self.lookup(needle, limit, None, None)
    }
    pub fn search_chat_messages(
        &self,
        chat: &str,
        needle: &str,
        day: Option<(i64, i64)>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        self.lookup(needle, limit, Some(chat), day)
    }
    fn lookup(
        &self,
        needle: &str,
        limit: usize,
        chat: Option<&str>,
        day: Option<(i64, i64)>,
    ) -> Result<Vec<Message>> {
        let terms = Terms::new(needle)?;
        let (ascii, unicode, phrase) = terms.values()?;
        let flags = u32::from(phrase.is_some())
            | (u32::from(chat.is_some()) << 1)
            | (u32::from(day.is_some()) << 2);
        let mut page = Vec::new();
        let mut rows = None;
        // Blood can request one bounded probe before the final query. A
        // partial probe must never be combined with a second result set.
        for _ in 0..2 {
            let (statement, actions) = self.query(Search, flags, limit, rows)?;
            let Some(mut statement) = statement else {
                return Ok(page);
            };
            page.clear();
            let term = if actions & MATCH != 0 { phrase } else { None };
            let results = statement.query_map(
                params![
                    ascii,
                    limit as i64,
                    term,
                    chat,
                    day.map(|d| d.0),
                    day.map(|d| d.1),
                    unicode
                ],
                decode,
            )?;
            for result in results {
                page.push(result?)
            }
            if actions & PROBE == 0 {
                return Ok(page);
            }
            rows = Some(page.len());
        }
        Err(Error::InvalidQuery)
    }

    pub fn chats(&self) -> Result<Vec<Chat>> {
        self.stmt(Chats)?.query_map([], chat_from_row)?.collect()
    }
    pub fn chat(&self, id: &str) -> Result<Option<Chat>> {
        self.stmt(Conversation)?
            .query_row([id], chat_from_row)
            .optional()
    }

    fn change(&self, op: Op, bindings: impl Params) -> Result<()> {
        self.stmt(op)?.execute(bindings)?;
        Ok(())
    }
    pub fn mark_read(&self, id: &str) -> Result<()> {
        self.change(Mark, [id])
    }
    pub fn mark_read_through(&self, id: &str, time: i64) -> Result<()> {
        self.change(Through, params![id, time])
    }
    pub fn mark_read_to(&self, chat: &str, id: &str) -> Result<()> {
        self.change(UpTo, [chat, id])
    }
    pub fn read_through(&self, id: &str) -> Result<Option<i64>> {
        self.stmt(Position)?
            .query_row([id], |r| r.get(0))
            .optional()
            .map(Option::flatten)
    }
    pub fn queue_read_sync(&self, id: &str) -> Result<()> {
        self.change(Queue, [id])
    }
    pub fn pending_reads(&self) -> Result<Vec<(String, i64)>> {
        self.stmt(Pending)?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }
    pub fn finish_read_sync(&self, id: &str, time: i64) -> Result<()> {
        self.change(Finish, params![id, time])
    }
    pub fn history_unread(&self, id: &str, count: u32) -> Result<u32> {
        self.stmt(Unread)?
            .query_row(params![id, count], |r| {
                // Reject damaged positions exactly as the old read-through
                // lookup did, even when SQLite could coerce the value.
                r.get::<_, Option<i64>>(0)?;
                r.get(1)
            })
            .optional()
            .map(|value| value.unwrap_or(count))
    }
    pub fn set_unread(&self, id: &str, count: u32) -> Result<()> {
        self.change(Set, params![id, count])
    }
    pub fn bump_unread(&self, id: &str) -> Result<()> {
        self.change(Bump, [id])
    }
    pub fn unread_incoming(&self, chat: &str, limit: u32) -> Result<Vec<(String, String)>> {
        self.stmt(Incoming)?
            .query_map(params![chat, limit], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }

    pub fn fail_interrupted_sends(&self) -> Result<usize> {
        self.stmt(Interrupt)?.execute([
            status_rank(Delivery::Pending),
            status_rank(Delivery::Failed),
        ])
    }
    pub fn retry_failed(&self, chat: &str, id: &str) -> Result<bool> {
        Ok(self.stmt(Retry)?.execute(params![
            chat,
            id,
            status_rank(Delivery::Pending),
            status_rank(Delivery::Failed)
        ])? > 0)
    }
    pub fn set_status(&self, chat: &str, id: &str, status: Delivery, at: i64) -> Result<bool> {
        self.delivery(Status, chat, id, status_rank(status), at)
    }
    pub fn advance_statuses(
        &self,
        chat: &str,
        up_to: i64,
        status: Delivery,
        at: i64,
    ) -> Result<Vec<String>> {
        let rank = status_rank(status);
        let ids = self
            .plan(Advancing, rank as u32)?
            .0
            .query_map(params![chat, up_to, rank], |row| row.get(0))?
            .collect::<Result<_>>()?;
        self.delivery(Advance, chat, &up_to, rank, at)?;
        Ok(ids)
    }
    fn delivery(
        &self,
        op: Op,
        chat: &str,
        boundary: &(impl rusqlite::ToSql + ?Sized),
        rank: i64,
        at: i64,
    ) -> Result<bool> {
        let (mut statement, actions) = self.plan(op, rank as u32)?;
        let count = if actions & STAMP != 0 {
            statement.execute(params![chat, boundary, rank, at])?
        } else {
            statement.execute(params![chat, boundary, rank])?
        };
        Ok(count != 0)
    }
}

// One typed row layout for every history projection, including malformed
// legacy JSON. No SQLite text or blob borrows escape the current step.
fn decode(row: &Row<'_>) -> Result<Message> {
    let content: String = row.get(6)?;
    let quoted: Option<String> = row.get(8)?;
    let reactions: String = row.get(9)?;
    let mentions: String = row.get(12)?;
    Ok(Message {
        chat: row.get(0)?,
        id: row.get(1)?,
        sender: row.get(2)?,
        sender_name: row.get(3)?,
        from_me: row.get(4)?,
        timestamp: row.get(5)?,
        content: serde_json::from_str(&content).unwrap_or(Content::Unsupported {
            what: "unreadable".into(),
        }),
        status: status_from_rank(row.get(7)?),
        quoted: quoted.and_then(|s| serde_json::from_str(&s).ok()),
        reactions: serde_json::from_str(&reactions).unwrap_or_default(),
        edited: row.get(10)?,
        thumbnail: row.get(11)?,
        mentions: serde_json::from_str(&mentions).unwrap_or_default(),
        forwarded: row.get(13)?,
        delivered_at: row.get(14)?,
        read_at: row.get(15)?,
    })
}

pub(super) struct Terms {
    bytes: Vec<u8>,
    ends: [u64; 2],
}

impl Terms {
    pub(super) fn new(needle: &str) -> Result<Self> {
        let lower = needle.to_lowercase();
        // Two literal LIKE values plus up to two FTS phrases and OR.
        // Each input byte can expand at most twice per output form.
        let size = needle
            .len()
            .checked_add(lower.len())
            .and_then(|n| n.checked_mul(4))
            .and_then(|n| n.checked_add(12))
            .ok_or(Error::InvalidQuery)?;
        let mut bytes = vec![0u8; size];
        let mut ends = [0u64; 2];
        let n = (engine()?.history_terms)(
            needle.as_ptr(),
            needle.len(),
            lower.as_ptr(),
            lower.len(),
            bytes.as_mut_ptr(),
            bytes.len(),
            ends.as_mut_ptr(),
            ends.len(),
        );
        if n > size as u64 || ends[0] > ends[1] || ends[1] > n {
            return Err(Error::InvalidQuery);
        }
        bytes.truncate(n as usize);
        Ok(Self { bytes, ends })
    }
    pub(super) fn values(&self) -> Result<(&str, &str, Option<&str>)> {
        let text = std::str::from_utf8(&self.bytes).map_err(|_| Error::InvalidQuery)?;
        let (ascii, rest) = text
            .split_at_checked(self.ends[0] as usize)
            .ok_or(Error::InvalidQuery)?;
        let (unicode, phrase) = rest
            .split_at_checked((self.ends[1] - self.ends[0]) as usize)
            .ok_or(Error::InvalidQuery)?;
        Ok((ascii, unicode, (!phrase.is_empty()).then_some(phrase)))
    }
}

impl Archive {
    /// Only the original outgoing message can establish the audience.
    pub fn snapshot_group_recipients(
        &self,
        chat: &str,
        id: &str,
        recipients: &[String],
    ) -> Result<()> {
        let tx = self.connection.unchecked_transaction()?;
        self.stmt(Outgoing)?
            .query_row([chat, id], |r| r.get::<_, i64>(0))?;
        let mut insert = self.stmt(Expect)?;
        for recipient in recipients {
            insert.execute(params![chat, id, recipient])?;
        }
        tx.commit()
    }
    /// The Blood plan determines the observation timestamps and returns
    /// only stages established by the entire original audience.
    pub fn group_receipt(
        &self,
        chat: &str,
        id: &str,
        recipient: &str,
        status: Delivery,
        at: i64,
    ) -> Result<bool> {
        let rank = status_rank(status);
        let Some(mut insert) = self.query(Receipt, rank as u32, 0, None)?.0 else {
            return Ok(false);
        };
        let tx = self.connection.unchecked_transaction()?;
        insert.execute(params![chat, id, recipient, rank, at])?;
        let mut progress = self.stmt(Progress)?;
        let stages = progress.query_map(params![chat, id, at], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })?;
        let mut changed = false;
        for stage in stages {
            let (rank, time) = stage?;
            changed |= self.delivery(Status, chat, id, rank, time)?;
        }
        tx.commit()?;
        Ok(changed)
    }
    // The isolated receipt regression exercises these two stages on their own.
    #[cfg(feature = "demo")]
    pub(in crate::archive) fn merge_group_recipient(&self, lid: &str, pn: &str) -> Result<()> {
        self.change(Merge, [lid, pn])?;
        self.change(Remove, [lid])
    }
}

// One immutable SQL template shared by all connections. Keep an actual
// prepared statement for the whole transaction, including chat updates.
impl Archive {
    fn writer(&self) -> Result<CachedStatement<'_>> {
        static INSERT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        if INSERT.get().is_none() {
            let mut sql = [0u8; 4096];
            let size = (engine()?.history_query)(
                Insert as u32,
                0,
                0,
                u64::MAX,
                sql.as_mut_ptr(),
                sql.len(),
            );
            let query = sql
                .get(..size as usize)
                .filter(|s| !s.is_empty())
                .and_then(|s| std::str::from_utf8(s).ok())
                .ok_or(Error::InvalidQuery)?;
            let _ = INSERT.set(query.into());
        }
        self.connection
            .prepare_cached(INSERT.get().ok_or(Error::InvalidQuery)?)
    }

    pub fn insert_message(&self, message: &Message, raw: Option<&[u8]>) -> Result<()> {
        persist(&mut self.writer()?, message, raw)?;
        self.change(Activity, params![message.chat, message.timestamp])
    }

    pub fn insert_messages<'a>(
        &self,
        messages: impl IntoIterator<Item = (&'a Message, Option<&'a [u8]>)>,
    ) -> Result<usize> {
        let transaction = self.connection.unchecked_transaction()?;
        let mut latest = std::collections::BTreeMap::<&str, i64>::new();
        let mut writer = self.writer()?;
        let mut count = 0;
        for (message, raw) in messages {
            persist(&mut writer, message, raw)?;
            latest
                .entry(&message.chat)
                .and_modify(|time| *time = (*time).max(message.timestamp))
                .or_insert(message.timestamp);
            count += 1;
        }
        let mut activity = self.stmt(Activity)?;
        for (chat, timestamp) in latest {
            activity.execute(params![chat, timestamp])?;
        }
        transaction.commit()?;
        Ok(count)
    }
}

fn persist(
    statement: &mut CachedStatement<'_>,
    message: &Message,
    raw: Option<&[u8]>,
) -> Result<()> {
    statement.execute(params![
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
    ])?;
    Ok(())
}
