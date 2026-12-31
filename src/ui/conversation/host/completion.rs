//! Cursor, trigger and panel state live together. EGUi reports scalar
//! positions while application actions retain byte ranges.
use super::*;

const ABSENT: u64 = u64::MAX;

fn classes(text: &str) -> Vec<u8> {
    let mut traits = vec![0; text.len()];
    for (i, c) in text.char_indices() {
        traits[i] = match c {
            '_' | '-' | '+' => 3,
            ':' => 4,
            '@' => 5,
            '\n' => 6,
            _ if c.is_alphanumeric() => 2,
            _ => 1,
        };
    }
    traits
}

#[cfg(any(not(blood_text), feature = "demo", test))]
fn standalone(text: &str, cursor: usize, flags: u32, mut state: [u64; 4]) -> ([u64; 4], u32) {
    let mut decisions = u32::from(flags & 48 == 16) << 1;
    if flags & 1 != 0 {
        if flags & 2 != 0
            && let Some(at) = standalone_trigger(text, cursor, ':')
        {
            decisions |= 1;
            state[0] = at as u64;
            state[2] = 0;
            state[1] = ABSENT;
        } else if flags & 12 == 12
            && let Some(at) = standalone_trigger(text, cursor, '@')
        {
            state[0] = ABSENT;
            state[1] = at as u64;
            state[3] = 0;
        } else if state[0] != ABSENT {
            state[2] = 0;
        }
    }
    if state[0] != ABSENT && active_emoji(text, Some(state[0] as usize), cursor).is_none() {
        state[0] = ABSENT;
    }
    if state[1] != ABSENT && active_mention(text, Some(state[1] as usize), cursor).is_none() {
        state[1] = ABSENT;
    }
    (state, decisions)
}

impl Layout {
    fn resolve(self, text: &str, cursor: usize, flags: u32, initial: [u64; 4]) -> ([u64; 4], u32) {
        let Some(engine) = self.delegate() else {
            #[cfg(any(not(blood_text), feature = "demo", test))]
            return standalone(text, cursor, flags, initial);
            #[cfg(all(blood_text, not(any(feature = "demo", test))))]
            unreachable!("desktop completion engine not installed")
        };
        let mut state = initial;
        let needs_text =
            initial[0] != ABSENT || initial[1] != ABSENT || (flags & 1 != 0 && flags & 6 != 0);
        let traits = if needs_text {
            classes(text)
        } else {
            Vec::new()
        };
        let decisions = (engine.completion)(
            traits.as_ptr(),
            traits.len(),
            cursor as u64,
            flags,
            state.as_mut_ptr(),
            state.len(),
        );
        #[cfg(feature = "demo")]
        assert!(
            (state, decisions) == standalone(text, cursor, flags, initial),
            "completion state differed"
        );
        (state, decisions)
    }

    pub(in crate::ui::conversation) fn completion(
        self,
        text: &str,
        start: Option<usize>,
        cursor: usize,
        emoji: bool,
    ) -> Option<(usize, &str)> {
        let start = start?;
        let slot = usize::from(!emoji);
        let mut state = [ABSENT, ABSENT, 0, 0];
        state[slot] = start as u64;
        let (next, _) = self.resolve(text, cursor, 0, state);
        if next[slot] == ABSENT {
            return None;
        }
        let end = text
            .char_indices()
            .nth(cursor)
            .map_or(text.len(), |(at, _)| at);
        Some((end, text.get(start.checked_add(1)?..end)?))
    }

    pub(in crate::ui::conversation) fn edited(
        self,
        app: &mut App,
        chat: &Chat,
        cursor: usize,
        changed: bool,
        typed: (bool, bool),
    ) -> bool {
        let flags = u32::from(changed)
            | (u32::from(typed.0) << 1)
            | (u32::from(typed.1) << 2)
            | (u32::from(chat.is_group() && !chat.participants.is_empty()) << 3)
            | (u32::from(app.focus_composer) << 4)
            | (u32::from(app.image_preview.is_some() || app.video_preview.is_some()) << 5);
        let initial = [
            app.emoji_start.map_or(ABSENT, |i| i as u64),
            app.mention_start.map_or(ABSENT, |i| i as u64),
            app.emoji_selected as u64,
            app.mention_selected as u64,
        ];
        let (next, actions) = self.resolve(&app.composer, cursor, flags, initial);
        app.emoji_start = (next[0] != ABSENT).then_some(next[0] as usize);
        app.mention_start = (next[1] != ABSENT).then_some(next[1] as usize);
        app.emoji_selected = next[2] as usize;
        app.mention_selected = next[3] as usize;
        if actions & 1 != 0 {
            app.picker = None;
        }
        if actions & 2 != 0 {
            app.focus_composer = false;
        }
        actions & 2 != 0
    }
}

#[cfg(feature = "demo")]
pub(super) fn verify(layout: Layout) {
    for text in [
        "", ":", "@", "12:", "https:", "🙂:", "@É@", "é:", "@x", "abc @", ":α\nΩ", "@世界",
        "x :ok+_", "@A B", "ℕ:", "😀 @x", "a@b",
    ] {
        for cursor in 0..=text.chars().count() + 1 {
            for flags in 0..64 {
                for (emoji, mention) in [
                    (ABSENT, ABSENT),
                    (0, ABSENT),
                    (ABSENT, 0),
                    (1, 3),
                    (1000, 1000),
                ] {
                    layout.resolve(text, cursor, flags, [emoji, mention, 3, 5]);
                }
            }
        }
    }
}
