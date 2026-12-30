//! Replay synthetic events against a detached host. No worker, identity,
//! archive or network is involved, even for the simulated phone responses.
use super::*;
use crate::backend::Event;
use crate::model::{Action, Chat, Content, Delivery};
use crate::paths::AppDirs;
use crate::settings::Settings;

const CHAT: &str = "local-history";

fn transitions() {
    // Every combination of the nine persistent flags, including those
    // encountered when a page, search jump and alias replacement overlap.
    for mask in 0..512_u64 {
        let mut state = std::array::from_fn(|i| (mask >> i) & 1);
        state[9] = mask % 8;
        let limit = (6 * 2_u64.pow(state[9] as u32)).min(600);
        for f in 0..4 {
            for op in [Op::Sync, Op::Jump] {
                step(op, f, 0, &mut { state });
            }
            for age in [0, limit - 1, limit, limit + 1, u64::MAX] {
                step(Op::Phone, f, age, &mut { state });
            }
        }
        for f in 0..2 {
            for op in [Op::Older, Op::Reopen, Op::Failed, Op::Answered] {
                step(op, f, 0, &mut { state });
            }
        }
        for op in [Op::Visit, Op::Evict, Op::Replace] {
            step(op, 0, 0, &mut { state });
        }
        for bits in 0..64 {
            step(Op::Admit, (bits & 7) | ((bits & 56) << 2), 0, &mut {
                state
            });
        }
        for bits in 0..2048 {
            step(Op::Settle, (bits & 31) | ((bits & 2016) << 3), 0, &mut {
                state
            });
        }
    }
}

fn permutations() {
    // An older page duplicates a row already on screen and contains two
    // copies of a previously unseen row. A live page instead replaces
    // the first match and keeps the last version in each new slot.
    let rows = [0, 10, 0, 1, 20, 0, 1, 20, 0, 3, 10, 0, 0, 10, 0, 3, 10, 0];
    for (mode, expected) in [(1, vec![3, 5, 0, 1, 2]), (0, vec![4, 5, 1, 2])] {
        let mut slots = vec![0, 1, 2];
        let plan = merge::projection(mode, 3, &rows);
        merge::arrange(&mut slots, vec![3, 4, 5], &plan);
        assert_eq!(slots, expected);
    }
    assert_eq!(merge::projection(0, 0, &[]), [u64::MAX, 512, 0]);
    let mut seed = 1729_u64;
    let mut pick = |n| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 17) % n
    };
    for batch in 0..2048 {
        let old = pick(35) as usize;
        let count = old + pick(20) as usize;
        let mode = (batch % 3) | ((batch & 1) << 2);
        let mut rows = Vec::new();
        let anchor = pick(count as u64 + 1);
        let gap = pick(count as u64 + 1);
        for _ in 0..count {
            let id = pick(count as u64);
            let timestamp = match pick(10) {
                0 => i64::MIN,
                1 => i64::MAX,
                value => value as i64 - 5,
            };
            let flags = pick(4) | (u64::from(id == gap) << 2) | (u64::from(id == anchor) << 3);
            rows.extend([id, (timestamp as u64) ^ (1 << 63), flags]);
        }
        let plan = merge::projection(mode, old, &rows);
        assert_eq!(
            plan,
            standalone::schedule(mode, old, &rows),
            "permutation {batch}"
        );
    }
    let rows: Vec<_> = (0..10_000).flat_map(|i| [i, i / 2, 0]).collect();
    let order = merge::projection(1, 8000, &rows);
    assert_eq!(order[2], 10_000);
    assert_eq!(order.len(), 3, "already ordered page needs no swaps");
}

