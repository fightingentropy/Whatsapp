//! Bounds the memory of the photos drawn in chats.
//!
//! egui's loaders keep three copies of an image file until it is forgotten:
//! the file's bytes, its decoded pixels and the uploaded texture. A standard
//! 1600x1200 photo is about 15 MiB that way, for every photo scrolled past, and
//! drawing needs only the texture. The first two are released as soon as the
//! texture exists, and textures beyond `BUDGET` are dropped least recently
//! drawn first. A dropped photo decodes again, off the interface thread, as it
//! comes back within a viewport of the screen; its row keeps its height. A photo
//! scrolled past while it still decodes is cancelled, so that a fast scroll does
//! not leave decoded photos behind that nothing ever drew.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use egui::Vec2;

/// Texture bytes kept for photos that are not being drawn, about seventeen
/// standard ones. Photos drawn right now are never dropped, whatever they need.
const BUDGET: usize = 128 * 1024 * 1024;

struct Photo {
    /// The size of its texture, or `None` while it decodes.
    bytes: Option<usize>,
    /// The pass that last drew it, or its placeholder.
    drawn: u64,
}

#[derive(Default)]
struct Photos {
    known: HashMap<String, Photo>,
    bytes: usize,
}

type Shared = Arc<Mutex<Photos>>;

fn shared(ctx: &egui::Context) -> Shared {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Shared>(egui::Id::new("photo-memory"))
            .clone()
    })
}

/// Formats egui decodes to a single texture. It rereads the file of an
/// animated format while drawing it, so those keep all their copies.
fn is_still(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["jpg", "jpeg", "png"]
                .iter()
                .any(|still| extension.eq_ignore_ascii_case(still))
        })
}

/// Notes that a placeholder is drawn in this pass for the photo at `path`,
/// because `uri` still decodes.
pub fn loading(ctx: &egui::Context, path: &Path, uri: &str) {
    note(ctx, path, uri, None);
}

/// Notes that the photo at `path`, loaded as `uri`, is drawn in this pass from
/// a texture of `size` pixels.
pub fn drawn(ctx: &egui::Context, path: &Path, uri: &str, size: Vec2) {
    note(ctx, path, uri, Some(size.x as usize * size.y as usize * 4));
}

fn note(ctx: &egui::Context, path: &Path, uri: &str, bytes: Option<usize>) {
    if !is_still(path) {
        return;
    }
    let pass = ctx.cumulative_pass_nr();
    let shared = shared(ctx);
    let (uploaded, dropped) = {
        let mut photos = shared.lock().unwrap_or_else(|p| p.into_inner());
        let uploaded = photos.touch(uri, bytes, pass);
        let mut dropped = photos.scrolled_past(pass);
        if uploaded {
            dropped.extend(photos.over_budget(BUDGET, pass));
        }
        (uploaded, dropped)
    };
    if uploaded {
        release_copies(ctx, uri);
    }
    for uri in dropped {
        ctx.forget_image(&uri);
    }
}

/// Stops counting a photo that cannot be shown or was released elsewhere.
pub fn forgotten(ctx: &egui::Context, uri: &str) {
    shared(ctx)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(uri);
}

/// Releases the file bytes and decoded pixels behind an uploaded texture.
fn release_copies(ctx: &egui::Context, uri: &str) {
    let loaders = ctx.loaders();
    for loader in loaders.bytes.lock().iter() {
        loader.forget(uri);
    }
    for loader in loaders.image.lock().iter() {
        loader.forget(uri);
    }
}

impl Photos {
    /// Notes a photo drawn in this pass; true when its texture is new.
    fn touch(&mut self, uri: &str, bytes: Option<usize>, pass: u64) -> bool {
        if let Some(photo) = self.known.get_mut(uri)
            && photo.bytes == bytes
        {
            photo.drawn = pass;
            return false;
        }
        self.remove(uri);
        self.bytes += bytes.unwrap_or(0);
        let photo = Photo { bytes, drawn: pass };
        self.known.insert(uri.to_owned(), photo);
        bytes.is_some()
    }

