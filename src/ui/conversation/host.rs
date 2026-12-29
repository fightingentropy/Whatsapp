//! A synchronous layout pass over dimensions and flags. The delegate comes
//! from the embedding window. Recovery mode keeps the original layout here.
//! Demo builds evaluate both decisions independently on every drawn frame.
use super::*;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct ConversationLayout {
    pub row: extern "C" fn(f32, f32, f32, f32, u32) -> u32,
    pub parts: extern "C" fn(u32) -> u32,
    pub width: extern "C" fn(f32, u32) -> f32,
    pub card: extern "C" fn(f32, f32) -> f32,
    pub edge: extern "C" fn(f32, f32, f32, f32) -> f32,
    pub history: extern "C" fn(f32, f32, f32, u32) -> u32,
    pub markup: crate::markup::InlinePass,
    pub rank: extern "C" fn(*const u8, usize, *const u8, usize, u32) -> u32,
    pub completion: extern "C" fn(*const u8, usize, u32) -> u32,
    pub media: extern "C" fn(f32, f32, f32, f32, u32, *mut f32, usize) -> u64,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Layout(pub(super) Option<ConversationLayout>);

#[derive(Debug, PartialEq, Clone, Copy)]
pub(super) struct Bubble {
    pub avatar: bool,
    pub sender: bool,
    pub label: bool,
    pub width: f32,
}

pub(super) struct Row {
    pub top: f32,
    pub height: Option<f32>,
    pub viewport: Rect,
    pub full: bool,
    pub anchor: bool,
    pub photo: bool,
    pub selecting: bool,
    pub selection: bool,
}

impl Layout {
    #[inline]
    fn choose<T: std::fmt::Debug + PartialEq>(
        self,
        delegate: impl FnOnce(ConversationLayout) -> T,
        standalone: impl FnOnce() -> T,
    ) -> T {
        let Some(host) = self.0 else {
            return standalone();
        };
        let result = delegate(host);
        #[cfg(feature = "demo")]
        assert_eq!(result, standalone(), "Dune conversation layout diverged");
        result
    }

    pub(super) fn visible(self, r: Row) -> bool {
        self.choose(
            |host| {
                let flags = u32::from(r.full)
                    | (u32::from(r.anchor) << 1)
                    | (u32::from(r.photo) << 2)
                    | (u32::from(r.selecting) << 3)
                    | (u32::from(r.selection) << 4);
                (host.row)(
                    r.top,
                    r.height.unwrap_or(-1.),
                    r.viewport.top(),
                    r.viewport.bottom(),
                    flags,
                ) != 0
            },
            || {
                let margin = if r.photo {
                    r.viewport.height().max(200.)
                } else {
                    100.
                };
                let offscreen = !r.full
                    && !r.anchor
                    && r.height.is_some_and(|height| {
                        r.top + height < r.viewport.top() - margin
                            || r.top > r.viewport.bottom() + margin
                    });
                !(offscreen && (!r.selecting || r.selection))
            },
        )
    }

    pub(super) fn bubble(
        self,
        available: f32,
        group: bool,
        pictures: bool,
        new_day: bool,
        message: &Message,
        previous: Option<&Message>,
    ) -> Bubble {
        let changed = previous.is_none_or(|p| p.sender != message.sender);
        let previous_own = previous.is_some_and(|p| p.from_me);
        self.choose(
            |host| {
                let flags = u32::from(group)
                    | (u32::from(message.from_me) << 1)
                    | (u32::from(pictures) << 2)
                    | (u32::from(new_day) << 3)
                    | (u32::from(changed) << 4)
                    | (u32::from(previous_own) << 5);
                let parts = (host.parts)(flags);
                Bubble {
                    avatar: parts & 1 != 0,
                    sender: parts & 2 != 0,
                    label: parts & 4 != 0,
                    width: (host.width)(available, parts),
                }
            },
            || {
                let avatar = !message.from_me && (group || pictures);
                let sender = avatar && (new_day || changed || previous_own);
                Bubble {
                    avatar,
                    sender,
                    label: sender && group,
                    width: (available * 0.72).min(560.)
                        - if avatar { SENDER_AVATAR + 8. } else { 0. },
                }
            },
        )
    }

    pub(super) fn card(self, cap: f32, measured: Option<f32>) -> f32 {
        self.choose(
            |host| (host.card)(cap, measured.unwrap_or_default()),
            || {
                let floor = CARD_WIDTH.min(cap);
                measured.map_or(floor, |width| width.clamp(floor, cap))
            },
        )
    }

    pub(super) fn edge(self, pointer: f32, viewport: Rect, dt: f32) -> f32 {
        self.choose(
            |host| (host.edge)(pointer, viewport.top(), viewport.bottom(), dt),
            || edge_scroll_step(pointer, viewport.top(), viewport.bottom(), dt),
        )
    }

    pub(super) fn history(
        self,
        offset: f32,
        height: f32,
        content: f32,
        conversation: &crate::app::Conversation,
    ) -> (bool, bool) {
        let complete = conversation.complete;
        let loading = conversation.loading_older;
        let fetching = conversation.fetching_phone;
        let exhausted = conversation.phone_exhausted;
        self.choose(
            |host| {
                let flags = u32::from(complete)
                    | (u32::from(loading) << 1)
                    | (u32::from(fetching) << 2)
                    | (u32::from(exhausted) << 3);
                let bits = (host.history)(offset, height, content, flags);
                (bits & 1 != 0, bits & 2 != 0)
            },
            || {
                let at_bottom = offset + height >= content - 24.;
                let need_more = (offset < 80. || content <= height + 1.)
                    && ((!complete && !loading) || (complete && !fetching && !exhausted));
                (at_bottom, need_more)
            },
        )
    }
}

impl Layout {
    pub(super) fn emoji(self, emoji: &emojis::Emoji, query: &str) -> Option<u8> {
        self.choose(
            |host| {
                let rank = |candidate: &str, kind: u32| {
                    (host.rank)(
                        query.as_ptr(),
                        query.len(),
                        candidate.as_ptr(),
                        candidate.len(),
                        kind,
                    )
                };
                let mut best = rank(emoji.name(), if emoji.as_str() == "😛" { 2 } else { 1 });
                for code in emoji.shortcodes() {
                    best = best.min(rank(code, 0));
                    if best == 0 {
                        break;
                    }
                }
                (best < 6).then_some(best as u8)
            },
            || emoji_match_score(emoji, query),
        )
    }
    pub(super) fn completion(
        self,
        text: &str,
        start: Option<usize>,
        cursor: usize,
        emoji: bool,
    ) -> Option<(usize, &str)> {
        let Some(host) = self.0 else {
            return if emoji {
                active_emoji(text, start, cursor)
            } else {
                active_mention(text, start, cursor)
            };
        };
        let first = start?;
        let after = first.checked_add(1)?;
        if emoji && text.get(first..after) != Some(":") {
            return None;
        }
        let end = text
            .char_indices()
            .nth(cursor)
            .map_or(text.len(), |(at, _)| at);
        let query = text.get(after..end)?;
        let classes: Vec<u8> = query
            .chars()
            .map(|c| match c {
                '@' | '\n' => 2,
                '_' | '-' | '+' => 1,
                _ if c.is_alphanumeric() => 1,
                _ => 0,
            })
            .collect();
        let enabled = (host.completion)(classes.as_ptr(), classes.len(), u32::from(emoji)) != 0;
        #[cfg(feature = "demo")]
        assert_eq!(
            enabled,
            if emoji {
                active_emoji(text, start, cursor).is_some()
            } else {
                active_mention(text, start, cursor).is_some()
            }
        );
        enabled.then_some((end, query))
    }
    pub(super) fn texture(self, size: Vec2, sticker: bool, width: f32, height: f32) -> Vec2 {
        self.choose(
            |host| {
                let mut out = [0f32; 2];
                let n = (host.media)(
                    size.x,
                    size.y,
                    width,
                    height,
                    u32::from(sticker),
                    out.as_mut_ptr(),
                    out.len(),
                );
                if n != 2 {
                    return fit_texture(size, sticker, width, height);
                }
                Vec2::from(out)
            },
            || fit_texture(size, sticker, width, height),
        )
    }
    pub(super) fn frame(self, media: &Media, hint: Option<(u32, u32)>, limit: f32) -> Vec2 {
        self.choose(
            |_| {
                let size = media
                    .width
                    .zip(media.height)
                    .filter(|(w, h)| *w > 0 && *h > 0)
                    .or(hint.filter(|(w, h)| *w > 0 && *h > 0))
                    .unwrap_or((4, 3));
                self.texture(
                    vec2(size.0 as f32, size.1 as f32),
                    false,
                    limit,
                    PICTURE_HEIGHT.min(limit * 1.3),
                )
            },
            || frame_size(media, hint, limit),
        )
    }
    pub(super) fn predicted(
        self,
        remembered: Option<Vec2>,
        media: &Media,
        sticker: bool,
        width: f32,
        height: f32,
    ) -> Option<Vec2> {
        self.choose(
            |_| {
                let size = remembered.or_else(|| {
                    media
                        .width
                        .zip(media.height)
                        .filter(|(w, h)| *w > 0 && *h > 0)
                        .map(|(w, h)| vec2(w as f32, h as f32))
                })?;
                Some(self.texture(size, sticker, width, height))
            },
            || predicted_picture_size(remembered, media, sticker, width, height),
        )
    }
}

/// Exercise the embedded layout using synthetic inputs only. All delegate
/// calls in a demo build also evaluate the standalone reference.
#[cfg(feature = "demo")]
pub fn verify(delegate: ConversationLayout) {
    let layout = Layout(Some(delegate));
    for text in [
        ":",
        ":a",
        ":🌵",
        ":abc ",
        ":+1",
        "@hello world",
        "@m@",
        "@a\n",
        "@é",
    ] {
        let _ = layout.completion(text, Some(0), text.chars().count(), text.starts_with(':'));
    }
    for query in [
        "p",
        "smil",
        "fire",
        "-1",
        "heart",
        "light",
        "face",
        "us",
        "cat",
        "ü",
        "missing-emoji",
    ] {
        for emoji in emojis::iter() {
            let _ = layout.emoji(emoji, query);
        }
    }
    for size in [
        vec2(1., 1.),
        vec2(900., 1600.),
        vec2(1600., 900.),
        vec2(0., 0.),
        vec2(48., 800.),
        vec2(120., 48.),
    ] {
        for sticker in [true, false] {
            for width in [96., 120., 340., 560.] {
                let _ = layout.texture(size, sticker, width, 440.);
            }
        }
    }
    let viewport = Rect::from_min_max(pos2(0., 20.), pos2(500., 500.));
    for y in [-100., 25., 150., 497., 750.] {
        for dt in [0., 0.016, 0.02, 0.5] {
            let _ = layout.edge(y, viewport, dt);
        }
    }
}
