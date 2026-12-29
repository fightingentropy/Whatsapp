//! Adapter for the bounded, synchronous Blood widget stream. Borrowed captions
//! refer to this frame's stack buffer. The fallback also serves as the demo
//! oracle. Neither the stream nor its decoder has access to the worker.
use super::*;
use Role::*;

macro_rules! roles {
    ($($role:ident = $id:literal),+ $(,)?) => {
        #[repr(u8)]
        #[derive(Debug, Clone, Copy, PartialEq)]
        pub(in crate::ui) enum Role { $($role = $id),+ }
        impl Role {
            fn decode(byte: u8) -> Option<Self> {
                match byte { $($id => Some(Self::$role),)+ _ => None }
            }
        }
    };
}
roles! {
    Notice=1, Emphasis=2, Editing=3, StopEditing=4, Replying=5, StopReply=6,
    Attachments=7, Discard=8, Waveform=9, Voice=10, EmojiList=11, Members=12,
    Attach=13, Faces=14, FacesActive=15, Field=16, Confirm=17, Disabled=18,
    Send=19, Record=20, Keyboard=21, Reaction=22, Existing=23, Separator=24,
    Reply=25, Forward=26, CopyText=27, Edit=28, Revoke=29, Delete=30, SaveSticker=31,
    CopyImage=32, OpenFile=33, Folder=34, Download=35, Sent=36, Delivered=37,
    Read=38, Played=39, EmojiTab=40, GifTab=41, StickerTab=42,
}

#[derive(Debug, PartialEq)]
pub(in crate::ui) struct Controls {
    bytes: [u8; 384],
    len: usize,
}
impl Controls {
    fn new() -> Self {
        Self {
            bytes: [0; 384],
            len: 0,
        }
    }
    fn push(&mut self, role: Role, caption: &str) {
        let end = self.len + 2 + caption.len();
        self.bytes[self.len] = role as u8;
        self.bytes[self.len + 1] = u8::try_from(caption.len()).unwrap();
        self.bytes[self.len + 2..end].copy_from_slice(caption.as_bytes());
        self.len = end;
    }
    pub(in crate::ui) fn iter(&self) -> impl Iterator<Item = (Role, &str)> {
        let mut bytes = self.bytes.get(..self.len).unwrap_or_default();
        std::iter::from_fn(move || {
            let role = Role::decode(*bytes.first()?)?;
            let end = usize::from(*bytes.get(1)?) + 2;
            let caption = std::str::from_utf8(bytes.get(2..end)?).ok()?;
            bytes = &bytes[end..];
            Some((role, caption))
        })
    }
    pub(in crate::ui) fn label(&self, role: Role) -> Option<&str> {
        self.iter()
            .find_map(|(item, caption)| (role == item).then_some(caption))
    }
}

impl Layout {
    pub(in crate::ui) fn for_context(ctx: &egui::Context) -> Self {
        match crate::ui::hosted(ctx) {
            crate::ui::Hosted::Conversation(layout) => Self(Some(layout)),
            _ => Self(None),
        }
    }
    fn plan(self, kind: u32, flags: u32, standalone: impl FnOnce(&mut Controls)) -> Controls {
        self.choose(
            |host| {
                let mut plan = Controls::new();
                plan.len = (host.controls)(kind, flags, plan.bytes.as_mut_ptr(), plan.bytes.len())
                    as usize;
                plan
            },
            || {
                let mut plan = Controls::new();
                standalone(&mut plan);
                plan
            },
        )
    }

