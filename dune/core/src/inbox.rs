use super::*;
use whatsapp::{backend::LinkStatus, model::Delivery, util};

fn snippet(value: &str) -> String {
    value
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(165)
        .collect()
}

impl Session {
    pub fn update_inbox(&mut self) {
        let app = &mut self.app;
        let now = util::now();
        let linked = app.is_linked();
        let settings = app.page == Page::Settings;
        let mut rows = Vec::new();
        let mut total = 0usize;
        let query = app.search.trim();
        let mut avatars = Vec::new();
        if linked && self.sidebar {
            for i in app.visible_chat_indices() {
                let chat = &app.chats[i];
                if (self.filter == "unread" && chat.unread == 0)
                    || (self.filter == "groups" && !chat.is_group())
                {
                    continue;
                }
                total += 1;
                if total <= self.shown.saturating_sub(100) || total > self.shown {
                    continue;
                }
                let name = app.chat_title(chat);
                let draft = app.draft_for(&chat.id).filter(|d| !d.trim().is_empty());
                let typing = !app.typing_in(&chat.id).is_empty();
                let preview = if typing {
                    "typing…".to_string()
                } else if let Some(draft) = draft {
                    format!("Draft: {}", snippet(draft))
                } else if let Some(last) = &chat.last {
                    let prefix = if last.from_me {
                        match last.status {
                            Delivery::Read | Delivery::Played | Delivery::Delivered => {
                                "✓✓ ".to_string()
                            }
                            Delivery::Failed => "Failed · ".to_string(),
                            Delivery::Pending => "Sending · ".to_string(),
                            Delivery::Sent => "✓ ".to_string(),
                            _ => String::new(),
                        }
                    } else if chat.is_group() {
                        format!(
                            "{}: ",
                            app.display_name_or(&last.sender, last.sender_name.as_deref())
                        )
                    } else {
                        String::new()
                    };
                    format!(
                        "{prefix}{}",
                        snippet(&app.resolve_mention_tokens(&last.summary))
                    )
                } else {
                    String::new()
                };
                avatars.push((rows.len(), chat.id.clone()));
                rows.push(json!({"id":chat.id,"kind":"chat","name":name,"initial":util::initials(&name),"line":preview,
                    "phone":chat.phone().is_some(),"stamp":if chat.last_activity>0{util::chat_stamp(chat.last_activity)}else{String::new()},
                    "unread":chat.unread,"archived":chat.archived,"muted":chat.muted(now),"pinned":chat.pinned,
                    "typing":typing,"draft":draft.is_some(),"hue":(util::hue(&chat.id)*100.) as u32}));
            }
            if !query.is_empty() {
                for contact in app.matching_contacts() {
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
            if total <= self.shown.saturating_sub(100) && self.shown > 100 {
                self.shown -= 100;
                self.update_inbox();
                return;
            }
        }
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
        let state = json!({"kind":"inbox","linked":linked,"side":self.sidebar&&linked,"settings":settings,
            "blocked":self.blocked,"search":app.search,"archived":app.show_archived,"archives":app.archived_count(),
            "dark":app.palette.dark,"zoom":app.settings.zoom,"width":app.settings.sidebar_width,
            "connected":app.is_connected(),"status":status,"filter":self.filter,
            "keep":app.hides_to_tray(),"previous":self.shown>100,"more":total.saturating_sub(self.shown),"id":app.open_chat,
            "self":app.me_name,"account":app.me,"rows":rows});
        if state != self.state {
            self.state = state;
            self.hooks.emit(&self.state);
        }
    }
    pub fn action(&mut self, op: &str, key: &str, value: &str, n: i64) {
        if self.blocked && !matches!(op, "close" | "hide" | "quit" | "show" | "avatar") {
            return;
        }
        let app = &mut self.app;
        let id = key.to_string();
        self.dirty = true;
        let action = match op {
            "open" => Action::OpenChat(id),
            "hit" => Action::OpenMessage {
                chat: id,
                message: value.into(),
            },
            "contact" => Action::StartChat {
                id,
                name: value.into(),
            },
            "search" => {
                self.filter.clear();
                self.shown = 100;
                Action::Search(value.into())
            }
            "filter" => {
                self.shown = 100;
                self.filter = id;
                return;
            }
            "folder" => {
                app.show_archived = !app.show_archived;
                self.filter.clear();
                self.shown = 100;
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
            "next" => {
                self.shown = self.shown.saturating_add(100);
                return;
            }
            "previous" => {
                self.shown = self.shown.saturating_sub(100).max(100);
                return;
            }
            "number" => Action::CopyText(format!(
                "+{}",
                match app.chat(&id).and_then(|chat| chat.phone()) {
                    Some(phone) => phone,
                    None => return,
                }
            )),
            "settings" => Action::Open(Page::Settings),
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
            "chatFind" => Action::OpenChatSearch,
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
