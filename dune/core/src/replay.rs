//! Offline event playback. No platform commands are applied to AppKit,
//! nothing is submitted, and the worker is detached.
use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, Rect};
use whatsapp::{
    app::App,
    model::Action,
    paths::AppDirs,
    settings::Settings,
    ui::{
        self,
        conversation::{bubble_id, host::ConversationLayout},
    },
};

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn frame(app: &mut App, ctx: &Context, events: Vec<Event>) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(860., 720.))),
        events,
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        app.background_frame(ctx);
        app.frame_ui(ui);
    });
    output.textures_delta.clear();
    output
}

fn click(app: &mut App, ctx: &Context, pos: Pos2, button: PointerButton) {
    let event = |pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(app, ctx, vec![Event::PointerMoved(pos), event(true)]);
    frame(app, ctx, vec![event(false)]);
}

pub fn verify(layout: ConversationLayout, dir: &std::path::Path) {
    let dirs = AppDirs::under(&dir.join("replay"));
    dirs.ensure().expect("isolated replay directory");
    let (mut app, _events) = App::headless(dirs, Settings::default());
    whatsapp::demo::populate(&mut app);
    app.sidebar_visible = false;
    let ctx = Context::default();
    app.attach(&ctx);
    ui::host_regions(&ctx, ui::Hosted::Conversation(layout));
    for _ in 0..8 {
        frame(&mut app, &ctx, vec![]);
    }
    let chat = app.open_chat.clone().unwrap();
    let id = bubble_id(&chat, "ada-link");
    let rect = ctx.read_response(id).expect("visible sample link").rect;
    let card = rect.left_top() + egui::vec2(rect.width() / 2., 40.);
    click(&mut app, &ctx, card, PointerButton::Secondary);
    assert!(egui::Popup::is_id_open(&ctx, id.with("popup")));
    frame(&mut app, &ctx, vec![]);
    let output = frame(&mut app, &ctx, vec![]);
    let reply = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "Reply" => {
                Some(text.pos + text.galley.size() / 2.)
            }
            _ => None,
        })
        .expect("visible reply control");
    click(&mut app, &ctx, reply, PointerButton::Primary);
    frame(&mut app, &ctx, vec![]);
    assert_eq!(app.reply_to.as_deref(), Some("ada-link"));
    frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);
    assert!(app.reply_to.is_none());
    app.actions.push(Action::Edit("ada-link".into()));
    frame(&mut app, &ctx, vec![]);
    frame(&mut app, &ctx, vec![]);
    assert!(app.editing.is_some() && !app.composer.is_empty());
    frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);
    assert!(app.editing.is_none() && app.composer.is_empty());

    app.focus_composer = true;
    frame(&mut app, &ctx, vec![]);
    frame(&mut app, &ctx, vec![Event::Text(":".into())]);
    frame(&mut app, &ctx, vec![Event::Text("gri".into())]);
    frame(&mut app, &ctx, vec![]);
    assert_eq!(app.emoji_start, Some(0));
    frame(&mut app, &ctx, vec![key(Key::ArrowDown, Modifiers::NONE)]);
    assert_eq!(app.emoji_selected, 1);
    frame(&mut app, &ctx, vec![key(Key::Tab, Modifiers::NONE)]);
    frame(&mut app, &ctx, vec![]);
    assert!(app.emoji_start.is_none() && !app.composer.contains(':'));
    assert_eq!(app.settings.recent_emoji.first(), Some(&app.composer));
    frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::SHIFT)]);
    assert!(app.composer.ends_with('\n'));
    frame(&mut app, &ctx, vec![Event::Text("continued".into())]);
    assert!(app.composer.ends_with("\ncontinued"));
    app.shutdown();
}

