//! Standalone Cargo renderer and independent reference for the detached
//! application. None of these policies is included in a packaged Mac app.
use super::*;

pub(super) fn layout(op: u32, window: f32, spacing: f32, v: &mut [f32]) -> usize {
    match op {
        1 => {
            let mut total = 0.;
            let mut end = 0;
            while end < v.len() {
                let width = v[end];
                let next = if end == 0 {
                    width
                } else {
                    total + spacing + width
                };
                if end > 0 && next > window {
                    break;
                }
                total = next;
                end += 1;
            }
            if !v.is_empty() {
                v[0] = (window - total).max(0.) / 2.;
            }
            return end;
        }
        10 => {
            let photo = (window * 0.34).clamp(120., 240.);
            let rows = ((window - photo - 300.) / 30.).floor().clamp(2., 8.);
            v.copy_from_slice(&[30., 30. * rows, 24., 16., 34., 6., 6., photo]);
        }
        11 => v.copy_from_slice(&[
            52.,
            (window - 220.).clamp(156., 420.),
            38.,
            23.,
            50.,
            12.,
            8.,
            0.,
        ]),
        12 => v[1] = (window - 144.).max(160.),
        _ => {}
    }
    0
}

pub(super) fn sheet<const N: usize>(kind: u32, f: u32) -> Plan<N> {
    let mut out = Plan {
        bytes: [0; N],
        len: 0,
    };
    let mut put = |role: u8, label: &str| {
        let end = out.len + label.len() + 2;
        out.bytes[out.len] = role;
        out.bytes[out.len + 1] = u8::try_from(label.len()).unwrap();
        out.bytes[out.len + 2..end].copy_from_slice(label.as_bytes());
        out.len = end;
    };
    let group = f & 1 != 0;
    let mine = f & 4 != 0;
    let phone = f & 8 != 0;
    let muted = f & 256 != 0;
    match kind {
        10 => {
            let editable = phone && !mine;
            put(1, if group { "Group" } else { "Contact" });
            if editable && f & 512 != 0 {
                put(3, "First name");
                put(26, "Surname");
                put(27, "Save name (Enter)");
            } else {
                put(2, "");
            }
            if phone {
                put(4, "");
            }
            if group && f & 2 != 0 {
                put(5, "members");
                put(10, "Members");
            }
            if f & 1024 != 0 {
                put(6, "online");
            } else if f & 2048 != 0 {
                put(7, "last seen");
            }
            if f & 4096 != 0 {
                put(9, "Muted");
            } else if f & 8192 != 0 {
                put(8, "Muted until");
            }
            if !group && !mine {
                put(11, "Message");
            }
            if editable {
                put(
                    12,
                    if f & 16 != 0 {
                        "Rename"
                    } else {
                        "Add to contacts"
                    },
                );
            }
            if phone {
                put(13, "Copy number");
            }
            if f & 32 != 0 {
                if muted {
                    put(15, "Unmute");
                } else {
                    put(14, "Mute");
                }
            }
        }
        11 => {
            put(1, "Forward message");
            put(2, "Search chats");
            put(3, "No writable chats found");
        }
        12 => {
            put(1, "Controls and shortcuts");
            let compose = [
                (if f != 0 { "Enter" } else { "Ctrl+Enter" }, "Send message"),
                (if f != 0 { "Shift+Enter" } else { "Enter" }, "New line"),
                ("*text*", "Bold"),
                ("_text_", "Italic"),
                ("~text~", "Strikethrough"),
                (":name", "Find an emoji"),
                ("@name", "Mention someone in a group"),
                ("Drop files", "Attach files to the message"),
                (
                    "Microphone",
                    "Record a voice message. Enter sends and Escape cancels.",
                ),
                ("Right-click", "Message actions"),
            ];
            for (key, action) in compose
                .into_iter()
                .chain(crate::ui::keys::SHORTCUTS.iter().copied())
            {
                put(2, &crate::ui::keys::label(key));
                put(3, action);
            }
        }
        13 => {
            put(1, "About");
            put(2, "Whatsapp");
            put(3, "Version");
            put(
                4,
                "A native WhatsApp client written in Rust with egui. It connects through whatsapp-rust. Messages are end-to-end encrypted on this device.",
            );
            put(
                5,
                "This is an unofficial client. Using it may be against WhatsApp's terms of service and could get an account suspended.",
            );
            put(6, "Source code");
            put(7, "whatsapp-rust");
        }
        14 | 15 => {
            if kind == 15 {
                put(24, "Chat info");
                if phone {
                    put(13, "Copy number");
                }
            }
            if f & 16384 != 0 {
                put(20, "Mark as read");
            }
        }
        16 => {
            put(30, "New contact…");
            put(31, "Settings…");
            put(32, "Keyboard shortcuts");
            put(33, "About Whatsapp");
            if f == 0 {
                put(34, "Reconnect");
            }
        }

        21 => {
            let mac = f & 1 != 0;
            let archive = f & 2 != 0;
            put(1, if archive { "Archived" } else { "Chats" });
            put(2, "Search");
            if archive {
                put(3, "Back to chats");
            } else if !mac {
                put(4, "You");
            }
            if !mac {
                put(5, "Settings (Ctrl+,)");
            }
            put(
                6,
                if mac {
                    "New contact (⌘N)"
                } else {
                    "New contact"
                },
            );
            put(
                7,
                if mac {
                    "Hide the chat list (⌘B)"
                } else {
                    "Hide the chat list (Ctrl+B)"
                },
            );
            let (label, hint) = if archive {
                ("Nothing archived", "Archived chats appear here.")
            } else if f & 4 != 0 {
                ("Loading your chats", "Receiving history from your phone.")
            } else {
                (
                    "No chats yet",
                    "New chats appear here. You can start one from your phone.",
                )
            };
            put(8, label);
            put(9, hint);
        }
        17..=20 => {
            if kind == 17 && f & 1 != 0 {
                put(1, "");
            } else if f & 2 != 0 {
                put(2, "");
            }
            match kind {
                20 => put(16, "Archived"),
                19 => put(15, "+"),
                18 => {
                    if f & 256 != 0 {
                        put(14, "You: ");
                    } else if f & 512 != 0 {
                        put(12, ": ");
                    }
                    put(13, "");
                }
                _ => {
                    if f & 4 != 0 {
                        put(3, "");
                        if f & 8 == 0 {
                            put(4, "");
                        }
                        put(5, "");
                    }
                    if f & 8 != 0 {
                        put(6, "");
                    }
                    if f & 16 != 0 {
                        put(7, "");
                    }
                    if f & 32 != 0 {
                        if f & 512 != 0 {
                            put(9, " is typing…");
                        } else {
                            put(8, "typing…");
                        }
                    } else if f & 64 != 0 {
                        put(10, "Draft: ");
                    } else if f & 128 != 0 {
                        if f & 256 != 0 {
                            put(11, "");
                        } else if f & 512 != 0 {
                            put(12, ": ");
                        }
                        put(13, "");
                    }
                }
            }
        }
        41 => {
            match (f & 3, f & 4 != 0) {
                (0, true) => put(4, "Group"),
                (0, false) if f & 8 != 0 => put(5, "online"),
                (0, false) if f & 16 != 0 => put(6, "last seen"),
                (0, false) if f & 32 != 0 => put(7, ""),
                (0, false) => put(8, ""),
                (_, false) => put(1, "typing…"),
                (1, true) => put(2, "is typing…"),
                _ => put(3, "are typing…"),
            }
            if f & 3 != 0 || f & 12 == 8 {
                put(9, "");
            }
            if f & 64 == 0 {
                put(10, "Show the chat list (Ctrl+B)");
            }
            put(if f & 128 != 0 { 12 } else { 11 }, "Search this chat (⌘F)");
            put(13, "More");
        }
        42 => {
            put(24, "Info");
            if f & 64 != 0 {
                put(17, "Unpin");
            } else {
                put(16, "Pin to top");
            }
            if f & 128 != 0 {
                put(19, "Unarchive");
            } else {
                put(18, "Archive");
            }
            put(23, "");
            if phone {
                put(13, "Copy number");
            }
            put(25, "Close chat");
        }
        43 => {
            put(1, "Whatsapp");
            put(
                2,
                if f & 1 != 0 {
                    "Your chats appear on the left as they load."
                } else {
                    "Select a chat on the left."
                },
            );
            if f & 2 != 0 {
                put(3, "Ctrl+K to search · Ctrl+/ for shortcuts");
            }
        }
        30..=40 => crate::ui::conversation::cards::portable::plan(kind, f, &mut put),
        _ => unreachable!(),
    }
    if (kind == 10 && f & 32 != 0) || matches!(kind, 14 | 15) {
        if f & 64 == 0 {
            put(16, if kind == 14 { "Pin to top" } else { "Pin" });
        } else {
            put(17, "Unpin");
        }
        if f & 128 == 0 {
            put(18, "Archive");
        } else {
            put(19, "Unarchive");
        }
    }
    if matches!(kind, 14 | 15) {
        if kind == 15 {
            put(23, "");
        }
        if muted {
            put(15, "Unmute");
        } else {
            put(21, "Mute for 8 hours");
            put(22, "Mute for a week");
            put(
                14,
                if kind == 15 {
                    "Mute always"
                } else {
                    "Mute indefinitely"
                },
            );
        }
        if kind == 14 {
            put(23, "");
            if phone {
                put(13, "Copy number");
            }
            put(24, "Info");
        } else if f & 32768 != 0 {
            put(25, "Close chat");
        }
    }
    out
}

#[cfg(feature = "demo")]
pub(super) fn check<const N: usize>(kind: u32, f: u32, actual: &Plan<N>) {
    let expected = sheet::<N>(kind, f);
    if matches!(kind, 12 | 13) {
        // Blood uses the same Mac-specific text in Metal and recovery.
        // The standalone harness has platform-specific key names.
        assert!(
            actual
                .items()
                .map(|r| r.0)
                .eq(expected.items().map(|r| r.0))
        );
        assert_eq!(actual.label(1), expected.label(1));
    } else {
        assert!(
            actual.items().eq(expected.items()),
            "sheet {kind}, flags {f}"
        );
    }
}
