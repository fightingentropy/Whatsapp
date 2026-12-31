//! Exact measured heights for offscreen rows. No estimated heights: a new or
//! invalidated row is measured until its height settles. Scrollbar and jump
//! targets use the same measurements.

use std::collections::HashMap;
use std::mem::size_of;
use std::sync::Arc;

use egui::epaint::text::Glyph;
use egui::{Galley, Id, Pos2, Rect, Sense};

/// The renderer marks elided glyph runs as larger than the admission budget.
/// Keep this sentinel in sync with GLYPH_LIMIT in window.blood.
const SELECTION_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub struct Heights {
    rows: HashMap<String, Row>,
    context: Option<(u32, u32, bool, bool, crate::tiktok::Sites)>,
    selection_bytes: usize,
    pub changed: bool,
    /// First visible row and its screen position, for preserving the reader's
    /// place when history is prepended or an earlier message changes height.
    pub anchor: Option<(String, f32)>,
}

struct Row {
    previous: Option<String>,
    height: f32,
    drawn: bool,
    settled: bool,
    selection: Option<Box<Selection>>,
    selection_rejected: bool,
}

/// Everything egui needs from an offscreen message during a selection, without
/// rebuilding the bubble. Coordinates are relative to the measured row origin.
pub struct Selection {
    pub transcript: Arc<crate::transcript::Row>,
    body: Option<Body>,
    bytes: usize,
}

struct Body {
    id: Id,
    rect: Rect,
    // Empty rows preserve line breaks, exact bounds and shared-column offsets.
    galley: Galley,
    lengths: Box<[usize]>,
    advances: Box<[[f32; 2]]>,
    runs: Box<[GlyphRun]>,
}

/// Baseline and font metrics are normally constant across a whole paragraph.
/// The transcript already holds the glyph characters in layout order.
struct GlyphRun {
    template: Glyph,
    count: usize,
}

impl GlyphRun {
    fn matches(&self, g: &Glyph) -> bool {
        let t = &self.template;
        t.pos.y == g.pos.y
            && t.line_height == g.line_height
            && t.font_ascent == g.font_ascent
            && t.font_height == g.font_height
            && t.font_face_ascent == g.font_face_ascent
            && t.font_face_height == g.font_face_height
    }
}

impl Body {
    fn replay(&self) -> Galley {
        let mut galley = self.galley.clone();
        let templates = self
            .runs
            .iter()
            .flat_map(|run| std::iter::repeat_n(run.template, run.count));
        let mut glyphs = templates
            .zip(self.advances.iter())
            .zip(self.galley.text().chars().filter(|&c| c != '\n'))
            .map(|((mut glyph, &[x, width]), chr)| {
                glyph.chr = chr;
                glyph.pos.x = x;
                glyph.advance_width = width;
                glyph
            });
        for (placed, &count) in galley.rows.iter_mut().zip(self.lengths.iter()) {
            let row = Arc::make_mut(&mut placed.row);
            row.glyphs.reserve_exact(count);
            row.glyphs.extend(glyphs.by_ref().take(count));
        }
        galley
    }
}

impl Selection {
    pub fn new(transcript: Arc<crate::transcript::Row>) -> Self {
        let bytes = size_of::<Self>() + transcript.estimated_bytes();
        Self {
            transcript,
            body: None,
            bytes,
        }
    }

