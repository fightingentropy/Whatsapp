//! Detached comparisons for writable store operations. Both implementations
//! start from independent in-memory databases. No profile or UI is needed.
use super::{Original, catalog, original_catalog as reference};
use crate::archive::{Archive, Field, Result};
use anyhow::ensure;
use rusqlite::{Connection, types::Value};
use serde_json::json;

fn rows(db: &Connection, sql: &str) -> Result<Vec<Vec<Value>>> {
    let mut q = db.prepare(sql)?;
    let width = q.column_count();
    q.query_map([], |r| (0..width).map(|i| r.get(i)).collect::<Result<_>>())?
        .collect()
}

fn snapshot(db: &Connection) -> Result<Vec<Vec<Vec<Value>>>> {
    let mut out = vec![rows(
        db,
        "SELECT name, sql FROM sqlite_master ORDER BY name",
    )?];
    for name in [
        "messages",
        "chats",
        "contacts",
        "lids",
        "chat_timers",
        "group_receipts",
        "meta",
        "stickers",
        "message_search",
    ] {
        out.push(rows(
            db,
            &format!("SELECT rowid,* FROM {name} ORDER BY rowid"),
        )?)
    }
    Ok(out)
}

fn existing(mask: u32) -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(reference::SCHEMA)?;
    for (i, (table, column, ty)) in reference::MIGRATIONS.iter().enumerate() {
        if mask & (1 << i) != 0 {
            db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {ty}"))?
        }
    }
    db.execute_batch(
        r#"INSERT INTO messages(chat,id,sender,from_me,timestamp,content,raw) VALUES
    ('existing','one','author',0,1,'{"kind":"text","text":"existing needle"}',X'010203'),
    ('existing','two','author',0,2,'damaged row',NULL);"#,
    )?;
    Ok(db)
}

fn migrations() -> anyhow::Result<usize> {
    let mut count = 0;
    for mask in [0, 1023, 0x155, 0x2aa]
        .into_iter()
        .chain((0..10).map(|i| 1 << i))
    {
        let old = Original::prepare(existing(mask)?)?;
        let new = Archive::prepare(existing(mask)?)?;
        let expected = snapshot(&old.connection)?;
        ensure!(
            expected == snapshot(&new.connection)?,
            "schema or migration mismatch for mask {mask}"
        );
        ensure!(old.search_messages("needle", 4)? == new.search_messages("needle", 4)?);
        ensure!(new.search_messages("needle", 4)?.len() == 1);
        let reopened = Archive::prepare(new.connection)?;
        ensure!(
            expected == snapshot(&reopened.connection)?,
            "repeat migration for mask {mask}"
        );
        count += 1;
    }
    // Interrupt the FTS build after the virtual column has been added. A
    // retry must succeed without rebuilding the source messages.
    let db = existing(0)?;
    db.execute_batch("CREATE INDEX messages_by_global_time ON messages(id)")?;
    ensure!(Archive::install_catalog(&db).is_err());
    ensure!(
        rows(
            &db,
            "SELECT * FROM pragma_table_xinfo('messages') WHERE name='search_text'"
        )?
        .is_empty()
    );
    db.execute_batch("DROP INDEX messages_by_global_time")?;
    ensure!(Archive::prepare(db)?.search_messages("needle", 4)?.len() == 1);
    Ok(count + 1)
}

