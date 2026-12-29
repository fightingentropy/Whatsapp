//! Bound reloadable inactive history without discarding phone-history state.

use std::collections::HashSet;
use std::mem::size_of;
use std::path::Path;

use super::{App, Conversation, Pending};
use crate::model::{Content, Dialog, Media, MediaState, MentionRef, Message};

#[cfg(test)]
const INACTIVE_CHATS: usize = 8;
#[cfg(test)]
const INACTIVE_BYTES: usize = 32 * 1024 * 1024;

impl App {
    pub(super) fn trim_conversations(&mut self, ctx: &egui::Context) {
        if !std::mem::take(&mut self.conversations_dirty) {
            return;
        }
        let dialog_chat = match &self.dialog {
            Some(Dialog::Forward { chat, .. }) | Some(Dialog::ChatInfo(chat)) => {
                Some(chat.as_str())
            }
            _ => None,
        };
        let ids = eviction_order(
            self.conversations.iter_mut(),
            self.open_chat.as_deref(),
            dialog_chat,
        );
        if ids.is_empty() {
            return;
        }
        let mut evicted = Vec::with_capacity(ids.len());
        for id in ids {
            let conversation = self.conversations.get_mut(&id).expect("candidate exists");
            let messages = std::mem::take(&mut conversation.messages);
            conversation.row_heights = Default::default();
            conversation.cached_bytes = None;
            conversation.cached_busy = None;
            conversation.requested = false;
            conversation.complete = false;
            // Keep phone_exhausted, cooldown and empty-response backoff. Clearing
            // those would ask the phone again just because RAM was reclaimed.
            evicted.push((id, messages));
        }

        // Do not invalidate a shared file still used by another chat or picker.
        let mut retained_paths: HashSet<&Path> = self
            .conversations
            .values()
            .flat_map(|conversation| &conversation.messages)
            .filter_map(|message| message.content.media()?.path.as_deref())
            .collect();
        retained_paths.extend(self.image_preview.as_ref().map(|preview| preview.path()));
        retained_paths.extend(self.pending.iter().filter_map(|pending| match pending {
            Pending::File(path) => Some(path.as_path()),
            Pending::Picture { .. } => None,
        }));
        retained_paths.extend(
            self.gif_results
                .iter()
                .filter_map(|gif| gif.still.as_deref()),
        );
        retained_paths.extend(
            self.stickers
                .iter()
                .chain(&self.stickers_saved)
                .map(|path| path.as_path()),
        );
        retained_paths.extend(
            self.sticker_packs
                .iter()
                .flat_map(|pack| &pack.stickers)
                .map(|path| path.as_path()),
        );
        for (chat, messages) in evicted {
            crate::ui::conversation::forget_cached_messages(ctx, &chat, &messages, &retained_paths);
        }
    }
}

/// Inspect payloads only after the scheduler excludes the active chat,
/// dialogs and outstanding loads. IDs are borrowed only for tie-breaking.
/// The returned IDs identify in-memory rows, never files to delete.
fn eviction_order<'a>(
    chats: impl Iterator<Item = (&'a String, &'a mut Conversation)>,
    open: Option<&str>,
    dialog: Option<&str>,
) -> Vec<String> {
    let mut slots = Vec::new();
    let mut flags = Vec::new();
    for (id, chat) in chats {
        flags.push(
            u64::from(open == Some(id.as_str()))
                | (u64::from(dialog == Some(id.as_str())) << 1)
                | (u64::from(chat.loading_initial) << 2)
                | (u64::from(chat.loading_older) << 3)
                | (u64::from(chat.fetching_phone) << 4)
                | (u64::from(chat.requested) << 5)
                | (u64::from(!chat.messages.is_empty()) << 6),
        );
        slots.push((id, chat));
    }
    let candidates = crate::history::project(0, &flags, &[]);
    if candidates.is_empty() {
        return Vec::new();
    }
    let earliest = candidates
        .iter()
        .filter_map(|&i| slots[i as usize].1.last_viewed)
        .min();
    let mut ids = Vec::new();
    let mut records = Vec::with_capacity(5 * candidates.len());
    for &index in &candidates {
        let (id, chat) = &mut slots[index as usize];
        let size = if chat.transfer_active() {
            u64::MAX
        } else {
            chat.estimated_bytes() as u64
        };
        // Reserve zero for a chat never viewed. Preserve nanosecond ties.
        let (seconds, nanos) = chat
            .last_viewed
            .zip(earliest)
            .map_or((0, 0), |(time, base)| {
                let age = time.duration_since(base);
                (age.as_secs() + 1, u64::from(age.subsec_nanos()))
            });
        let start = ids.len();
        ids.extend_from_slice(id.as_bytes());
        records.extend([size, seconds, nanos, start as u64, ids.len() as u64]);
    }
    crate::history::project(1, &records, &ids)
        .into_iter()
        .map(|index| slots[candidates[index as usize] as usize].0.clone())
        .collect()
}