    fn remove(&mut self, uri: &str) {
        if let Some(photo) = self.known.remove(uri) {
            self.bytes -= photo.bytes.unwrap_or(0);
        }
    }

    /// Takes out the photos that left the view before they were decoded.
    fn scrolled_past(&mut self, pass: u64) -> Vec<String> {
        let passed: Vec<String> = self
            .known
            .iter()
            .filter(|(_, photo)| photo.bytes.is_none() && photo.drawn + 1 < pass)
            .map(|(uri, _)| uri.clone())
            .collect();
        for uri in &passed {
            self.remove(uri);
        }
        passed
    }

    /// Takes out the photos to drop, least recently drawn first. One drawn in
    /// the previous pass may still be ahead in this one, so it stays too.
    fn over_budget(&mut self, budget: usize, pass: u64) -> Vec<String> {
        let mut dropped = Vec::new();
        while self.bytes > budget {
            let Some(uri) = self
                .known
                .iter()
                .filter(|(_, photo)| photo.drawn + 1 < pass)
                .min_by_key(|(_, photo)| photo.drawn)
                .map(|(uri, _)| uri.clone())
            else {
                break;
            };
            self.remove(&uri);
            dropped.push(uri);
        }
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One pass that draws the photos at `paths`; returns how many are ready.
    fn draw(ctx: &egui::Context, paths: &[std::path::PathBuf]) -> usize {
        let mut ready = 0;
        let input = egui::RawInput {
            max_texture_side: Some(8192),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            for path in paths {
                let uri = crate::ui::conversation::file_uri(path);
                let image = egui::Image::new(uri.clone());
                match image.load_for_size(ui.ctx(), Vec2::splat(300.0)) {
                    Ok(egui::load::TexturePoll::Ready { texture }) => {
                        drawn(ui.ctx(), path, &uri, texture.size);
                        ready += 1;
                    }
                    Ok(_) => loading(ui.ctx(), path, &uri),
                    Err(error) => panic!("{error}"),
                }
            }
        });
        output.textures_delta.clear();
        ready
    }

    /// Draws until every photo is ready, as the app does while they decode.
    fn draw_ready(ctx: &egui::Context, paths: &[std::path::PathBuf]) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while draw(ctx, paths) < paths.len() {
            assert!(
                std::time::Instant::now() < deadline,
                "a test photo must decode"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    fn textures(ctx: &egui::Context) -> Vec<String> {
        let manager = ctx.tex_manager();
        let manager = manager.read();
        let mut names: Vec<String> = manager
            .allocated()
            .filter(|(_, meta)| meta.name.starts_with("file://"))
            .map(|(_, meta)| meta.name.clone())
            .collect();
        names.sort();
        names
    }

    fn copies(ctx: &egui::Context) -> usize {
        let loaders = ctx.loaders();
        let files: usize = loaders.bytes.lock().iter().map(|l| l.byte_size()).sum();
        let pixels: usize = loaders.image.lock().iter().map(|l| l.byte_size()).sum();
        files + pixels
    }

    #[test]
    fn a_drawn_photo_keeps_only_its_texture() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.JPG");
        image::RgbImage::from_pixel(64, 48, image::Rgb([90, 140, 200]))
            .save_with_format(&path, image::ImageFormat::Jpeg)
            .unwrap();
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        draw_ready(&ctx, std::slice::from_ref(&path));
        assert_eq!(copies(&ctx), 0, "file bytes and decoded pixels are gone");
        assert_eq!(textures(&ctx).len(), 1);
        // Later passes draw the same texture without loading anything again.
        assert_eq!(draw(&ctx, std::slice::from_ref(&path)), 1);
        assert!(!ctx.has_pending_images());
        assert_eq!(copies(&ctx), 0);
    }

    #[test]
    fn photos_out_of_view_are_dropped_oldest_first_and_load_again() {
        let dir = tempfile::tempdir().unwrap();
        // Four of these fill the budget exactly; the file itself stays tiny.
        let side = ((BUDGET / 4 / 4) as f64).sqrt() as u32 + 1;
        let first = dir.path().join("0.png");
        image::GrayImage::new(side, side).save(&first).unwrap();
        let paths: Vec<_> = (0..4)
            .map(|index| {
                let path = dir.path().join(format!("{index}.png"));
                if index > 0 {
                    std::fs::hard_link(&first, &path).unwrap();
                }
                path
            })
            .collect();
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        for path in &paths {
            draw_ready(&ctx, std::slice::from_ref(path));
            draw(&ctx, std::slice::from_ref(path));
        }
        let uri = |index: usize| crate::ui::conversation::file_uri(&paths[index]);
        assert_eq!(textures(&ctx), [uri(1), uri(2), uri(3)]);
        // Coming back into view decodes it again and drops the next oldest.
        draw_ready(&ctx, &paths[..1]);
        assert_eq!(textures(&ctx), [uri(0), uri(2), uri(3)]);
        // Photos on screen together all stay, even beyond the budget.
        draw_ready(&ctx, &paths);
        draw(&ctx, &paths);
        assert_eq!(textures(&ctx).len(), 4);
        // A photo released with its chat is no longer counted.
        ctx.forget_image(&uri(3));
        forgotten(&ctx, &uri(3));
        assert_eq!(shared(&ctx).lock().unwrap().known.len(), 3);
    }

    #[test]
    fn a_photo_scrolled_past_while_it_decodes_is_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["passed.png", "shown.png"].map(|name| dir.path().join(name));
        for path in &paths {
            image::GrayImage::new(64, 48).save(path).unwrap();
        }
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        // One pass only starts reading the first file; then it is out of view.
        assert_eq!(draw(&ctx, &paths[..1]), 0);
        draw_ready(&ctx, &paths[1..]);
        assert!(!ctx.has_pending_images());
        assert_eq!(copies(&ctx), 0, "nothing is kept of the first photo");
        assert_eq!(textures(&ctx).len(), 1);
        // It loads as usual when it comes back.
        draw_ready(&ctx, &paths[..1]);
        assert_eq!(textures(&ctx).len(), 2);
    }