fn row(i: i64) -> Message {
    Message {
        id: i.to_string(),
        chat: CHAT.into(),
        sender: CHAT.into(),
        timestamp: i,
        sender_name: None,
        from_me: false,
        content: Content::text(format!("row {i}")),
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

fn page(range: std::ops::Range<i64>, older: bool, requested: bool, complete: bool) -> Event {
    Event::Messages {
        chat: CHAT.into(),
        messages: range.map(row).collect(),
        older,
        requested,
        complete,
    }
}

fn replay(root: &std::path::Path) {
    let dirs = AppDirs::under(&root.join("paging"));
    dirs.ensure().expect("offline paging fixture");
    let (mut app, events) = App::headless(dirs, Settings::default());
    app.backend.record_demo_commands();
    let push = |app: &mut App, event| {
        events.send(event).unwrap();
        app.handle_events();
    };
    let take = |app: &App| app.backend.take_demo_commands();
    let until = |app: &App, target: &str, cursor: i64| {
        assert!(
            matches!(&*take(app),[Command::LoadUntil{chat,id,before:(time,first)}]
            if chat==CHAT&&id==target&&*time==cursor&&first==&cursor.to_string())
        );
    };
    push(&mut app, page(8..12, false, false, false));
    assert!(!app.conversations.contains_key(CHAT));
    let mut chat = Chat::new(CHAT.into(), "Fixture".into());
    app.chats.push(chat.clone());
    app.open_chat = Some(CHAT.into());
    app.ensure_loaded(CHAT);
    app.ensure_loaded(CHAT);
    assert!(matches!(
        &*take(&app),
        [Command::LoadChat { before: None, .. }]
    ));
    push(&mut app, page(12..13, false, false, false));
    assert!(app.conversations[CHAT].loading_initial);
    push(
        &mut app,
        Event::ChatLoadFailed {
            chat: CHAT.into(),
            initial: true,
            error: "fixture".into(),
        },
    );
    app.ensure_loaded(CHAT);
    assert!(matches!(
        &*take(&app),
        [Command::LoadChat { before: None, .. }]
    ));
    push(&mut app, page(8..12, false, true, false));
    assert!(!app.conversations[CHAT].loading_initial);
    assert_eq!(app.conversations[CHAT].messages.len(), 5);

    let ctx = egui::Context::default();
    app.apply(Action::ScrollTo("0".into()), &ctx);
    until(&app, "0", 8);
    app.load_older(CHAT);
    assert!(take(&app).is_empty());
    push(&mut app, page(4..9, true, true, false));
    until(&app, "0", 4);
    push(&mut app, page(0..4, true, true, true));
    assert!(take(&app).is_empty());
    assert_eq!(app.conversations[CHAT].messages.len(), 13);
    assert!(!app.conversations[CHAT].loading_older);

    // Keep a reply target and one transfer. The gap cursor must track the
    // incoming boundary, not the older row kept for the composer.
    app.scroll_anchor = None;
    app.reply_to = Some("1".into());
    let c = app.conversations.get_mut(CHAT).unwrap();
    c.message_mut("2").unwrap().status = Delivery::Pending;
    c.replace_history();
    app.ensure_loaded(CHAT);
    take(&app);
    push(&mut app, page(10..13, false, true, false));
    until(&app, "1", 10);
    let c = &app.conversations[CHAT];
    assert_eq!(
        c.messages.iter().map(|m| m.timestamp).collect::<Vec<_>>(),
        [1, 2, 10, 11, 12]
    );
    push(&mut app, page(5..10, true, true, false));
    until(&app, "1", 5);
    push(&mut app, page(1..5, true, true, false));
    assert!(take(&app).is_empty());
    assert!(app.conversations[CHAT].fill_gap_to.is_none());
    assert_eq!(
        app.conversations[CHAT].message("2").unwrap().status,
        Delivery::Pending
    );

    app.load_older(CHAT);
    assert!(matches!(
        &*take(&app),
        [Command::LoadChat {
            before: Some((1, _)),
            ..
        }]
    ));
    push(
        &mut app,
        Event::ChatLoadFailed {
            chat: CHAT.into(),
            initial: false,
            error: "fixture".into(),
        },
    );
    assert!(!app.conversations[CHAT].loading_older);
    app.scroll_anchor = None;
    app.reply_to = None;
    app.conversations.insert(
        CHAT.into(),
        Conversation {
            complete: true,
            requested: true,
            ..Default::default()
        },
    );
    app.retry_empty(CHAT);
    assert!(take(&app).is_empty());
    app.link = LinkStatus::Connected;
    chat.started_here = true;
    app.handle_chat_updated(chat.clone());
    app.retry_empty(CHAT);
    assert!(app.conversations[CHAT].phone_exhausted);
    chat.started_here = false;
    app.handle_chat_updated(chat);
    app.retry_empty(CHAT);
    app.load_older(CHAT);
    assert!(matches!(&*take(&app), [Command::FetchOlder(_)]));
    push(
        &mut app,
        Event::OlderFetched {
            chat: CHAT.into(),
            more: true,
        },
    );
    assert_eq!(app.conversations[CHAT].phone_misses, 1);
    app.fetch_older(CHAT);
    assert!(take(&app).is_empty());
    app.load_older(CHAT);
    assert!(matches!(
        &*take(&app),
        [Command::LoadChat { before: None, .. }]
    ));
    push(&mut app, page(0..1, true, true, true));
    push(
        &mut app,
        Event::OlderFetched {
            chat: CHAT.into(),
            more: false,
        },
    );
    assert_eq!(app.conversations[CHAT].phone_misses, 0);
    assert!(app.conversations[CHAT].phone_exhausted);
    app.shutdown();
}

#[cfg(feature = "demo")]
impl App {
    /// Dedicated detached fixture, invoked only from the Blood demo library.
    pub fn verify_paging(root: &std::path::Path) {
        assert!(current().is_some());
        transitions();
        permutations();
        replay(root);
    }
}

#[test]
fn detached_paging_lifecycle() {
    let root = tempfile::tempdir().unwrap();
    transitions();
    permutations();
    replay(root.path());
}