    pub(in crate::ui) fn blocks(self, flags: u32) -> Controls {
        self.plan(1, flags, |out| {
            if flags & 1 != 0 {
                out.push(Notice, "Only");
                out.push(Emphasis, "admins");
                out.push(Notice, "can send messages");
                return;
            }
            if flags & 2 != 0 {
                out.push(Editing, "Editing message");
                out.push(StopEditing, "Stop editing (Esc)");
            } else if flags & 4 != 0 {
                out.push(Replying, "Replying to");
                out.push(StopReply, "Cancel reply (Esc)");
            }
            if flags & 8 != 0 {
                out.push(Attachments, "Remove");
            }
            if flags & 16 != 0 {
                out.push(Discard, "Discard");
                out.push(Waveform, "");
                out.push(Voice, "Send");
                return;
            }
            out.push(EmojiList, "");
            out.push(Members, "");
            if flags & 2 == 0 {
                out.push(Attach, "Send files (or drop them on the window)");
                out.push(
                    if flags & 32 == 0 { Faces } else { FacesActive },
                    "Emoji, GIFs, and stickers",
                );
            }
            out.push(
                Field,
                if flags & 8 == 0 {
                    "Type a message"
                } else {
                    "Add a caption"
                },
            );
        })
    }
    pub(in crate::ui) fn buttons(self, editing: bool, files: bool, text: bool) -> Controls {
        self.plan(
            2,
            (u32::from(editing) << 1) | (u32::from(files) << 3) | (u32::from(text) << 6),
            |out| {
                match (editing, files || text) {
                    (false, false) => out.push(Record, "Record a voice message"),
                    (true, false) => out.push(Disabled, "Send"),
                    (true, true) => out.push(Confirm, "Send"),
                    (false, true) => out.push(Send, "Send"),
                }
                out.push(Keyboard, "Controls and shortcuts");
            },
        )
    }
    pub(in crate::ui) fn tabs(self) -> Controls {
        self.plan(4, 0, |out| {
            out.push(EmojiTab, "Emoji");
            out.push(GifTab, "GIF");
            out.push(StickerTab, "Stickers");
        })
    }
    pub(in crate::ui) fn menu(self, flags: u32) -> Controls {
        self.plan(3, flags, |out| {
            for emoji in QUICK_REACTIONS {
                out.push(Reaction, emoji);
            }
            out.push(Existing, "");
            out.push(Separator, "");
            let own = flags & 1024 != 0;
            if flags & 1 == 0 {
                out.push(Reply, "Reply");
            }
            if flags & 7 == 0 {
                out.push(Forward, "Forward");
            }
            if flags & 16 != 0 {
                out.push(CopyText, "Copy text");
            }
            if own && flags & 8 != 0 && flags & 2048 != 0 {
                out.push(Edit, "Edit");
            }
            if own && flags & 1 == 0 && flags & 4096 != 0 {
                out.push(Revoke, "Delete for everyone");
            }
            out.push(Delete, "Delete for me");
            if flags & 32 != 0 {
                if flags & 128 != 0 {
                    out.push(SaveSticker, "Save sticker");
                }
                if flags & 64 != 0 {
                    out.push(CopyImage, "Copy image");
                }
                out.push(OpenFile, "Open file");
                if flags & 256 != 0 {
                    out.push(Folder, "Show in folder");
                }
            } else if flags & 512 != 0 {
                out.push(Download, "Download");
            }
            out.push(Separator, "");
            out.push(Sent, "Sent");
            if own && flags & 8192 != 0 {
                out.push(Delivered, "Delivered");
            }
            if own && flags & 32768 != 0 {
                out.push(Played, "Played");
            } else if own && flags & 16384 != 0 {
                out.push(Read, "Read");
            }
        })
    }
    pub(in crate::ui) fn dismiss(self, flags: u32) -> u32 {
        self.choose(
            |h| (h.compose_event)(3, flags),
            || {
                if flags == 0 {
                    0
                } else {
                    flags.trailing_zeros() + 1
                }
            },
        )
    }
    pub(in crate::ui) fn send_key(self, enter: bool, m: Modifiers) -> bool {
        let flags = u32::from(enter)
            | (u32::from(m.shift) << 1)
            | (u32::from(m.alt) << 2)
            | (u32::from(m.command) << 3)
            | (u32::from(m.ctrl) << 4);
        self.choose(
            |h| (h.compose_event)(0, flags) == 1,
            || {
                !m.shift
                    && !m.alt
                    && if enter {
                        !m.command && !m.ctrl
                    } else {
                        m.command
                    }
            },
        )
    }
    pub(in crate::ui) fn submit(
        self,
        pressed: bool,
        text: bool,
        files: bool,
        editing: bool,
    ) -> u32 {
        let flags = u32::from(pressed)
            | (u32::from(text) << 1)
            | (u32::from(files) << 2)
            | (u32::from(editing) << 3);
        self.choose(
            |h| (h.compose_event)(1, flags),
            || match (pressed, text, files, editing) {
                (false, ..) | (_, false, false, _) => 0,
                (_, _, true, false) => 2,
                _ => 1,
            },
        )
    }
    pub(in crate::ui) fn trigger(
        self,
        text: &str,
        cursor: usize,
        colon: bool,
        at: bool,
        group: bool,
    ) -> Option<(usize, bool)> {
        if !colon && !at {
            return None;
        }
        self.choose(
            |h| {
                let mut chars = text.char_indices().take(cursor);
                let (first, found) = chars.by_ref().last()?;
                let word = text[..first]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_alphanumeric);
                let flags = u32::from(word)
                    | (u32::from(colon && found == ':') << 1)
                    | (u32::from(at && found == '@') << 2)
                    | (u32::from(group) << 3);
                match (h.compose_event)(2, flags) {
                    1 => Some((first, true)),
                    2 => Some((first, false)),
                    _ => None,
                }
            },
            || {
                if colon && let Some(i) = standalone_trigger(text, cursor, ':') {
                    return Some((i, true));
                }
                if at
                    && group
                    && let Some(i) = standalone_trigger(text, cursor, '@')
                {
                    return Some((i, false));
                }
                None
            },
        )
    }
    pub(in crate::ui) fn choice(
        self,
        selected: usize,
        count: usize,
        down: bool,
        up: bool,
    ) -> usize {
        let flags = u32::from(down) | (u32::from(up) << 1);
        self.choose(
            |h| (h.choice)(selected as u64, count as u64, 0, flags) as usize,
            || {
                if count == 0 {
                    return 0;
                }
                let mut i = selected;
                if down {
                    i = (i + 1) % count;
                }
                if up {
                    i = (i + count - 1) % count;
                }
                i.min(count - 1)
            },
        )
    }
    pub(in crate::ui) fn grid(
        self,
        selected: usize,
        count: usize,
        columns: usize,
        key: Option<Key>,
    ) -> usize {
        let flags = match key {
            Some(Key::ArrowLeft) => 4,
            Some(Key::ArrowRight) => 8,
            Some(Key::ArrowDown) => 1,
            Some(Key::ArrowUp) => 2,
            _ => 0,
        };
        self.choose(
            |h| (h.choice)(selected as u64, count as u64, columns as u64, flags) as usize,
            || {
                crate::ui::picker::move_emoji_selection(
                    selected,
                    count,
                    columns,
                    key.unwrap_or(Key::Space),
                )
            },
        )
    }
    pub(in crate::ui) fn field(self, width: f32, line: f32, previous: f32, gap: f32) -> [f32; 4] {
        self.choose(
            |h| {
                let mut out = [0.; 4];
                (h.field_layout)(width, line, previous, gap, out.as_mut_ptr(), out.len());
                out
            },
            || {
                let button = line + 14.;
                [
                    button,
                    (previous.clamp(line, line * 6.) + 14.).max(button),
                    width - button - 32. - 2. * gap,
                    line * 6.,
                ]
            },
        )
    }
}