    /// A loader that never finishes, holding the photos it was asked for.
    #[derive(Default)]
    struct Endless(Mutex<std::collections::BTreeSet<String>>);

    impl egui::load::TextureLoader for Endless {
        fn id(&self) -> &str {
            "photo_memory::Endless"
        }

        fn load(
            &self,
            _: &egui::Context,
            uri: &str,
            _: egui::TextureOptions,
            _: egui::load::SizeHint,
        ) -> egui::load::TextureLoadResult {
            if !uri.contains("demo-photo-") {
                return Err(egui::load::LoadError::NotSupported);
            }
            self.0.lock().unwrap().insert(uri.to_owned());
            Ok(egui::load::TexturePoll::Pending { size: None })
        }

        fn forget(&self, uri: &str) {
            self.0.lock().unwrap().remove(uri);
        }

        fn forget_all(&self) {}

        fn byte_size(&self) -> usize {
            0
        }
    }

    #[test]
    fn a_fast_scroll_through_a_chat_leaves_no_photos_decoding_behind() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(dir.path());
        let (mut app, _events) =
            crate::app::App::headless(dirs, crate::settings::Settings::default());
        crate::demo::populate(&mut app);
        crate::demo::photos::photo_history(&mut app, 40);
        let ctx = egui::Context::default();
        app.attach(&ctx);
        let loader = Arc::new(Endless::default());
        ctx.add_texture_loader(loader.clone());
        let mut seen = std::collections::BTreeSet::new();
        let mut most = 0;
        for pass in 0..60 {
            let mut events = Vec::new();
            if pass > 5 {
                events.push(egui::Event::PointerMoved(egui::pos2(760.0, 400.0)));
                events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, 600.0),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1180.0, 780.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| app.frame_ui(ui));
            output.textures_delta.clear();
            let decoding = loader.0.lock().unwrap();
            seen.extend(decoding.iter().cloned());
            most = most.max(decoding.len());
        }
        assert_eq!(seen.len(), 40, "the scroll passes every photo");
        assert!(most <= 16, "{most} photos decoding at once");
    }
}
