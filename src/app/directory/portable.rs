//! Cargo diagnostics and the detached app compare Blood against these rules.
use super::*;
use crate::model::Chat;
fn destinations(app: &App, needle: &str) -> Vec<usize> {
    let mut chats: Vec<_> = app
        .chats
        .iter()
        .enumerate()
        .filter(|(_, chat)| chat.kind != ChatKind::Broadcast && !chat.read_only)
        .filter(|(_, chat)| {
            needle.is_empty()
                || app.chat_title(chat).to_lowercase().contains(needle)
                || chat.phone().is_some_and(|phone| phone.contains(needle))
        })
        .map(|(index, _)| index)
        .collect();
    chats.sort_by_key(|&i| std::cmp::Reverse(app.chats[i].last_activity));
    chats
}

impl App {
    /// Indices into `chats` in display order. Only valid until the next state
    /// update; views apply actions after drawing and clone only the rows needed.
    fn visible_chat_indices_portable(&self) -> Vec<usize> {
        let needle = self.search.trim().to_lowercase();
        let mut chats: Vec<usize> = self
            .chats
            .iter()
            .enumerate()
            .filter(|(_, chat)| chat.archived == self.show_archived || !needle.is_empty())
            .filter(|(_, chat)| {
                needle.is_empty()
                    || chat.name.to_lowercase().contains(&needle)
                    || self.own_chat_matches(chat, &needle)
                    || chat.phone().is_some_and(|phone| phone.contains(&needle))
                    || chat
                        .last
                        .as_ref()
                        .is_some_and(|last| last.summary.to_lowercase().contains(&needle))
            })
            .map(|(index, _)| index)
            .collect();
        chats.sort_by(|a, b| {
            let (a, b) = (&self.chats[*a], &self.chats[*b]);
            b.pinned
                .cmp(&a.pinned)
                .then(b.last_activity.cmp(&a.last_activity))
        });
        chats
    }

    /// Our own chat is titled "You"; searching "me" or our name finds it too.
    fn own_chat_matches(&self, chat: &Chat, needle: &str) -> bool {
        self.me.as_deref() == Some(chat.id.as_str())
            && std::iter::once("me")
                .chain(self.me_name.as_deref())
                .any(|name| name.to_lowercase().contains(needle))
    }

    /// Matching individual contacts without an existing chat, sorted by name.
    fn matching_contacts_portable(&self) -> Vec<&Contact> {
        let needle = self.search.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let chat_ids: std::collections::HashSet<&str> =
            self.chats.iter().map(|chat| chat.id.as_str()).collect();
        let mut contacts: Vec<&Contact> = self
            .contacts
            .values()
            .filter(|contact| crate::model::phone_of(&contact.id).is_some())
            .filter(|contact| self.me.as_deref() != Some(contact.id.as_str()))
            .filter(|contact| {
                contact
                    .display_name()
                    .is_some_and(|name| name.to_lowercase().contains(&needle))
                    || contact
                        .id
                        .split('@')
                        .next()
                        .is_some_and(|phone| phone.contains(&needle))
            })
            .filter(|contact| !chat_ids.contains(contact.id.as_str()))
            .collect();
        contacts.sort_by_cached_key(|contact| {
            contact.display_name().unwrap_or(&contact.id).to_lowercase()
        });
        contacts.truncate(15);
        contacts
    }

    #[doc(hidden)]
    pub fn expected_directory(&self, mode: u32) -> Directory<'_> {
        let chats = if mode == 3 {
            destinations(self, &self.forward_search.trim().to_lowercase())
        } else {
            self.visible_chat_indices_portable()
                .into_iter()
                .filter(|&i| match mode {
                    1 => self.chats[i].unread > 0,
                    2 => self.chats[i].is_group(),
                    _ => true,
                })
                .collect::<Vec<_>>()
        };
        let active = chats
            .iter()
            .position(|&i| self.open_chat.as_ref() == Some(&self.chats[i].id));
        Directory {
            chats,
            active,
            archived: self.archived_count(),
            people: if mode == 3 {
                vec![]
            } else {
                self.matching_contacts_portable()
            },
        }
    }
}
#[cfg(any(test, feature = "demo"))]
fn replay() {
    use crate::{model::LastMessage, paths::AppDirs, settings::Settings};
    let root = std::env::temp_dir().join(format!("directory-offline-{}", std::process::id()));
    let (mut app, _events) = App::headless(AppDirs::under(&root), Settings::default());
    app.me = Some("004@s.whatsapp.net".into());
    app.me_name = Some("Own profile".into());
    for i in 0..192 {
        let server = match i % 7 {
            0 => "g.us",
            1 => "broadcast",
            _ => "s.whatsapp.net",
        };
        let name = match i % 4 {
            0 => "İSTANBUL",
            1 => "ΟΣ",
            2 => "😊",
            _ => "100% _literal_",
        };
        let mut chat = Chat::new(format!("{i:03}@{server}"), name.into());
        chat.pinned = i % 5 == 0;
        chat.archived = i % 6 == 0;
        chat.read_only = i % 8 == 0;
        chat.unread = i % 3;
        chat.last_activity = match i % 9 {
            0 => i64::MIN,
            1 => i64::MAX,
            n => i64::from(n) - 5,
        };
        chat.last = Some(LastMessage {
            summary: if i % 5 == 0 {
                "find-only-summary".into()
            } else {
                String::new()
            },
            full: String::new(),
            from_me: false,
            sender: "placeholder".into(),
            sender_name: None,
            status: Default::default(),
        });
        app.chats.push(chat);
    }
    for i in 170..260 {
        let id = format!("{i:03}@s.whatsapp.net");
        let contact = Contact {
            id: id.clone(),
            full_name: Some(format!("Visitor {}", i % 11)),
            push_name: None,
        };
        app.contacts.insert(id, contact);
    }
    for show_archived in [false, true] {
        app.show_archived = show_archived;
        for active in [None, Some("004@s.whatsapp.net"), Some("missing")] {
            app.open_chat = active.map(str::to_owned);
            for q in [
                "",
                "  ",
                "ME",
                "own profile",
                "i̇stanbul",
                "ος",
                "😊",
                "_literal_",
                "%",
                "004",
                "visitor",
                "find-only-summary",
                "not here",
            ] {
                app.search = q.into();
                app.forward_search = q.into();
                for mode in 0..=3 {
                    let selected = app.directory(mode);
                    let expected = app.expected_directory(mode);
                    assert_eq!(selected.chats, expected.chats);
                    assert_eq!(selected.archived, expected.archived);
                    assert_eq!(selected.active, expected.active);
                    assert!(selected.people == expected.people);
                    assert!(selected.people.len() <= 15);
                    if mode == 3 {
                        assert!(selected.chats.iter().all(|&index| {
                            let c = &app.chats[index];
                            !c.read_only && c.kind != ChatKind::Broadcast
                        }));
                    }
                    if q == "visitor" && mode != 3 {
                        assert_eq!(selected.people.len(), 15);
                    }
                    if q == "find-only-summary" {
                        assert_eq!(selected.chats.is_empty(), mode == 3);
                    }
                }
            }
        }
    }
}

#[test]
fn directory_filter_boundaries() {
    replay();
}

#[cfg(feature = "demo")]
impl App {
    pub fn verify_directory() {
        assert!(crate::desktop_text::current().is_some());
        replay();
    }
}
