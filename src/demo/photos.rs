//! Synthetic photo-heavy chat for memory measurements. No account or archive data.

use crate::app::{App, Conversation};
use crate::model::{Content, Media, MediaState};

/// The size WhatsApp sends a standard photo in.
pub const WIDTH: u32 = 1600;
pub const HEIGHT: u32 = 1200;

/// Fills the first demo chat with `count` downloaded photos, one file each, so
/// every photo is loaded separately as in a real chat.
pub fn photo_history(app: &mut App, count: usize) {
    let chat = super::SAMPLES[0].id;
    let directory = app.dirs.media_cache_dir();
    let jpeg = jpeg();
    let _ = std::fs::create_dir_all(&directory);
    let first = directory.join("demo-photo-000.jpg");
    if let Err(error) = std::fs::write(&first, &jpeg) {
        log::error!("could not write the demo photo: {error}");
    }
    let when = crate::util::now() - count as i64 * 60;
    let messages = (0..count)
        .map(|index| {
            let path = directory.join(format!("demo-photo-{index:03}.jpg"));
            // Links share the pixels on disk; the app still loads each path.
            if index > 0
                && let Err(error) = std::fs::hard_link(&first, &path)
            {
                log::error!("could not link a demo photo: {error}");
            }
            super::message(
                chat,
                &format!("photo-{index}"),
                index % 2 == 0,
                when + index as i64 * 60,
                Content::Image {
                    caption: None,
                    media: Media {
                        mime: "image/jpeg".into(),
                        size: jpeg.len() as u64,
                        width: Some(WIDTH),
                        height: Some(HEIGHT),
                        path: Some(path),
                        state: MediaState::Idle,
                    },
                },
            )
        })
        .collect();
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

/// A gradient with fine texture, so the file is about as large as a real photo.
fn jpeg() -> Vec<u8> {
    let picture = image::RgbImage::from_fn(WIDTH, HEIGHT, |x, y| {
        let grain = (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503)) >> 27;
        image::Rgb([
            (x * 200 / WIDTH + grain) as u8,
            (y * 200 / HEIGHT + grain) as u8,
            ((x + y) * 200 / (WIDTH + HEIGHT) + grain) as u8,
        ])
    });
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 80)
        .encode_image(&picture)
        .expect("a fixture photo encodes");
    bytes
}
