//! Compare production history entry points with the independent portable
//! implementation against separate SQLite :memory: databases. This module
//! is compiled only into the detached demo library.
use super::{
    Original,
    desktop::{Op, Terms},
    portable,
};
use crate::{
    archive::{Archive, Result},
    model::{Chat, Content, Delivery, Media, MentionRef, Message, Quoted, Reaction, ViewOnce},
};
use anyhow::{Context, ensure};
use serde_json::{Value, json};
use std::{hint::black_box, time::Instant};

const WORDS: &[&str] = &[
    "",
    "a",
    "ab",
    "base",
    "rare",
    "HELLO",
    "\"a\"",
    "100%",
    "%_",
    "_",
    "a%b",
    "a\\b",
    "\\",
    "A\nB",
    " \t ",
    "a\0b",
    "İx",
    "你好",
    "你好世界",
    "🧑‍💻",
    "ÜBER",
    "Москва",
    "ΣΣΣ",
    "ΔΟΣ",
    "' OR 1",
    "term OR other",
    "missing",
];
const RANKS: [Delivery; 7] = [
    Delivery::None,
    Delivery::Pending,
    Delivery::Sent,
    Delivery::Delivered,
    Delivery::Read,
    Delivery::Played,
    Delivery::Failed,
];

fn message(i: usize) -> Message {
    let text = if i == 0 {
        "rare"
    } else {
        WORDS[2 + i % (WORDS.len() - 3)]
    };
    let chat = if i % 4 == 3 { "group@g.us" } else { "chat" };
    Message {
        chat: chat.into(),
        id: format!("r{:04}", (i * 443) % 997),
        sender: "sender".into(),
        sender_name: (i.is_multiple_of(2)).then(|| "name".to_string()),
        from_me: i.is_multiple_of(3),
        timestamp: i as i64 / 9 - 12,
        content: Content::text(format!("base {text}")),
        status: if i.is_multiple_of(3) {
            RANKS[1 + (i / 3) % 6]
        } else {
            Delivery::None
        },
        delivered_at: None,
        read_at: None,
        quoted: (i.is_multiple_of(11)).then(|| Quoted {
            id: "q".into(),
            sender: "other".into(),
            sender_name: None,
            summary: "quote".into(),
            mentions: vec![],
        }),
        reactions: if i.is_multiple_of(5) {
            vec![Reaction {
                sender: "reactor".into(),
                from_me: false,
                emoji: "😀".into(),
                sent_at: 45,
            }]
        } else {
            vec![]
        },
        edited: i.is_multiple_of(2),
        mentions: if i.is_multiple_of(13) {
            vec![MentionRef {
                user: "user".into(),
                id: "id".into(),
            }]
        } else {
            vec![]
        },
        forwarded: i.is_multiple_of(17),
        thumbnail: (i.is_multiple_of(7)).then(|| vec![1, 2, 3, 4, 5]),
    }
}
fn empty() -> Result<Archive> {
    let a = Archive::in_memory()?;
    for name in ["chat", "group@g.us", "empty"] {
        let mut chat = Chat::new(name.into(), name.into());
        chat.unread = 42;
        a.upsert_chat(&chat)?;
    }
    Ok(a)
}

fn sample() -> anyhow::Result<(Original, Archive)> {
    let new = empty()?;
    let old = Original {
        connection: empty()?.connection,
    };
    let messages: Vec<_> = (0..420).map(message).collect();
    let rows = || {
        messages
            .iter()
            .enumerate()
            .map(|(i, m)| (m, (i % 7 != 0).then_some(&b"fixture"[..])))
    };
    ensure!(old.insert_messages(rows())? == new.insert_messages(rows())?);
    for db in [&new.connection, &old.connection] {
        db.execute(
            "DELETE FROM messages WHERE chat='chat' AND id=?1",
            [message(2).id],
        )?;
        db.execute("INSERT INTO messages(chat,id,sender,from_me,timestamp,content,reactions,mentions,quoted) VALUES ('chat','malformed','sender',0,1,'invalid json','?','?','?')",[])?;
    }
    Ok((old, new))
}

