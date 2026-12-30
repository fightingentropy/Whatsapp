//! Desktop worker adapter. Only immutable plans and schema facts cross the
//! interface. A selected statement never receives a value as SQL text.
use super::engine;
use crate::archive::{Archive, Connection, Field, Result, params};
use rusqlite::Error;
use std::sync::OnceLock;

const BOOT: u32 = 100;
const IDENTITY: u32 = 101;
const PENDING: u32 = 102;

const BATCH: u32 = 1;
const INSPECT: u32 = 2;
const ATOMIC: u32 = 3;
const MAPPING: u32 = 4;
const SOURCE: u32 = 5;
const TARGET: u32 = 6;
const BOTH: u32 = 7;
const HAD_CHAT: u32 = 8;
const DONE: u32 = 16;

fn plan(kind: u32, step: u32, facts: u32, buf: &mut [u8]) -> Result<(u32, &str)> {
    let result = (engine()?.store)(kind, step, facts, buf.as_mut_ptr(), buf.len());
    let action = (result >> 32) as u32;
    let n = result as u32 as usize;
    if (n == 0) != (action == DONE) {
        return Err(Error::InvalidQuery);
    }
    let text = buf
        .get(..n)
        .and_then(|p| std::str::from_utf8(p).ok())
        .ok_or(Error::InvalidQuery)?;
    Ok((action, text))
}

/// Lazily load each constant only on first use. The calling connection owns
/// every binding, including blobs and nullable values. No locks during reads.
pub(in crate::archive) fn template(field: Field) -> Result<&'static str> {
    static CACHE: [OnceLock<String>; Field::PendingBody as usize] =
        [const { OnceLock::new() }; Field::PendingBody as usize];
    let slot = &CACHE[field as usize - 1];
    if slot.get().is_none() {
        let mut buf = [0; 1024];
        let (0, sql) = plan(field as u32, 0, 0, &mut buf)? else {
            return Err(Error::InvalidQuery);
        };
        let _ = slot.set(sql.to_owned());
    }
    slot.get().map(String::as_str).ok_or(Error::InvalidQuery)
}

impl Archive {
    pub(in crate::archive) fn prepare(connection: Connection) -> Result<Self> {
        Self::install_catalog(&connection)?;
        connection.set_prepared_statement_cache_capacity(64);
        Ok(Self { connection })
    }

    pub(super) fn install_catalog(connection: &Connection) -> Result<()> {
        let mut buf = [0; 4096];
        let mut facts = 0;
        // A new or partially upgraded database takes at most six steps.
        // The atomic index build is one transaction, even after a restart.
        for step in 0..6 {
            let (action, sql) = plan(BOOT, step, facts, &mut buf)?;
            match action {
                BATCH => connection.execute_batch(sql)?,
                INSPECT => facts = connection.query_row(sql, [], |row| row.get(0))?,
                ATOMIC => {
                    let transaction = connection.unchecked_transaction()?;
                    transaction.execute_batch(sql)?;
                    transaction.commit()?;
                }
                DONE => return Ok(()),
                _ => return Err(Error::InvalidQuery),
            }
        }
        Err(Error::InvalidQuery)
    }

    pub fn pending_lid_merges(&self) -> Result<Vec<(String, String)>> {
        let mut buf = [0; 1024];
        let (0, sql) = plan(PENDING, 0, 0, &mut buf)? else {
            return Err(Error::InvalidQuery);
        };
        self.connection
            .prepare_cached(sql)?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }

    /// Apply an existing protocol mapping. One transaction covers both the
    /// conversation and the group audience. A rejected plan or SQLite error
    /// rolls back every step, including the mapping itself.
    pub fn put_lid(&self, lid: &str, pn: &str) -> Result<()> {
        let tx = self.connection.unchecked_transaction()?;
        let from = format!("{lid}@lid");
        let into = format!("{pn}@s.whatsapp.net");
        let mut buf = [0; 4096];
        let mut had_chat = 0;
        for step in 0..19 {
            let (action, sql) = plan(IDENTITY, step, had_chat, &mut buf)?;
            if action == DONE {
                return tx.commit();
            }
            let mut stmt = tx.prepare_cached(sql)?;
            match action {
                MAPPING => stmt.execute([lid, pn])?,
                SOURCE => stmt.execute([&from])?,
                TARGET => stmt.execute([&into])?,
                BOTH => stmt.execute(params![from, into])?,
                HAD_CHAT => {
                    had_chat = stmt.query_row([&from], |r| r.get(0))?;
                    continue;
                }
                _ => return Err(Error::InvalidQuery),
            };
        }
        Err(Error::InvalidQuery)
    }
}