pub(super) fn seed(db: &Connection, flags: u32) -> Result<()> {
    // Test both contacts, converging group readers, conflicting timers,
    // destination edits and a downloaded file carried by just one copy.
    db.execute_batch(r#"
    INSERT INTO lids VALUES('55','10');
    INSERT INTO chat_timers VALUES('55@lid',0,900),('10@s.whatsapp.net',450,800);
    INSERT INTO contacts VALUES('55@lid','Name','Alias'),('10@s.whatsapp.net','','Phone');
    INSERT INTO group_receipts(chat,id,recipient,expected,status,read_at) VALUES
    ('group','shared','55@lid',1,4,92),('group','shared','10@s.whatsapp.net',0,3,NULL);
    INSERT INTO messages(chat,id,sender,from_me,timestamp,content,raw) VALUES
    ('group','group-message','55@lid',0,8,'{"kind":"text","text":"group"}',X'00'),
    ('55@lid','unique','55@lid',0,10,'{"kind":"text","text":"unique"}',X'01');
    INSERT INTO messages(chat,id,sender,from_me,timestamp,content,raw,status,quoted,reactions,edited,thumbnail,mentions,forwarded,delivered_at,read_at)
    VALUES('55@lid','replay','55@lid',0,12,'{"kind":"image","media":{},"caption":"edited"}',X'02',3,'{}',
    '[{"sender":"reactor"},{"sender":"same"}]',1,X'03','[{}]',1,80,90);"#)?;
    if flags & 1 != 0 {
        db.execute_batch("INSERT INTO chats(id,name,kind,last_activity,unread,archived,pinned,muted_until,read_through,pending_read,started_here)
            VALUES('55@lid','Alias','direct',11,18,0,1,0,8,9,1)")?;
    }
    if flags & 2 != 0 {
        db.execute_batch("INSERT INTO chats(id,name,kind,last_activity,unread,archived,pinned,muted_until,read_through,pending_read,started_here)
            VALUES('10@s.whatsapp.net','Phone','direct',5,7,1,0,26,10,11,0)")?;
    }
    if flags & 4 != 0 {
        db.execute_batch(r#"INSERT INTO messages(chat,id,sender,from_me,timestamp,content,raw,status,reactions,delivered_at)
            VALUES('10@s.whatsapp.net','replay','sender',0,12,'{"kind":"image","media":{"path":"kept.png"}}',X'04',6,'[{"sender":"same"}]',70)"#)?;
    }
    if flags & 8 != 0 {
        db.execute_batch(
            r#"UPDATE messages SET content='{"kind":"revoked"}' WHERE chat='10@s.whatsapp.net';
            UPDATE chat_timers SET updated_at=999 WHERE chat='10@s.whatsapp.net'"#,
        )?;
    }
    if flags & 16 != 0 {
        db.execute_batch("UPDATE lids SET pn='previous';
            CREATE TRIGGER reject_receipt BEFORE DELETE ON group_receipts BEGIN SELECT RAISE(ABORT,'reject'); END")?;
    }
    Ok(())
}

fn identities() -> anyhow::Result<usize> {
    for flags in 0..32 {
        let old = Original::prepare(Connection::open_in_memory()?)?;
        let new = Archive::in_memory()?;
        seed(&old.connection, flags)?;
        seed(&new.connection, flags)?;
        ensure!(old.pending_lid_merges()? == new.pending_lid_merges()?);
        let before = snapshot(&new.connection)?;
        for _ in 0..2 {
            let left = old.put_lid("55", "10");
            let right = new.put_lid("55", "10");
            ensure!(
                left.is_err() == (flags & 16 != 0) && left.is_err() == right.is_err(),
                "merge outcome {flags}"
            );
            let after = snapshot(&new.connection)?;
            ensure!(
                snapshot(&old.connection)? == after,
                "merge diverged {flags}"
            );
            if right.is_err() {
                ensure!(before == after, "partial rollback {flags}")
            }
            ensure!(old.pending_lid_merges()? == new.pending_lid_merges()?);
            ensure!(old.search_messages("unique", 5)? == new.search_messages("unique", 5)?);
        }
    }
    Ok(64)
}

fn templates() -> anyhow::Result<usize> {
    let fields = [
        Field::UpsertChat,
        Field::EnsureChat,
        Field::StartChat,
        Field::Synced,
        Field::Group,
        Field::Rename,
        Field::Archived,
        Field::Pinned,
        Field::Muted,
        Field::MediaIndex,
        Field::LocalMedia,
        Field::MediaPaths,
        Field::Lids,
        Field::RecentStickers,
        Field::MissingStickers,
        Field::UpsertSticker,
        Field::PhoneStickers,
        Field::StickerPath,
        Field::RawRows,
        Field::Derived,
        Field::Delete,
        Field::Raw,
        Field::Content,
        Field::Edit,
        Field::Restore,
        Field::Resolve,
        Field::Reactions,
        Field::UpsertContact,
        Field::Contact,
        Field::Contacts,
        Field::Meta,
        Field::SetMeta,
        Field::Clear,
        Field::Timer,
        Field::SetTimer,
        Field::TimerSource,
        Field::PendingBody,
    ];
    ensure!(fields.len() == Field::PendingBody as usize);
    for key in fields {
        let left = reference::template(key)?;
        let right = catalog::template(key)?;
        ensure!(
            left.split_ascii_whitespace()
                .eq(right.split_ascii_whitespace()),
            "statement mismatch {key:?}"
        );
    }
    let engine = super::engine()?;
    let mut out = [0; 4096];
    for (kind, step, facts) in [
        (0, 0, 0),
        (38, 0, 0),
        (1, 1, 0),
        (2, 0, 1),
        (100, 0, 1),
        (100, 3, 2048),
        (101, 1, 1),
        (101, 19, 0),
        (102, 0, 1),
    ] {
        ensure!(
            (engine.store)(kind, step, facts, out.as_mut_ptr(), out.len()) == 0,
            "invalid state accepted"
        );
    }
    for op in (1..=37).chain(100..=102) {
        ensure!(
            (engine.store)(op, 0, 0, out.as_mut_ptr(), 1) == 0,
            "statement truncated"
        );
    }
    Ok(fields.len())
}

fn scheduled() -> usize {
    use crate::backend::desktop::{event_frame, original_frame};
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let mut checks = 0;
    for offset in [
        0,
        1,
        2,
        1_000_000,
        9_000_001,
        32_999_998,
        32_999_999,
        33_000_000,
        33_000_001,
        36_000_000,
        1_000_000_000,
    ] {
        let now = start + Duration::from_nanos(offset);
        for last in [None, Some(start), Some(start + Duration::from_millis(33))] {
            assert_eq!(event_frame(last, now), original_frame(last, now));
            checks += 1;
        }
    }
    checks
}

pub(super) fn compare() -> anyhow::Result<serde_json::Value> {
    Ok(
        json!({"wake_frames":scheduled(),"templates":templates()?,"migrations":migrations()?,"identity_transitions":identities()?}),
    )
}
