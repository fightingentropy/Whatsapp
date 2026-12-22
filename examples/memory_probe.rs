//! Offline conversation-cache soak. No fonts, native window, network or account.
//! RSS is whole-process resident memory; payload bytes count text and thumbnails
//! only, not allocator overhead, model fields or renderer/codec allocations.
//!
//! `memory_probe photos` instead scrolls one chat of synthetic photos from the
//! newest to the oldest and back, and counts what the image caches still hold.

use whatsapp::{
    app::{App, Conversation},
    backend::LinkStatus,
    model::{Action, Chat, Content, Delivery, Media, MediaState, Message},
    paths::AppDirs,
    settings::Settings,
};

fn rss_kib() -> anyhow::Result<u64> {
    let output = std::process::Command::new("/bin/ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()?;
    anyhow::ensure!(output.status.success(), "ps failed");
    Ok(std::str::from_utf8(&output.stdout)?.trim().parse()?)
}

fn snapshot(app: &App, visited: usize) -> anyhow::Result<serde_json::Value> {
    let messages: usize = app
        .conversations
        .values()
        .map(|chat| chat.messages.len())
        .sum();
    let bytes: usize = app
        .conversations
        .values()
        .flat_map(|chat| &chat.messages)
        .map(|message| {
            message.thumbnail.as_ref().map_or(0, Vec::len)
                + match &message.content {
                    Content::Text { text, .. } => text.len(),
                    Content::Image { caption, .. } => caption.as_ref().map_or(0, String::len),
                    _ => 0,
                }
        })
        .sum();
    Ok(serde_json::json!({
        "visited_chats": visited, "resident_kib": rss_kib()?,
        "cached_conversations": app.conversations.values().filter(|chat| !chat.messages.is_empty()).count(),
        "cached_messages": messages, "retained_text_thumbnail_bytes": bytes,
    }))
}

/// Bytes the image caches hold for the photos: files read, decoded pixels and
/// textures handed to the renderer. Counted, so other programs cannot disturb it.
fn photo_bytes(ctx: &egui::Context) -> [usize; 3] {
    let loaders = ctx.loaders();
    let files = loaders.bytes.lock().iter().map(|l| l.byte_size()).sum();
    let pixels = loaders.image.lock().iter().map(|l| l.byte_size()).sum();
    let textures = ctx
        .tex_manager()
        .read()
        .allocated()
        .filter(|(_, meta)| meta.name.starts_with("file://"))
        .map(|(_, meta)| meta.bytes_used())
        .sum();
    [files, pixels, textures]
}

const FRAME: std::time::Duration = std::time::Duration::from_micros(8_333);

fn photos(paced: bool) -> anyhow::Result<()> {
    let root = std::env::temp_dir().join(format!("whatsapp-photo-probe-{}", std::process::id()));
    std::fs::create_dir(&root)?;
    let (mut app, _events) = App::headless(AppDirs::under(&root), Settings::default());
    whatsapp::demo::populate(&mut app);
    whatsapp::demo::photos::photo_history(&mut app, 60);
    let ctx = egui::Context::default();
    app.attach(&ctx);
    let mut pass = |wheel: f32| -> anyhow::Result<bool> {
        let began = std::time::Instant::now();
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1180.0, 780.0),
            )),
            ..Default::default()
        };
        if wheel != 0.0 {
            input
                .events
                .push(egui::Event::PointerMoved(egui::pos2(760.0, 400.0)));
            input.events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, wheel),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            });
        }
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(2.0);
        let mut output = ctx.run_ui(input, |ui| {
            app.background_frame(ui.ctx());
            app.frame_ui(ui);
        });
        output.textures_delta.clear();
        // The placeholder of a loading photo asks for a repaint only when it is in view.
        let loading = ctx
            .repaint_causes()
            .iter()
            .any(|cause| cause.file.ends_with("theme.rs"));
        if paced {
            std::thread::sleep(FRAME.saturating_sub(began.elapsed()));
            return Ok(loading);
        }
        // Every photo asked for is decoded before the next pass, whatever else runs.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while ctx.has_pending_images() {
            anyhow::ensure!(
                std::time::Instant::now() < deadline,
                "a photo never decoded"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        Ok(loading)
    };
    for _ in 0..if paced { 120 } else { 12 } {
        pass(0.0)?;
    }
    let mut samples = vec![("opened", photo_bytes(&ctx))];
    let offset = || ctx.data(|data| data.get_temp::<f32>(egui::Id::new("message-scroll-offset")));
    let opened_at = offset().unwrap_or_default();
    let mut most = [0; 3];
    let mut seen_loading = Vec::new();
    for (name, wheel) in [
        ("scrolled to the oldest", 80.0),
        ("back to the newest", -80.0),
    ] {
        let mut loading = 0;
        for _ in 0..400 {
            loading += usize::from(pass(wheel)?);
            for (most, now) in most.iter_mut().zip(photo_bytes(&ctx)) {
                *most = (*most).max(now);
            }
        }
        for _ in 0..8 {
            pass(0.0)?;
        }
        if wheel > 0.0 {
            anyhow::ensure!(
                opened_at > 5_000.0 && offset().unwrap_or_default() < 100.0,
                "the probe must actually scroll"
            );
        }
        samples.push((name, photo_bytes(&ctx)));
        seen_loading.push((name, loading));
    }
    if paced {
        println!(
            "frames of 400 at 120 per second that showed a photo still loading: {seen_loading:?}"
        );
        drop(app);
        std::fs::remove_dir_all(root)?;
        return Ok(());
    }
    samples.push(("most at any time", most));
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "workload": "one chat of 60 photos, 1600x1200 JPEG files, 1180x780 points at 2 pixels/point, scrolled up and back 80 points per pass",
            "note": "bytes counted in egui's caches and texture table; no renderer, so the footprint of a real window is measured separately",
            "samples": samples.iter().map(|(name, [files, pixels, textures])| serde_json::json!({
                "when": name, "file_bytes": files, "decoded_bytes": pixels, "texture_bytes": textures,
                "total_mib": (files + pixels + textures) as f64 / 1_048_576.0,
            })).collect::<Vec<_>>(),
        }))?
    );
    drop(app);
    std::fs::remove_dir_all(root)?;
    Ok(())
}