fn saved(db: &rusqlite::Connection) -> Result<Vec<Vec<rusqlite::types::Value>>> {
    // Includes raw attachment metadata, generated search text, timestamps,
    // thumbnails, quotes and the original serialized content bytes.
    let mut statement = db.prepare("SELECT rowid,* FROM messages ORDER BY rowid")?;
    let columns = statement.column_count();
    statement
        .query_map([], |r| {
            (0..columns).map(|i| r.get(i)).collect::<Result<Vec<_>>>()
        })?
        .collect()
}
fn replay() -> anyhow::Result<usize> {
    let old = Original {
        connection: empty()?.connection,
    };
    let new = empty()?;
    let mut rows: Vec<_> = (0..72).map(message).collect();
    let picture = |downloaded: bool| Content::Image {
        caption: Some("caption".into()),
        media: Media {
            mime: "image/png".into(),
            size: 120,
            width: Some(8),
            height: Some(8),
            path: downloaded.then(|| "synthetic/photo.png".into()),
            state: Default::default(),
        },
    };
    let mut count = 0;
    for pass in 0..6 {
        for (i, m) in rows.iter_mut().enumerate() {
            m.content = match i % 8 {
                0 if pass == 0 => Content::Revoked,
                1 if pass == 2 => Content::Revoked,
                2 => picture(pass == 0),
                3 => Content::ViewOnce {
                    what: ViewOnce::Photo,
                    opened: pass == 1,
                },
                4 if pass <= 1 => picture(true),
                _ => Content::text(format!("round {pass} # {i}")),
            };
            m.edited = (pass + i) % 3 == 0;
            m.status = RANKS[(pass + i) % 7];
            m.delivered_at = (pass % 2 == 0).then_some(pass as i64);
            m.read_at = (pass % 2 == 1).then_some(pass as i64);
            m.reactions = vec![Reaction {
                sender: format!("s{}", pass % 2),
                from_me: false,
                emoji: format!("r{pass}"),
                sent_at: [5, 0, 3, 7, 9, 6][pass],
            }];
            if pass != 0 {
                m.thumbnail = None;
                m.quoted = None;
                m.mentions.clear();
                m.sender_name = None;
            }
        }
        let raw = (pass % 3 == 0).then_some(&b"fixture"[..]);
        if pass % 2 == 0 {
            let batch = || rows.iter().map(|m| (m, raw));
            ensure!(old.insert_messages(batch())? == new.insert_messages(batch())?);
        } else {
            for m in &rows {
                old.insert_message(m, raw)?;
                new.insert_message(m, raw)?;
            }
        }
        ensure!(
            saved(&old.connection)? == saved(&new.connection)? && old.chats()? == new.chats()?,
            "replay pass {pass}"
        );
        count += rows.len();
    }
    let before = saved(&new.connection)?;
    let chats = new.chats()?;
    for db in [&old.connection, &new.connection] {
        db.execute_batch("CREATE TEMP TRIGGER reject_insert BEFORE INSERT ON messages WHEN NEW.id='reject' BEGIN SELECT RAISE(ABORT,'injected'); END;")?;
    }
    rows[0].id = "extra".into();
    rows[0].timestamp = 10000;
    rows[1].id = "reject".into();
    let batch = || rows.iter().map(|m| (m, None));
    ensure!(old.insert_messages(batch()).is_err() && new.insert_messages(batch()).is_err());
    ensure!(
        before == saved(&new.connection)?
            && before == saved(&old.connection)?
            && new.chats()? == chats
            && old.chats()? == chats,
        "failed batch leaked a partial write"
    );
    Ok(count + 1)
}

fn check_terms() -> anyhow::Result<usize> {
    let mut cases = 0;
    for a in WORDS {
        for b in WORDS {
            for c in ["", "\"%_\\", "Σ", "İ", "\0"] {
                let needle = format!("{a}{c}{b}");
                let terms = Terms::new(&needle)?;
                let ([first, second], phrase) = portable::search_terms(&needle);
                ensure!(
                    terms.values()? == (first.as_str(), second.as_str(), phrase.as_deref()),
                    "bound search terms #{cases}"
                );
                cases += 1;
            }
        }
    }
    Ok(cases)
}

