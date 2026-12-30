//! Offline sample data for screenshots, recorded tours, and headless UI tests.

#[cfg(feature = "demo")]
pub mod benchmark;
pub mod photos;
pub mod tour;

use crate::app::{App, Conversation, Presence};
use crate::backend::LinkStatus;
use crate::model::{
    Chat, Contact, Content, Delivery, Dialog, LinkPreview, Media, MentionRef, Message, Page,
    Quoted, Reaction, ViewOnce,
};
use crate::settings::ThemeChoice;

const ME: &str = "15550001111@s.whatsapp.net";

struct Sample {
    id: &'static str,
    name: &'static str,
    minutes_ago: i64,
    unread: u32,
    pinned: bool,
    muted: bool,
    archived: bool,
    lines: &'static [(bool, &'static str)],
}

/// Generates a small JPEG attachment preview.
pub fn sample_thumbnail(seed: u32) -> Vec<u8> {
    let (width, height) = (64u32, 48u32);
    let mut image = image::RgbImage::new(width, height);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let t = x as f32 / width as f32;
        let u = y as f32 / height as f32;
        let hue = ((seed * 37) % 360) as f32;
        let base = crate::theme::hsl_rgb(hue, 0.45, 0.35 + 0.3 * u);
        let dark = ((x as i32 - 40).pow(2) + (y as i32 - 30).pow(2)) < 120;
        *pixel = if dark {
            image::Rgb([30, 30, 34])
        } else {
            image::Rgb([
                (base[0] as f32 * (0.7 + 0.3 * t)) as u8,
                (base[1] as f32 * (0.7 + 0.3 * t)) as u8,
                (base[2] as f32 * (0.7 + 0.3 * t)) as u8,
            ])
        };
    }
    let mut bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 70);
    let _ = encoder.encode_image(&image);
    bytes
}

const SAMPLES: &[Sample] = &[
    Sample {
        id: "393331234567@s.whatsapp.net",
        name: "Ada Lovelace",
        minutes_ago: 3,
        unread: 2,
        pinned: true,
        muted: false,
        archived: false,
        lines: &[
            (false, "Did the analytical engine build finish?"),
            (true, "Yes! It compiles on stable now, no nightly needed."),
            (
                false,
                "That is wonderful news. Send me the branch when you can.",
            ),
            (
                false,
                "Also: https://en.wikipedia.org/wiki/Analytical_engine for the bedtime reading 😄",
            ),
        ],
    },
    Sample {
        id: "120363012345678901@g.us",
        name: "Rust Berlin",
        minutes_ago: 25,
        unread: 14,
        pinned: false,
        muted: true,
        archived: false,
        lines: &[
            (false, "Anyone at the meetup tonight?"),
            (true, "I'll be there around 19:00"),
            (false, "Same. Bringing the egui demo"),
            (false, "Save me a seat 🙏"),
        ],
    },
    Sample {
        id: "441632960123@s.whatsapp.net",
        name: "Grace Hopper",
        minutes_ago: 90,
        unread: 0,
        pinned: false,
        muted: false,
        archived: false,
        lines: &[
            (true, "Found the bug. It was a moth."),
            (false, "Literally?"),
            (true, "Literally. Taped it into the logbook."),
        ],
    },
    Sample {
        id: "4915112345678@s.whatsapp.net",
        name: "Katherine Johnson",
        minutes_ago: 60 * 26,
        unread: 0,
        pinned: false,
        muted: false,
        archived: false,
        lines: &[
            (false, "Talk is cheap. Show me the code."),
            (true, "Pushed 😌"),
        ],
    },
    Sample {
        id: "120363098765432109@g.us",
        name: "Family",
        minutes_ago: 60 * 50,
        unread: 0,
        pinned: false,
        muted: false,
        archived: false,
        lines: &[
            (false, "Dinner on Sunday at 13:00?"),
            (true, "We'll be there"),
            (false, "Bring the good bread 🥖"),
        ],
    },
    Sample {
        id: "14155550199@s.whatsapp.net",
        name: "Margaret Hamilton",
        minutes_ago: 60 * 24 * 4,
        unread: 0,
        pinned: false,
        muted: false,
        archived: false,
        lines: &[
            (false, "The landing software held up."),
            (true, "Never doubted it."),
        ],
    },
    Sample {
        id: "120363011122233344@g.us",
        name: "Section 8 Berlin",
        minutes_ago: 60 * 5,
        unread: 0,
        pinned: false,
        muted: false,
        archived: false,
        lines: &[
            (
                false,
                "*ARTIST CARE Timetable*\n\n20:00 – 21:00 @491701111111 (no pronouns)\n21:00 – 23:00 Melissa (she/they)\n23:00 – 07:00 @491703333333 (she/her)",
            ),
            (
                false,
                "We'd really appreciate if you could take 3 minutes to check out our *vision & values*. It helps set the tone for a smooth and healthy collaboration 💜\nsection8berlin.com\n\nIn the next days we will drop some more information🔥\n* Guestlist\n* Dresscode\n* Coatcheck",
            ),
        ],
    },
    Sample {
        id: "33612345678@s.whatsapp.net",
        name: "Dentist",
        minutes_ago: 60 * 24 * 12,
        unread: 0,
        pinned: false,
        muted: false,
        archived: true,
        lines: &[(false, "Reminder: your appointment is on Tuesday at 9:30.")],
    },
];

fn media(mime: &str, size: u64, width: Option<u32>, height: Option<u32>) -> Media {
    Media {
        mime: mime.to_owned(),
        size,
        width,
        height,
        path: None,
        state: Default::default(),
    }
}

/// Generates a speech-like demo waveform.
fn demo_waveform() -> Vec<u8> {
    (0..crate::voice::BARS)
        .map(|index| {
            let t = index as f32 * 0.55;
            (18.0 + 70.0 * (t.sin() * (t * 0.37).cos()).abs()) as u8
        })
        .collect()
}

fn message(chat: &str, id: &str, from_me: bool, timestamp: i64, content: Content) -> Message {
    Message {
        id: id.to_owned(),
        chat: chat.to_owned(),
        sender: if from_me {
            ME.to_owned()
        } else {
            chat.to_owned()
        },
        sender_name: None,
        from_me,
        timestamp,
        content,
        status: if from_me {
            Delivery::Read
        } else {
            Delivery::None
        },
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

/// Writes sample attachments and generated profile pictures to disk.
fn plant_avatars(app: &mut App) {
    let dir = app.dirs.avatar_cache_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let mut everyone: Vec<String> = sample_ids().iter().map(|id| (*id).to_owned()).collect();
    everyone.push(ME.to_owned());
    for chat in &app.chats {
        everyone.extend(chat.participants.iter().cloned());
    }
    for id in everyone {
        let kind = if id.ends_with("@g.us") {
            "group"
        } else {
            "person"
        };
        let path = dir.join(format!("demo-{kind}-{}.jpg", crate::util::hue(&id) as u32));
        if !path.exists() {
            let picture = painted_avatar(&id);
            if picture.save(&path).is_err() {
                continue;
            }
        }
        app.adopt_avatar(&id, path);
    }
}

/// Generates one 128-pixel id-colored profile picture.
fn painted_avatar(id: &str) -> image::RgbImage {
    let hue = crate::util::hue(id);
    let motif = (crate::util::hue(&format!("motif-{id}")) as u32) % 4;
    let side = 128u32;
    image::RgbImage::from_fn(side, side, |px, py| {
        let x = px as f32 / side as f32;
        let y = py as f32 / side as f32;
        match motif {
            0 => {
                // Landscape.
                let sky = tint(hue, 0.35, 0.92 - y * 0.25);
                let sun = ((x - 0.68) * (x - 0.68) + (y - 0.30) * (y - 0.30)).sqrt() < 0.13;
                let near = y > 0.62 + (x - 0.30).abs() * 0.9;
                let far = y > 0.55 + (x - 0.75).abs() * 1.1;
                if near {
                    tint(hue, 0.45, 0.35)
                } else if far {
                    tint(hue, 0.40, 0.5)
                } else if sun {
                    tint(hue + 40.0, 0.55, 0.95)
                } else {
                    sky
                }
            }
            1 => {
                // Portrait silhouette.
                let head = ((x - 0.5) * (x - 0.5) + (y - 0.40) * (y - 0.40)).sqrt() < 0.17;
                let shoulders = {
                    let dx = (x - 0.5) / 0.34;
                    let dy = (y - 1.02) / 0.42;
                    dx * dx + dy * dy < 1.0
                };
                if head || shoulders {
                    tint(hue, 0.40, 0.38)
                } else {
                    tint(hue, 0.30, 0.88 - y * 0.15)
                }
            }
            2 => {
                // Overlapping circles.
                let a = ((x - 0.35) * (x - 0.35) + (y - 0.38) * (y - 0.38)).sqrt() < 0.26;
                let b = ((x - 0.66) * (x - 0.66) + (y - 0.62) * (y - 0.62)).sqrt() < 0.30;
                match (a, b) {
                    (true, true) => tint(hue + 60.0, 0.55, 0.55),
                    (true, false) => tint(hue + 30.0, 0.50, 0.70),
                    (false, true) => tint(hue - 20.0, 0.50, 0.62),
                    _ => tint(hue, 0.28, 0.90),
                }
            }
            _ => {
                // Leaf silhouette.
                let leaf = {
                    let dx = (x - 0.5) / 0.24;
                    let dy = (y - 0.48) / 0.36;
                    let lean = dx + dy * 0.5;
                    lean * lean + dy * dy < 1.0
                };
                let stem = (x - 0.52).abs() < 0.02 && y > 0.45 && y < 0.92;
                if leaf || stem {
                    tint(hue + 90.0, 0.45, 0.45)
                } else {
                    tint(hue, 0.25, 0.90 - y * 0.10)
                }
            }
        }
    })
}

/// Converts HSV to pixel color.
fn tint(hue: f32, saturation: f32, value: f32) -> image::Rgb<u8> {
    let hue = hue.rem_euclid(360.0) / 60.0;
    let chroma = value * saturation;
    let second = chroma * (1.0 - (hue % 2.0 - 1.0).abs());
    let (r, g, b) = match hue as u32 {
        0 => (chroma, second, 0.0),
        1 => (second, chroma, 0.0),
        2 => (0.0, chroma, second),
        3 => (0.0, second, chroma),
        4 => (second, 0.0, chroma),
        _ => (chroma, 0.0, second),
    };
    let base = value - chroma;
    image::Rgb([
        ((r + base) * 255.0) as u8,
        ((g + base) * 255.0) as u8,
        ((b + base) * 255.0) as u8,
    ])
}

fn sample_files(app: &App) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = app.dirs.media_cache_dir();
    let _ = std::fs::create_dir_all(&dir);
    let photo = dir.join("demo-photo.jpg");
    if !photo.exists() {
        let (width, height) = (900u32, 1200u32);
        let mut image = image::RgbImage::new(width, height);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            let t = y as f32 / height as f32;
            let base = crate::theme::hsl_rgb(200.0 + 40.0 * t, 0.5, 0.35 + 0.35 * t);
            let ring = ((x as i32 - 450).pow(2) + (y as i32 - 700).pow(2)) as f32;
            let on_ring = (ring.sqrt() - 260.0).abs() < 14.0;
            *pixel = if on_ring {
                image::Rgb([250, 244, 220])
            } else {
                image::Rgb(base)
            };
        }
        let _ = image.save(&photo);
    }
    let sticker = dir.join("demo-sticker.gif");
    if !sticker.exists()
        && let Ok(file) = std::fs::File::create(&sticker)
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(file);
        let _ = encoder.set_repeat(image::codecs::gif::Repeat::Infinite);
        for step in 0..8u32 {
            let mut frame = image::RgbaImage::from_pixel(160, 160, image::Rgba([0, 0, 0, 0]));
            let angle = step as f32 * std::f32::consts::TAU / 8.0;
            let (cx, cy) = (80.0 + 40.0 * angle.cos(), 80.0 + 40.0 * angle.sin());
            for (x, y, pixel) in frame.enumerate_pixels_mut() {
                let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
                if d < 28.0 {
                    *pixel = image::Rgba([255, 200, 60, 255]);
                }
            }
            let _ = encoder.encode_frame(image::Frame::from_parts(
                frame,
                0,
                0,
                image::Delay::from_numer_denom_ms(120, 1),
            ));
        }
    }
    (photo, sticker)
}