    pub fn with_body(mut self, id: Id, rect: Rect, mut galley: Galley) -> Self {
        // Layout elision or substitutions may have changed the characters.
        // Fall back to normal layout whenever replay wouldn't be exact.
        let chars = galley
            .rows
            .iter()
            .flat_map(|row| row.glyphs.iter().map(|g| g.chr));
        if galley.elided || !chars.eq(galley.text().chars().filter(|&c| c != '\n')) {
            self.bytes = SELECTION_BYTES + 1;
            return self;
        }
        let mut runs: Vec<GlyphRun> = Vec::new();
        let mut advances = Vec::new();
        let mut lengths = Vec::with_capacity(galley.rows.len());
        for placed in &mut galley.rows {
            lengths.push(placed.glyphs.len());
            for glyph in &placed.glyphs {
                advances.push([glyph.pos.x, glyph.advance_width]);
                if let Some(run) = runs.last_mut().filter(|run| run.matches(glyph)) {
                    run.count += 1;
                } else {
                    let mut template = *glyph;
                    template.uv_rect = Default::default();
                    template.first_vertex = 0;
                    runs.push(GlyphRun { template, count: 1 });
                }
            }
            let row = Arc::make_mut(&mut placed.row);
            row.visuals = Default::default();
            row.glyphs = Vec::new();
        }
        galley.job = Arc::new(egui::text::LayoutJob {
            text: galley.text().to_owned(),
            ..Default::default()
        });
        galley.mesh_bounds = Rect::NOTHING;
        galley.num_vertices = 0;
        galley.num_indices = 0;
        self.bytes += size_of::<egui::text::LayoutJob>()
            + galley.job.text.capacity()
            + galley.rows.capacity() * size_of::<egui::epaint::text::PlacedRow>()
            + galley.rows.len() * size_of::<egui::epaint::text::Row>()
            + std::mem::size_of_val(lengths.as_slice())
            + std::mem::size_of_val(advances.as_slice())
            + std::mem::size_of_val(runs.as_slice());
        self.body = Some(Body {
            id,
            rect,
            galley,
            lengths: lengths.into_boxed_slice(),
            advances: advances.into_boxed_slice(),
            runs: runs.into_boxed_slice(),
        });
        self
    }

    pub fn relative_to(mut self, origin: Pos2) -> Self {
        if let Some(body) = &mut self.body {
            body.rect = body.rect.translate(-origin.to_vec2());
        }
        self
    }

    /// Register every text body in order, including both selection endpoints.
    pub fn register(&self, ui: &egui::Ui, origin: Pos2) {
        if let Some(body) = &self.body {
            let rect = body.rect.translate(origin.to_vec2());
            debug_assert!(!ui.is_rect_visible(rect));
            let response = ui.interact(rect, body.id, Sense::click_and_drag());
            let layer = ui.layer_id();
            let index = ui.graphics_mut(|layers| layers.entry(layer).next_idx());
            egui::text_selection::LabelSelectionState::label_text_selection(
                ui,
                &response,
                Pos2::new(ui.clip_rect().left(), rect.top()),
                Arc::new(body.replay()),
                ui.visuals().text_color(),
                egui::Stroke::NONE,
            );
            // egui registers the selection synchronously and emits a text shape.
            // Release the offscreen glyphs now, keeping shape indices stable.
            ui.graphics_mut(|layers| {
                let list = layers.entry(layer);
                if list.next_idx().0 == index.0 + 1 {
                    list.reset_shape(index);
                }
            });
        }
    }
}

/// Apply a replacement atomically, including dropping the previous
/// snapshot if there is no room for the new one.
fn charge(used: &mut usize, old: usize, value: usize) -> bool {
    let result = crate::history::measure(2, 0, *used, old as u64, value as u64, 0., 0.);
    assert_ne!(result, u64::MAX, "invalid selection accounting");
    *used = (result >> 1) as usize;
    result & 1 != 0
}

impl Heights {
    /// Owned allocations only; hash-table control/allocator overhead is approximate.
    pub fn estimated_bytes(&self) -> usize {
        self.rows.capacity() * (std::mem::size_of::<(String, Row)>() + 1)
            + self
                .rows
                .iter()
                .map(|(id, row)| id.capacity() + row.previous.as_ref().map_or(0, String::capacity))
                .sum::<usize>()
            + self.anchor.as_ref().map_or(0, |(id, _)| id.capacity())
            + self.selection_bytes
    }

    pub fn clear(&mut self) {
        self.rows.clear();
        self.selection_bytes = 0;
        self.changed = true;
    }

    pub fn invalidate(&mut self, id: &str) {
        if let Some(row) = self.rows.remove(id)
            && let Some(selection) = row.selection
        {
            charge(&mut self.selection_bytes, selection.bytes, 0);
        }
        self.changed = true;
    }