// Exercise the same Blood policy and path gate as a desktop drop, without
// opening a pasteboard, attaching a worker or submitting the composer.
pub fn verify_drops(policy: extern "C" fn(u32, *mut u8, usize) -> u64, dir: &std::path::Path) {
    use super::events::dropped_files;
    use whatsapp::app::Pending;
    let dirs = AppDirs::under(&dir.join("drops"));
    dirs.ensure().expect("isolated drop directory");
    let (mut app, _events) = App::headless(dirs, Settings::default());
    whatsapp::demo::populate(&mut app);
    let ctx = Context::default();
    app.attach(&ctx);
    let paths = (0..40)
        .map(|ix| {
            let file = dir.join(format!("test drop {ix} 😊.txt"));
            std::fs::write(&file, "test").unwrap();
            file
        })
        .collect::<Vec<_>>();
    let mut files = serde_json::json!(paths);
    let input = files.as_array_mut().unwrap();
    input.push(serde_json::json!(dir));
    input.push(serde_json::json!("relative-path"));
    input.push(serde_json::json!(dir.join("missing")));
    app.composer = "draft".into();
    let chat = app.open_chat.take().unwrap();
    dropped_files(&mut app, policy, true, &files);
    assert!(app.toasts.is_empty() && app.actions.is_empty());
    dropped_files(&mut app, policy, false, &files);
    assert_eq!(app.toasts.pop().unwrap().message, "Open a chat first");
    app.open_chat = Some(chat.clone());
    app.editing = Some("ada-link".into());
    dropped_files(&mut app, policy, false, &files);
    assert_eq!(
        app.toasts.pop().unwrap().message,
        "Finish editing before adding attachments"
    );
    assert_eq!(app.editing.take().as_deref(), Some("ada-link"));
    app.chat_mut(&chat).unwrap().read_only = true;
    dropped_files(&mut app, policy, false, &files);
    assert_eq!(
        app.toasts.pop().unwrap().message,
        "Only admins can send messages"
    );
    assert!(app.actions.is_empty() && app.pending.is_empty());
    assert_eq!(app.composer, "draft");
    app.chat_mut(&chat).unwrap().read_only = false;
    app.reply_to = Some("ada-link".into());
    dropped_files(&mut app, policy, false, &files);
    assert!(matches!(&app.actions[..],[Action::SendFiles(batch)] if batch == &paths));
    frame(&mut app, &ctx, vec![]);
    assert!(app.reply_to.is_none());
    assert_eq!(app.composer, "draft");
    assert_eq!(app.pending.len(), paths.len());
    for (item, path) in app.pending.iter().zip(&paths) {
        assert!(matches!(item, Pending::File(file) if file == path));
    }
    app.shutdown();
}