fn main() -> anyhow::Result<()> {
    if std::env::args().nth(1).as_deref() == Some("photos") {
        return photos(std::env::args().nth(2).as_deref() == Some("paced"));
    }
    let root = std::env::temp_dir().join(format!("whatsapp-memory-probe-{}", std::process::id()));
    std::fs::create_dir(&root)?;
    let (mut app, _events) = App::headless(AppDirs::under(&root), Settings::default());
    app.link = LinkStatus::Connected;
    let ctx = egui::Context::default();
    let mut samples = vec![snapshot(&app, 0)?];
    for index in 0..96 {
        let chat = format!("synthetic-{index}@g.us");
        app.chats
            .push(Chat::new(chat.clone(), format!("Synthetic group {index}")));
        let messages = (0..300)
            .map(|row| {
                let picture = row % 4 == 0;
                let text = "x".repeat(1024);
                Message {
                    id: format!("synthetic-{index}-{row}"),
                    chat: chat.clone(),
                    sender: "synthetic-sender@lid".into(),
                    sender_name: Some("Synthetic sender".into()),
                    from_me: false,
                    timestamp: 1_750_000_000 + row,
                    content: if picture {
                        Content::Image {
                            caption: Some(text),
                            media: Media {
                                mime: "image/jpeg".into(),
                                size: 8192,
                                width: Some(640),
                                height: Some(480),
                                path: None,
                                state: MediaState::Idle,
                            },
                        }
                    } else {
                        Content::text(text)
                    },
                    status: Delivery::None,
                    delivered_at: None,
                    read_at: None,
                    quoted: None,
                    reactions: Vec::new(),
                    edited: false,
                    mentions: Vec::new(),
                    forwarded: false,
                    thumbnail: picture.then(|| vec![42; 8192]),
                }
            })
            .collect();
        // Model an archived history page arriving before opening the next chat.
        app.conversations.insert(
            chat.clone(),
            Conversation {
                messages,
                requested: true,
                complete: true,
                ..Default::default()
            },
        );
        app.actions.push(Action::OpenChat(chat));
        app.background_frame(&ctx);
        if (index + 1) % 12 == 0 {
            samples.push(snapshot(&app, index + 1)?);
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "workload": "visit 96 synthetic conversations with 300 messages each; 1024-byte text/caption per message and an 8192-byte thumbnail every fourth message",
            "note": "headless application state only; no renderer, fonts, real account or archive; cache reload correctness is covered separately by SQLite regression tests",
            "samples": samples,
        }))?
    );
    drop(app);
    std::fs::remove_dir_all(root)?;
    Ok(())
}