/// Loads the sample account and opens its first chat.
pub fn populate(app: &mut App) {
    app.backend.set_offline(true);
    // Demo mode has no backend to handle downloads.
    app.settings.auto_download = false;
    app.link = LinkStatus::Connected;
    app.me = Some(ME.to_owned());
    app.me_name = Some("Alex".to_owned());
    app.chats.clear();
    app.conversations.clear();
    let now = crate::util::now();
    let group_members = [
        ("491701111111@s.whatsapp.net", "Jonas"),
        ("491702222222@s.whatsapp.net", "Mira"),
        ("491703333333@s.whatsapp.net", "Tom"),
    ];
    for (id, name) in group_members {
        app.contacts.insert(
            id.to_owned(),
            Contact {
                id: id.to_owned(),
                full_name: Some(name.to_owned()),
                push_name: None,
            },
        );
    }
    // Include a contact without a chat for search results.
    app.contacts.insert(
        "12025550137@s.whatsapp.net".to_owned(),
        Contact {
            id: "12025550137@s.whatsapp.net".to_owned(),
            full_name: Some("Dorothy Vaughan".to_owned()),
            push_name: None,
        },
    );
    for sample in SAMPLES {
        let mut chat = Chat::new(sample.id.to_owned(), sample.name.to_owned());
        chat.last_activity = now - sample.minutes_ago * 60;
        chat.unread = sample.unread;
        chat.pinned = sample.pinned;
        chat.muted_until = sample.muted.then_some(0);
        chat.archived = sample.archived;
        let mut conversation = Conversation {
            complete: true,
            requested: true,
            // Demo mode has no phone connection.
            phone_exhausted: true,
            ..Default::default()
        };
        let count = sample.lines.len() as i64;
        for (index, (from_me, text)) in sample.lines.iter().enumerate() {
            let timestamp = chat.last_activity - (count - index as i64 - 1) * 60 * 7;
            let mut row = message(
                sample.id,
                &format!("{}-{index}", sample.id),
                *from_me,
                timestamp,
                Content::text(*text),
            );
            if chat.is_group() && !from_me {
                let (sender, name) = group_members[index % group_members.len()];
                row.sender = sender.to_owned();
                row.sender_name = Some(name.to_owned());
                row.mentions = group_members
                    .iter()
                    .map(|(id, _)| MentionRef {
                        user: id.split('@').next().unwrap_or_default().to_owned(),
                        id: (*id).to_owned(),
                    })
                    .collect();
            }
            conversation.messages.push(row);
        }
        if chat.is_group() {
            chat.participants = group_members
                .iter()
                .map(|(id, _)| (*id).to_owned())
                .chain(std::iter::once(ME.to_owned()))
                .collect();
            chat.read_only = sample.name == "Section 8 Berlin";
        }
        chat.last = conversation
            .messages
            .last()
            .map(|last| crate::model::LastMessage {
                from_me: last.from_me,
                sender: last.sender.clone(),
                sender_name: last.sender_name.clone(),
                summary: last.summary(),
                full: last.content.full_summary(),
                status: last.status,
            });
        app.conversations.insert(sample.id.to_owned(), conversation);
        app.chats.push(chat);
    }

    plant_avatars(app);
    // Cover every supported bubble type in the first chat.
    let (photo, sticker) = sample_files(app);
    let ada = SAMPLES[0].id;
    let base = app.chats[0].last_activity;
    let older = base - 60 * 60 * 30;
    // Put representative messages at the end for screenshots.
    let latest = vec![
        {
            let mut row = message(
                ada,
                "ada-photo",
                false,
                base + 30,
                Content::Image {
                    caption: Some("The difference engine, finally assembled".into()),
                    media: media("image/jpeg", 1_843_201, Some(1600), Some(1200)),
                },
            );
            row.thumbnail = Some(sample_thumbnail(1));
            row.reactions.push(Reaction {
                sender: ME.into(),
                from_me: true,
                emoji: "❤️".into(),
                sent_at: 0,
            });
            row.reactions.push(Reaction {
                sender: ada.into(),
                from_me: false,
                emoji: "😂".into(),
                sent_at: 0,
            });
            row
        },
        message(
            ada,
            "ada-doc",
            true,
            base + 60,
            Content::Document {
                media: media("application/pdf", 482_113, None, None),
                file_name: "Notes on the Engine.pdf".into(),
                caption: None,
                pages: Some(12),
            },
        ),
        message(
            ada,
            "ada-voice",
            false,
            base + 90,
            Content::Audio {
                media: media("audio/ogg; codecs=opus", 71_002, None, None),
                seconds: Some(42),
                voice_note: true,
                waveform: demo_waveform(),
            },
        ),
        message(
            ada,
            "you-voice",
            true,
            base + 95,
            Content::Audio {
                media: media("audio/ogg; codecs=opus", 24_113, None, None),
                seconds: Some(11),
                voice_note: true,
                waveform: demo_waveform(),
            },
        ),
        {
            let mut row = message(
                ada,
                "ada-reply",
                true,
                base + 120,
                Content::text("Listened, agreed on *all three* points."),
            );
            row.quoted = Some(Quoted {
                id: "ada-voice".into(),
                sender: ada.into(),
                sender_name: Some("Ada Lovelace".into()),
                summary: "Voice message (0:42)".into(),
                mentions: Vec::new(),
            });
            row.edited = true;
            row.status = Delivery::Delivered;
            row
        },
        {
            let mut row = message(
                ada,
                "ada-link",
                true,
                base + 150,
                Content::Text {
                    text: "The new Mac app is ready: https://github.com/fightingentropy/Whatsapp"
                        .into(),
                    preview: Some(LinkPreview {
                        url: "https://github.com/fightingentropy/Whatsapp".into(),
                        title: Some("Whatsapp".into()),
                        description: Some(
                            "A small native WhatsApp companion for Apple Silicon Macs.".into(),
                        ),
                    }),
                },
            );
            row.thumbnail = Some(include_bytes!("../packaging/macos/icon-1024.png").to_vec());
            row
        },
    ];
    let extra = vec![
        {
            let mut row = message(
                ada,
                "ada-video",
                true,
                older + 60,
                Content::Video {
                    caption: None,
                    media: media("video/mp4", 820_000, Some(1280), Some(720)),
                    seconds: Some(5),
                    gif: false,
                },
            );
            row.thumbnail = Some(sample_thumbnail(2));
            row
        },
        message(
            ada,
            "ada-format",
            false,
            older + 60 * 16,
            Content::text(
                "_Reading list_ for the weekend:\n* ~Babbage's memoirs~ done\n* `sketch.rs` from the repo\n> and the essay you sent 🙏\nMail me at ada@analytical.engine or see engine.rocks",
            ),
        ),
        message(
            ada,
            "ada-emoji",
            true,
            older + 60 * 17,
            Content::text("😂🎉"),
        ),
        {
            let mut row = message(
                ada,
                "ada-tall",
                false,
                older + 60 * 18,
                Content::Image {
                    caption: None,
                    media: media("image/jpeg", 402_113, Some(900), Some(1200)),
                },
            );
            row.forwarded = true;
            if let Content::Image { media, .. } = &mut row.content {
                media.path = Some(photo.clone());
            }
            row
        },
        {
            let mut row = message(
                ada,
                "ada-sticker",
                true,
                older + 60 * 19,
                Content::Sticker {
                    media: media("image/webp", 20_000, Some(160), Some(160)),
                    animated: true,
                },
            );
            if let Content::Sticker { media, .. } = &mut row.content {
                media.path = Some(sticker.clone());
            }
            row
        },
        message(
            ada,
            "ada-location",
            false,
            older + 60 * 20,
            Content::Location {
                latitude: 51.5237,
                longitude: -0.1585,
                name: Some("Ada's place".into()),
                address: Some("12 St James's Square, London".into()),
            },
        ),
        message(ada, "ada-deleted", false, older + 60 * 25, Content::Revoked),
        message(
            ada,
            "ada-view-once",
            false,
            older + 60 * 26,
            Content::ViewOnce {
                what: ViewOnce::Photo,
                opened: true,
            },
        ),
        {
            let mut row = message(
                ada,
                "me-view-once",
                true,
                older + 60 * 27,
                Content::ViewOnce {
                    what: ViewOnce::Video,
                    opened: false,
                },
            );
            row.quoted = Some(Quoted {
                id: "ada-view-once".into(),
                sender: ada.into(),
                sender_name: Some("Ada Lovelace".into()),
                summary: ViewOnce::Photo.label().into(),
                mentions: Vec::new(),
            });
            row.status = Delivery::Delivered;
            row
        },
    ];
    let conversation = app.conversations.get_mut(ada).expect("sample chat");
    conversation.messages.splice(0..0, extra);
    conversation.messages.extend(latest);

    // Cover a group image, edited privacy-id mention, and poll.
    let group = SAMPLES[1].id;
    let group_base = app.chats[1].last_activity;
    let (jonas, mira, tom) = (group_members[0], group_members[1], group_members[2]);
    let group_extra = vec![
        {
            let mut row = message(
                group,
                "group-photo",
                false,
                group_base + 60,
                Content::Image {
                    caption: Some("Tonight's venue, doors at 18:30".into()),
                    media: media("image/jpeg", 1_204_551, Some(1600), Some(1200)),
                },
            );
            row.sender = tom.0.to_owned();
            row.sender_name = Some(tom.1.to_owned());
            row.thumbnail = Some(sample_thumbnail(2));
            row.reactions.push(Reaction {
                sender: jonas.0.into(),
                from_me: false,
                emoji: "🔥".into(),
                sent_at: 0,
            });
            row.reactions.push(Reaction {
                sender: ME.into(),
                from_me: true,
                emoji: "🔥".into(),
                sent_at: 0,
            });
            row
        },
        {
            let mut row = message(
                group,
                "group-reply",
                false,
                group_base + 120,
                Content::text("@987654321012345 will do, front row 🙌"),
            );
            row.sender = mira.0.to_owned();
            row.sender_name = Some(mira.1.to_owned());
            row.edited = true;
            row.quoted = Some(Quoted {
                id: format!("{group}-3"),
                sender: jonas.0.into(),
                sender_name: Some(jonas.1.into()),
                summary: "Save me a seat 🙏".into(),
                mentions: Vec::new(),
            });
            row.mentions = vec![MentionRef {
                user: "987654321012345".to_owned(),
                id: jonas.0.to_owned(),
            }];
            row
        },
        message(
            group,
            "group-poll",
            true,
            group_base + 180,
            Content::Poll {
                question: "Pizza after the talks?".into(),
                options: vec!["Yes".into(), "Only if it's Neapolitan".into(), "No".into()],
            },
        ),
    ];
    app.conversations
        .get_mut(group)
        .expect("sample group")
        .messages
        .extend(group_extra);

    // Sync chat-row previews with each conversation's last message.
    for chat in &mut app.chats {
        if let Some(last) = app
            .conversations
            .get(&chat.id)
            .and_then(|conversation| conversation.messages.last())
        {
            chat.last_activity = last.timestamp;
            chat.last = Some(crate::model::LastMessage {
                from_me: last.from_me,
                sender: last.sender.clone(),
                sender_name: last.sender_name.clone(),
                summary: last.summary(),
                full: last.content.full_summary(),
                status: last.status,
            });
        }
    }
    app.typing.insert(
        SAMPLES[1].id.to_owned(),
        vec![(group_members[1].0.to_owned(), std::time::Instant::now())],
    );
    app.presence.insert(
        ada.to_owned(),
        Presence {
            online: true,
            last_seen: None,
        },
    );
    app.open_chat = Some(ada.to_owned());
    // Mark the open chat as read.
    if let Some(chat) = app.chats.iter_mut().find(|chat| chat.id == ada) {
        chat.unread = 0;
    }
    app.scroll_to_bottom = true;
    app.focus_composer = false;
}

/// Synthetic loaded history for scrolling probes. Uses no account/archive data.
pub fn long_history(app: &mut App, count: usize) {
    let chat = SAMPLES[0].id;
    let when = crate::util::now() - count as i64 * 60;
    let messages = (0..count).map(|index| {
        let body = match index % 4 {
            0 => format!("Message {index}: a short reply"),
            1 => format!("Message {index}: *a longer update* with enough words to wrap across multiple lines when the conversation window becomes narrow. 👋"),
            2 => format!("Message {index}: first line\nSecond line\nThird line"),
            _ => format!("Message {index}: see https://example.com/notes"),
        };
        message(chat, &format!("long-{index}"), index % 2 == 0,
            when + index as i64 * 60, Content::text(body))
    }).collect();
    app.conversations.insert(
        chat.into(),
        Conversation {
            messages,
            complete: true,
            phone_exhausted: true,
            requested: true,
            ..Default::default()
        },
    );
    app.open_chat = Some(chat.into());
    app.scroll_to_bottom = true;
}

/// Synthetic large chat list for sidebar probes. Half of the added chats are
/// groups with 64 members; no account or archive data is used.
pub fn many_chats(app: &mut App, count: usize) {
    for index in app.chats.len()..count {
        let group = index % 2 == 0;
        let mut chat = Chat::new(
            if group {
                format!("120363000{index:06}@g.us")
            } else {
                format!("155500{index:05}@s.whatsapp.net")
            },
            format!(
                "{} {index:05}",
                if group { "Project group" } else { "Contact" }
            ),
        );
        chat.last_activity = 1_750_000_000 - index as i64 * 60;
        chat.archived = index % 11 == 0;
        chat.unread = u32::from(index % 7 == 0);
        chat.last = Some(crate::model::LastMessage {
            from_me: false,
            sender: "15550002222@s.whatsapp.net".into(),
            sender_name: Some("Sam".into()),
            summary: "The project notes are ready. See https://example.com/notes 👋".into(),
            full: "The project notes are ready. See https://example.com/notes 👋".into(),
            status: Delivery::None,
        });
        if group {
            chat.participants = (0..64)
                .map(|member| format!("155501{member:05}@s.whatsapp.net"))
                .collect();
        }
        app.chats.push(chat);
    }
}