fn plans(a: &Archive) -> anyhow::Result<Vec<String>> {
    let mut indexes = Vec::new();
    for (kind, flags, limit, index) in [
        (Op::Advancing, 4, 0, "messages_outgoing_status"),
        (Op::Advance, 4, 0, "messages_outgoing_status"),
        (Op::Search, 1, 257, "message_search"),
        (Op::Search, 1, 64, "messages_by_global_time"),
        (Op::Window, 0, 0, "messages_by_window"),
        (Op::Older, 0, 0, "messages_by_time"),
    ] {
        let sql = a
            .query(kind, flags, limit, None)?
            .0
            .context("missing query")?
            .expanded_sql()
            .context("missing SQL")?;
        let mut statement = a.connection.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        let details = statement
            .query_map([], |r| r.get::<_, String>(3))?
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            details.iter().any(|d| d.contains(index)),
            "expected {index}, got {details:?}"
        );
        indexes.push(index.to_owned());
    }
    let engine = super::engine()?;
    let mut bytes = [0u8; 768];
    for (op, flags, limit, found) in [
        (0, 0, 0, u64::MAX),
        (10, 7, 0, u64::MAX),
        (7, 4, 2, u64::MAX),
        (7, 1, 5, 6),
        (7, 0, 6, 4),
        (22, 1, 0, u64::MAX),
    ] {
        ensure!(
            (engine.history_query)(op, flags, limit, found, bytes.as_mut_ptr(), bytes.len()) == 0,
            "accepted malformed query"
        );
    }
    for op in 1..=33 {
        let flags = if op == 28 { 3 } else { 0 };
        let n = (engine.history_query)(op, flags, 0, u64::MAX, bytes.as_mut_ptr(), 1);
        ensure!(n == 0, "truncated statement {op}");
    }
    Ok(indexes)
}

fn compare_history(old: &Original, new: &Archive) -> anyhow::Result<usize> {
    let mut count = 0usize;
    macro_rules! compare {
        ($name:ident($($arg:expr),*)) => {{
            let a=old.$name($($arg),*)?;
            let b=new.$name($($arg),*)?;
            ensure!(a==b,"{} mismatch at case {count}",stringify!($name));
            count+=1;
        }};
    }
    compare!(chats());
    for chat in ["chat", "group@g.us", "empty", "absent", "' OR 1"] {
        compare!(chat(chat));
        compare!(oldest(chat));
        compare!(message(chat, "malformed"));
        compare!(history_unread(chat, 99));
        for i in [0, 1, 2, 3, 12, 79, 121, 178, 289, 419] {
            let msg = message(i);
            let key = (msg.timestamp, msg.id.as_str());
            compare!(message(chat, &msg.id));
            for n in [0, 1, 5, 12, 40] {
                compare!(messages(chat, Some(key), n));
                compare!(message_window(chat, Some(key), n));
                compare!(messages_after(chat, key, n));
                compare!(messages_range(chat, key.0 - 2, key, n));
            }
        }
        compare!(messages(chat, None, 500));
        compare!(message_window(chat, None, 500));
    }
    for q in WORDS {
        for n in [0, 1, 8, 256, 257] {
            compare!(search_messages(q, n));
            for day in [None, Some((-5, 12)), Some((2, 2)), Some((17, -4))] {
                compare!(search_chat_messages("chat", q, day, n));
            }
        }
    }
    // Pending, delivered, failed and replay orderings for both our own and
    // other messages. The raw payload remains unavailable to the planner.
    compare!(fail_interrupted_sends());
    for i in 0..72 {
        let m = message(i);
        compare!(retry_failed(&m.chat, &m.id));
        compare!(retry_failed(&m.chat, &m.id));
        for j in 0..7 {
            let status = RANKS[(i + j * 3) % 7];
            compare!(set_status(&m.chat, &m.id, status, 100 + j as i64));
            compare!(message(&m.chat, &m.id));
        }
    }
    for status in RANKS {
        for time in [-12, 2, 35] {
            compare!(advance_statuses("chat", time, status, 120));
        }
        compare!(messages("chat", None, 500));
    }
    for chat in ["chat", "group@g.us", "empty", "absent"] {
        compare!(set_unread(chat, 45));
        compare!(bump_unread(chat));
        for i in [2, 8, 124, 205, 307, 419] {
            let m = message(i);
            compare!(mark_read_to(chat, &m.id));
            compare!(read_through(chat));
            compare!(chat(chat));
            compare!(mark_read_through(chat, m.timestamp - 1));
            compare!(queue_read_sync(chat));
            compare!(pending_reads());
            compare!(finish_read_sync(chat, m.timestamp - 2));
            compare!(pending_reads());
            compare!(history_unread(chat, 150));
            compare!(unread_incoming(chat, 18));
            compare!(finish_read_sync(chat, m.timestamp + 1));
            compare!(pending_reads());
        }
        compare!(mark_read(chat));
        compare!(read_through(chat));
        compare!(chat(chat));
    }
    compare!(chats());
    for db in [&old.connection, &new.connection] {
        db.execute(
            "UPDATE chats SET read_through='malformed' WHERE id='empty'",
            [],
        )?;
    }
    ensure!(old.history_unread("empty", 7).is_err() && new.history_unread("empty", 7).is_err());
    Ok(count + 1)
}