/// Run the real selection plugin, offscreen row replay and copy hook. The
/// platform output is inspected in memory and never applied to a clipboard.
pub fn verify_copy(layout: ConversationLayout, dir: &std::path::Path) {
    fn sweep(regions: ui::Hosted, dirs: AppDirs, full: bool, prepend: bool) -> String {
        dirs.ensure().expect("isolated copy replay");
        let (mut app, _events) = App::headless(dirs, Settings::default());
        whatsapp::demo::populate(&mut app);
        whatsapp::demo::long_history(&mut app, 160);
        let chat = app.open_chat.as_ref().unwrap().clone();
        for (i, message) in app
            .conversations
            .get_mut(&chat)
            .unwrap()
            .messages
            .iter_mut()
            .enumerate()
        {
            message.timestamp = 1_800_000_000 + i as i64 * 60;
        }
        app.sidebar_visible = false;
        let ctx = Context::default();
        app.attach(&ctx);
        ui::host_regions(&ctx, regions);
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("full-message-layout"), full));
        for _ in 0..3 {
            frame(&mut app, &ctx, vec![]);
        }
        app.actions.push(Action::ScrollTo("long-80".into()));
        for _ in 0..3 {
            frame(&mut app, &ctx, vec![]);
        }
        let view = app.selection_view.lock().unwrap().unwrap();
        let body = app.conversations[&chat]
            .messages
            .iter()
            .find_map(|message| {
                let key = bubble_id(&chat, &message.id).with("body");
                ctx.data(|d| d.get_temp::<Rect>(key))
                    .filter(|r| view.contains_rect(*r))
            })
            .expect("visible sample body");
        let from = body.left_top() + egui::vec2(4., 3.);
        let below = egui::pos2(view.center().x, view.bottom() + 500.);
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut frames = vec![
            vec![Event::PointerMoved(from), press(from, true)],
            vec![Event::PointerMoved(below), Event::PointerGone],
        ];
        frames.extend((0..14).map(|_| vec![Event::PointerMoved(below)]));
        frames.extend([vec![press(below, false)], vec![Event::Copy], vec![]]);
        let mut copied = None;
        for (step, events) in frames.into_iter().enumerate() {
            if prepend && step == 2 {
                // A page arriving during a drag must preserve the original
                // text selection endpoints, even as the row indexes shift.
                let conversation = app.conversations.get_mut(&chat).unwrap();
                let mut earlier = conversation.messages[0].clone();
                earlier.id = "earlier-during-drag".into();
                earlier.timestamp -= 60;
                earlier.content = whatsapp::model::Content::text("earlier page");
                conversation.messages.insert(0, earlier);
            }
            let output = frame(&mut app, &ctx, events);
            if !full {
                let count = ctx
                    .data(|d| d.get_temp::<usize>(egui::Id::new("message-layout-count")))
                    .unwrap();
                assert!(count < 50, "selection should replay cached rows");
                assert_eq!(
                    app.copy_rows.lock().unwrap().len(),
                    160 + usize::from(prepend && step >= 2)
                );
            }
            for cmd in output.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = cmd {
                    copied = Some(text);
                }
            }
        }
        app.shutdown();
        copied.expect("selection produced copy output")
    }
    for (mode, regions, prepend) in [
        ("pane", ui::Hosted::Conversation(layout), false),
        ("full-window", ui::Hosted::None, false),
        ("during-prepend", ui::Hosted::Conversation(layout), true),
    ] {
        let cached = sweep(
            regions,
            AppDirs::under(&dir.join(mode).join("cached")),
            false,
            prepend,
        );
        let full = sweep(
            regions,
            AppDirs::under(&dir.join(mode).join("full")),
            true,
            prepend,
        );
        assert!(cached.starts_with('[') && cached.matches("] ").count() >= 2);
        assert!(cached == full, "selection changed with cached glyphs");
    }
}
/// Exercise picker focus, keyboard navigation and a local edit without
/// pressing a submit key, touching a clipboard or crossing the worker API.
pub fn verify_picker(layout: ConversationLayout, dir: &std::path::Path) {
    use whatsapp::model::PickerTab;
    let dirs = AppDirs::under(&dir.join("picker"));
    dirs.ensure().expect("isolated picker directory");
    let (mut app, _events) = App::headless(dirs, Settings::default());
    whatsapp::demo::populate(&mut app);
    let ctx = Context::default();
    app.attach(&ctx);
    ui::host_regions(&ctx, ui::Hosted::Conversation(layout));
    for _ in 0..5 {
        frame(&mut app, &ctx, vec![]);
    }
    app.actions.push(Action::TogglePicker(PickerTab::Emoji));
    for _ in 0..4 {
        frame(&mut app, &ctx, vec![]);
    }
    assert!(app.picker == Some(PickerTab::Emoji));
    frame(&mut app, &ctx, vec![Event::Text("heart".into())]);
    assert!(app.picker_search == "heart");
    frame(&mut app, &ctx, vec![key(Key::ArrowRight, Modifiers::NONE)]);
    assert_eq!(app.emoji_selected, 1);
    frame(&mut app, &ctx, vec![key(Key::ArrowLeft, Modifiers::NONE)]);
    assert_eq!(app.emoji_selected, 0);
    app.actions.push(Action::InsertEmoji("🧑🏽‍💻".into()));
    frame(&mut app, &ctx, vec![]);
    assert!(app.composer.contains("🧑🏽‍💻"));
    assert!(
        app.settings
            .recent_emoji
            .first()
            .is_some_and(|item| item == "🧑🏽‍💻")
    );
    app.actions.push(Action::ClosePicker);
    frame(&mut app, &ctx, vec![]);
    assert!(app.picker.is_none());
    whatsapp::composer::verify::run(&mut app);
    app.shutdown();
}
/// Observe measured geometry, not snapshots of implementation flags. Each
/// pass also checks Blood's decisions against the detached Cargo oracle.
pub fn verify_window(layout: ConversationLayout, dir: &std::path::Path) {
    use std::sync::Arc;
    use whatsapp::model::Content;
    whatsapp::history::verify::policies();
    App::verify_history_budget(&dir.join("budget"));
    for (variant, regions) in [
        ("embedded", ui::Hosted::Conversation(layout)),
        ("standalone", ui::Hosted::None),
    ] {
        let dirs = AppDirs::under(&dir.join("history").join(variant));
        dirs.ensure().expect("synthetic history directory");
        let (mut app, _events) = App::headless(dirs, Settings::default());
        whatsapp::demo::populate(&mut app);
        whatsapp::demo::long_history(&mut app, 240);
        let chat = app.open_chat.clone().unwrap();
        app.sidebar_visible = false;
        let ctx = Context::default();
        app.attach(&ctx);
        ui::host_regions(&ctx, regions);
        let render = |app: &mut App, width: f32| {
            for _ in 0..4 {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 720.))),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    app.background_frame(&ctx);
                    app.frame_ui(ui);
                });
                out.textures_delta.clear();
            }
        };
        let count = || {
            ctx.data(|data| data.get_temp::<usize>(egui::Id::new("message-layout-count")))
                .unwrap()
        };
        let body = |id: &str| {
            ctx.data(|data| data.get_temp::<Rect>(bubble_id(&chat, id).with("body")))
                .expect("visible row")
        };
        render(&mut app, 860.);
        assert!(count() < 50);
        app.actions.push(Action::ScrollTo("long-124".into()));
        render(&mut app, 860.);
        assert!(
            app.selection_view
                .lock()
                .unwrap()
                .unwrap()
                .intersects(body("long-124"))
        );
        assert!(app.scroll_anchor.is_none() && !app.at_bottom);
        let (anchor, _) = app.conversations[&chat].row_heights.anchor.clone().unwrap();
        let before = body(&anchor).top();
        let conversation = app.conversations.get_mut(&chat).unwrap();
        let mut older = conversation.messages[0].clone();
        older.id = "earlier".into();
        older.timestamp -= 60;
        older.content = Content::text("older\nhistory\narrived");
        conversation.messages.insert(0, older);
        render(&mut app, 860.);
        assert!(
            (body(&anchor).top() - before).abs() < 1.,
            "prepend moved the reader"
        );
        let conversation = app.conversations.get_mut(&chat).unwrap();
        assert!(conversation.row_heights.selection("long-1").is_some());
        conversation.message_mut("long-0").unwrap().content =
            Content::text("edited\ninto\na\nmuch\ntaller\nmessage");
        assert!(conversation.row_heights.selection("long-1").is_none());
        render(&mut app, 860.);
        assert!(
            (body(&anchor).top() - before).abs() < 1.,
            "edit moved the reader"
        );
        let snapshot = |app: &App| {
            Arc::clone(
                &app.conversations[&chat]
                    .row_heights
                    .selection("long-1")
                    .unwrap()
                    .transcript,
            )
        };
        let first = snapshot(&app);
        app.settings.names_from_contacts = !app.settings.names_from_contacts;
        render(&mut app, 860.);
        let second = snapshot(&app);
        assert!(!Arc::ptr_eq(&first, &second));
        render(&mut app, 665.);
        assert!(!Arc::ptr_eq(&second, &snapshot(&app)));
        assert!(
            (body(&anchor).top() - before).abs() < 1.,
            "reflow moved the reader"
        );
        assert!(count() < 50);
        let cached = body(&anchor);
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("full-message-layout"), true));
        render(&mut app, 665.);
        assert_eq!(count(), 241);
        assert!(body(&anchor) == cached, "full layout moved visible text");
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("full-message-layout"), false));
        app.actions.push(Action::ScrollToBottom);
        render(&mut app, 665.);
        assert!(app.at_bottom && count() < 50);
        app.shutdown();
    }
}
/// Only draw the clicked frames. Reading the queued actions before the app
/// loop handles them keeps playback, file opening and navigation detached.
pub fn media(layout: ConversationLayout, dir: &std::path::Path) {
    for (page, message, tag) in [
        ("inline-video", "demo-inline-video", "video"),
        ("facebook-video", "demo-facebook", "tiktok"),
        ("tiktok-photos", "demo-tiktok", "tiktok"),
    ] {
        let dirs = AppDirs::under(&dir.join(page));
        dirs.ensure().unwrap();
        let (mut app, _events) = App::headless(dirs, Settings::default());
        whatsapp::demo::populate(&mut app);
        whatsapp::demo::apply_flags(&mut app, Some(page));
        let ctx = Context::default();
        app.attach(&ctx);
        app.sidebar_visible = false;
        ui::host_regions(&ctx, ui::Hosted::Conversation(layout));
        for _ in 0..4 {
            frame(&mut app, &ctx, vec![]);
        }
        let id = bubble_id(app.open_chat.as_deref().unwrap(), message).with(tag);
        let rect = ctx
            .data(|d| d.get_temp::<Rect>(id))
            .expect("media card geometry");
        let mut hit = |pos| {
            app.actions.clear();
            for pressed in [true, false] {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(860., 720.))),
                    events: vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            pressed,
                            button: PointerButton::Primary,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| ui::show(&mut app, ui));
                output.textures_delta.clear();
            }
            std::mem::take(&mut app.actions)
        };
        let first = hit(rect.center());
        match page {
            "inline-video" => assert!(matches!(first.as_slice(), [Action::PlayVideo { .. }])),
            "facebook-video" => assert!(matches!(first.as_slice(), [Action::PlayTikTok { .. }])),
            _ => {
                assert!(matches!(first.as_slice(), [Action::PreviewImage(_)]));
                assert!(hit(egui::pos2(rect.right() - 24., rect.center().y)).is_empty());
                let second = hit(rect.center());
                assert!(matches!(second.as_slice(), [Action::PreviewImage(_)]));
                assert_ne!(first, second);
                assert!(matches!(
                    hit(rect.min + egui::vec2(20., 16.)).as_slice(),
                    [Action::OpenUrl(_)]
                ));
                continue;
            }
        }
        assert!(matches!(
            hit(rect.center()).as_slice(),
            [Action::PreviewVideo { .. }]
        ));
    }
}