/// Whether a message has a send or download in progress.
fn message_busy(message: &Message) -> bool {
    message.status.in_flight()
        || message
            .content
            .media()
            .is_some_and(|media| matches!(media.state, MediaState::Downloading))
}

impl Conversation {
    fn transfer_active(&mut self) -> bool {
        *self
            .cached_busy
            .get_or_insert_with(|| self.messages.iter().any(message_busy))
    }

    /// Drops loaded rows older than `cutoff` (all of them without one), except
    /// busy rows and those `keep` names, so a fresh first page cannot join a
    /// window across a gap.
    pub(super) fn drop_rows_before(
        &mut self,
        cutoff: Option<i64>,
        keep: impl Fn(&Message) -> bool,
    ) {
        self.messages.retain(|message| {
            cutoff.is_some_and(|cutoff| message.timestamp >= cutoff)
                || message_busy(message)
                || keep(message)
        });
        self.row_heights.clear();
        self.cached_bytes = None;
        self.cached_busy = None;
    }

    fn estimated_bytes(&mut self) -> usize {
        if let Some(bytes) = self.cached_bytes {
            return bytes;
        }
        let bytes = self.messages.capacity() * size_of::<Message>()
            + self.messages.iter().map(message_heap_bytes).sum::<usize>()
            + self.row_heights.estimated_bytes();
        self.cached_bytes = Some(bytes);
        bytes
    }
}

fn optional_text(text: &Option<String>) -> usize {
    text.as_ref().map_or(0, String::capacity)
}

fn mentions_bytes(mentions: &Vec<MentionRef>) -> usize {
    mentions.capacity() * size_of::<MentionRef>()
        + mentions
            .iter()
            .map(|mention| mention.user.capacity() + mention.id.capacity())
            .sum::<usize>()
}

fn media_bytes(media: &Media) -> usize {
    media.mime.capacity()
        + media.path.as_ref().map_or(0, |path| path.capacity())
        + match &media.state {
            MediaState::Failed(error) => error.capacity(),
            _ => 0,
        }
}

/// Owned allocations, including capacities and nested content. Allocator,
/// hash-table and egui/codec/GPU overhead are outside this estimated budget.
fn message_heap_bytes(message: &Message) -> usize {
    let content = match &message.content {
        Content::Text { text, preview } => {
            text.capacity()
                + preview.as_ref().map_or(0, |preview| {
                    preview.url.capacity()
                        + optional_text(&preview.title)
                        + optional_text(&preview.description)
                })
        }
        Content::Image { caption, media } | Content::Video { caption, media, .. } => {
            optional_text(caption) + media_bytes(media)
        }
        Content::Audio {
            media, waveform, ..
        } => media_bytes(media) + waveform.capacity(),
        Content::Document {
            media,
            file_name,
            caption,
            ..
        } => media_bytes(media) + file_name.capacity() + optional_text(caption),
        Content::Sticker { media, .. } => media_bytes(media),
        Content::Location { name, address, .. } => optional_text(name) + optional_text(address),
        Content::Contact {
            display_name,
            vcard,
        } => display_name.capacity() + vcard.capacity(),
        Content::Poll { question, options } => {
            question.capacity()
                + options.capacity() * size_of::<String>()
                + options.iter().map(String::capacity).sum::<usize>()
        }
        Content::Revoked | Content::ViewOnce { .. } => 0,
        Content::Unsupported { what } => what.capacity(),
    };
    message.id.capacity()
        + message.chat.capacity()
        + message.sender.capacity()
        + optional_text(&message.sender_name)
        + content
        + message.thumbnail.as_ref().map_or(0, Vec::capacity)
        + mentions_bytes(&message.mentions)
        + message.reactions.capacity() * size_of::<crate::model::Reaction>()
        + message
            .reactions
            .iter()
            .map(|reaction| reaction.sender.capacity() + reaction.emoji.capacity())
            .sum::<usize>()
        + message.quoted.as_ref().map_or(0, |quoted| {
            quoted.id.capacity()
                + quoted.sender.capacity()
                + optional_text(&quoted.sender_name)
                + quoted.summary.capacity()
                + mentions_bytes(&quoted.mentions)
        })
}