fn group_rows(db: &rusqlite::Connection) -> Result<String> {
    db.query_row("SELECT json_group_array(json_array(chat,id,recipient,expected,status,delivered_at,read_at,played_at)) FROM (SELECT * FROM group_receipts ORDER BY chat,id,recipient)",[],|r|r.get(0))
}
fn check_groups() -> anyhow::Result<usize> {
    let (old, new) = sample()?;
    let group = "group@g.us";
    let recipients = ["a@lid".to_owned(), "beta".to_owned(), "a@lid".to_owned()];
    let mut checks = 0;
    let same = || -> anyhow::Result<()> {
        ensure!(
            group_rows(&old.connection)? == group_rows(&new.connection)?,
            "group receipt rows diverged"
        );
        Ok(())
    };
    for id in ["absent", &message(7).id] {
        let a = old.snapshot_group_recipients(group, id, &recipients);
        let b = new.snapshot_group_recipients(group, id, &recipients);
        ensure!(
            matches!(a, Err(rusqlite::Error::QueryReturnedNoRows))
                && matches!(b, Err(rusqlite::Error::QueryReturnedNoRows))
        );
        same()?;
        checks += 1;
    }
    for k in 0..20 {
        let id = message(k * 12 + 3).id;
        // Exercise unknown recipients, late snapshots, out-of-order updates,
        // tied receipt clocks, duplicate audience entries and alias merges.
        for step in 0..14 {
            if step == k % 4 && k != 0 {
                old.snapshot_group_recipients(group, &id, &recipients)?;
                new.snapshot_group_recipients(group, &id, &recipients)?;
            }
            if step == 8 {
                old.merge_group_recipient("a@lid", "alpha")?;
                new.merge_group_recipient("a@lid", "alpha")?;
            }
            let who = ["alpha", "a@lid", "beta", "unknown", "beta", "alpha"][step % 6];
            let status = RANKS[(k + step * 3) % 7];
            let at = 200 - ((k * step % 11) as i64);
            let a = old.group_receipt(group, &id, who, status, at)?;
            let b = new.group_receipt(group, &id, who, status, at)?;
            ensure!(
                a == b && old.message(group, &id)? == new.message(group, &id)?,
                "group {k} step {step}"
            );
            same()?;
            checks += 1;
        }
    }
    // An interrupted update must roll back both recipient and message state.
    let id = message(243).id;
    let one = ["only".to_owned()];
    old.snapshot_group_recipients(group, &id, &one)?;
    new.snapshot_group_recipients(group, &id, &one)?;
    for db in [&old.connection, &new.connection] {
        db.execute_batch(
            "UPDATE messages SET status=2 WHERE from_me=1;
            CREATE TEMP TRIGGER interrupt_receipt BEFORE UPDATE OF status ON messages
            BEGIN SELECT RAISE(ABORT,'fixture interruption'); END;",
        )?;
    }
    let before = group_rows(&new.connection)?;
    ensure!(
        old.group_receipt(group, &id, "only", Delivery::Played, 55)
            .is_err()
    );
    ensure!(
        new.group_receipt(group, &id, "only", Delivery::Played, 55)
            .is_err()
    );
    same()?;
    ensure!(before == group_rows(&new.connection)?);
    Ok(checks + 1)
}

fn timed<T>(mut f: impl FnMut() -> Result<T>, n: u32) -> Result<u64> {
    let start = Instant::now();
    for _ in 0..n {
        black_box(f()?);
    }
    Ok((start.elapsed().as_nanos() / u128::from(n)) as u64)
}