    /// Clears every height when something that changes row layout changed:
    /// width, scale, sender pictures, name source or which sites' links play
    /// in place.
    pub fn prepare(
        &mut self,
        width: f32,
        pixels: f32,
        pictures: bool,
        contact_names: bool,
        tiktok: crate::tiktok::Sites,
    ) {
        let context = (
            width.to_bits(),
            pixels.to_bits(),
            pictures,
            contact_names,
            tiktok,
        );
        let packed = |(width, scale, pictures, names, sites): (
            u32,
            u32,
            bool,
            bool,
            crate::tiktok::Sites,
        )| {
            let flags = u32::from(pictures)
                | (u32::from(names) << 1)
                | (u32::from(sites.tiktok) << 2)
                | (u32::from(sites.facebook) << 3);
            ((u64::from(width) << 32) | u64::from(scale), flags)
        };
        let (old, old_flags) = self.context.map(packed).unwrap_or_default();
        let (new, new_flags) = packed(context);
        let flags = old_flags | (new_flags << 4) | (u32::from(self.context.is_some()) << 8);
        if crate::history::measure(0, flags, 0, old, new, 0., 0.) != 0 {
            self.clear();
            self.context = Some(context);
        }
    }

    /// Borrow metadata without cloning IDs or replaying glyphs. Whether
    /// the cached row is usable is decided during the window pass.
    pub(super) fn probe(&self, id: &str, previous: Option<&str>) -> (u32, f32, usize) {
        let changed = u32::from(self.changed) << 8;
        let Some(row) = self.rows.get(id) else {
            return (changed, 0., self.selection_bytes);
        };
        let flags = u32::from(row.settled)
            | (u32::from(row.previous.as_deref() == previous) << 1)
            | (u32::from(row.drawn) << 2)
            | (u32::from(row.selection.is_some()) << 3)
            | (u32::from(row.selection_rejected) << 4);
        (flags | changed, row.height, self.selection_bytes)
    }

    #[cfg(any(not(blood_text), feature = "demo", test))]
    pub fn get(&self, id: &str, previous: Option<&str>) -> Option<f32> {
        self.rows
            .get(id)
            .filter(|row| row.settled && row.previous.as_deref() == previous)
            .map(|row| row.height)
    }

    pub fn mark_skipped(&mut self, id: &str) -> bool {
        self.rows
            .get_mut(id)
            .is_some_and(|row| std::mem::take(&mut row.drawn))
    }

    pub fn selection(&self, id: &str) -> Option<&Selection> {
        self.rows.get(id)?.selection.as_deref()
    }

    #[cfg(any(not(blood_text), feature = "demo", test))]
    pub fn needs_selection(&self, id: &str) -> bool {
        self.selection_bytes < SELECTION_BYTES
            && self
                .rows
                .get(id)
                .is_none_or(|row| row.selection.is_none() && !row.selection_rejected)
    }

    pub fn set_selection(&mut self, id: &str, selection: Selection) {
        let Some(row) = self.rows.get_mut(id) else {
            return;
        };
        let old = row.selection.take().map_or(0, |entry| entry.bytes);
        row.selection_rejected = !charge(&mut self.selection_bytes, old, selection.bytes);
        if !row.selection_rejected {
            row.selection = Some(Box::new(selection));
        }
    }