/// Drive the real memory trimmer on a disconnected synthetic model.
/// Keep test-only data and the standalone decision oracle out of release.
#[cfg(feature = "demo")]
impl App {
    pub fn verify_history_budget(folder: &Path) {
        use crate::{model::Delivery, paths::AppDirs, settings::Settings};
        use std::time::{Duration, Instant};
        let dirs = AppDirs::under(folder);
        dirs.ensure().expect("isolated history budget");
        let (mut app, _events) = App::headless(dirs, Settings::default());
        crate::demo::populate(&mut app);
        crate::demo::long_history(&mut app, 1);
        let seed = app.conversations[app.open_chat.as_ref().unwrap()].messages[0].clone();
        app.conversations.clear();
        let ctx = egui::Context::default();
        let now = Instant::now();
        let protected = [
            "open",
            "dialog",
            "initial",
            "older",
            "phone",
            "pending",
            "downloading",
        ];
        for slot in protected.into_iter().chain([
            "old", "same-b", "same-a", "recent0", "recent1", "recent2", "recent3", "recent4",
            "recent5", "recent6",
        ]) {
            let mut sample = seed.clone();
            sample.id = "test".into();
            sample.chat = slot.into();
            sample.status = Delivery::Sent;
            if slot == "pending" {
                sample.status = Delivery::Pending;
            }
            if slot == "downloading" {
                sample.content = Content::Image {
                    caption: None,
                    media: Media {
                        mime: "image/jpeg".into(),
                        size: 20,
                        width: None,
                        height: None,
                        path: None,
                        state: MediaState::Downloading,
                    },
                };
            }
            let last_viewed = if protected.contains(&slot) || slot == "old" {
                None
            } else if slot.starts_with("same") {
                Some(now - Duration::from_nanos(1))
            } else {
                Some(now)
            };
            app.conversations.insert(
                slot.into(),
                Conversation {
                    requested: true,
                    complete: true,
                    last_viewed,
                    messages: vec![sample],
                    loading_initial: slot == "initial",
                    loading_older: slot == "older",
                    fetching_phone: slot == "phone",
                    phone_exhausted: true,
                    phone_misses: 5,
                    phone_answered: Some(now),
                    ..Default::default()
                },
            );
        }
        app.open_chat = Some("open".into());
        app.dialog = Some(Dialog::ChatInfo("dialog".into()));
        app.drafts.insert("old".into(), "draft".into());
        app.conversations
            .get_mut("old")
            .unwrap()
            .row_heights
            .set("test", None, 40.);
        app.conversations_dirty = true;
        app.trim_conversations(&ctx);
        let old = &app.conversations["old"];
        assert!(old.messages.is_empty() && !old.requested && !old.complete);
        assert!(old.phone_exhausted && old.phone_misses == 5 && old.phone_answered == Some(now));
        assert_eq!(old.row_heights.estimated_bytes(), 0);
        assert!(app.drafts["old"] == "draft");
        assert!(app.conversations["same-a"].messages.is_empty());
        assert!(!app.conversations["same-b"].messages.is_empty());
        for id in protected {
            assert!(!app.conversations[id].messages.is_empty());
        }
        // Exercise the byte cap independently of count. Use the recorded
        // allocation total to simulate pressure without allocating 32 MiB.
        app.conversations.get_mut("same-b").unwrap().cached_bytes = Some(32 * 1024 * 1024 + 1);
        app.conversations_dirty = true;
        app.trim_conversations(&ctx);
        assert!(app.conversations["same-b"].messages.is_empty());
        for id in protected {
            assert!(!app.conversations[id].messages.is_empty());
        }
        // Release every protection, including cached busy flags.
        app.open_chat = None;
        app.dialog = None;
        for id in protected {
            let chat = app.conversations.get_mut(id).unwrap();
            chat.loading_initial = false;
            chat.loading_older = false;
            chat.fetching_phone = false;
            let row = chat.message_mut("test").unwrap();
            row.status = Delivery::Sent;
            row.content = Content::text("settled");
        }
        app.conversations_dirty = true;
        app.trim_conversations(&ctx);
        assert_eq!(
            app.conversations
                .values()
                .filter(|c| !c.messages.is_empty())
                .count(),
            8
        );
        assert!(app.conversations["downloading"].messages.is_empty());
        app.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::archive::Archive;
    use crate::backend::{Command, Event, LinkStatus};
    use crate::model::{Chat, Delivery};
    use crate::paths::AppDirs;
    use crate::settings::Settings;

    fn app() -> (App, std::sync::mpsc::Sender<Event>) {
        let root = std::env::temp_dir().join(format!(
            "whatsapp-cache-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let (mut app, events) = App::headless(AppDirs::under(&root), Settings::default());
        app.backend.record_demo_commands();
        app.link = LinkStatus::Connected;
        (app, events)
    }

    fn message(chat: &str, id: &str) -> Message {
        Message {
            id: id.into(),
            chat: chat.into(),
            sender: "synthetic@lid".into(),
            sender_name: None,
            from_me: false,
            timestamp: 100,
            content: Content::text("cached text"),
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    fn loaded(app: &mut App, chat: &str, age: u64) {
        app.chats.push(Chat::new(chat.into(), chat.into()));
        app.conversations.insert(
            chat.into(),
            Conversation {
                messages: vec![message(chat, "m")],
                requested: true,
                complete: true,
                last_viewed: Some(Instant::now() - Duration::from_secs(age)),
                ..Default::default()
            },
        );
        app.conversations_dirty = true;
    }

    fn fill(app: &mut App) {
        for index in 0..INACTIVE_CHATS {
            loaded(app, &format!("recent-{index}"), 1);
        }
    }

    #[test]
    fn oldest_inactive_history_is_evicted_but_phone_state_and_drafts_survive() {
        let (mut app, _) = app();
        let ctx = egui::Context::default();
        loaded(&mut app, "old", 100);
        app.open_chat("old".into());
        app.composer = "unfinished draft".into();
        fill(&mut app);
        app.open_chat("recent-0".into());
        let answered = Instant::now();
        let old = app.conversations.get_mut("old").unwrap();
        old.last_viewed = Some(answered - Duration::from_secs(100));
        old.phone_exhausted = true;
        old.phone_misses = 5;
        old.phone_answered = Some(answered);
        old.row_heights.set("m", None, 100.0);
        loaded(&mut app, "newest", 0);
        app.trim_conversations(&ctx);
        let old = &app.conversations["old"];
        assert!(old.messages.is_empty());
        assert_eq!(old.messages.capacity(), 0, "release the backing allocation");
        assert_eq!(old.row_heights.estimated_bytes(), 0);
        assert!(!old.requested);
        assert!(old.phone_exhausted);
        assert_eq!(old.phone_misses, 5);
        assert_eq!(old.phone_answered, Some(answered));
        assert_eq!(app.drafts["old"], "unfinished draft");
        assert_eq!(
            app.conversations
                .values()
                .filter(|chat| !chat.messages.is_empty())
                .count(),
            INACTIVE_CHATS + 1
        );
        app.open_chat("old".into());
        assert_eq!(app.composer, "unfinished draft");
        app.backend.take_demo_commands();
        app.fetch_older("old");
        assert!(
            app.backend.take_demo_commands().is_empty(),
            "eviction must not reset phone exhaustion"
        );
    }

    #[test]
    fn byte_budget_recounts_a_growing_thumbnail_and_protects_the_open_chat() {
        let (mut app, _) = app();
        let ctx = egui::Context::default();
        loaded(&mut app, "large", 10);
        app.trim_conversations(&ctx);
        assert!(app.conversations["large"].cached_bytes.is_some());
        app.conversations
            .get_mut("large")
            .unwrap()
            .message_mut("m")
            .unwrap()
            .thumbnail = Some(vec![0; INACTIVE_BYTES + 1]);
        app.open_chat("large".into());
        app.trim_conversations(&ctx);
        assert_eq!(
            app.conversations["large"].messages.len(),
            1,
            "current history is never truncated"
        );
        loaded(&mut app, "other", 0);
        app.open_chat("other".into());
        app.trim_conversations(&ctx);
        assert!(
            app.conversations["large"].messages.is_empty(),
            "byte limit works even below the chat-count limit"
        );
    }

    #[test]
    fn cached_selection_geometry_counts_toward_inactive_history_budget() {
        let (mut app, _) = app();
        let ctx = egui::Context::default();
        for (chat, age) in [("old", 30), ("middle", 20), ("recent", 10)] {
            loaded(&mut app, chat, age);
            let conversation = app.conversations.get_mut(chat).unwrap();
            conversation.row_heights.set("m", None, 30.0);
            conversation.row_heights.set_selection(
                "m",
                crate::ui::conversation::rows::Selection::new(std::sync::Arc::new(
                    crate::transcript::Row {
                        body: "x".repeat(12 * 1024 * 1024),
                        ..Default::default()
                    },
                )),
            );
        }
        app.trim_conversations(&ctx);
        assert!(app.conversations["old"].messages.is_empty());
        assert_eq!(app.conversations["old"].row_heights.estimated_bytes(), 0);
        assert!(!app.conversations["middle"].messages.is_empty());
        assert!(!app.conversations["recent"].messages.is_empty());
    }

    #[test]
    fn active_loads_sends_and_downloads_are_protected_then_become_evictable() {
        let (mut app, _) = app();
        let ctx = egui::Context::default();
        for chat in ["initial", "older", "phone", "send", "download"] {
            loaded(&mut app, chat, 100);
        }
        app.conversations
            .get_mut("initial")
            .unwrap()
            .loading_initial = true;
        app.conversations.get_mut("older").unwrap().loading_older = true;
        app.conversations.get_mut("phone").unwrap().fetching_phone = true;
        app.conversations
            .get_mut("send")
            .unwrap()
            .message_mut("m")
            .unwrap()
            .status = Delivery::Pending;
        app.conversations
            .get_mut("download")
            .unwrap()
            .message_mut("m")
            .unwrap()
            .content = Content::Image {
            caption: None,
            media: Media {
                mime: "image/jpeg".into(),
                size: 20,
                width: None,
                height: None,
                path: None,
                state: MediaState::Downloading,
            },
        };
        fill(&mut app);
        app.trim_conversations(&ctx);
        for chat in ["initial", "older", "phone", "send", "download"] {
            assert!(
                !app.conversations[chat].messages.is_empty(),
                "{chat} is protected"
            );
        }
        app.conversations
            .get_mut("initial")
            .unwrap()
            .loading_initial = false;
        app.conversations.get_mut("older").unwrap().loading_older = false;
        app.conversations.get_mut("phone").unwrap().fetching_phone = false;
        app.conversations
            .get_mut("send")
            .unwrap()
            .message_mut("m")
            .unwrap()
            .status = Delivery::Sent;
        app.conversations
            .get_mut("download")
            .unwrap()
            .message_mut("m")
            .unwrap()
            .content
            .media_mut()
            .unwrap()
            .state = MediaState::Idle;
        app.conversations_dirty = true;
        app.trim_conversations(&ctx);
        for chat in ["initial", "older", "phone", "send", "download"] {
            assert!(
                app.conversations[chat].messages.is_empty(),
                "{chat} can be reclaimed after completion"
            );
        }
    }

    #[test]
    fn live_updates_do_not_finish_a_pending_page_or_populate_unopened_chats() {
        let (mut app, events) = app();
        let ctx = egui::Context::default();
        app.open_chat("loading".into());
        for chat in ["loading", "unopened"] {
            events
                .send(Event::Messages {
                    chat: chat.into(),
                    messages: vec![message(chat, "live")],
                    older: false,
                    complete: false,
                    requested: false,
                })
                .unwrap();
        }
        app.handle_events();
        assert!(app.conversations["loading"].loading_initial);
        assert!(!app.conversations.contains_key("unopened"));
        fill(&mut app);
        app.open_chat("recent-0".into());
        app.conversations.get_mut("loading").unwrap().last_viewed = None;
        loaded(&mut app, "extra", 0);
        app.trim_conversations(&ctx);
        assert!(!app.conversations["loading"].messages.is_empty());
        events
            .send(Event::Messages {
                chat: "loading".into(),
                messages: vec![message("loading", "stored")],
                older: false,
                complete: true,
                requested: true,
            })
            .unwrap();
        app.handle_events();
        assert!(!app.conversations["loading"].loading_initial);
        assert!(
            app.conversations["loading"].complete,
            "the page's completeness wins over the earlier live update"
        );
        app.trim_conversations(&ctx);
        assert!(app.conversations["loading"].messages.is_empty());
    }

    #[test]
    fn reopening_an_evicted_chat_reads_current_sqlite_state_and_preserves_raw_data() {
        let (mut app, events) = app();
        let archive = Archive::in_memory().unwrap();
        let ctx = egui::Context::default();
        archive.ensure_chat("old", "Old").unwrap();
        let original = message("old", "m");
        archive.insert_message(&original, Some(&[1, 2, 3])).unwrap();
        archive
            .insert_message(&message("old", "deleted"), None)
            .unwrap();
        loaded(&mut app, "old", 100);
        fill(&mut app);
        app.trim_conversations(&ctx);
        assert!(app.conversations["old"].messages.is_empty());
        archive
            .set_content("old", "m", &Content::text("edited while uncached"), true)
            .unwrap();
        archive.delete_message("old", "deleted").unwrap();
        archive
            .insert_message(&message("old", "new"), None)
            .unwrap();
        events
            .send(Event::MessageUpdated(Box::new(
                archive.message("old", "m").unwrap().unwrap(),
            )))
            .unwrap();
        events
            .send(Event::Messages {
                chat: "old".into(),
                messages: vec![message("old", "new")],
                older: false,
                complete: false,
                requested: false,
            })
            .unwrap();
        events
            .send(Event::MessageDeleted {
                chat: "old".into(),
                id: "deleted".into(),
            })
            .unwrap();
        app.handle_events();
        assert!(
            app.conversations["old"].messages.is_empty(),
            "background updates must not refill the cache"
        );
        app.open_chat("old".into());
        assert!(app.backend.take_demo_commands().iter().any(
            |command| matches!(command, Command::LoadChat { chat, before: None } if chat == "old")
        ));
        let current = archive.messages("old", None, super::super::PAGE).unwrap();
        events
            .send(Event::Messages {
                chat: "old".into(),
                messages: current.clone(),
                older: false,
                complete: true,
                requested: true,
            })
            .unwrap();
        app.handle_events();
        assert_eq!(app.conversations["old"].messages, current);
        assert_eq!(archive.raw("old", "m").unwrap(), Some(vec![1, 2, 3]));
    }

    #[test]
    fn failed_local_queries_release_loading_state_and_retry_on_reopen_or_reconnect() {
        let (mut app, events) = app();
        app.open_chat("chat".into());
        app.backend.take_demo_commands();
        events
            .send(Event::ChatLoadFailed {
                chat: "chat".into(),
                initial: true,
                error: "synthetic read failure".into(),
            })
            .unwrap();
        app.handle_events();
        assert!(!app.conversations["chat"].loading_initial);
        assert!(!app.conversations["chat"].requested);
        app.handle_link(LinkStatus::Disconnected {
            reason: "synthetic disconnect".into(),
        });
        app.handle_link(LinkStatus::Connected);
        assert!(app.conversations["chat"].loading_initial);
        assert!(app.backend.take_demo_commands().iter().any(
            |command| matches!(command, Command::LoadChat { chat, before: None } if chat == "chat")
        ));
        app.conversations.get_mut("chat").unwrap().loading_older = true;
        events
            .send(Event::ChatLoadFailed {
                chat: "chat".into(),
                initial: false,
                error: "synthetic older-page failure".into(),
            })
            .unwrap();
        app.handle_events();
        assert!(!app.conversations["chat"].loading_older);
    }
}
