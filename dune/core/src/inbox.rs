use super::*;
use whatsapp::{backend::LinkStatus, util};

fn snippet(value: &str) -> String {
    value
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(165)
        .collect()
}

fn guide(app: &App) -> &'static str {
    if !app.is_linked() || app.video_preview.is_some() || app.image_preview.is_some() {
        return "";
    }
    match app.dialog {
        Some(Dialog::About) => "about",
        Some(Dialog::Shortcuts) => "shortcuts",
        _ => "",
    }
}

impl Session {
    pub fn update_inbox(&mut self, chats: &[u64], contacts: &[u64]) {
        let app = &mut self.app;
        let now = util::now();
        let linked = app.is_linked();
        let settings = app.page == Page::Settings;
        let mut rows = Vec::new();
        let query = app.search.trim();
        let mut avatars = Vec::new();
        if linked && self.sidebar {
            for &i in chats {
                let chat = &app.chats[i as usize];
                let name = app.chat_title(chat);
                let draft = app.draft_for(&chat.id).filter(|d| !d.trim().is_empty());
                let typing = !app.typing_in(&chat.id).is_empty();
                let last = chat.last.as_ref();
                let sender = last
                    .filter(|m| chat.is_group() && !m.from_me)
                    .map(|m| app.display_name_or(&m.sender, m.sender_name.as_deref()));
                let summary = last.map(|m| snippet(&app.resolve_mention_tokens(&m.summary)));
                let delivery = last.filter(|m| m.from_me).map(|m| m.status);
                avatars.push((rows.len(), chat.id.clone()));
                rows.push(json!({"id":chat.id,"kind":"chat","name":name,"initial":util::initials(&name),"line":summary,"sender":sender,"delivery":delivery,"draftText":draft.map(snippet),
                    "phone":chat.phone().is_some(),"stamp":if chat.last_activity>0{util::chat_stamp(chat.last_activity)}else{String::new()},
                    "unread":chat.unread,"archived":chat.archived,"muted":chat.muted(now),"pinned":chat.pinned,
                    "typing":typing,"draft":draft.is_some(),"hue":(util::hue(&chat.id)*100.) as u32}));
            }
            if !query.is_empty() {
                for &i in contacts {
                    let Some(contact) = app.contacts.get(&self.contacts[i as usize]) else {
                        continue;
                    };
                    let name = contact.display_name().unwrap_or(&contact.id);
                    rows.push(json!({"id":contact.id,"kind":"contact","name":name,"initial":util::initials(name),"line":"Start a conversation"}));
                }
                for msg in app.search_hits.iter().take(80) {
                    let name = app
                        .chat(&msg.chat)
                        .map(|c| app.chat_title(c))
                        .unwrap_or_else(|| app.display_name(&msg.chat));
                    rows.push(json!({"id":msg.chat,"message":msg.id,"kind":"hit","name":name,"initial":util::initials(&name),
                        "line":snippet(&app.message_text(msg)),"stamp":util::chat_stamp(msg.timestamp)}));
                }
            }
            for (ix, id) in avatars {
                let file = if ix < 16 {
                    app.avatar(&id)
                } else {
                    let local = app.dirs.avatar_file(&id, false);
                    local.is_file().then_some(local)
                };
                rows[ix]["avatar"] = json!(file);
            }
        }
        let header = conversation::header(app);
        let find = conversation::search(app);
        let status = match &app.link {
            LinkStatus::Starting => "Starting",
            LinkStatus::Unlinked { .. } => "Link a device",
            LinkStatus::Connecting => "Connecting…",
            LinkStatus::Connected if app.syncing => "Syncing…",
            LinkStatus::Connected => "Connected",
            LinkStatus::Disconnected { .. } => "Reconnecting…",
            LinkStatus::LoggedOut => "Signed out",
            LinkStatus::Failed(_) => "Connection failed",
        };
        let state = json!({"kind":"inbox","linked":linked,
            "pref":preferences::snapshot(app,self.details),
            "header":header,"find":find,"hints":app.settings.show_shortcut_hints,
            "empty":app.chats.is_empty(),"syncing":app.syncing,"updating":app.update.is_some(),"notices":!app.toasts.is_empty(),"side":self.sidebar&&linked,"settings":settings,
            "guide":guide(app),"enterSends":app.settings.enter_sends,"version":env!("CARGO_PKG_VERSION"),
            "blocked":self.blocked,"dropFlags":events::drop_flags(app,self.blocked),"search":app.search,"archived":app.show_archived,
            "dark":app.palette.dark,"zoom":app.settings.zoom,"width":app.settings.sidebar_width,
            "connected":app.is_connected(),"status":status,
            "keep":app.hides_to_tray(),"id":app.open_chat,
            "self":app.me_name,"account":app.me,"rows":rows});
        if state != self.state {
            self.state = state;
            self.hooks.emit(&self.state);
        }
    }
    pub fn action(&mut self, op: &str, key: &str, value: &str, n: i64) {
        if matches!(op, "dismissGuide" | "aboutSource" | "aboutLibrary") {
            let action = match (guide(&self.app), op) {
                ("about" | "shortcuts", "dismissGuide") => Action::CloseDialog,
                ("about", "aboutSource") => {
                    Action::OpenUrl("https://github.com/fightingentropy/Whatsapp".into())
                }
                ("about", "aboutLibrary") => {
                    Action::OpenUrl("https://github.com/oxidezap/whatsapp-rust".into())
                }
                _ => return,
            };
            self.app.actions.push(action);
            self.dirty = true;
            return;
        }
        if self.blocked && !matches!(op, "close" | "hide" | "quit" | "show" | "avatar") {
            return;
        }
        let app = &mut self.app;
        let id = key.to_string();
        self.dirty = true;
        let action = match op {
            "open" => Action::OpenChat(id),
            "navigate" if app.is_linked() && app.chat(&id).is_some() => Action::OpenChat(id),
            "hit" => Action::OpenMessage {
                chat: id,
                message: value.into(),
            },
            "contact" => Action::StartChat {
                id,
                name: value.into(),
            },
            "search" => Action::Search(value.into()),
            "folder" => {
                app.show_archived = !app.show_archived;
                Action::Search(String::new())
            }
            "sidebar" => {
                self.sidebar = !self.sidebar;
                return;
            }
            "width" => {
                app.settings.sidebar_width = (n as f32).clamp(280., 520.);
                Action::SettingsChanged
            }
            "number" => Action::CopyText(format!(
                "+{}",
                match app.chat(&id).and_then(|chat| chat.phone()) {
                    Some(phone) => phone,
                    None => return,
                }
            )),
            "settings" => {
                if self.details {
                    self.details = false;
                    app.settings_search.clear();
                }
                Action::Open(Page::Settings)
            }
            "preference" => {
                let Some(action) = preferences::change(app, key, value) else {
                    return;
                };
                action
            }
            "details"
                if app.page == Page::Settings && matches!(key, "GIPHY" | "Account" | "Files") =>
            {
                self.details = true;
                app.settings_search = key.to_owned();
                return;
            }
            "settingsQuery" if app.page == Page::Settings && !self.details => {
                app.settings_search = value.to_owned();
                return;
            }
            "chats" => Action::Open(Page::Chats),
            "shortcuts" => Action::ShowDialog(Dialog::Shortcuts),
            "about" => Action::ShowDialog(Dialog::About),
            "info" => Action::ShowDialog(Dialog::ChatInfo(id)),
            "new" => Action::ShowDialog(Dialog::NewContact),
            "reconnect" => Action::Reconnect,
            "pin" => Action::SetPinned(id, n != 0),
            "archive" => Action::SetArchived(id, n != 0),
            "mute" => Action::SetMuted(
                id,
                match n {
                    -1 => None,
                    0 => Some(0),
                    _ => Some(whatsapp::util::now() + n),
                },
            ),
            "read" => Action::MarkRead(id),
            "findInbox" => Action::FocusSearch,
            "chatFind" => Action::OpenChatSearch,
            "closeChat" => Action::CloseChat,
            "closeFind" => Action::CloseChatSearch,
            "findText" if app.chat_search.chat.as_ref() == Some(&id) => {
                Action::SearchChat(value.to_owned())
            }
            "findDay" if app.chat_search.chat.as_ref() == Some(&id) => {
                let date = if n == 0 {
                    None
                } else {
                    if !(10101..=99991231).contains(&n) {
                        return;
                    }
                    let Ok(date) = jiff::civil::Date::new(
                        (n / 10000) as i16,
                        ((n / 100) % 100) as i8,
                        (n % 100) as i8,
                    ) else {
                        return;
                    };
                    Some(date)
                };
                Action::SearchChatDay(date)
            }
            "findStep" if app.chat_search.chat.as_ref() == Some(&id) => {
                Action::StepChatSearch(if n == 0 { -1 } else { 1 })
            }
            "findHit" if app.chat_search.chat.as_ref() == Some(&id) => {
                let Some(i) = app.chat_search.hits.iter().position(|hit| hit.id == value) else {
                    return;
                };
                app.chat_search.selected = Some(i);
                Action::ScrollTo(value.to_owned())
            }
            "preview" => {
                if let Some(c) = app.chat(&id)
                    && let Some(last) = &c.last
                {
                    let full = last.full.chars().take(2000).collect::<String>();
                    let plain = whatsapp::markup::plain(&app.resolve_mention_tokens(&full), &[]);
                    let sender = (c.is_group() && !last.from_me)
                        .then(|| app.display_name_or(&last.sender, last.sender_name.as_deref()));
                    self.hooks.emit(
                        json!({"kind":"preview","id":id,"text":plain.trim_end(),"sender":sender}),
                    );
                }
                return;
            }
            "compose" => Action::FocusComposer,
            "show" => Action::ShowWindow,
            "hide" => Action::HideWindow,
            "close" => Action::CloseWindow,
            "quit" => Action::Quit,
            _ => return,
        };
        app.actions.push(action);
    }
}
