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