    pub fn set(&mut self, id: &str, previous: Option<&str>, height: f32) {
        if let Some(row) = self.rows.get_mut(id) {
            let same = row.previous.as_deref() == previous;
            row.settled =
                crate::history::measure(1, u32::from(same), 0, 0, 0, row.height, height) != 0;
            if !row.settled {
                self.changed = true;
                if let Some(selection) = row.selection.take() {
                    charge(&mut self.selection_bytes, selection.bytes, 0);
                }
                row.selection_rejected = false;
            }
            if !same {
                row.previous = previous.map(str::to_owned);
            }
            row.height = height;
            row.drawn = true;
            return;
        }
        self.changed = true;
        self.rows.insert(
            id.to_owned(),
            Row {
                previous: previous.map(str::to_owned),
                height,
                drawn: true,
                settled: false,
                selection: None,
                selection_rejected: false,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SITES: crate::tiktok::Sites = crate::tiktok::Sites {
        tiktok: true,
        facebook: true,
    };

    fn snapshot(body: String) -> Selection {
        Selection::new(Arc::new(crate::transcript::Row {
            body,
            ..Default::default()
        }))
    }

    #[test]
    fn cached_selection_replays_wrapped_lines_and_cursor_positions() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let text = "a long line that should wrap\n\nsecond café\n";
            let original = ui.painter().layout(
                text.to_owned(),
                egui::FontId::proportional(14.0),
                egui::Color32::WHITE,
                55.0,
            );
            let cached = snapshot(text.into()).with_body(
                Id::new("body"),
                original.rect,
                (*original).clone(),
            );
            let replay = cached.body.unwrap().replay();
            assert_eq!(original.text(), replay.text());
            assert_eq!(original.rows.len(), replay.rows.len());
            assert!(replay.rows.len() > 4);
            for (a, b) in original.rows.iter().zip(&replay.rows) {
                assert_eq!(a.rect(), b.rect());
                assert_eq!(a.ends_with_newline, b.ends_with_newline);
                assert!(b.visuals.mesh.vertices.is_empty());
                assert_eq!(a.glyphs.len(), b.glyphs.len());
                for (a, b) in a.glyphs.iter().zip(&b.glyphs) {
                    assert_eq!(a.chr, b.chr);
                    assert_eq!(a.pos, b.pos);
                    assert_eq!(a.size(), b.size());
                }
            }
            for i in 0..=text.chars().count() {
                let cursor = egui::text::CCursor::new(i);
                let rect = original.pos_from_cursor(cursor);
                assert_eq!(rect, replay.pos_from_cursor(cursor));
                let pos = rect.center().to_vec2();
                assert_eq!(original.cursor_from_pos(pos), replay.cursor_from_pos(pos));
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn selection_cache_is_bounded_and_invalidations_release_it() {
        let mut heights = Heights::default();
        heights.prepare(600.0, 2.0, false, true, SITES);
        for id in ["cached", "too-large"] {
            heights.set(id, None, 30.0);
            heights.set(id, None, 30.0);
        }
        heights.set_selection("cached", snapshot("original".into()));
        let bytes = heights.selection_bytes;
        assert!(bytes > 0);
        assert!(heights.estimated_bytes() > bytes);
        heights.set_selection("too-large", snapshot("x".repeat(SELECTION_BYTES)));
        assert!(heights.selection("too-large").is_none());
        assert!(
            !heights.needs_selection("too-large"),
            "do not retry every frame"
        );
        assert_eq!(heights.get("too-large", None), Some(30.0));
        assert_eq!(heights.selection_bytes, bytes);

        heights.set("cached", None, 30.0);
        assert!(
            heights.selection("cached").is_some(),
            "unchanged layout survives"
        );
        heights.set("cached", Some("prepended"), 30.0);
        assert!(
            heights.selection("cached").is_none(),
            "grouping can move the body"
        );
        assert_eq!(heights.selection_bytes, 0);
        heights.set_selection("cached", snapshot("new grouping".into()));
        heights.set("cached", Some("prepended"), 60.0);
        assert!(
            heights.selection("cached").is_none(),
            "height changes remeasure"
        );
        heights.set_selection("cached", snapshot("edited".into()));
        heights.invalidate("cached");
        assert_eq!(heights.selection_bytes, 0);
        heights.set_selection("too-large", snapshot("smaller".into()));
        heights.prepare(500.0, 2.0, false, true, SITES);
        assert_eq!(heights.selection_bytes, 0, "resizing clears geometry");
        assert!(heights.selection("too-large").is_none());
    }

    #[test]
    fn switching_tiktok_players_remeasures_rows() {
        let mut heights = Heights::default();
        heights.prepare(600.0, 2.0, false, true, SITES);
        heights.set("link", None, 30.0);
        heights.set("link", None, 30.0);
        assert_eq!(heights.get("link", None), Some(30.0));
        let no_facebook = crate::tiktok::Sites {
            facebook: false,
            ..SITES
        };
        heights.prepare(600.0, 2.0, false, true, no_facebook);
        assert_eq!(heights.get("link", None), None);
    }
}