#[cfg(feature = "demo")]
pub(super) fn verify(layout: Layout) {
    for f in 0..64 {
        layout.blocks(f);
        layout.buttons(f & 2 != 0, f & 8 != 0, f & 16 != 0);
        layout.submit(f & 1 != 0, f & 2 != 0, f & 4 != 0, f & 8 != 0);
        let m = Modifiers {
            shift: f & 2 != 0,
            alt: f & 4 != 0,
            command: f & 8 != 0,
            ctrl: f & 16 != 0,
            mac_cmd: f & 32 != 0,
        };
        layout.send_key(f & 1 != 0, m);
        for text in [
            "", ":", "@", "12:", "https:", "🙂:", "@É@", "é:", "@x", "abc @",
        ] {
            for cursor in 0..=text.chars().count() + 1 {
                layout.trigger(text, cursor, f & 1 != 0, f & 2 != 0, f & 4 != 0);
            }
        }
    }
    for f in 0..=u16::MAX {
        layout.menu(f.into());
    }
    layout.tabs();
    for count in [0, 1, 2, 9, 25] {
        for selected in 0..=count + 3 {
            for flags in 0..4 {
                layout.choice(selected, count, flags & 1 != 0, flags & 2 != 0);
            }
            for columns in [1, 5, 10] {
                for key in [
                    None,
                    Some(Key::ArrowLeft),
                    Some(Key::ArrowRight),
                    Some(Key::ArrowDown),
                    Some(Key::ArrowUp),
                ] {
                    layout.grid(selected, count, columns, key);
                }
            }
        }
    }
    for width in [240., 500., 1024.] {
        for previous in [0., 16., 44., 80., 499.] {
            layout.field(width, 16.5, previous, 8.);
        }
    }
}