fn measurements(old: &Original, new: &Archive) -> Result<Value> {
    let mut data = json!({});
    let id = message(333).id;
    macro_rules! pair {
        ($label:literal, $n:expr, $method:ident($($arg:expr),*))=>{{
            let mut samples=[Vec::new(),Vec::new()];
            for i in 0..12{
                for side in [i%2,1-i%2]{
                    let elapsed=if side==0{timed(||old.$method($($arg),*),$n)?}
                        else{timed(||new.$method($($arg),*),$n)?};
                    if i!=0{samples[side].push(elapsed)}
                }
            }
            let mut sorted=samples.clone();
            for v in &mut sorted{v.sort_unstable()}
            data[$label]=json!({"calls":$n,"rust_ns":samples[0],"blood_ns":samples[1],"median_ns":[sorted[0][5],sorted[1][5]]});
        }}
    }
    pair!("oldest", 100, oldest("chat"));
    pair!("single", 100, message("chat", &id));
    pair!("page", 20, messages("chat", None, 40));
    pair!("range", 20, messages_range("chat", 0, (25, &id), 40));
    pair!("recent", 5, search_messages("base", 12));
    pair!("older", 10, search_messages("rare", 12));
    pair!(
        "scope",
        10,
        search_chat_messages("chat", "base", Some((-3, 8)), 10)
    );
    pair!("unread", 100, history_unread("chat", 20));
    pair!("status", 100, set_status("chat", &id, Delivery::Read, 9));
    let replay: Vec<_> = (0..32).map(message).collect();
    pair!(
        "batch",
        2,
        insert_messages(replay.iter().map(|m| (m, None)))
    );
    // Use fresh, already migrated connections for every comparison.
    // Seed the duplicate histories outside the timing interval. Never
    // benchmark a merge by replaying the same completed identity move.
    for name in ["existing_schema", "identity_merge"] {
        let mut samples = [Vec::new(), Vec::new()];
        for i in 0..12 {
            for side in [i % 2, 1 - i % 2] {
                let db = Archive::in_memory()?.connection;
                let start;
                let db = if name == "existing_schema" {
                    start = Instant::now();
                    if side == 0 {
                        Original::prepare(db)?.connection
                    } else {
                        Archive::prepare(db)?.connection
                    }
                } else {
                    super::catalog_checks::seed(&db, 7)?;
                    start = Instant::now();
                    if side == 0 {
                        let a = Original { connection: db };
                        a.put_lid("55", "10")?;
                        a.connection
                    } else {
                        let a = Archive { connection: db };
                        a.put_lid("55", "10")?;
                        a.connection
                    }
                };
                let elapsed = start.elapsed().as_nanos() as u64;
                drop(db);
                if i != 0 {
                    samples[side].push(elapsed)
                }
            }
        }
        let mut sorted = samples.clone();
        for values in &mut sorted {
            values.sort_unstable()
        }
        data[name] = json!({"calls":1,"rust_ns":samples[0],"blood_ns":samples[1],"median_ns":[sorted[0][5],sorted[1][5]]});
    }
    pair!("identity_replay", 10, put_lid("55", "10"));
    pair!("pending_aliases", 25, pending_lid_merges());
    Ok(data)
}

// Exercise the same synchronous ABI from independent worker threads. None
// of the connections, prepared statements or scratch buffers are shared.
fn workers() -> anyhow::Result<usize> {
    std::thread::scope(|scope| -> anyhow::Result<usize> {
        let mut tasks = Vec::new();
        for i in 0..4 {
            tasks.push(scope.spawn(move || -> anyhow::Result<()> {
                let archive = empty()?;
                for n in 0..32 {
                    let mut row = message(i * 100 + n);
                    row.content = Content::text(format!("worker{i} replay {n}"));
                    archive.insert_message(&row, None)?;
                    ensure!(archive.message(&row.chat, &row.id)? == Some(row));
                }
                for candidate in 0..4 {
                    let rows = archive.search_messages(&format!("worker{candidate}"), 32)?;
                    ensure!(rows.len() == if candidate == i { 32 } else { 0 });
                }
                Ok(())
            }));
        }
        for task in tasks {
            task.join()
                .map_err(|_| anyhow::anyhow!("history thread panicked"))??;
        }
        Ok(4 * (32 + 4))
    })
}

pub fn compare() -> anyhow::Result<Value> {
    ensure!(
        crate::desktop_text::current().is_none(),
        "worker checks must run without a text renderer"
    );
    let isolated = workers()?;
    let catalog = super::catalog_checks::compare()?;
    let (old, new) = sample()?;
    let terms = check_terms()?;
    let indexes = plans(&new)?;
    let writes = replay()?;
    let groups = check_groups()?;
    let checks = compare_history(&old, &new)?;
    let timings = measurements(&old, &new)?;
    Ok(
        json!({"catalog":catalog,"term_comparisons":terms,"history_comparisons":checks,"worker_comparisons":isolated,"group_comparisons":groups,"replay_comparisons":writes,"indexes":indexes,"timing":timings}),
    )
}