/// Applies the UI state selected by `--demo-page`.
pub fn apply_flags(app: &mut App, page: Option<&str>) {
    let Some(page) = page else {
        return;
    };
    for part in page.split(',').map(str::trim) {
        match part {
            "chat" | "" => {}
            "long" => long_history(app, 10_000),
            "many-chats" => many_chats(app, 10_000),
            "photos" => photos::photo_history(app, 60),
            "empty" => app.open_chat = None,
            "unsaved-contact" => {
                if let Some(contact) = app.contacts.get_mut(SAMPLES[0].id) {
                    contact.full_name = None;
                    contact.push_name = Some(".".into());
                }
            }
            "settings" => app.page = Page::Settings,
            "settings-search" => {
                app.page = Page::Settings;
                app.settings_search = "read receipts".into();
            }
            "draft" => {
                app.drafts
                    .insert(SAMPLES[2].id.to_owned(), "Pick this up tomorrow 🌍".into());
            }
            "image-preview" => {
                let (path, _) = sample_files(app);
                app.image_preview = Some(crate::image_preview::PreviewState::new(path));
                app.focus_composer = false;
            }
            "chat-search" | "chat-search-day" => {
                app.chat_search.chat = app.open_chat.clone();
                app.chat_search.query = "engine".into();
                if let Some(conversation) = app
                    .open_chat
                    .as_ref()
                    .and_then(|id| app.conversations.get(id))
                {
                    app.chat_search.hits = conversation
                        .messages
                        .iter()
                        .rev()
                        .filter(|message| {
                            message
                                .content
                                .full_summary()
                                .to_lowercase()
                                .contains("engine")
                        })
                        .cloned()
                        .collect();
                }
                if part == "chat-search-day" {
                    let today = jiff::Zoned::now().date();
                    app.chat_search.day = Some(today);
                    if let Ok((start, end)) =
                        crate::app::chat_search::day_range(today, jiff::tz::TimeZone::system())
                    {
                        app.chat_search.hits.retain(|message| {
                            message.timestamp >= start && message.timestamp < end
                        });
                    }
                }
                app.focus_composer = false;
            }

            "update" => {
                app.update = Some(crate::updates::Release {
                    version: "99.0.0".to_owned(),
                    url: "https://github.com/fightingentropy/Whatsapp/releases/latest".to_owned(),
                });
            }
            "shortcuts" => app.dialog = Some(Dialog::Shortcuts),
            "about" => app.dialog = Some(Dialog::About),
            "info" => {
                app.dialog = app.open_chat.clone().map(Dialog::ChatInfo);
            }
            "forward" => {
                app.dialog = app.open_chat.clone().map(|chat| Dialog::Forward {
                    chat,
                    message: "ada-format".to_owned(),
                });
            }
            "unlink" => app.dialog = Some(Dialog::ConfirmUnlink),
            "new-contact" => app.dialog = Some(Dialog::NewContact),
            "light" => {
                app.settings.theme = ThemeChoice::Light;
            }
            "login" => {
                unlink(app);
                app.link = LinkStatus::Unlinked {
                    qr: Some(sample_qr()),
                    pair_code: None,
                    pairing_phone: None,
                };
            }
            "pair" => {
                unlink(app);
                app.link = LinkStatus::Unlinked {
                    qr: None,
                    pair_code: Some("FWAP1234".into()),
                    pairing_phone: Some("15550001111".into()),
                };
            }
            "login-expired" => {
                unlink(app);
                app.link = LinkStatus::Unlinked {
                    qr: None,
                    pair_code: None,
                    pairing_phone: None,
                };
            }
            "phone" => {
                unlink(app);
                app.link = LinkStatus::Unlinked {
                    qr: Some(sample_qr()),
                    pair_code: None,
                    pairing_phone: None,
                };
                app.dialog = Some(Dialog::PairWithPhone);
            }
            "offline" => {
                app.link = LinkStatus::Disconnected {
                    reason: "stream ended".into(),
                };
            }
            "syncing" => app.syncing = true,
            "typing" => {
                app.composer = (1..=9)
                    .map(|line| format!("line {line}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                app.focus_composer = true;
            }
            "mention" => {
                let group = SAMPLES[1].id;
                app.open_chat = Some(group.to_owned());
                app.composer = "@mi".to_owned();
                app.mention_start = Some(0);
                app.mention_selected = 0;
                app.focus_composer = true;
            }
            "emoji-complete" => {
                app.composer = "hello :P".to_owned();
                app.emoji_start = Some(6);
                app.emoji_selected = 0;
                app.focus_composer = true;
            }
            // Show two simultaneous group typers.
            "typers" => {
                let group = SAMPLES[1].id;
                app.open_chat = Some(group.to_owned());
                if let Some(chat) = app.chats.iter_mut().find(|chat| chat.id == group) {
                    chat.unread = 0;
                }
                app.typing.insert(
                    group.to_owned(),
                    vec![
                        (
                            "491702222222@s.whatsapp.net".to_owned(),
                            std::time::Instant::now(),
                        ),
                        (
                            "491703333333@s.whatsapp.net".to_owned(),
                            std::time::Instant::now(),
                        ),
                    ],
                );
            }
            "nosidebar" => app.sidebar_visible = false,
            "search" => {
                app.search = "do".into();
                let mut hits = Vec::new();
                for (chat, id) in [
                    ("120363012345678901@g.us", "group-reply"),
                    ("120363012345678901@g.us", "group-photo"),
                    ("14155550199@s.whatsapp.net", "14155550199@s.whatsapp.net-1"),
                ] {
                    if let Some(message) = app
                        .conversations
                        .get(chat)
                        .and_then(|conversation| conversation.message(id))
                    {
                        hits.push(message.clone());
                    }
                }
                hits.sort_by_key(|message| std::cmp::Reverse(message.timestamp));
                app.search_hits = hits;
            }
            "video" => {
                let path = app.dirs.media_cache_dir().join("demo-h264.mp4");
                let _ = std::fs::create_dir_all(app.dirs.media_cache_dir());
                let bytes = include_bytes!("../tests/fixtures/h264-preview.mp4");
                let _ = std::fs::write(&path, bytes);
                let mut media = media("video/mp4", bytes.len() as u64, Some(640), Some(360));
                media.path = Some(path);
                let chat = SAMPLES[0].id;
                let mut row = message(
                    chat,
                    "demo-h264",
                    false,
                    jiff::Timestamp::now().as_second(),
                    Content::Video {
                        media,
                        caption: Some("Animated MP4 preview".into()),
                        seconds: Some(1),
                        gif: true,
                    },
                );
                row.thumbnail = Some(sample_thumbnail(1));
                if let Some(conversation) = app.conversations.get_mut(chat) {
                    conversation.messages.retain(|row| row.id != "demo-h264");
                    conversation.messages.push(row);
                }
                app.open_chat = Some(chat.into());
                app.scroll_to_bottom = true;
            }
            "inline-video" | "portrait-video" | "video-preview" | "portrait-video-preview" => {
                let portrait = part.starts_with("portrait-video");
                let bytes: &[u8] = if portrait {
                    include_bytes!("../tests/fixtures/inline-video-portrait.mp4")
                } else {
                    include_bytes!("../tests/fixtures/inline-video.mp4")
                };
                let id = if portrait {
                    "demo-portrait-video"
                } else {
                    "demo-inline-video"
                };
                let path = app.dirs.media_cache_dir().join(format!("{id}.mp4"));
                let _ = std::fs::create_dir_all(app.dirs.media_cache_dir());
                let _ = std::fs::write(&path, bytes);
                let (width, height) = if portrait { (360, 640) } else { (640, 360) };
                let mut media = media("video/mp4", bytes.len() as u64, Some(width), Some(height));
                media.path = Some(path);
                let chat = SAMPLES[0].id;
                let mut row = message(
                    chat,
                    id,
                    false,
                    jiff::Timestamp::now().as_second(),
                    Content::Video {
                        media,
                        caption: Some("Video with sound · play, pause and seek here".into()),
                        seconds: Some(6),
                        gif: false,
                    },
                );
                row.thumbnail = Some(sample_thumbnail(1));
                if let Some(conversation) = app.conversations.get_mut(chat) {
                    conversation.messages.retain(|row| row.id != id);
                    conversation.messages.push(row);
                }
                app.open_chat = Some(chat.into());
                app.scroll_to_bottom = true;
                if part.ends_with("preview") {
                    app.actions.push(crate::model::Action::PreviewVideo {
                        chat: chat.into(),
                        message: id.into(),
                    });
                }
            }
            "tiktok" | "tiktok-loading" | "tiktok-failed" | "tiktok-photos" => {
                // A TikTok link already fetched into the cache, playable offline
                // from the portrait fixture; the other states never touch the network.
                let chat = SAMPLES[0].id;
                let link = "https://vm.tiktok.com/ZMdemo01/";
                let load = match part {
                    "tiktok-loading" => crate::tiktok::Load::Fetching {
                        video: true,
                        known: None,
                    },
                    "tiktok-failed" => {
                        crate::tiktok::Load::Failed("This TikTok is private or was removed".into())
                    }
                    "tiktok-photos" => {
                        // Two synthetic pictures, portrait then landscape.
                        let dir = app.dirs.cache.join("tiktok");
                        let _ = std::fs::create_dir_all(&dir);
                        let sizes = [[600u32, 1000u32], [1000, 600]];
                        let photos = sizes
                            .iter()
                            .enumerate()
                            .map(|(index, &[width, height])| {
                                let path = dir.join(format!("demo.p{index}.jpg"));
                                let image = image::RgbImage::from_fn(width, height, |x, y| {
                                    let t = (x + y) as f32 / (width + height) as f32;
                                    image::Rgb(crate::theme::hsl_rgb(
                                        20.0 + 160.0 * index as f32 + 60.0 * t,
                                        0.55,
                                        0.3 + 0.4 * t,
                                    ))
                                });
                                let _ = image.save(&path);
                                path
                            })
                            .collect();
                        crate::tiktok::Load::Ready(crate::tiktok::Clip {
                            author: "trail.notes".into(),
                            caption: "Two views from the ridge #hiking".into(),
                            width: 600,
                            height: 1000,
                            photo_sizes: sizes.to_vec(),
                            photos,
                            ..Default::default()
                        })
                    }
                    _ => {
                        let path = app.dirs.cache.join("tiktok").join("demo.mp4");
                        let _ = std::fs::create_dir_all(app.dirs.cache.join("tiktok"));
                        let _ = std::fs::write(
                            &path,
                            include_bytes!("../tests/fixtures/inline-video-portrait.mp4"),
                        );
                        crate::tiktok::Load::Ready(crate::tiktok::Clip {
                            author: "lighthouse.keeper".into(),
                            caption: "Storm rolling in over the bay 🌊 #weather #coast".into(),
                            width: 360,
                            height: 640,
                            seconds: 6,
                            video: Some(path),
                            ..Default::default()
                        })
                    }
                };
                app.tiktok.insert(link.into(), load);
                let row = message(
                    chat,
                    "demo-tiktok",
                    false,
                    jiff::Timestamp::now().as_second(),
                    Content::Text {
                        text: link.into(),
                        preview: None,
                    },
                );
                if let Some(conversation) = app.conversations.get_mut(chat) {
                    conversation.messages.retain(|row| row.id != "demo-tiktok");
                    conversation.messages.push(row);
                }
                app.open_chat = Some(chat.into());
                app.scroll_to_bottom = true;
            }
            "facebook" | "facebook-video" | "facebook-preview" | "facebook-video-preview" => {
                // A Facebook reel (portrait) or video (landscape) already in the
                // cache, playable offline from the fixtures.
                let chat = SAMPLES[0].id;
                let reel = !part.starts_with("facebook-video");
                let (link, fixture, width, height, author, caption): (_, &[u8], _, _, _, _) =
                    if reel {
                        (
                            "https://www.facebook.com/share/r/1Demo2Reel/",
                            include_bytes!("../tests/fixtures/inline-video-portrait.mp4"),
                            360,
                            640,
                            "Harbour Kitchen",
                            "Morning catch, straight onto the grill 🔥",
                        )
                    } else {
                        (
                            "https://www.facebook.com/watch/?v=1234567890123",
                            include_bytes!("../tests/fixtures/inline-video.mp4"),
                            640,
                            360,
                            "City Cycling Club",
                            "Sunday ride along the canal",
                        )
                    };
                let dir = app.dirs.cache.join("facebook");
                let path = dir.join(format!("demo-{part}.mp4"));
                let _ = std::fs::create_dir_all(&dir);
                let _ = std::fs::write(&path, fixture);
                app.tiktok.insert(
                    link.into(),
                    crate::tiktok::Load::Ready(crate::tiktok::Clip {
                        author: author.into(),
                        caption: caption.into(),
                        width,
                        height,
                        seconds: 6,
                        video: Some(path),
                        ..Default::default()
                    }),
                );
                let row = message(
                    chat,
                    "demo-facebook",
                    false,
                    jiff::Timestamp::now().as_second(),
                    Content::Text {
                        text: format!("haha look {link}"),
                        preview: None,
                    },
                );
                if let Some(conversation) = app.conversations.get_mut(chat) {
                    conversation
                        .messages
                        .retain(|row| row.id != "demo-facebook");
                    conversation.messages.push(row);
                }
                app.open_chat = Some(chat.into());
                app.scroll_to_bottom = true;
                if part.ends_with("-preview") {
                    app.actions.push(crate::model::Action::PreviewVideo {
                        chat: chat.into(),
                        message: "demo-facebook".into(),
                    });
                }
            }
            "voice" => {
                // Use a valid clip for playback tests.
                let tone: Vec<f32> = (0..crate::voice::RATE * 6)
                    .map(|i| {
                        let t = i as f32 / crate::voice::RATE as f32;
                        (t * 220.0 * std::f32::consts::TAU).sin() * 0.4 * (t * 1.3).sin().abs()
                    })
                    .collect();
                let path = app.dirs.media_cache_dir().join("demo-voice.ogg");
                if let Ok(bytes) = crate::voice::encode(&tone) {
                    let _ = std::fs::create_dir_all(path.parent().expect("a directory"));
                    let _ = std::fs::write(&path, bytes);
                }
                let waveform = crate::voice::waveform(&tone);
                for id in ["ada-voice", "you-voice"] {
                    if let Some(message) = app
                        .conversations
                        .get_mut(&app.open_chat.clone().unwrap_or_default())
                        .and_then(|conversation| conversation.message_mut(id))
                        && let crate::model::Content::Audio {
                            media,
                            waveform: bars,
                            seconds,
                            ..
                        } = &mut message.content
                    {
                        media.path = Some(path.clone());
                        *bars = waveform.clone();
                        *seconds = Some(6);
                    }
                }
            }
            "recording" => app.recording = Some(crate::audio::Recorder::rehearsal()),
            "compose-emoji" => {
                app.composer = "Andiamo 😊 con due 👍🏽 e poi testo normale".to_owned();
            }
            "staged" => {
                let (photo, _) = sample_files(app);
                let side = 48usize;
                let rgba: Vec<u8> = (0..side * side)
                    .flat_map(|index| {
                        let x = (index % side) as u8;
                        let y = (index / side) as u8;
                        [x * 5, 120, 255 - y * 5, 255]
                    })
                    .collect();
                app.pending.push(crate::app::Pending::Picture {
                    width: side,
                    height: side,
                    rgba: std::sync::Arc::new(rgba),
                    source: Some("https://media.example/loop.gif".into()),
                    texture: None,
                });
                app.pending.push(crate::app::Pending::File(photo));
                app.pending
                    .push(crate::app::Pending::File("/tmp/notes.pdf".into()));
                app.composer = "Look at these".into();
            }
            "archived" => app.show_archived = true,
            "archive-only" => {
                for chat in &mut app.chats {
                    chat.archived = true;
                }
                app.open_chat = None;
            }
            "picker" => app.picker = Some(crate::model::PickerTab::Emoji),
            "stickers" => {
                app.picker = Some(crate::model::PickerTab::Stickers);
                let (_, sticker) = sample_files(app);
                app.stickers_saved = vec![sticker.clone(); 3];
                app.sticker_packs = vec![crate::model::StickerPack {
                    name: "Happy Frogs".to_owned(),
                    dir: std::path::PathBuf::from("Happy Frogs"),
                    stickers: vec![sticker.clone(); 6],
                }];
                app.stickers = vec![sticker; 7];
            }
            "gifs" => {
                app.picker = Some(crate::model::PickerTab::Gifs);
                app.settings.giphy_key = "demo".into();
                app.gif_results = (0..6)
                    .map(|index| crate::model::Gif {
                        id: format!("demo{index}"),
                        still: Some(sample_files(app).0),
                        mp4: String::new(),
                        width: 200,
                        height: if index % 2 == 0 { 150 } else { 200 },
                    })
                    .collect();
            }
            // Show the rejected GIPHY key state.
            "gifs-badkey" => {
                app.picker = Some(crate::model::PickerTab::Gifs);
                app.settings.giphy_key = "demo".into();
                app.gif_error = Some(crate::model::GifError {
                    message: "GIPHY rejected the API key (error 401).".into(),
                    bad_key: true,
                });
            }
            other => {
                if app.chat(other).is_some() {
                    app.open_chat = Some(other.to_owned());
                    if let Some(chat) = app.chats.iter_mut().find(|chat| chat.id == other) {
                        chat.unread = 0;
                    }
                } else {
                    log::warn!("unknown demo page {other}");
                }
            }
        }
    }
}

fn unlink(app: &mut App) {
    app.chats.clear();
    app.conversations.clear();
    app.open_chat = None;
    app.me = None;
}

fn sample_qr() -> String {
    "2@P0wCq0m3R7bC5w8kJgyEUvE8g4mR6qJ1u5o0dQ+K0nH1Lf6xw1GZrJH9fdQmKX3xJfN0oT2XQ5YV8W2v4u7aV1I=,\
     Q9Y8x7W6v5U4t3S2r1Q0p9O8n7M6l5K4j3I2h1G0f9E8d7C6b5A4z3Y2x1W0=,K8j7H6g5F4d3S2a1Q0w9E8r7T6y5U4i3O2p1L0k9J8h7G6f5D4s3A2z1X0c9V8=,\
     v7B6n5M4k3J2h1G0f9D8s7A6z5X4c3V2b1N0m9L8k7J6h5G4f3D2s1A0q9W8e7R6="
        .to_owned()
}

/// Names of all sample chats.
pub fn sample_ids() -> Vec<&'static str> {
    SAMPLES.iter().map(|sample| sample.id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::AppDirs;
    use crate::settings::Settings;

    // Encode the identical demo portraits, photo and sticker once per test
    // binary. Each app gets its own files and deletes them on drop.
    fn fixture() -> (
        tempfile::TempDir,
        App,
        std::sync::mpsc::Sender<crate::backend::Event>,
    ) {
        use std::fs;
        use std::path::PathBuf;
        use std::sync::OnceLock;

        static FILES: OnceLock<Vec<(PathBuf, Vec<u8>)>> = OnceLock::new();
        let dir = tempfile::tempdir().unwrap();
        let (mut app, events) = App::headless(AppDirs::under(dir.path()), Settings::default());
        let files = FILES.get_or_init(|| {
            let seed = tempfile::tempdir().unwrap();
            let (mut sample, _) = App::headless(AppDirs::under(seed.path()), Settings::default());
            populate(&mut sample);
            let mut files = Vec::new();
            for folder in [
                sample.dirs.avatar_cache_dir(),
                sample.dirs.media_cache_dir(),
            ] {
                for entry in fs::read_dir(folder).unwrap() {
                    let path = entry.unwrap().path();
                    let relative = path.strip_prefix(&sample.dirs.cache).unwrap().to_owned();
                    files.push((relative, fs::read(path).unwrap()));
                }
            }
            files
        });
        fs::create_dir_all(app.dirs.avatar_cache_dir()).unwrap();
        fs::create_dir_all(app.dirs.media_cache_dir()).unwrap();
        for (relative, bytes) in files {
            fs::write(app.dirs.cache.join(relative), bytes).unwrap();
        }
        populate(&mut app);
        (dir, app, events)
    }

    pub(super) fn app() -> (tempfile::TempDir, App) {
        let (dir, app, _) = fixture();
        (dir, app)
    }

    fn attached() -> (tempfile::TempDir, App, egui::Context) {
        let (dir, mut app) = app();
        let ctx = egui::Context::default();
        app.attach(&ctx);
        (dir, app, ctx)
    }

    /// Allow layout, scroll positions and hit targets to settle.
    pub(super) fn render(app: &mut App, ctx: &egui::Context) {
        for _ in 0..3 {
            frame_with(app, ctx, Vec::new());
        }
    }

    #[test]
    fn static_screens_stop_requesting_immediate_repaints() {
        for (pixels_per_point, zoom) in [(1.0, 1.0), (2.0, 0.8), (2.0, 1.25)] {
            for page in [
                "empty",
                "chat",
                "archived",
                "many-chats",
                "long",
                "settings",
            ] {
                let (_dir, mut app) = app();
                app.settings.zoom = zoom;
                apply_flags(&mut app, Some(page));
                let ctx = egui::Context::default();
                app.attach(&ctx);
                let mut delay = std::time::Duration::ZERO;
                for pass in 0..120 {
                    let mut input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1180.0, 780.0),
                        )),
                        time: Some(pass as f64 / 60.0),
                        focused: false,
                        ..Default::default()
                    };
                    let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
                    viewport.focused = Some(false);
                    viewport.native_pixels_per_point = Some(pixels_per_point);
                    let mut output = ctx.run_ui(input, |ui| {
                        app.background_frame(ui.ctx());
                        app.frame_ui(ui);
                    });
                    delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
                    output.textures_delta.clear();
                }
                assert!(
                    !delay.is_zero(),
                    "{page} keeps repainting at {pixels_per_point} px/point and zoom {zoom}: {:?}",
                    ctx.repaint_causes()
                );
            }
        }
    }

    #[test]
    fn the_sample_has_every_kind_of_row() {
        let (_dir, app) = app();
        assert!(app.chats.len() >= 5);
        assert!(app.chats.iter().any(|chat| chat.is_group()));
        assert!(app.chats.iter().any(|chat| chat.archived));
        assert!(app.chats.iter().any(|chat| chat.pinned));
        let ada = app.conversations.get(sample_ids()[0]).expect("first chat");
        assert!(
            ada.messages
                .iter()
                .any(|m| matches!(m.content, Content::Image { .. }))
        );
        assert!(
            ada.messages
                .iter()
                .any(|m| matches!(m.content, Content::Revoked))
        );
        assert!(
            ada.messages
                .iter()
                .any(|m| matches!(m.content, Content::ViewOnce { opened: true, .. }))
        );
        assert!(ada.messages.iter().any(|m| m.quoted.is_some()));
    }

    #[test]
    fn demo_assets_stay_in_the_demo_directories() {
        let (_dir, mut app) = app();
        let avatar = app.avatar(sample_ids()[0]).expect("sample avatar");
        assert!(avatar.starts_with(app.dirs.avatar_cache_dir()));
        assert!(avatar.is_file());
        apply_flags(&mut app, Some("voice"));
        assert!(app.dirs.media_cache_dir().join("demo-voice.ogg").is_file());
        apply_flags(&mut app, Some("video"));
        assert!(app.dirs.media_cache_dir().join("demo-h264.mp4").is_file());
        assert!(
            app.conversations[SAMPLES[0].id]
                .message("demo-h264")
                .unwrap()
                .thumbnail
                .is_some()
        );
    }

    #[test]
    fn every_surface_lays_out() {
        let (_dir, mut app, ctx) = attached();
        render(&mut app, &ctx);
        for id in sample_ids() {
            apply_flags(&mut app, Some(id));
            render(&mut app, &ctx);
        }
        for page in [
            "many-chats",
            "empty",
            "settings",
            "settings-search",
            "image-preview",
            "draft",
            "chat-search",
            "chat-search-day",
            "update",
            "shortcuts",
            "about",
            "info",
            "forward",
            "unlink",
            "new-contact",
            "light",
            "archived",
            "archive-only",
            "offline",
            "syncing",
            "picker",
            "stickers",
            "typing",
            "mention",
            "emoji-complete",
            "typers",
            "nosidebar",
            "search",
            "staged",
            "compose-emoji",
            "voice",
            "video",
            "inline-video",
            "portrait-video",
            "video-preview",
            "portrait-video-preview",
            "tiktok",
            "tiktok-loading",
            "tiktok-failed",
            "tiktok-photos",
            "facebook",
            "facebook-video",
            "facebook-preview",
            "facebook-video-preview",
            "recording",
            "gifs",
            "gifs-badkey",
        ] {
            let (_dir, mut app) = self::app();
            apply_flags(&mut app, Some(page));
            render(&mut app, &ctx);
        }
        for page in ["login", "login-expired", "pair", "phone"] {
            let (_dir, mut app) = self::app();
            apply_flags(&mut app, Some(page));
            render(&mut app, &ctx);
            assert!(!app.is_linked());
        }
    }

    #[test]
    fn macos_headers_fit_when_zoomed_with_and_without_the_sidebar() {
        for zoom in [0.6, 1.0, 2.0] {
            for page in [
                "chat",
                "nosidebar",
                "settings",
                "settings,nosidebar",
                "empty,nosidebar",
                "archived",
                "offline",
                "login",
            ] {
                let (_dir, mut app) = self::app();
                app.settings.zoom = zoom;
                apply_flags(&mut app, Some(page));
                let ctx = egui::Context::default();
                app.attach(&ctx);
                crate::theme::preview_macos(&ctx);
                render(&mut app, &ctx);
                assert!(
                    (crate::theme::traffic_light_inset(&ctx) * ctx.zoom_factor() - 84.0).abs()
                        < 0.01
                );
                let mut input = egui::RawInput::default();
                input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .fullscreen = Some(true);
                let mut output = ctx.run_ui(input, |ui| {
                    assert_eq!(crate::theme::traffic_light_inset(ui.ctx()), 0.0);
                    app.frame_ui(ui);
                });
                output.textures_delta.clear();
            }
        }
    }

    /// Runs one frame with input events.
    fn frame_with(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1180.0, 780.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                let ctx = ui.ctx().clone();
                app.background_frame(&ctx);
                app.frame_ui(ui);
            },
        );
        output.textures_delta.clear();
    }

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn tiktok_photo_posts_page_open_in_the_viewer_and_the_badge_opens_tiktok() {
        let (_dir, mut app) = app();
        apply_flags(&mut app, Some("tiktok-photos"));
        let chat = SAMPLES[0].id;
        let ctx = egui::Context::default();
        app.attach(&ctx);
        render(&mut app, &ctx);
        let rect = ctx
            .data(|data| {
                data.get_temp::<egui::Rect>(
                    crate::ui::conversation::bubble_id(chat, "demo-tiktok").with("tiktok"),
                )
            })
            .unwrap();
        let click = |app: &mut App, pos: egui::Pos2| {
            app.actions.clear();
            for pressed in [true, false] {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1180.0, 780.0),
                        )),
                        events: vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        ..Default::default()
                    },
                    |ui| crate::ui::show(app, ui),
                );
                output.textures_delta.clear();
            }
            std::mem::take(&mut app.actions)
        };
        let photo = |index: usize| {
            crate::model::Action::PreviewImage(
                app.dirs
                    .cache
                    .join("tiktok")
                    .join(format!("demo.p{index}.jpg")),
            )
        };
        let (first, second) = (photo(0), photo(1));
        assert_eq!(click(&mut app, rect.center()), [first]);
        let next = egui::pos2(rect.right() - 24.0, rect.center().y);
        assert!(
            click(&mut app, next).is_empty(),
            "paging is the bubble's own"
        );
        assert_eq!(click(&mut app, rect.center()), [second]);
        assert_eq!(
            click(&mut app, rect.min + egui::vec2(20.0, 16.0)),
            [crate::model::Action::OpenUrl(
                "https://vm.tiktok.com/ZMdemo01/".into()
            )]
        );
    }

    #[test]
    fn tiktok_links_play_in_place_unless_switched_off() {
        for (own, inline) in [(false, true), (true, true), (false, false)] {
            let (_dir, mut app) = app();
            app.settings.tiktok_inline = inline;
            apply_flags(&mut app, Some("tiktok"));
            let chat = SAMPLES[0].id;
            app.conversations
                .get_mut(chat)
                .unwrap()
                .message_mut("demo-tiktok")
                .unwrap()
                .from_me = own;
            let ctx = egui::Context::default();
            app.attach(&ctx);
            render(&mut app, &ctx);
            let rect = ctx.data(|data| {
                data.get_temp::<egui::Rect>(
                    crate::ui::conversation::bubble_id(chat, "demo-tiktok").with("tiktok"),
                )
            });
            let Some(rect) = rect else {
                assert!(!inline, "the player is drawn while switched on");
                continue;
            };
            assert!(inline, "switched off, the link stays a link");
            assert!(
                (rect.height() / rect.width() - 16.0 / 9.0).abs() < 0.01,
                "{rect:?}"
            );
            app.actions.clear();
            for pressed in [true, false] {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1180.0, 780.0),
                        )),
                        events: vec![
                            egui::Event::PointerMoved(rect.center()),
                            egui::Event::PointerButton {
                                pos: rect.center(),
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        ..Default::default()
                    },
                    |ui| crate::ui::show(&mut app, ui),
                );
                output.textures_delta.clear();
            }
            assert_eq!(
                app.actions
                    .iter()
                    .filter(|action| matches!(action, crate::model::Action::PlayTikTok { chat: id, message, link } if id == chat && message == "demo-tiktok" && link == "https://vm.tiktok.com/ZMdemo01/"))
                    .count(),
                1
            );
            assert!(!app.actions.iter().any(|action| matches!(
                action,
                crate::model::Action::OpenUrl(_) | crate::model::Action::OpenFile(_)
            )));
        }
    }

    #[test]
    fn facebook_links_play_in_place_in_their_shape_unless_switched_off() {
        for (page, link, ratio) in [
            (
                "facebook",
                "https://www.facebook.com/share/r/1Demo2Reel/",
                16.0 / 9.0,
            ),
            (
                "facebook-video",
                "https://www.facebook.com/watch/?v=1234567890123",
                9.0 / 16.0,
            ),
        ] {
            for inline in [true, false] {
                let (_dir, mut app) = app();
                app.settings.facebook_inline = inline;
                apply_flags(&mut app, Some(page));
                let chat = SAMPLES[0].id;
                let ctx = egui::Context::default();
                app.attach(&ctx);
                render(&mut app, &ctx);
                let rect = ctx.data(|data| {
                    data.get_temp::<egui::Rect>(
                        crate::ui::conversation::bubble_id(chat, "demo-facebook").with("tiktok"),
                    )
                });
                let Some(rect) = rect else {
                    assert!(!inline, "{page}: the player is drawn while switched on");
                    continue;
                };
                assert!(inline, "{page}: switched off, the link stays a link");
                assert!(
                    (rect.height() / rect.width() - ratio).abs() < 0.01,
                    "{page}: {rect:?}"
                );
                let click = |app: &mut App, pos: egui::Pos2| {
                    app.actions.clear();
                    for pressed in [true, false] {
                        let mut output = ctx.run_ui(
                            egui::RawInput {
                                screen_rect: Some(egui::Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    egui::vec2(1180.0, 780.0),
                                )),
                                events: vec![
                                    egui::Event::PointerMoved(pos),
                                    egui::Event::PointerButton {
                                        pos,
                                        button: egui::PointerButton::Primary,
                                        pressed,
                                        modifiers: egui::Modifiers::NONE,
                                    },
                                ],
                                ..Default::default()
                            },
                            |ui| crate::ui::show(app, ui),
                        );
                        output.textures_delta.clear();
                    }
                    std::mem::take(&mut app.actions)
                };
                let actions = click(&mut app, rect.center());
                assert!(
                    actions.iter().any(|action| matches!(
                        action,
                        crate::model::Action::PlayTikTok { chat: id, message, link: played }
                            if id == chat && message == "demo-facebook" && played == link
                    )),
                    "{page}: {actions:?}"
                );
                assert_eq!(
                    click(&mut app, rect.min + egui::vec2(20.0, 16.0)),
                    [crate::model::Action::OpenUrl(link.into())],
                    "{page}: the Facebook badge opens the post"
                );
            }
        }
    }

    #[test]
    fn double_click_enlarges_linked_videos_while_they_download() {
        for (page, message) in [
            ("facebook-video", "demo-facebook"),
            ("facebook", "demo-facebook"),
            ("tiktok", "demo-tiktok"),
        ] {
            let (_dir, mut app, ctx) = attached();
            apply_flags(&mut app, Some(page));
            let chat = SAMPLES[0].id;
            let link = app
                .tiktok_link(app.conversations[chat].message(message).unwrap())
                .unwrap();
            let crate::tiktok::Load::Ready(clip) = app.tiktok.get_mut(&link).unwrap() else {
                panic!("expected a cached post");
            };
            clip.video = None;
            // Even landscape Facebook cards can contain a portrait video.
            (clip.width, clip.height) = (360, 640);
            render(&mut app, &ctx);
            let rect = ctx
                .data(|data| {
                    data.get_temp::<egui::Rect>(
                        crate::ui::conversation::bubble_id(chat, message).with("tiktok"),
                    )
                })
                .unwrap();
            let pos = rect.center();
            frame_with(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
            for double in [false, true] {
                for pressed in [true, false] {
                    frame_with(
                        &mut app,
                        &ctx,
                        vec![egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        }],
                    );
                }
                assert_eq!(app.video_preview.is_some(), double, "{page}");
            }
            render(&mut app, &ctx);
            let canvas = ctx
                .data(|data| data.get_temp::<egui::Rect>(egui::Id::new("video-preview-canvas")))
                .unwrap();
            assert!(canvas.height() > rect.height());
            assert!((canvas.aspect_ratio() - 9.0 / 16.0).abs() < 0.005);
            frame_with(
                &mut app,
                &ctx,
                vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
            );
            assert!(app.video_preview.is_none());
        }
    }

    #[test]
    fn video_click_plays_inline_and_double_click_expands_without_opening_another_app() {
        for (thumbnail, own) in [(true, false), (false, false), (true, true)] {
            let (_dir, mut app) = app();
            apply_flags(&mut app, Some("inline-video"));
            let chat = SAMPLES[0].id;
            let row = app
                .conversations
                .get_mut(chat)
                .unwrap()
                .message_mut("demo-inline-video")
                .unwrap();
            row.from_me = own;
            if !thumbnail {
                row.thumbnail = None;
            }
            let ctx = egui::Context::default();
            app.attach(&ctx);
            render(&mut app, &ctx);
            let rect = ctx
                .data(|data| {
                    data.get_temp::<egui::Rect>(
                        crate::ui::conversation::bubble_id(chat, "demo-inline-video").with("video"),
                    )
                })
                .unwrap();
            app.actions.clear();
            for pressed in [true, false, true, false] {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1180.0, 780.0),
                        )),
                        events: vec![
                            egui::Event::PointerMoved(rect.center()),
                            egui::Event::PointerButton {
                                pos: rect.center(),
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        ..Default::default()
                    },
                    |ui| crate::ui::show(&mut app, ui),
                );
                output.textures_delta.clear();
            }
            assert_eq!(app.actions.iter().filter(|action| matches!(action, crate::model::Action::PlayVideo { chat: id, message } if id == chat && message == "demo-inline-video")).count(), 1);
            assert_eq!(app.actions.iter().filter(|action| matches!(action, crate::model::Action::PreviewVideo { chat: id, message } if id == chat && message == "demo-inline-video")).count(), 1);
            assert!(
                !app.actions
                    .iter()
                    .any(|action| matches!(action, crate::model::Action::OpenFile(_)))
            );
        }
    }

    #[test]
    fn multiline_chat_previews_show_the_hidden_line_on_hover() {
        let (_dir, mut app) = app();
        app.typing.clear();
        let ctx = egui::Context::default();
        app.attach(&ctx);
        let chat = SAMPLES[0].id;
        let last = app
            .chats
            .iter_mut()
            .find(|row| row.id == chat)
            .unwrap()
            .last
            .as_mut()
            .unwrap();
        last.summary = "Short first line".into();
        last.full = "Short first line\nHidden preview tail marker".into();
        render(&mut app, &ctx);
        let area = ctx
            .read_response(crate::ui::chats::preview_id(chat))
            .expect("multiline preview hover area")
            .rect;
        let mut text = Vec::new();
        for step in 0..8 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1180.0, 780.0),
                    )),
                    time: Some(10.0 + f64::from(step) * 0.3),
                    events: if step == 0 {
                        vec![egui::Event::PointerMoved(area.center())]
                    } else {
                        Vec::new()
                    },
                    ..Default::default()
                },
                |ui| {
                    app.background_frame(ui.ctx());
                    app.frame_ui(ui);
                },
            );
            output.textures_delta.clear();
            text = output
                .shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
        }
        assert!(
            text.iter()
                .any(|line| line.contains("Hidden preview tail marker")),
            "tooltip paints the hidden line: {text:?}"
        );
        let last = app
            .chats
            .iter_mut()
            .find(|row| row.id == chat)
            .unwrap()
            .last
            .as_mut()
            .unwrap();
        last.full = last.summary.clone();
        render(&mut app, &ctx);
        assert!(
            ctx.read_response(crate::ui::chats::preview_id(chat))
                .is_none(),
            "a short preview needs no tooltip"
        );
    }

    #[test]
    fn preview_copy_is_one_image_command_and_leaves_the_draft_alone() {
        let (_dir, mut app) = app();
        app.image_preview = Some(crate::image_preview::PreviewState::new(
            "fixture.png".into(),
        ));
        app.composer = "Keep draft".into();
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::Copy, egui::Event::Copy],
                ..Default::default()
            },
            |ui| crate::ui::keys::handle(&mut app, ui.ctx()),
        );
        output.textures_delta.clear();
        assert_eq!(
            app.actions
                .iter()
                .filter(|a| matches!(a, crate::model::Action::CopyImage(_)))
                .count(),
            1
        );
        assert_eq!(app.composer, "Keep draft");
    }

    #[test]
    fn a_photo_preview_keeps_keyboard_input_out_of_the_draft() {
        let (_dir, mut app, ctx) = attached();
        app.composer = "Keep this draft".into();
        render(&mut app, &ctx);
        app.actions
            .push(crate::model::Action::PreviewImage(sample_files(&app).0));
        frame_with(&mut app, &ctx, Vec::new());
        assert!(app.image_preview.is_some());
        frame_with(
            &mut app,
            &ctx,
            vec![
                egui::Event::Text("unwanted".into()),
                egui::Event::Paste("paste".into()),
                key(egui::Key::Enter, egui::Modifiers::NONE),
            ],
        );
        assert_eq!(app.composer, "Keep this draft");
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert!(app.image_preview.is_none());
        assert_eq!(app.composer, "Keep this draft");
    }

    #[test]
    fn expanded_video_fits_its_aspect_ratio_without_a_surrounding_panel() {
        for zoom in [1.0, 2.0] {
            for (width, height) in [(640, 360), (360, 640), (480, 480), (1920, 240)] {
                let (_dir, mut app) = app();
                apply_flags(&mut app, Some("inline-video"));
                app.settings.zoom = zoom;
                let chat = SAMPLES[0].id;
                let media = app
                    .conversations
                    .get_mut(chat)
                    .unwrap()
                    .message_mut("demo-inline-video")
                    .unwrap()
                    .content
                    .media_mut()
                    .unwrap();
                media.width = Some(width);
                media.height = Some(height);
                media.path = None;
                media.state = crate::model::MediaState::Downloading;
                app.actions.push(crate::model::Action::PreviewVideo {
                    chat: chat.into(),
                    message: "demo-inline-video".into(),
                });
                let ctx = egui::Context::default();
                app.attach(&ctx);
                render(&mut app, &ctx);
                let rect = |id| {
                    ctx.data(|data| data.get_temp::<egui::Rect>(egui::Id::new(id)))
                        .unwrap()
                };
                let canvas = rect("video-preview-canvas");
                let bounds = rect("video-preview-bounds");
                assert!((canvas.aspect_ratio() - width as f32 / height as f32).abs() < 0.005);
                assert!(
                    (bounds.width() - canvas.width()).abs() < 1.0,
                    "no side panels"
                );
                assert!(
                    (bounds.height() - canvas.height()).abs() < 1.0,
                    "no title or control bars outside the video"
                );
                assert!(
                    ctx.content_rect().contains_rect(bounds),
                    "{width}x{height} at zoom {zoom}: {bounds:?} outside {:?}",
                    ctx.content_rect()
                );
            }
        }
    }

    #[test]
    fn image_preview_wraps_the_fitted_picture_without_empty_bands() {
        let dir = tempfile::tempdir().unwrap();
        for (width, height) in [(900u32, 1200u32), (1600, 400), (120, 90)] {
            // WhatsApp's long file names must not widen the panel.
            let path = dir.path().join(format!(
                "1203634050838010434_g_us-AC7A99455D4DAE58158B3029B7D56742-{width}x{height}.png"
            ));
            image::RgbImage::from_pixel(width, height, image::Rgb([90, 140, 200]))
                .save(&path)
                .unwrap();
            let (_dir, mut app) = app();
            let ctx = egui::Context::default();
            app.attach(&ctx);
            let image = egui::Image::new(crate::ui::conversation::file_uri(&path));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !matches!(
                image.load_for_size(&ctx, egui::vec2(320.0, 260.0)),
                Ok(egui::load::TexturePoll::Ready { .. })
            ) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "fixture image must decode before measuring the preview"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            app.image_preview = Some(crate::image_preview::PreviewState::new(path));
            app.focus_composer = false;
            render(&mut app, &ctx);
            let rect = |name: &str| {
                ctx.data(|data| {
                    data.get_temp::<egui::Rect>(egui::Id::new("image-preview").with(name))
                })
                .unwrap()
            };
            let (picture, bounds) = (rect("picture"), rect("bounds"));
            let content = ctx.content_rect();
            let label = format!("{width}x{height}: {picture:?} in {bounds:?}");
            assert!(
                (picture.aspect_ratio() - width as f32 / height as f32).abs() < 0.01,
                "{label}"
            );
            assert!(bounds.contains_rect(picture), "{label}");
            assert!(content.contains_rect(bounds), "{label}");
            assert!(
                (bounds.center().x - content.center().x).abs() < 1.0
                    && (bounds.center().y - content.center().y).abs() < 1.0,
                "{label} is centered"
            );
            // Only the frame's margin and stroke, 15 points, beside and below
            // the picture; a small image keeps room for the title row's controls.
            assert!(
                (bounds.bottom() - picture.bottom() - 15.0).abs() < 1.0,
                "no band below {label}"
            );
            let inner = bounds.width() - 30.0;
            if width >= 360 {
                assert!(
                    (inner - picture.width()).abs() < 1.0,
                    "no bands beside {label}"
                );
            } else {
                assert!((inner - 360.0).abs() < 1.0, "{label}");
                assert!(
                    (picture.center().x - bounds.center().x).abs() < 1.0,
                    "{label}"
                );
            }

            // At the original size a large photo scrolls inside the window.
            app.actions.push(crate::model::Action::ImageActualSize);
            render(&mut app, &ctx);
            let (picture, bounds) = (rect("picture"), rect("bounds"));
            let label = format!("{width}x{height} at 100%: {picture:?} in {bounds:?}");
            assert!((picture.width() - width as f32).abs() < 1.0, "{label}");
            assert!(content.contains_rect(bounds), "{label}");
            assert_eq!(
                picture.height() > bounds.height(),
                height == 1200,
                "{label}"
            );
        }
    }

    #[test]
    fn expanded_video_keeps_keyboard_and_paste_out_of_the_draft() {
        use crate::model::{Action, MediaState};
        let (_dir, mut app) = app();
        apply_flags(&mut app, Some("inline-video"));
        let chat = SAMPLES[0].id;
        let media = app
            .conversations
            .get_mut(chat)
            .unwrap()
            .message_mut("demo-inline-video")
            .unwrap()
            .content
            .media_mut()
            .unwrap();
        media.path = None;
        media.state = MediaState::Downloading;
        let ctx = egui::Context::default();
        app.attach(&ctx);
        app.composer = "Keep this draft".into();
        render(&mut app, &ctx);
        app.actions.push(Action::PreviewVideo {
            chat: chat.into(),
            message: "demo-inline-video".into(),
        });
        frame_with(&mut app, &ctx, Vec::new());
        assert!(app.video_preview.is_some());
        frame_with(
            &mut app,
            &ctx,
            vec![
                egui::Event::Text("unwanted".into()),
                egui::Event::Paste("paste".into()),
                key(egui::Key::Enter, egui::Modifiers::NONE),
                key(egui::Key::Space, egui::Modifiers::NONE),
                key(egui::Key::F, egui::Modifiers::COMMAND),
            ],
        );
        assert!(app.video_preview.is_some());
        assert_eq!(app.composer, "Keep this draft");
        assert!(app.pending.is_empty());
        assert!(app.chat_search.chat.is_none());
        let canvas = ctx
            .data(|data| data.get_temp::<egui::Rect>(egui::Id::new("video-preview-canvas")))
            .unwrap();
        assert!(canvas.width() > 900.0 && canvas.height() > 500.0);
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert!(app.video_preview.is_none());
        assert_eq!(app.composer, "Keep this draft");
    }

    #[test]
    fn find_shortcuts_keep_chat_and_settings_search_separate() {
        let (_dir, mut app, ctx) = attached();
        render(&mut app, &ctx);
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::F, egui::Modifiers::COMMAND)],
        );
        assert_eq!(app.chat_search.chat, app.open_chat);
        frame_with(&mut app, &ctx, Vec::new());
        assert!(ctx.memory(|m| m.has_focus(egui::Id::new("conversation-search"))));
        if let Some(chat) = &app.open_chat {
            app.chat_search.hits = app.conversations[chat]
                .messages
                .iter()
                .rev()
                .take(2)
                .cloned()
                .collect();
        }
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
        );
        assert_eq!(app.chat_search.selected, Some(0));
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Enter, egui::Modifiers::SHIFT)],
        );
        assert_eq!(app.chat_search.selected, Some(1));
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert!(app.chat_search.chat.is_none());
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::F, egui::Modifiers::COMMAND)],
        );
        assert_eq!(app.chat_search.chat, app.open_chat);
        frame_with(
            &mut app,
            &ctx,
            vec![key(
                egui::Key::F,
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            )],
        );
        frame_with(&mut app, &ctx, Vec::new());
        assert!(app.chat_search.chat.is_none());
        assert!(ctx.memory(|m| m.has_focus(egui::Id::new("chat-search"))));
        app.page = Page::Settings;
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::F, egui::Modifiers::COMMAND)],
        );
        frame_with(&mut app, &ctx, Vec::new());
        assert!(ctx.memory(|m| m.has_focus(egui::Id::new("settings-search"))));
        app.settings_search = "receipts".into();
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert!(app.settings_search.is_empty());
        assert_eq!(app.page, Page::Settings);
    }

    #[test]
    fn enter_sends_and_shift_enter_breaks_the_line() {
        let (_dir, mut app, ctx) = attached();
        app.focus_composer = true;
        render(&mut app, &ctx);
        frame_with(&mut app, &ctx, vec![egui::Event::Text("hello".into())]);
        assert_eq!(app.composer, "hello");
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Enter, egui::Modifiers::SHIFT)],
        );
        assert_eq!(app.composer, "hello\n", "Shift+Enter adds a line");
        frame_with(&mut app, &ctx, vec![egui::Event::Text("there".into())]);
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
        );
        assert_eq!(app.composer, "", "Enter sends");
    }

    #[test]
    fn emoji_autocomplete_selects_with_the_keyboard() {
        let (_dir, mut app, ctx) = attached();
        render(&mut app, &ctx);

        frame_with(&mut app, &ctx, vec![egui::Event::Text(":".into())]);
        render(&mut app, &ctx);
        assert_eq!(app.composer, ":");
        assert_eq!(app.emoji_start, Some(0));
        assert_eq!(app.picker, None);
        assert!(ctx.memory(|memory| memory.has_focus(app.composer_id())));

        frame_with(&mut app, &ctx, vec![egui::Event::Text("gri".into())]);
        render(&mut app, &ctx);
        assert_eq!(app.composer, ":gri");
        assert_eq!(app.emoji_selected, 0, "a new query selects its first match");
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::ArrowDown, egui::Modifiers::NONE)],
        );
        assert_eq!(app.emoji_selected, 1);
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
        );
        render(&mut app, &ctx);

        assert!(!app.composer.is_empty() && !app.composer.contains(':'));
        assert!(app.emoji_start.is_none());
        assert_eq!(app.picker, None);
        assert_eq!(app.settings.recent_emoji.first(), Some(&app.composer));
        assert!(ctx.memory(|memory| memory.has_focus(app.composer_id())));
    }

    #[test]
    fn emoji_autocomplete_prefers_the_tongue_face_only_for_the_emoticon() {
        for (query, expected) in [("P", "😛"), ("p", "😛"), ("pe", "😔")] {
            let (_dir, mut app, ctx) = attached();
            render(&mut app, &ctx);
            for text in ["hello ", ":", query] {
                frame_with(&mut app, &ctx, vec![egui::Event::Text(text.into())]);
            }
            frame_with(
                &mut app,
                &ctx,
                vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
            );
            assert_eq!(app.composer, format!("hello {expected}"), ":{query}");
        }
    }

    #[test]
    fn enter_keeps_its_normal_behavior_when_no_emoji_matches() {
        let (_dir, mut app, ctx) = attached();
        render(&mut app, &ctx);

        frame_with(&mut app, &ctx, vec![egui::Event::Text(":".into())]);
        frame_with(
            &mut app,
            &ctx,
            vec![egui::Event::Text("notarealemojiquery".into())],
        );
        render(&mut app, &ctx);
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
        );

        assert!(app.composer.is_empty(), "Enter sends the literal text");
        assert!(app.emoji_start.is_none());
    }

    #[test]
    fn escape_dismisses_emoji_autocomplete_without_changing_text() {
        let (_dir, mut app, ctx) = attached();
        render(&mut app, &ctx);

        frame_with(&mut app, &ctx, vec![egui::Event::Text(":".into())]);
        frame_with(&mut app, &ctx, vec![egui::Event::Text("gri".into())]);
        render(&mut app, &ctx);
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        render(&mut app, &ctx);

        assert_eq!(app.composer, ":gri");
        assert!(app.emoji_start.is_none());
        assert!(ctx.memory(|memory| memory.has_focus(app.composer_id())));
    }

    #[test]
    fn space_ends_emoji_autocomplete_as_literal_text() {
        let (_dir, mut app, ctx) = attached();
        render(&mut app, &ctx);

        frame_with(&mut app, &ctx, vec![egui::Event::Text(":".into())]);
        frame_with(&mut app, &ctx, vec![egui::Event::Text("gri".into())]);
        frame_with(&mut app, &ctx, vec![egui::Event::Text(" ".into())]);

        assert_eq!(app.composer, ":gri ");
        assert!(app.emoji_start.is_none());
    }

    #[test]
    fn configured_send_shortcut_bypasses_emoji_autocomplete() {
        let (_dir, mut app) = app();
        let ctx = egui::Context::default();
        app.settings.enter_sends = false;
        app.attach(&ctx);
        render(&mut app, &ctx);

        frame_with(&mut app, &ctx, vec![egui::Event::Text(":".into())]);
        frame_with(&mut app, &ctx, vec![egui::Event::Text("gri".into())]);
        render(&mut app, &ctx);
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Enter, egui::Modifiers::COMMAND)],
        );

        assert!(app.composer.is_empty(), "Ctrl+Enter still sends");
        assert!(app.emoji_start.is_none());
    }

    #[test]
    fn chat_switch_keeps_cursor_and_selection_with_each_draft() {
        let (_dir, mut app, ctx) = attached();
        render(&mut app, &ctx);
        let first = app.open_chat.clone().expect("sample chat");
        let second = SAMPLES[1].id.to_owned();
        let switch = |app: &mut App, chat: String| {
            app.actions.push(crate::model::Action::OpenChat(chat));
            render(app, &ctx);
            assert!(ctx.memory(|memory| memory.has_focus(app.composer_id())));
        };
        let type_text = |app: &mut App, text: &str| {
            frame_with(app, &ctx, vec![egui::Event::Text(text.into())]);
        };
        type_text(&mut app, "hello there");
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::ArrowLeft, egui::Modifiers::NONE)],
        );
        switch(&mut app, second.clone());
        type_text(&mut app, "two");
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::A, egui::Modifiers::COMMAND)],
        );
        switch(&mut app, first.clone());
        type_text(&mut app, "!");
        assert_eq!(app.composer, "hello ther!e");
        switch(&mut app, second.clone());
        type_text(&mut app, "three");
        assert_eq!(app.composer, "three");
        app.backend.record_demo_commands();
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
        );
        let sent: Vec<_> = app
            .backend
            .take_demo_commands()
            .into_iter()
            .filter_map(|command| match command {
                crate::backend::Command::SendText { chat, text, .. } => Some((chat, text)),
                _ => None,
            })
            .collect();
        assert_eq!(sent, vec![(second, "three".to_owned())]);
        assert!(app.composer.is_empty());
        assert_eq!(app.draft_for(&first), Some("hello ther!e"));
    }

    #[test]
    fn escape_returns_from_search_to_the_composer() {
        let (_dir, mut app, ctx) = attached();
        render(&mut app, &ctx);

        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::K, egui::Modifiers::COMMAND)],
        );
        render(&mut app, &ctx);
        assert!(ctx.memory(|memory| memory.has_focus(egui::Id::new("chat-search"))));

        frame_with(&mut app, &ctx, vec![egui::Event::Text("ada".into())]);
        assert_eq!(app.search, "ada");
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        render(&mut app, &ctx);

        assert!(app.search.is_empty());
        assert!(ctx.memory(|memory| memory.has_focus(app.composer_id())));
    }

    #[test]
    fn at_sign_selects_a_group_member_without_leaving_the_composer() {
        let (_dir, mut app, ctx) = attached();
        app.actions
            .push(crate::model::Action::OpenChat(SAMPLES[1].id.into()));
        render(&mut app, &ctx);

        frame_with(&mut app, &ctx, vec![egui::Event::Text("@".into())]);
        frame_with(&mut app, &ctx, vec![egui::Event::Text("mi".into())]);
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
        );

        assert_eq!(app.composer, "@Mira ");
        assert!(app.mention_start.is_none());
        assert!(ctx.memory(|memory| memory.has_focus(app.composer_id())));
    }

    #[test]
    fn right_click_anywhere_on_a_message_opens_its_menu() {
        let (_dir, mut app, ctx) = attached();
        for _ in 0..3 {
            render(&mut app, &ctx);
        }
        let chat = sample_ids()[0].to_owned();
        // Test right-click through an inner link-preview response.
        let id = crate::ui::conversation::bubble_id(&chat, "ada-link");
        let rect = ctx
            .read_response(id)
            .expect("the link message is on screen")
            .rect;
        assert!(
            rect.top() >= 0.0 && rect.bottom() <= 780.0,
            "the hit rect follows the preview after scrolling: {rect:?}"
        );
        let on_card = rect.left_top() + egui::vec2(rect.width() / 2.0, 40.0);
        let button = |pressed| egui::Event::PointerButton {
            pos: on_card,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame_with(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(on_card), button(true)],
        );
        frame_with(&mut app, &ctx, vec![button(false)]);
        let popup = id.with("popup");
        assert!(
            egui::Popup::is_id_open(&ctx, popup),
            "a right-click on the preview card opens the message menu"
        );
        render(&mut app, &ctx);
        assert!(egui::Popup::is_id_open(&ctx, popup), "and it stays open");
    }

    #[test]
    fn an_opened_chat_stays_at_its_end_until_the_reader_scrolls() {
        let (_dir, mut app, ctx) = attached();
        for _ in 0..3 {
            render(&mut app, &ctx);
        }
        assert!(app.at_bottom, "opens at the end");
        // Keep the view pinned when content grows after opening.
        let chat = sample_ids()[0].to_owned();
        let when = crate::util::now();
        let tall = message(
            &chat,
            "late-tall",
            false,
            when,
            Content::text("a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl"),
        );
        app.conversations
            .get_mut(&chat)
            .expect("open chat")
            .messages
            .push(tall);
        for _ in 0..3 {
            render(&mut app, &ctx);
        }
        assert!(app.at_bottom, "still at the end after content grew");
        assert!(app.scroll_to_bottom, "and still pinned");
        // Wheel input releases automatic bottom pinning.
        frame_with(
            &mut app,
            &ctx,
            vec![
                egui::Event::PointerMoved(egui::pos2(800.0, 400.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, 300.0),
                    modifiers: egui::Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                },
            ],
        );
        assert!(!app.scroll_to_bottom, "a wheel releases the pin");
    }

    #[test]
    fn long_history_skips_offscreen_layout_and_preserves_search_and_prepend_anchors() {
        let (_dir, mut app) = app();
        long_history(&mut app, 1000);
        let ctx = egui::Context::default();
        app.attach(&ctx);
        render(&mut app, &ctx);
        let count = || {
            ctx.data(|data| data.get_temp::<usize>(egui::Id::new("message-layout-count")))
                .unwrap()
        };
        assert!(count() < 40, "only visible rows and overscan: {}", count());
        assert!(app.at_bottom);
        let viewport = app.selection_view.lock().unwrap().unwrap();
        let bar = egui::pos2(viewport.right() - 2.0, viewport.center().y);
        frame_with(
            &mut app,
            &ctx,
            vec![
                egui::Event::PointerMoved(bar),
                egui::Event::PointerButton {
                    pos: bar,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(
            count() < 40,
            "scrollbar drags must keep offscreen layout skipped"
        );
        frame_with(
            &mut app,
            &ctx,
            vec![egui::Event::PointerButton {
                pos: bar,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        app.actions
            .push(crate::model::Action::ScrollTo("long-500".into()));
        render(&mut app, &ctx);
        render(&mut app, &ctx);
        let chat = sample_ids()[0];
        let body = |id: &str| {
            ctx.data(|data| {
                data.get_temp::<egui::Rect>(
                    crate::ui::conversation::bubble_id(chat, id).with("body"),
                )
            })
            .expect("drawn body")
        };
        let viewport = app.selection_view.lock().unwrap().unwrap();
        assert!(
            viewport.intersects(body("long-500")),
            "search jump reaches a skipped row"
        );
        assert!(app.scroll_anchor.is_none());
        assert!(!app.at_bottom);
        let (anchor, _) = app.conversations[chat].row_heights.anchor.clone().unwrap();
        let before = body(&anchor).top();
        let conversation = app.conversations.get_mut(chat).unwrap();
        let mut older = conversation.messages[0].clone();
        older.id = "prepended".into();
        older.timestamp -= 60;
        older.content = Content::text("older\nhistory\nfrom the phone");
        conversation.messages.insert(0, older);
        render(&mut app, &ctx);
        assert!(
            (body(&anchor).top() - before).abs() < 1.0,
            "prepending preserves the reader's place"
        );
        let conversation = app.conversations.get_mut(chat).unwrap();
        conversation.message_mut("long-0").unwrap().content =
            Content::text("edited\ninto\na\nmuch\ntaller\nmessage");
        render(&mut app, &ctx);
        assert!(
            (body(&anchor).top() - before).abs() < 1.0,
            "an offscreen edit preserves the anchor"
        );
        app.settings.sidebar_width += 100.0;
        render(&mut app, &ctx);
        assert!(
            (body(&anchor).top() - before).abs() < 1.0,
            "width changes remeasure and preserve the anchor"
        );
        assert!(count() < 40);
    }

    #[test]
    fn scrolling_away_during_a_phone_fetch_keeps_the_readers_place() {
        let chat = sample_ids()[0];
        let at_top_fetching = || {
            let (_dir, mut app) = app();
            long_history(&mut app, 1000);
            let ctx = egui::Context::default();
            app.attach(&ctx);
            render(&mut app, &ctx);
            app.actions
                .push(crate::model::Action::ScrollTo("long-0".into()));
            render(&mut app, &ctx);
            render(&mut app, &ctx);
            assert!(app.scroll_anchor.is_none());
            app.conversations.get_mut(chat).unwrap().fetching_phone = true;
            app.scroll_anchor = Some("long-0".into());
            (app, ctx)
        };
        let body = |ctx: &egui::Context, id: &str| {
            ctx.data(|data| {
                data.get_temp::<egui::Rect>(
                    crate::ui::conversation::bubble_id(chat, id).with("body"),
                )
            })
            .expect("drawn body")
        };
        let answer = |app: &mut App, ctx: &egui::Context| {
            let conversation = app.conversations.get_mut(chat).unwrap();
            let mut older = conversation.messages[0].clone();
            older.id = "from-phone".into();
            older.timestamp -= 60;
            conversation.messages.insert(0, older);
            conversation.fetching_phone = false;
            render(app, ctx);
        };

        let (mut app, ctx) = at_top_fetching();
        let viewport = app.selection_view.lock().unwrap().unwrap();
        for _ in 0..4 {
            frame_with(
                &mut app,
                &ctx,
                vec![
                    egui::Event::PointerMoved(viewport.center()),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -400.0),
                        modifiers: egui::Modifiers::NONE,
                        phase: egui::TouchPhase::Move,
                    },
                ],
            );
        }
        // Let wheel smoothing settle.
        for _ in 0..10 {
            render(&mut app, &ctx);
        }
        assert!(
            app.scroll_anchor.is_none(),
            "scrolling away from the old top cancels its anchor"
        );
        let (anchor, _) = app.conversations[chat].row_heights.anchor.clone().unwrap();
        assert_ne!(anchor, "long-0");
        let before = body(&ctx, &anchor).top();
        answer(&mut app, &ctx);
        assert!(
            (body(&ctx, &anchor).top() - before).abs() < 1.0,
            "the phone's answer keeps the reader's place"
        );

        // A reader who stays at the top still sees the old top centred.
        let (mut app, ctx) = at_top_fetching();
        render(&mut app, &ctx);
        assert_eq!(app.scroll_anchor.as_deref(), Some("long-0"));
        answer(&mut app, &ctx);
        assert!(app.scroll_anchor.is_none(), "the anchor was applied");
        let viewport = app.selection_view.lock().unwrap().unwrap();
        assert!(viewport.intersects(body(&ctx, "long-0")));
    }

    #[test]
    fn cached_rows_match_full_layout_geometry() {
        let (_dir, mut app, ctx) = attached();
        // Compare settled layouts. The fixture's file loader is asynchronous;
        // under a parallel suite the photo could finish between the two reads,
        // legitimately changing the scroll position by a fraction of a point.
        let (photo, _) = sample_files(&app);
        let image = egui::Image::new(crate::ui::conversation::file_uri(&photo));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if matches!(
                image.load_for_size(&ctx, egui::vec2(320.0, 260.0)),
                Ok(egui::load::TexturePoll::Ready { .. })
            ) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "fixture photo must decode before comparing layouts"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        render(&mut app, &ctx);
        // Let initial composer/viewport sizing and the resulting scroll offset settle.
        render(&mut app, &ctx);
        let chat = sample_ids()[0];
        let anchor = app.conversations[chat]
            .row_heights
            .anchor
            .clone()
            .unwrap()
            .0;
        let key = crate::ui::conversation::bubble_id(chat, &anchor).with("body");
        let before = ctx.data(|data| data.get_temp::<egui::Rect>(key));
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("full-message-layout"), true));
        render(&mut app, &ctx);
        let after = ctx.data(|data| data.get_temp::<egui::Rect>(key));
        assert_eq!(
            before, after,
            "selection fallback must not move visible text"
        );
    }

    #[test]
    fn cached_offscreen_transcripts_follow_edits_names_and_window_changes() {
        let (_dir, mut app, events) = fixture();
        long_history(&mut app, 200);
        let chat = sample_ids()[0];
        let ctx = egui::Context::default();
        app.attach(&ctx);
        render(&mut app, &ctx);
        let old = std::sync::Arc::clone(
            &app.conversations[chat]
                .row_heights
                .selection("long-1")
                .unwrap()
                .transcript,
        );
        app.conversations
            .get_mut(chat)
            .unwrap()
            .message_mut("long-1")
            .unwrap()
            .content = Content::text("*Edited* 👋");
        assert!(
            app.conversations[chat]
                .row_heights
                .selection("long-1")
                .is_none()
        );
        events
            .send(crate::backend::Event::Contacts(vec![
                crate::model::Contact {
                    id: chat.into(),
                    full_name: Some("Updated contact".into()),
                    push_name: None,
                },
            ]))
            .unwrap();
        render(&mut app, &ctx);
        let updated = std::sync::Arc::clone(
            &app.conversations[chat]
                .row_heights
                .selection("long-1")
                .unwrap()
                .transcript,
        );
        assert!(!std::sync::Arc::ptr_eq(&old, &updated));
        assert!(
            updated.header.contains("Updated contact"),
            "{}",
            updated.header
        );
        assert_eq!(
            crate::transcript::refine(&updated.body, &[&*updated]).as_deref(),
            Some("Edited 👋")
        );
        for _ in 0..3 {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(980.0, 780.0),
                )),
                ..Default::default()
            };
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
        }
        let resized = &app.conversations[chat]
            .row_heights
            .selection("long-1")
            .unwrap()
            .transcript;
        assert!(!std::sync::Arc::ptr_eq(&updated, resized));
        assert_eq!(updated.body, resized.body);
        app.attach(&egui::Context::default());
        assert!(
            app.conversations[chat]
                .row_heights
                .selection("long-1")
                .is_none()
        );
    }

    #[test]
    fn paste_uses_the_native_command_on_macos_and_key_release_elsewhere() {
        let ctx = egui::Context::default();
        let wants_paste = |event| {
            ctx.begin_pass(egui::RawInput {
                events: vec![event],
                ..Default::default()
            });
            let paste = ctx.input(crate::app::wants_paste);
            ctx.end_pass().textures_delta.clear();
            paste
        };
        let release = egui::Event::Key {
            key: egui::Key::V,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        assert_eq!(wants_paste(release), !cfg!(target_os = "macos"));
        assert_eq!(
            wants_paste(egui::Event::Paste(String::new())),
            cfg!(target_os = "macos"),
            "the native menu emits Paste even for an image-only clipboard"
        );
        let plain = egui::Event::Key {
            key: egui::Key::V,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert!(!wants_paste(plain), "a plain V is typing");
    }

    #[test]
    fn a_pasted_picture_waits_for_its_caption() {
        let (_dir, mut app, ctx) = attached();
        render(&mut app, &ctx);
        let chat = sample_ids()[0].to_owned();
        let before = app.conversations[&chat].messages.len();
        app.actions.push(crate::model::Action::PasteImage {
            width: 2,
            height: 2,
            rgba: vec![200; 16],
            source: None,
        });
        render(&mut app, &ctx);
        assert_eq!(app.pending.len(), 1, "staged, not sent");
        assert_eq!(app.conversations[&chat].messages.len(), before);
        app.actions.push(crate::model::Action::SendPending {
            chat: chat.clone(),
            caption: "look".into(),
        });
        render(&mut app, &ctx);
        assert!(app.pending.is_empty(), "sent with the caption");
    }

    /// Message text can be selected and copied.
    #[test]
    fn message_text_can_be_swept_and_copied() {
        let (_dir, mut app, ctx) = attached();
        render(&mut app, &ctx);
        render(&mut app, &ctx);
        let chat = sample_ids()[0].to_owned();
        // Use a currently visible message body.
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1180.0, 780.0));
        let rect = ["ada-format", "ada-link", "ada-reply", "ada-tall"]
            .iter()
            .find_map(|id| {
                let key = crate::ui::conversation::bubble_id(&chat, id).with("body");
                ctx.data(|data| data.get_temp::<egui::Rect>(key))
                    .filter(|rect| screen.contains_rect(*rect))
            })
            .expect("a text body on screen");
        let from = egui::pos2(rect.left() + 2.0, rect.center().y);
        let to = egui::pos2(rect.center().x, rect.center().y);
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut copied = None;
        for events in [
            vec![egui::Event::PointerMoved(from), press(from, true)],
            vec![egui::Event::PointerMoved(to)],
            vec![press(to, false)],
            vec![egui::Event::Copy],
            vec![],
        ] {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let ctx = ui.ctx().clone();
                app.background_frame(&ctx);
                app.frame_ui(ui);
            });
            output.textures_delta.clear();
            for command in output.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    copied = Some(text);
                }
            }
        }
        let copied = copied.expect("the sweep put text on the clipboard");
        assert!(!copied.trim().is_empty(), "{copied:?}");
    }

    /// Records which test photos the conversation asks to decode.
    struct PhotoRequests(std::sync::Mutex<std::collections::BTreeSet<String>>);

    const PHOTO_DIR: &str = "/nonexistent/whatsapp-offscreen-photos/";

    impl egui::load::TextureLoader for PhotoRequests {
        fn id(&self) -> &str {
            "demo::PhotoRequests"
        }

        fn load(
            &self,
            _: &egui::Context,
            uri: &str,
            _: egui::TextureOptions,
            _: egui::load::SizeHint,
        ) -> egui::load::TextureLoadResult {
            let Some(name) = uri.strip_prefix(&format!("file://{PHOTO_DIR}")) else {
                return Err(egui::load::LoadError::NotSupported);
            };
            self.0.lock().unwrap().insert(name.to_owned());
            Ok(egui::load::TexturePoll::Pending { size: None })
        }

        fn forget(&self, _: &str) {}

        fn forget_all(&self) {}

        fn byte_size(&self) -> usize {
            0
        }
    }

    #[test]
    fn opening_a_photo_chat_decodes_only_photos_near_the_view() {
        let (_dir, mut app) = app();
        let chat = sample_ids()[0].to_owned();
        let count = 40;
        app.conversations.get_mut(&chat).unwrap().messages = (0..count)
            .map(|index| {
                let mut photo = media("image/jpeg", 400_000, Some(1600), Some(1200));
                photo.path = Some(format!("{PHOTO_DIR}{index:02}.jpg").into());
                message(
                    &chat,
                    &format!("photo-{index:02}"),
                    false,
                    1_000 + index as i64,
                    Content::Image {
                        caption: None,
                        media: photo,
                    },
                )
            })
            .collect();
        let ctx = egui::Context::default();
        app.attach(&ctx);
        let requests = std::sync::Arc::new(PhotoRequests(Default::default()));
        ctx.add_texture_loader(requests.clone());
        render(&mut app, &ctx);
        render(&mut app, &ctx);
        let requested = requests.0.lock().unwrap().clone();
        assert!(
            requested.contains(&format!("{:02}.jpg", count - 1)),
            "the newest photo, in view, loads: {requested:?}"
        );
        // The first frame of a newly opened chat is drawn from the top before
        // it pins to the bottom, so a viewport's worth there may load too.
        assert!(
            requested.len() < count / 2,
            "far offscreen photos must not decode: {requested:?}"
        );
        assert!(!requested.contains("20.jpg"), "{requested:?}");
        let heights = &app.conversations[&chat].row_heights;
        let settled = (0..count)
            .filter(|index| {
                let previous = (*index > 0).then(|| format!("photo-{:02}", index - 1));
                heights
                    .get(&format!("photo-{index:02}"), previous.as_deref())
                    .is_some()
            })
            .count();
        assert!(
            settled + requested.len() >= count,
            "rows with a reserved photo settle their height ({settled} settled)"
        );
    }

    /// Records texture requests for the demo sticker and passes them on.
    struct StickerRequests(std::sync::Mutex<Vec<String>>);

    impl egui::load::TextureLoader for StickerRequests {
        fn id(&self) -> &str {
            "demo::StickerRequests"
        }

        fn load(
            &self,
            _: &egui::Context,
            uri: &str,
            _: egui::TextureOptions,
            _: egui::load::SizeHint,
        ) -> egui::load::TextureLoadResult {
            if uri.contains("demo-sticker") {
                self.0.lock().unwrap().push(uri.to_owned());
            }
            Err(egui::load::LoadError::NotSupported)
        }

        fn forget(&self, _: &str) {}

        fn forget_all(&self) {}

        fn byte_size(&self) -> usize {
            0
        }
    }

    #[test]
    fn sticker_tiles_load_stills_instead_of_every_frame() {
        let (_dir, mut app) = app();
        apply_flags(&mut app, Some("stickers"));
        let ctx = egui::Context::default();
        app.attach(&ctx);
        let requests = std::sync::Arc::new(StickerRequests(Default::default()));
        ctx.add_texture_loader(requests.clone());
        render(&mut app, &ctx);
        let requested = requests.0.lock().unwrap().clone();
        assert!(!requested.is_empty(), "the tiles were drawn");
        assert!(
            requested
                .iter()
                .all(|uri| uri.starts_with("sticker-still://")),
            "{requested:?}"
        );
    }

    #[test]
    fn a_drag_selects_short_messages_on_opposite_sides_of_the_chat() {
        let (_dir, mut app) = app();
        let chat = sample_ids()[0].to_owned();
        app.conversations.get_mut(&chat).unwrap().messages = vec![
            message(&chat, "left", false, 100, Content::text("Left first")),
            message(&chat, "right", true, 200, Content::text("Right second")),
            message(&chat, "last", false, 300, Content::text("Left last")),
        ];
        let ctx = egui::Context::default();
        app.attach(&ctx);
        render(&mut app, &ctx);
        render(&mut app, &ctx);
        let body = |id| {
            ctx.data(|data| {
                data.get_temp::<egui::Rect>(
                    crate::ui::conversation::bubble_id(&chat, id).with("body"),
                )
            })
            .unwrap()
        };
        let left = body("left");
        let right = body("right");
        assert!(
            left.right() < right.left(),
            "the bubbles must not overlap horizontally"
        );
        let from = egui::pos2(left.left() + 1.0, left.center().y);
        let below = egui::pos2(750.0, 1100.0);
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut copied = String::new();
        for events in [
            vec![egui::Event::PointerMoved(from), press(from, true)],
            vec![egui::Event::PointerMoved(below), egui::Event::PointerGone],
            vec![egui::Event::PointerMoved(below)],
            vec![press(below, false)],
            vec![egui::Event::Copy],
            vec![],
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1180.0, 780.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    app.background_frame(&ui.ctx().clone());
                    app.frame_ui(ui);
                },
            );
            output.textures_delta.clear();
            for command in output.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    copied = text;
                }
            }
        }
        assert_eq!(copied.matches("] ").count(), 3, "{copied:?}");
        for text in ["Left first", "Right second", "Left last"] {
            assert!(copied.contains(text), "{copied:?}");
        }
    }

    /// Selection continues and scrolls after the pointer leaves the window.
    #[test]
    fn a_drag_out_of_the_window_keeps_selecting() {
        drag_out_of_window(false, false, 1.0);
    }

    #[test]
    fn cached_offscreen_selection_copies_the_same_transcript_as_full_layout() {
        for zoom in [1.0, 1.25] {
            assert_eq!(
                drag_out_of_window(true, false, zoom),
                drag_out_of_window(true, true, zoom)
            );
        }
    }

    fn drag_out_of_window(long: bool, full_layout: bool, zoom: f32) -> String {
        let (_dir, mut app) = app();
        app.settings.zoom = zoom;
        if long {
            long_history(&mut app, 1000);
            // Stable transcript timestamps across the cached/full comparison.
            for (index, message) in app
                .conversations
                .get_mut(sample_ids()[0])
                .unwrap()
                .messages
                .iter_mut()
                .enumerate()
            {
                message.timestamp = 1_800_000_000 + index as i64 * 60;
            }
        }
        let ctx = egui::Context::default();
        app.attach(&ctx);
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("full-message-layout"), full_layout));
        render(&mut app, &ctx);
        render(&mut app, &ctx);
        if long {
            app.actions
                .push(crate::model::Action::ScrollTo("long-500".into()));
            render(&mut app, &ctx);
            render(&mut app, &ctx);
        }
        let chat = sample_ids()[0].to_owned();
        let viewport = app.selection_view.lock().unwrap().unwrap();
        // Scroll away from the end before extending the selection.
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1180.0, 780.0));
        let ids: Vec<String> = app.conversations[&chat]
            .messages
            .iter()
            .map(|message| message.id.clone())
            .collect();
        let body_of = |ctx: &egui::Context, id: &str| {
            let key = crate::ui::conversation::bubble_id(&chat, id).with("body");
            ctx.data(|data| data.get_temp::<egui::Rect>(key))
                .filter(|rect| viewport.contains_rect(*rect))
        };
        let sweepable = |content: &crate::model::Content| -> Option<String> {
            match content {
                crate::model::Content::Text { text, .. } => Some(crate::markup::plain(text, &[])),
                crate::model::Content::Image {
                    caption: Some(caption),
                    ..
                } => Some(crate::markup::plain(caption, &[])),
                _ => None,
            }
        };
        let (start, start_text) = ids
            .iter()
            .find_map(|id| {
                let rect = body_of(&ctx, id)?;
                let text = sweepable(&app.conversations[&chat].message(id)?.content)?;
                Some((rect, text))
            })
            .expect("a swept text body on screen");
        let from = egui::pos2(start.left() + 4.0, start.top() + 3.0);
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        // Simulate leaving the window with a PointerGone event.
        let centre = app
            .selection_view
            .lock()
            .expect("the view rect")
            .expect("the conversation was drawn")
            .center()
            .x;
        let below = egui::pos2(centre, 1100.0);
        let mut frames: Vec<Vec<egui::Event>> = vec![
            vec![egui::Event::PointerMoved(from), press(from, true)],
            vec![egui::Event::PointerMoved(below), egui::Event::PointerGone],
        ];
        frames.extend((0..14).map(|_| vec![egui::Event::PointerMoved(below)]));
        frames.push(vec![press(below, false)]);
        frames.push(vec![egui::Event::Copy]);
        frames.push(vec![]);
        let mut copied = None;
        for events in frames {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let ctx = ui.ctx().clone();
                app.background_frame(&ctx);
                app.frame_ui(ui);
            });
            output.textures_delta.clear();
            if long && !full_layout {
                let count = ctx
                    .data(|data| data.get_temp::<usize>(egui::Id::new("message-layout-count")))
                    .unwrap();
                assert!(
                    count < 50,
                    "selection should reuse offscreen geometry: {count}"
                );
                assert_eq!(
                    app.copy_rows.lock().unwrap().len(),
                    1000,
                    "every message must remain available to the copy hook"
                );
            }
            for command in output.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    copied = Some(text);
                }
            }
        }
        let copied = copied.expect("the drag still put text on the clipboard");
        assert!(
            copied.matches("] ").count() >= 2,
            "the selection should span messages: {copied:?}"
        );
        // The copied text must include the off-screen selection start.
        let opening: String = start_text.chars().take(12).collect();
        assert!(
            copied.contains(opening.trim_end()),
            "the scrolled-away start should be copied: {copied:?}"
        );
        copied
    }

    /// Dragging near the top scrolls up from a bottom-pinned list.
    #[test]
    fn a_held_drag_at_the_top_edge_scrolls_the_list_up() {
        let (_dir, mut app, ctx) = attached();
        render(&mut app, &ctx);
        render(&mut app, &ctx);
        let chat = sample_ids()[0].to_owned();
        let ids: Vec<String> = app.conversations[&chat]
            .messages
            .iter()
            .map(|message| message.id.clone())
            .collect();
        let rect_of = |ctx: &egui::Context, id: &str| {
            let key = crate::ui::conversation::bubble_id(&chat, id).with("rect");
            ctx.data(|data| data.get_temp::<egui::Rect>(key))
        };
        let before: Vec<(String, f32)> = ids
            .iter()
            .filter_map(|id| rect_of(&ctx, id).map(|rect| (id.clone(), rect.top())))
            .collect();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1180.0, 780.0));
        // Use the frame's stored message-view rect because platform insets vary.
        let view = app
            .selection_view
            .lock()
            .expect("the view rect")
            .expect("the conversation was drawn");
        let hold = egui::pos2(view.center().x, view.top() + 10.0);
        let press = egui::Event::PointerButton {
            pos: hold,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        };
        let mut frames: Vec<Vec<egui::Event>> = vec![vec![egui::Event::PointerMoved(hold), press]];
        frames.extend((0..12).map(|_| vec![egui::Event::PointerMoved(hold)]));
        for events in frames {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let ctx = ui.ctx().clone();
                app.background_frame(&ctx);
                app.frame_ui(ui);
            });
            output.textures_delta.clear();
        }
        let moved = before
            .iter()
            .filter_map(|(id, top)| rect_of(&ctx, id).map(|rect| rect.top() - top))
            .fold(f32::MIN, f32::max);
        assert!(
            moved > 20.0,
            "the list should have scrolled up; best {moved}"
        );
        assert!(!app.scroll_to_bottom, "heading up releases the pin");
    }

    /// Selection scrolls only near a view edge.
    #[test]
    fn a_drag_at_the_edge_scrolls_and_in_the_middle_does_not() {
        use crate::ui::conversation::edge_scroll;
        assert_eq!(edge_scroll(300.0, 100.0, 700.0), 0.0);
        assert!(edge_scroll(110.0, 100.0, 700.0) < 0.0, "near the top: up");
        assert!(
            edge_scroll(690.0, 100.0, 700.0) > 0.0,
            "near the bottom: down"
        );
        assert!(
            edge_scroll(105.0, 100.0, 700.0) < edge_scroll(130.0, 100.0, 700.0),
            "closer pulls harder"
        );
        assert_eq!(
            edge_scroll(-500.0, 100.0, 700.0),
            edge_scroll(20.0, 100.0, 700.0),
            "the pull tops out past the edge"
        );
    }

    /// The selection edge-scroll speed does not depend on the frame rate.
    #[test]
    fn edge_scrolling_moves_at_the_same_speed_at_any_frame_rate() {
        use crate::ui::conversation::{edge_scroll, edge_scroll_step};
        let at_60 = edge_scroll_step(110.0, 100.0, 700.0, 1.0 / 60.0);
        assert!((at_60 - edge_scroll(110.0, 100.0, 700.0)).abs() < 1e-4);
        let at_240 = 4.0 * edge_scroll_step(110.0, 100.0, 700.0, 1.0 / 240.0);
        assert!((at_240 - at_60).abs() < 1e-3, "{at_240} vs {at_60}");
        assert_eq!(
            edge_scroll_step(690.0, 100.0, 700.0, 2.0),
            edge_scroll_step(690.0, 100.0, 700.0, 0.05),
            "a stalled frame does not jump far"
        );
        assert_eq!(edge_scroll_step(300.0, 100.0, 700.0, 1.0 / 60.0), 0.0);
    }

    /// Multi-message copies include WhatsApp-style timestamps and senders.
    #[test]
    fn a_copy_across_messages_names_each_writer() {
        let (_dir, mut app, ctx) = attached();
        render(&mut app, &ctx);
        // Let asynchronous sample-image decoding finish before dragging.
        std::thread::sleep(std::time::Duration::from_millis(300));
        render(&mut app, &ctx);
        let chat = sample_ids()[0].to_owned();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1180.0, 780.0));
        let ids: Vec<String> = app.conversations[&chat]
            .messages
            .iter()
            .map(|message| message.id.clone())
            .collect();
        let mut bodies: Vec<egui::Rect> = ids
            .iter()
            .filter_map(|id| {
                let key = crate::ui::conversation::bubble_id(&chat, id).with("body");
                ctx.data(|data| data.get_temp::<egui::Rect>(key))
                    .filter(|rect| screen.contains_rect(*rect))
            })
            .collect();
        bodies.sort_by(|a, b| a.top().total_cmp(&b.top()));
        assert!(bodies.len() >= 2, "two text bodies on screen");
        let from = egui::pos2(bodies[0].left() + 2.0, bodies[0].center().y);
        let to = bodies[1].center();
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut copied = None;
        for events in [
            vec![egui::Event::PointerMoved(from), press(from, true)],
            vec![egui::Event::PointerMoved(to)],
            vec![press(to, false)],
            vec![egui::Event::Copy],
            vec![],
        ] {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let ctx = ui.ctx().clone();
                app.background_frame(&ctx);
                app.frame_ui(ui);
            });
            output.textures_delta.clear();
            for command in output.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    copied = Some(text);
                }
            }
        }
        let copied = copied.expect("the sweep put text on the clipboard");
        assert!(copied.starts_with('['), "{copied:?}");
        assert!(copied.matches("] ").count() >= 2, "{copied:?}");
        assert!(copied.lines().count() >= 2, "{copied:?}");
    }

    /// Voice controls keep their width and order in right-aligned bubbles.
    #[test]
    fn an_own_voice_message_keeps_its_bubble_narrow() {
        let (_dir, mut app, ctx) = attached();
        render(&mut app, &ctx);
        render(&mut app, &ctx);
        let chat = sample_ids()[0].to_owned();
        let id = crate::ui::conversation::bubble_id(&chat, "you-voice").with("rect");
        let rect = ctx
            .data(|data| data.get_temp::<egui::Rect>(id))
            .expect("the bubble was drawn");
        assert!(
            (240.0..=345.0).contains(&rect.width()),
            "{} wide",
            rect.width()
        );
    }

    #[test]
    fn muting_a_chat_takes_effect_at_once() {
        let (_dir, mut app, ctx) = attached();
        render(&mut app, &ctx);
        let chat = sample_ids()[0].to_owned();
        let now = crate::util::now();
        assert!(!app.chat(&chat).expect("chat").muted(now));
        app.actions
            .push(crate::model::Action::SetMuted(chat.clone(), Some(0)));
        render(&mut app, &ctx);
        assert!(app.chat(&chat).expect("chat").muted(now));
        app.actions
            .push(crate::model::Action::SetMuted(chat.clone(), None));
        render(&mut app, &ctx);
        assert!(!app.chat(&chat).expect("chat").muted(now));
    }

    #[test]
    fn editing_puts_the_text_back_and_escape_stops() {
        let (_dir, mut app, ctx) = attached();
        render(&mut app, &ctx);
        let chat = sample_ids()[0].to_owned();
        let own = app
            .conversations
            .get(&chat)
            .and_then(|conversation| {
                conversation.messages.iter().rev().find(|message| {
                    message.from_me && matches!(message.content, Content::Text { .. })
                })
            })
            .map(|message| message.id.clone())
            .expect("an own text message");
        app.actions.push(crate::model::Action::Edit(own.clone()));
        render(&mut app, &ctx);
        assert_eq!(app.editing.as_deref(), Some(own.as_str()));
        assert!(!app.composer.is_empty());
        frame_with(
            &mut app,
            &ctx,
            vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert!(app.editing.is_none());
        assert!(app.composer.is_empty());
    }

    #[test]
    fn sidebar_can_be_hidden_and_the_composer_sends() {
        let (_dir, mut app, ctx) = attached();
        app.actions.push(crate::model::Action::ToggleSidebar);
        render(&mut app, &ctx);
        assert!(!app.sidebar_visible);
        app.composer = "hello".into();
        app.actions.push(crate::model::Action::SendText {
            chat: sample_ids()[0].into(),
            text: "hello".into(),
            quoting: None,
        });
        render(&mut app, &ctx);
        assert!(app.reply_to.is_none());
    }
}
