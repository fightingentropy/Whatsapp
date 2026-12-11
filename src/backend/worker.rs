//! Tokio worker for WhatsApp, the archive, attachments, and profile pictures.
//!
//! Messages are archived before reaching the UI. Privacy ids (`@lid`) are
//! canonicalized to phone-number ids as soon as their mapping is known.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};
use whatsapp_rust::download::MediaType;
use whatsapp_rust::media::{
    AudioOptions, DocumentOptions, ImageOptions, VideoOptions, audio_message, document_message,
    image_message, video_message,
};
use whatsapp_rust::pair_code::PairCodeOptions;
use whatsapp_rust::prelude::{
    Bot, BotHandle, Client, Jid, MessageBuilderExt, MessageExt, MessageField, SendOptions, wa,
};
use whatsapp_rust::send::RevokeType;
use whatsapp_rust::types::events as wa_events;
use whatsapp_rust::types::message::{EditAttribute, MessageInfo, MessageSource};
use whatsapp_rust::types::presence::{ChatPresence, ReceiptType};
use whatsapp_rust::upload::UploadOptions;
use whatsapp_rust::wacore::download::Downloadable;
use whatsapp_rust::wacore::history_sync::{HistorySyncStream, MAX_DECOMPRESSED};
use whatsapp_rust::wacore::store::DevicePropsOverride;
use whatsapp_rust::wacore_binary::jid::JidExt;
use whatsapp_rust::waproto::buffa::Message as _;
use whatsapp_rust::{MediaRetryResult, MediaReuploadRequest};

#[path = "worker/device_store.rs"]
mod device_store;
#[path = "worker/disappearing.rs"]
mod disappearing;
#[path = "worker/downloads.rs"]
mod downloads;
use disappearing::SendState;
#[path = "worker/early_events.rs"]
mod early_events;
use early_events::WaitingReaction;
#[path = "worker/link_watch.rs"]
mod link_watch;
#[path = "worker/media_budget.rs"]
mod media_budget;
#[path = "worker/sticker_pace.rs"]
mod sticker_pace;
#[path = "worker/upload_budget.rs"]
mod upload_budget;

use super::PAGE;
use super::{Command, Event, LinkStatus, Waker};
use crate::archive::Archive;
use crate::model::{
    Chat, ChatId, ChatKind, Contact, Content, Delivery, Gif, GifError, LinkPreview, Media,
    MentionRef, Message, Quoted, Reaction, ViewOnce,
};
use crate::paths::AppDirs;

/// Delay after the last history chunk before sync is complete.
const SYNC_QUIET: Duration = Duration::from_secs(20);

/// Stand-in for an incoming message that could not be decrypted yet.
const AWAITED: &str = "Waiting for this message. Open WhatsApp on your phone";
/// Profile-picture cache lifetime.
const AVATAR_FRESH: Duration = Duration::from_secs(24 * 60 * 60);

/// Where a deferred or failed profile-picture lookup stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AvatarRetry {
    /// Waiting for a connection or the next tick, after this many failures.
    Pending(u32),
    /// Failed three times; asked again only after the next connection.
    GaveUp,
}
/// Phone history-request timeout.
const PHONE_PATIENCE: Duration = Duration::from_secs(30);
/// Phone history-request batch size.
const PHONE_BATCH: i32 = 50;
/// `HistorySync.sync_type` for on-demand history responses.
const ON_DEMAND: i32 = 6;
/// Maximum attachment-preview dimension.
const THUMBNAIL_SIDE: u32 = 96;
/// Sticker download batch size for the picker.
const STICKER_FETCH_LIMIT: usize = 40;

/// A stopped bot may still deliver queued callbacks. Keep them out of its
/// replacement's pairing and connection state.
struct BotEvent {
    generation: u64,
    event: Arc<wa_events::Event>,
}

fn account_allows_receipts(
    settings: &whatsapp_rust::wacore::iq::privacy::PrivacySettingsResponse,
) -> bool {
    use whatsapp_rust::wacore::iq::privacy::{PrivacyCategory, PrivacyValue};
    matches!(
        settings.get_value(&PrivacyCategory::ReadReceipts),
        Some(PrivacyValue::All)
    )
}

/// The library's persisted privacy value is refreshed during connection setup,
/// which can finish after messages arrive and does not track later phone edits.
/// Check the account before disclosing a read/play; an unavailable setting is
/// not permission to send a receipt. Chat-state sync does not use this gate.
async fn receipts_allowed(
    client: &Client,
    jid: &Jid,
    commands: &mpsc::UnboundedSender<Command>,
) -> bool {
    if jid.is_group() {
        return true;
    }
    match client.fetch_privacy_settings().await {
        Ok(settings) => {
            let allowed = account_allows_receipts(&settings);
            let _ = commands.send(Command::ReceiptsPrivacy { disabled: !allowed });
            allowed
        }
        Err(error) => {
            log::debug!("receipt withheld: account privacy unavailable: {error}");
            false
        }
    }
}

/// Downloadable recent sticker from the phone.
struct PhoneSticker(wa::StickerMetadata);

impl Downloadable for PhoneSticker {
    fn direct_path(&self) -> Option<&str> {
        self.0.direct_path.as_deref()
    }

    fn media_key(&self) -> Option<&[u8]> {
        self.0.media_key.as_deref()
    }

    fn file_enc_sha256(&self) -> Option<&[u8]> {
        self.0.file_enc_sha256.as_deref()
    }

    fn file_sha256(&self) -> Option<&[u8]> {
        self.0.file_sha256.as_deref()
    }

    fn file_length(&self) -> Option<u64> {
        self.0.file_length
    }

    fn app_info(&self) -> MediaType {
        MediaType::Sticker
    }
}

/// App version in WhatsApp device-property format.
fn app_version() -> wa::device_props::AppVersion {
    let mut parts = env!("CARGO_PKG_VERSION")
        .split('.')
        .map(|part| part.parse::<u32>().ok());
    wa::device_props::AppVersion {
        primary: parts.next().flatten(),
        secondary: parts.next().flatten(),
        tertiary: parts.next().flatten(),
        ..Default::default()
    }
}

/// Stable sticker hash across messages and the phone's recent list.
fn sticker_hash(sha256: Option<&[u8]>, enc_sha256: Option<&[u8]>) -> Option<String> {
    let bytes = sha256
        .filter(|bytes| !bytes.is_empty())
        .or(enc_sha256.filter(|bytes| !bytes.is_empty()))?;
    Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The 5 s housekeeping tick. After the loop was busy, fire one late tick
/// and space the next 5 s after it, instead of tokio's default burst of
/// every missed tick, which would send queued group queries back to back.
fn worker_tick() -> tokio::time::Interval {
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick
}

pub async fn run(
    dirs: AppDirs,
    events: std::sync::mpsc::Sender<Event>,
    commands: mpsc::UnboundedSender<Command>,
    mut inbox: mpsc::UnboundedReceiver<Command>,
    waker: Waker,
) {
    let archive = match Archive::open(&dirs.archive_db()) {
        Ok(archive) => archive,
        Err(error) => {
            log::error!("could not open the message archive, keeping it in memory: {error}");
            let _ = events.send(Event::Error(format!(
                "Could not open the message archive. Messages will not be saved: {error}"
            )));
            match Archive::in_memory() {
                Ok(archive) => archive,
                Err(error) => {
                    let _ = events.send(Event::Link(LinkStatus::Failed(format!(
                        "Could not start SQLite: {error}"
                    ))));
                    return;
                }
            }
        }
    };
    let (wa_sender, wa_events) = mpsc::unbounded_channel();
    let mut worker = Worker {
        dirs,
        events,
        commands,
        waker,
        archive,
        client: None,
        handle: None,
        wa_sender,
        bot_generation: 0,
        me_pn: None,
        me_lid: None,
        me_name: None,
        me_about: None,
        lid_to_pn: HashMap::new(),
        contacts: HashMap::new(),
        status: LinkStatus::Starting,
        pairing_phone: None,
        pair_code: None,
        qr: None,
        syncing: false,
        sync_deadline: None,
        group_info_requested: HashSet::new(),
        group_info_queue: std::collections::VecDeque::new(),
        group_info_tries: HashMap::new(),
        group_info_retry: Vec::new(),
        presence_subscribed: HashSet::new(),
        presence_wanted: None,
        presence_hidden: false,
        send_tails: HashMap::new(),
        pending_older: HashMap::new(),
        local_revokes: HashSet::new(),
        admin_revokes: HashMap::new(),
        older_warned: HashSet::new(),
        pending_avatars: HashMap::new(),
        sticker_pace: Default::default(),
        sticker_cursor: None,
        stickers_requested: false,
        sticker_failed: HashSet::new(),
        sticker_download_failed: HashSet::new(),
        sticker_download_expired: HashSet::new(),
        sticker_fetches: HashSet::new(),
        sticker_downloads: HashSet::new(),
        read_syncs: HashMap::new(),
        early: Default::default(),
        link_watch: Default::default(),
        upload_budget: Default::default(),
        media_budget: media_budget::MediaBudget::new(media_budget::BUDGET),
        downloads: Default::default(),
    };
    worker.load_state();
    worker.backfill();
    worker.start_bot().await;
    let mut wa_events = wa_events;
    let mut tick = worker_tick();
    loop {
        let deadline = worker.sync_deadline;
        tokio::select! {
            command = inbox.recv() => {
                match command {
                    Some(Command::Shutdown) | None => break,
                    Some(command) => worker.handle_command(command).await,
                }
            }
            Some(event) = wa_events.recv() => worker.handle_bot_event(event).await,
            _ = async {
                match deadline {
                    Some(deadline) => tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                worker.sync_deadline = None;
                worker.set_syncing(false);
                worker.emit_chats();
            }
            _ = tick.tick() => {
                worker.early.prune(Instant::now());
                worker.watch_link();
                worker.expire_older_requests();
                worker.retry_avatars();
                worker.pump_group_info();
                worker.pump_read_sync();
                worker.fetch_missing_stickers();
            }
        }
    }
    worker.stop_bot().await;
}

struct Worker {
    downloads: downloads::Downloads,
    upload_budget: upload_budget::UploadBudget,
    /// The attachment folder's bound (the iPhone's), and what it holds.
    media_budget: media_budget::MediaBudget,
    /// None while in flight, otherwise the next retry time.
    read_syncs: HashMap<ChatId, Option<Instant>>,
    early: early_events::EarlyEvents,
    link_watch: link_watch::LinkWatch,
    dirs: AppDirs,
    events: std::sync::mpsc::Sender<Event>,
    commands: mpsc::UnboundedSender<Command>,
    waker: Waker,
    archive: Archive,
    client: Option<Arc<Client>>,
    handle: Option<BotHandle>,
    wa_sender: mpsc::UnboundedSender<BotEvent>,
    bot_generation: u64,
    me_pn: Option<String>,
    me_lid: Option<String>,
    me_name: Option<String>,
    me_about: Option<String>,
    /// Privacy-id user part to phone-number user part.
    lid_to_pn: HashMap<String, String>,
    contacts: HashMap<String, Contact>,
    status: LinkStatus,
    pairing_phone: Option<String>,
    pair_code: Option<String>,
    qr: Option<String>,
    syncing: bool,
    sync_deadline: Option<Instant>,
    /// Groups queued or already requested. Queries are rate-limited.
    group_info_requested: HashSet<String>,
    /// Pending group metadata queue.
    group_info_queue: std::collections::VecDeque<String>,
    /// Group metadata attempt counts.
    group_info_tries: HashMap<String, u32>,
    /// Next retry time for failed group metadata requests.
    group_info_retry: Vec<(Instant, String)>,
    /// Direct chats whose presence subscription was sent on the current
    /// client, in flight or confirmed.
    presence_subscribed: HashSet<String>,
    /// The direct chat opened last, subscribed again once connected.
    presence_wanted: Option<ChatId>,
    /// Connected without being announced as online, for the iPhone's
    /// background refresh: contacts and the phone must not see an active device.
    presence_hidden: bool,
    /// Completion of the latest queued send per chat; see `chain_send`.
    send_tails: HashMap<ChatId, oneshot::Receiver<()>>,
    /// Pending phone-history request time and boundary by chat.
    pending_older: HashMap<ChatId, (Instant, super::PageKey)>,
    /// Messages this device optimistically marked deleted and has not heard
    /// back about; a remote revoke clears the entry so a failed local send
    /// cannot undo a genuine deletion.
    local_revokes: HashSet<(ChatId, String)>,
    /// Group admins' deletes of other people's messages, as (message, sender),
    /// held until fresh group metadata confirms the sender is an admin.
    admin_revokes: HashMap<ChatId, Vec<(String, String)>>,
    /// Chats already notified about a phone-history timeout.
    older_warned: HashSet<ChatId>,
    /// Deferred profile-picture requests and retry counts.
    pending_avatars: HashMap<(String, bool), AvatarRetry>,
    sticker_pace: sticker_pace::Pace,
    sticker_cursor: Option<crate::archive::MissingSticker>,
    stickers_requested: bool,
    sticker_failed: HashSet<String>,
    sticker_download_failed: HashSet<(ChatId, String)>,
    /// Picker downloads gone from WhatsApp's servers. Unlike other failures,
    /// opening the picker does not retry them, which would ask the phone to
    /// re-upload every expired sticker again.
    sticker_download_expired: HashSet<(ChatId, String)>,
    /// Active recent-sticker downloads by hash.
    sticker_fetches: HashSet<String>,
    /// Active chat-sticker downloads by chat and message id.
    sticker_downloads: HashSet<(ChatId, String)>,
}

enum VoiceSource {
    Samples(Vec<f32>),
    File(PathBuf),
}

/// Decoded history chunk waiting to be canonicalized and archived.
struct ParsedHistory {
    chats: Vec<ParsedChat>,
    push_names: Vec<(String, String)>,
    lids: Vec<(String, String)>,
    /// Recent phone stickers included with history sync.
    stickers: Vec<wa::StickerMetadata>,
}

struct ParsedChat {
    id: String,
    name: Option<String>,
    unread: Option<u32>,
    archived: bool,
    pinned: bool,
    muted_until: Option<i64>,
    timer: Option<crate::archive::DisappearingTimer>,
    last_activity: i64,
    pn_jid: Option<String>,
    lid_jid: Option<String>,
    /// Whether the phone reports more available history.
    more_on_phone: Option<bool>,
    messages: Vec<ParsedMessage>,
    revoked: Vec<String>,
}

struct ParsedMessage {
    id: String,
    sender: Option<String>,
    from_me: bool,
    push_name: Option<String>,
    timestamp: i64,
    content: Content,
    status: Delivery,
    quoted: Option<Quoted>,
    /// Reactor, whether it is ours, the emoji and when it was sent (ms, or zero).
    reactions: Vec<(Option<String>, bool, String, i64)>,
    mentions: Vec<String>,
    forwarded: bool,
    thumbnail: Option<Vec<u8>>,
    raw: Vec<u8>,
}

impl Worker {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
        self.waker.wake_batched();
    }

    /// Syncs a chat setting to the phone without blocking the worker.
    fn tell_phone<F, Fut>(&self, chat: &str, call: F)
    where
        F: FnOnce(Arc<Client>, Jid) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<(), String>> + Send + 'static,
    {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(chat)) else {
            return;
        };
        let chat = chat.to_owned();
        tokio::spawn(async move {
            if let Err(error) = call(client, jid).await {
                log::warn!("the phone was not told about {chat}: {error}");
            }
        });
    }

    fn emit_chats(&self) {
        match self.archive.chats() {
            Ok(mut chats) => {
                for chat in &mut chats {
                    self.polish_chat(chat);
                }
                self.emit(Event::Chats(chats));
            }
            Err(error) => log::warn!("could not list chats: {error}"),
        }
    }

    fn emit_chat(&self, id: &str) {
        if let Ok(Some(mut chat)) = self.archive.chat(id) {
            self.polish_chat(&mut chat);
            self.emit(Event::ChatUpdated(Box::new(chat)));
        }
    }

    /// Resolves phone numbers in chat-row previews.
    fn polish_chat(&self, chat: &mut Chat) {
        for participant in &mut chat.participants {
            *participant = self.canonical_str(participant);
        }
        if let Some(last) = chat.last.as_mut() {
            last.sender = self.canonical_str(&last.sender);
            last.summary = self.pn_tokens(&last.summary);
            last.full = self.pn_tokens(&last.full);
        }
    }

    /// Deletes the least recently used received attachments, off the worker
    /// loop, once the folder is over its bound; the rows lose their paths
    /// when the result comes back.
    fn prune_media(&mut self) {
        let received = match self.archive.received_media_paths() {
            Ok(received) => received,
            Err(error) => {
                log::warn!("could not list attachments to free space: {error}");
                // Counting from zero again retries after another budget's worth.
                self.media_budget.pruned(0);
                return;
            }
        };
        let dir = self.dirs.media_cache_dir();
        let target = self.media_budget.target();
        let commands = self.commands.clone();
        let spawned = std::thread::Builder::new()
            .name("media-prune".into())
            .spawn(move || {
                let total = media_budget::folder_bytes(&dir);
                let chosen = media_budget::choose(
                    &dir,
                    total,
                    target,
                    received,
                    std::time::SystemTime::now(),
                );
                let mut removed = Vec::with_capacity(chosen.len());
                for victim in chosen {
                    if media_budget::remove_if_old(&victim.path, std::time::SystemTime::now()) {
                        removed.push((victim.chat, victim.id, victim.path));
                    }
                }
                let bytes = media_budget::folder_bytes(&dir);
                let _ = commands.send(Command::MediaPruned { removed, bytes });
            });
        if spawned.is_err() {
            self.media_budget.pruned(0);
        }
    }

    fn emit_message(&self, chat: &str, id: &str) {
        if let Ok(Some(mut message)) = self.archive.message(chat, id) {
            self.polish_mentions(&mut message);
            self.emit(Event::MessageUpdated(Box::new(message)));
        }
    }

    fn set_status(&mut self, status: LinkStatus) {
        if self.status != status {
            log::info!("link: {status:?}");
            self.status = status.clone();
            self.emit(Event::Link(status));
        }
    }

    /// Reconnects a link that the machine slept under, or that has received
    /// nothing for longer than a working one can. See `link_watch`.
    fn watch_link(&mut self) {
        let client = self
            .client
            .clone()
            .filter(|_| matches!(self.status, LinkStatus::Connected));
        let frames = client.as_ref().map(|client| client.stats().frames_received);
        let verdict = self
            .link_watch
            .check(Instant::now(), std::time::SystemTime::now(), frames);
        let Some(client) = client else {
            return;
        };
        match verdict {
            link_watch::Verdict::Healthy => return,
            link_watch::Verdict::Slept(asleep) => {
                log::info!(
                    "link: resumed after {} s asleep, reconnecting",
                    asleep.as_secs()
                );
            }
            link_watch::Verdict::Silent(quiet) => {
                log::warn!(
                    "link: nothing received for {} s, reconnecting",
                    quiet.as_secs()
                );
            }
        }
        self.set_status(LinkStatus::Connecting);
        tokio::spawn(async move { client.reconnect_immediately().await });
    }

    fn set_syncing(&mut self, syncing: bool) {
        if self.syncing != syncing {
            self.syncing = syncing;
            self.emit(Event::Syncing(syncing));
        }
    }

    fn unlinked(&self) -> LinkStatus {
        LinkStatus::Unlinked {
            qr: self.qr.clone(),
            pair_code: self.pair_code.clone(),
            pairing_phone: self.pairing_phone.clone(),
        }
    }

    /// Canonical id used for our account.
    fn me(&self) -> String {
        self.me_pn
            .clone()
            .or_else(|| self.me_lid.clone())
            .unwrap_or_else(|| "me".to_owned())
    }

    fn is_me(&self, id: &str) -> bool {
        self.me_pn.as_deref() == Some(id) || self.me_lid.as_deref() == Some(id)
    }

    fn load_state(&mut self) {
        // Sends in flight when the last session ended were dropped with it.
        if let Err(error) = self.archive.fail_interrupted_sends() {
            log::warn!("could not mark interrupted sends as failed: {error}");
        }
        // So were its transfers; a killed process could not remove their
        // staging files. A listing of names only, kept off the worker loop.
        let dirs = [
            self.dirs.media_cache_dir(),
            self.dirs.sticker_cache_dir(),
            self.dirs.avatar_cache_dir(),
        ];
        let _ = std::thread::Builder::new()
            .name("staging-sweep".into())
            .spawn(move || {
                let removed: usize = dirs.iter().map(|dir| sweep_stale_staging(dir)).sum();
                if removed > 0 {
                    log::info!("removed {removed} staging files left by an earlier session");
                }
            });
        if self.media_budget.bounded() {
            let dir = self.dirs.media_cache_dir();
            let commands = self.commands.clone();
            let _ = std::thread::Builder::new()
                .name("media-measure".into())
                .spawn(move || {
                    let bytes = media_budget::folder_bytes(&dir);
                    let _ = commands.send(Command::MediaMeasured { bytes });
                });
        }
        self.me_pn = self.archive.meta("me_pn").ok().flatten();
        self.me_lid = self.archive.meta("me_lid").ok().flatten();
        self.me_name = self.archive.meta("me_name").ok().flatten();
        self.me_about = self.archive.meta("me_about").ok().flatten();
        if let Ok(lids) = self.archive.lids() {
            self.lid_to_pn = lids.into_iter().collect();
        }
        if let Ok(contacts) = self.archive.contacts() {
            self.contacts = contacts
                .into_iter()
                .map(|contact| (contact.id.clone(), contact))
                .collect();
        }
        match self.archive.pending_lid_merges() {
            Ok(aliases) => {
                for (lid, pn) in aliases {
                    self.merge_lid(&lid, &pn);
                }
            }
            Err(error) => log::warn!("could not check for duplicate conversations: {error}"),
        }
        // A saved selection or an old notification can still contain an alias
        // after its rows were repaired on an earlier run.
        for (lid, pn) in &self.lid_to_pn {
            self.emit(Event::ChatMerged {
                from: format!("{lid}@lid"),
                into: format!("{pn}@s.whatsapp.net"),
            });
        }
        if let Some(id) = self.me_pn.clone().or_else(|| self.me_lid.clone()) {
            self.emit(Event::Me {
                id,
                name: self.me_name.clone(),
                about: self.me_about.clone(),
            });
        }
        self.emit(Event::Contacts(self.contacts.values().cloned().collect()));
        self.emit_chats();
    }

    /// Repair only attachments in requested messages. The iOS container may move
    /// on upgrade; checking the entire archive on every reconnect is unnecessary.
    fn repair_media_path(&self, message: &mut Message) {
        let Some(media) = message.content.media_mut() else {
            return;
        };
        let Some(path) = media.path.as_ref() else {
            return;
        };
        let available = |path: &std::path::Path| {
            if self.media_budget.bounded() && !message.from_me {
                media_budget::touch(path, std::time::SystemTime::now())
            } else {
                path.is_file()
            }
        };
        if available(path) {
            return;
        }
        media.path = path
            .file_name()
            .map(|name| self.dirs.media_cache_dir().join(name))
            .filter(|candidate| available(candidate));
        let result = match &media.path {
            Some(path) => self
                .archive
                .set_media_path(&message.chat, &message.id, path),
            None => self.archive.clear_media_path(&message.chat, &message.id),
        };
        if let Err(error) = result {
            log::warn!("could not repair an attachment path: {error}");
        }
    }

    fn backfill(&mut self) {
        const VERSION: &str = "3";
        if self.archive.meta("derived").ok().flatten().as_deref() == Some(VERSION) {
            return;
        }
        let rows = match self.archive.rows_with_raw() {
            Ok(rows) => rows,
            Err(error) => {
                log::warn!("could not read the archive for re-deriving: {error}");
                return;
            }
        };
        let started = Instant::now();
        let mut updated = 0;
        for (chat, id, raw) in rows {
            let Ok(message) = wa::Message::decode_from_slice(&raw) else {
                continue;
            };
            let base = message.get_base_message();
            if self.identify_view_once_quote(&chat, base) {
                updated += 1;
            }
            let Some(mut content) = classify(&message) else {
                continue;
            };
            let Ok(Some(existing)) = self.archive.message(&chat, &id) else {
                continue;
            };
            if matches!(existing.content, Content::Revoked) {
                continue;
            }
            if let (Some(new), Some(old)) = (content.media_mut(), existing.content.media()) {
                new.path = old.path.clone();
            }
            if let Content::ViewOnce { opened, .. } = &mut content {
                *opened = matches!(existing.content, Content::ViewOnce { opened: true, .. })
                    || (existing.from_me && existing.status == Delivery::Played);
            }
            let mentions = self.mentions_of(&mentioned_of(base));
            let thumbnail = thumbnail_of(base);
            if self
                .archive
                .set_derived(
                    &chat,
                    &id,
                    &content,
                    &mentions,
                    thumbnail.as_deref(),
                    forwarded_of(base),
                )
                .is_ok()
            {
                updated += 1;
            }
        }
        let _ = self.archive.set_meta("derived", VERSION);
        if updated > 0 {
            log::info!(
                "re-derived {updated} archived messages in {:.1?}",
                started.elapsed()
            );
            self.emit_chats();
        }
    }

    /// Older builds filed a view-once stub as a message still on its way. A
    /// reply that quotes it as view-once identifies it.
    fn identify_view_once_quote(&mut self, chat: &ChatId, base: &wa::Message) -> bool {
        let Some(context) = context_of(base) else {
            return false;
        };
        let Some(content @ Content::ViewOnce { .. }) =
            context.quoted_message.as_option().and_then(classify)
        else {
            return false;
        };
        let Some(id) = context.stanza_id.as_deref() else {
            return false;
        };
        let Ok(Some(quoted)) = self.archive.message(chat, id) else {
            return false;
        };
        if !matches!(&quoted.content, Content::Unsupported { what } if what == AWAITED) {
            return false;
        }
        self.archive
            .set_content(chat, id, &content, quoted.edited)
            .unwrap_or(false)
    }

    async fn start_bot(&mut self) {
        self.bot_generation = self.bot_generation.wrapping_add(1);
        // A new client has no presence subscriptions to renew.
        self.presence_subscribed.clear();
        self.qr = None;
        self.pair_code = None;
        self.pairing_phone = None;
        let path = self.dirs.session_db();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let store = match device_store::open(&path).await {
            Ok(store) => store,
            Err(error) => {
                self.set_status(LinkStatus::Failed(format!(
                    "Could not open the device store: {error}"
                )));
                return;
            }
        };
        let sender = self.wa_sender.clone();
        let generation = self.bot_generation;
        let bot = Bot::builder()
            .with_backend(store)
            // WhatsApp reads the linked-device name, version, and icon at pairing.
            .with_device_props(
                DevicePropsOverride::new()
                    .with_os(if cfg!(target_os = "ios") {
                        "Whatsapp for iPhone"
                    } else {
                        "Whatsapp"
                    })
                    .with_version(app_version())
                    .with_platform_type(wa::device_props::PlatformType::DESKTOP),
            )
            .on_event(move |event, _client| {
                let sender = sender.clone();
                async move {
                    let _ = sender.send(BotEvent { generation, event });
                }
            })
            .build()
            .await;
        match bot {
            Ok(bot) => {
                let handle = bot.spawn();
                self.client = Some(handle.client());
                self.handle = Some(handle);
                self.set_status(LinkStatus::Connecting);
            }
            Err(error) => self.set_status(LinkStatus::Failed(format!(
                "Could not start WhatsApp: {error}"
            ))),
        }
    }

    async fn stop_bot(&mut self) {
        self.client = None;
        if let Some(handle) = self.handle.take()
            && tokio::time::timeout(Duration::from_secs(5), handle.shutdown())
                .await
                .is_err()
        {
            log::warn!("the WhatsApp connection did not stop in time");
        }
    }

    async fn restart_bot(&mut self) {
        self.set_status(LinkStatus::Connecting);
        self.stop_bot().await;
        // Reuse the device store. Restarting is not unlinking or deleting data.
        self.start_bot().await;
    }

    // --- ids -------------------------------------------------------------

    fn learn_lid(&mut self, lid: &str, pn: &str) {
        if lid.is_empty() || pn.is_empty() {
            return;
        }
        if self.lid_to_pn.get(lid).is_some_and(|known| known == pn) {
            return;
        }
        self.merge_lid(lid, pn);
    }

    fn merge_lid(&mut self, lid: &str, pn: &str) {
        if let Err(error) = self.archive.put_lid(lid, pn) {
            // Do not tell the UI to hide an alias whose rows did not commit.
            self.lid_to_pn.remove(lid);
            log::warn!("could not merge a conversation identity: {error}");
            self.emit(Event::Error("Could not combine a conversation. Its saved history is unchanged; restart to retry.".into()));
            return;
        }
        self.lid_to_pn.insert(lid.to_owned(), pn.to_owned());
        let from = format!("{lid}@lid");
        let into = format!("{pn}@s.whatsapp.net");
        self.contacts.remove(&from);
        let contact = self.archive.contact(&into).ok().flatten();
        if let Some(contact) = &contact {
            self.contacts.insert(into.clone(), contact.clone());
        }
        if let Some(pending) = self.pending_older.remove(&from) {
            self.pending_older.entry(into.clone()).or_insert(pending);
        }
        if let Some(pending) = self.read_syncs.remove(&from) {
            self.read_syncs.entry(into.clone()).or_insert(pending);
        }
        if self.older_warned.remove(&from) {
            self.older_warned.insert(into.clone());
        }
        for full in [false, true] {
            if let Some(attempts) = self.pending_avatars.remove(&(from.clone(), full)) {
                self.pending_avatars
                    .entry((into.clone(), full))
                    .or_insert(attempts);
            }
        }
        self.sticker_downloads = self
            .sticker_downloads
            .drain()
            .map(|(chat, id)| (if chat == from { into.clone() } else { chat }, id))
            .collect();
        self.local_revokes = self
            .local_revokes
            .drain()
            .map(|(chat, id)| (if chat == from { into.clone() } else { chat }, id))
            .collect();
        // Sends queued under the alias still order the merged chat's next send.
        if let Some(tail) = self.send_tails.remove(&from) {
            self.send_tails.entry(into.clone()).or_insert(tail);
        }
        self.sticker_cursor = None;
        self.downloads.rekey(&from, &into);
        self.sticker_download_failed = self
            .sticker_download_failed
            .drain()
            .map(|(chat, id)| (if chat == from { into.clone() } else { chat }, id))
            .collect();
        self.sticker_download_expired = self
            .sticker_download_expired
            .drain()
            .map(|(chat, id)| (if chat == from { into.clone() } else { chat }, id))
            .collect();
        for id in self.early.rekey(&from, &into) {
            if let Ok(Some(message)) = self.archive.message(&into, &id) {
                self.settle_early_events(&into, &id, message.from_me);
                self.emit_message(&into, &id);
            }
        }
        self.emit(Event::ChatMerged {
            from,
            into: into.clone(),
        });
        if let Some(contact) = contact {
            self.emit(Event::Contacts(vec![contact]));
        }
        self.refresh_chat_name(&into);
        self.emit_chat(&into);
    }

    fn learn_pair(&mut self, a: &Jid, b: &Jid) {
        if a.is_lid() && b.is_pn() {
            self.learn_lid(a.user_base(), b.user_base());
        } else if a.is_pn() && b.is_lid() {
            self.learn_lid(b.user_base(), a.user_base());
        }
    }

    fn learn_source(&mut self, source: &MessageSource) {
        if let Some(alt) = &source.sender_alt {
            let sender = source.sender.clone();
            self.learn_pair(&sender, alt);
        }
        if let Some(alt) = &source.recipient_alt {
            let chat = source
                .recipient
                .clone()
                .unwrap_or_else(|| source.chat.clone());
            self.learn_pair(&chat, alt);
        }
    }

    /// Returns the archive id for a JID, resolving known privacy ids.
    fn canonical(&self, jid: &Jid) -> String {
        if jid.is_lid()
            && let Some(pn) = self.lid_to_pn.get(jid.user_base())
        {
            let pn = format!("{pn}@s.whatsapp.net");
            return if self.is_me(&pn) { self.me() } else { pn };
        }
        let id = jid.to_non_ad_string();
        if self.is_me(&id) {
            return self.me();
        }
        id
    }

    fn canonical_str(&self, id: &str) -> String {
        match id.parse::<Jid>() {
            Ok(jid) => self.canonical(&jid),
            Err(_) => id.to_owned(),
        }
    }

    fn jid_of(id: &str) -> Option<Jid> {
        id.parse().ok()
    }

    // --- names -----------------------------------------------------------

    fn contact_name(&self, id: &str) -> Option<String> {
        self.contacts.get(id).and_then(Contact::label)
    }

    /// Resolves a name for a quote or mention.
    fn name_for(&self, id: &str) -> Option<String> {
        if self.is_me(id) || id == self.me() {
            return Some("You".to_owned());
        }
        if let Some(name) = self.contact_name(id) {
            return Some(name);
        }
        crate::model::phone_of(id).map(crate::util::phone)
    }

    /// Returns the best current chat name.
    fn chat_name(&self, id: &str, push_name: Option<&str>) -> String {
        if id == self.me() {
            return "You".to_owned();
        }
        if let Some(name) = self
            .contacts
            .get(id)
            .and_then(|contact| contact.full_name.clone())
            .filter(|name| !name.is_empty())
        {
            return name;
        }
        if let Some(digits) = crate::model::phone_of(id) {
            return crate::util::phone(digits);
        }
        if let Some(name) = push_name
            .filter(|name| !name.is_empty())
            .or_else(|| self.contacts.get(id)?.push_name.as_deref())
        {
            return format!("~{name}");
        }
        fallback_name(id)
    }

    fn remember_push_name(&mut self, id: &str, push_name: &str) {
        if push_name.is_empty() || id == self.me() {
            return;
        }
        let contact = self
            .contacts
            .entry(id.to_owned())
            .or_insert_with(|| Contact {
                id: id.to_owned(),
                full_name: None,
                push_name: None,
            });
        if contact.push_name.as_deref() == Some(push_name) {
            return;
        }
        contact.push_name = Some(push_name.to_owned());
        let contact = contact.clone();
        if let Err(error) = self.archive.upsert_contact(&contact) {
            log::warn!("could not save a contact: {error}");
        }
        self.emit(Event::Contacts(vec![contact]));
        self.refresh_chat_name(id);
    }

    /// Replaces a fallback chat name when a better one is known.
    fn refresh_chat_name(&mut self, id: &str) {
        let Ok(Some(chat)) = self.archive.chat(id) else {
            return;
        };
        if chat.kind == ChatKind::Group {
            return;
        }
        let name = self.chat_name(id, None);
        if name != chat.name {
            let _ = self.archive.rename_chat(id, &name);
            self.emit_chat(id);
        }
    }

    fn ensure_chat(&mut self, id: &str, push_name: Option<&str>) {
        match self.archive.chat(id) {
            Ok(Some(chat)) => {
                if chat.kind != ChatKind::Group {
                    let name = self.chat_name(id, push_name);
                    if name != chat.name {
                        let _ = self.archive.rename_chat(id, &name);
                    }
                }
            }
            Ok(None) => {
                let name = self.chat_name(id, push_name);
                if let Err(error) = self.archive.ensure_chat(id, &name) {
                    log::warn!("could not create chat {id}: {error}");
                }
            }
            Err(error) => log::warn!("could not read chat {id}: {error}"),
        }
        if ChatKind::from_id(id) == ChatKind::Group {
            self.request_group_info(id, false);
        }
    }

    /// Queues a group metadata request, at the front when `force` is true.
    fn request_group_info(&mut self, id: &str, force: bool) {
        if force {
            // Ask once, at the front, and drop any pending retry for it.
            self.group_info_requested.remove(id);
            self.group_info_queue.retain(|queued| queued != id);
            self.group_info_retry.retain(|(_, queued)| queued != id);
        } else {
            // Already asked: skip the archive read the insert below would discard.
            if self.group_info_requested.contains(id) {
                return;
            }
            let known = self.archive.chat(id).ok().flatten().is_some_and(|chat| {
                chat.name != fallback_name(id) && !chat.participants.is_empty()
            });
            if known {
                return;
            }
        }
        if !self.group_info_requested.insert(id.to_owned()) {
            return;
        }
        if force {
            self.group_info_queue.push_front(id.to_owned());
        } else {
            self.group_info_queue.push_back(id.to_owned());
        }
    }

    /// Group metadata retry delay.
    fn group_retry_delay(tries: u32) -> Duration {
        Duration::from_secs(30 * 2u64.pow(tries.saturating_sub(1).min(5)))
            .min(Duration::from_secs(600))
    }

    /// Sends a limited number of group metadata requests per tick.
    fn pump_group_info(&mut self) {
        let now = Instant::now();
        let due: Vec<String> = {
            let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.group_info_retry)
                .into_iter()
                .partition(|(at, _)| *at <= now);
            self.group_info_retry = later;
            due.into_iter().map(|(_, id)| id).collect()
        };
        for id in due {
            if self.group_info_requested.insert(id.clone()) {
                self.group_info_queue.push_back(id);
            }
        }
        for _ in 0..2 {
            let Some(id) = self.group_info_queue.pop_front() else {
                return;
            };
            self.query_group_info(&id);
        }
    }

    /// Marks a message deleted for everyone on someone else's say-so.
    fn apply_revoke(&mut self, chat: &str, target: &str) {
        self.local_revokes
            .remove(&(chat.to_owned(), target.to_owned()));
        if let Ok(true) = self
            .archive
            .set_content(chat, target, &Content::Revoked, false)
        {
            self.emit_message(chat, target);
            self.emit_chat(chat);
        }
    }

    /// Holds a delete that claims a group admin's authority over someone
    /// else's message, and asks for the group's current admins. The claim is
    /// the sender's own marker, and the archive is the only copy.
    fn hold_admin_revoke(&mut self, chat: &str, target: String, sender: &str) {
        let held = self.admin_revokes.entry(chat.to_owned()).or_default();
        if held.len() >= ADMIN_REVOKES_HELD {
            held.remove(0);
        }
        held.push((target, sender.to_owned()));
        self.request_group_info(chat, true);
    }

    /// Applies the held deletes whose sender the fresh metadata names as an
    /// admin, and drops the rest.
    fn settle_admin_revokes(&mut self, chat: &str, admins: &[String]) {
        let Some(held) = self.admin_revokes.remove(chat) else {
            return;
        };
        let admins: HashSet<String> = admins.iter().map(|id| self.canonical_str(id)).collect();
        for (target, sender) in held {
            // A mapping learned meanwhile may have renamed the sender.
            if admins.contains(&self.canonical_str(&sender)) {
                self.apply_revoke(chat, &target);
            } else {
                log::debug!("ignored a delete from a sender who is not a group admin");
            }
        }
    }

    /// Schedules metadata retry with backoff, or stops on permanent failure.
    /// A permanently failed group stays marked as asked, so only a forced
    /// request (a group update) asks about it again.
    fn handle_failed_group(&mut self, chat: String, permanent: bool) {
        if permanent {
            self.group_info_tries.remove(&chat);
            // Nobody can be confirmed as an admin of a group we cannot read.
            self.admin_revokes.remove(&chat);
        } else {
            self.group_info_requested.remove(&chat);
            let tries = self.group_info_tries.entry(chat.clone()).or_insert(0);
            *tries += 1;
            if *tries <= 7 {
                self.group_info_retry
                    .push((Instant::now() + Self::group_retry_delay(*tries), chat));
            }
        }
    }

    /// Requests metadata for one group.
    fn query_group_info(&mut self, id: &str) {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(id)) else {
            // Requeue until the link is available.
            self.group_info_requested.remove(id);
            let tries = self.group_info_tries.entry(id.to_owned()).or_insert(0);
            *tries += 1;
            self.group_info_retry.push((
                Instant::now() + Self::group_retry_delay(*tries),
                id.to_owned(),
            ));
            return;
        };
        let commands = self.commands.clone();
        let chat = id.to_owned();
        let me: Vec<String> = [self.me_pn.clone(), self.me_lid.clone()]
            .into_iter()
            .flatten()
            .collect();
        let lids = self.lid_to_pn.clone();
        tokio::spawn(async move {
            match client.groups().fetch_metadata(&jid).await {
                Ok(metadata) => {
                    let canonical = |jid: &Jid| -> String {
                        if jid.is_lid()
                            && let Some(pn) = lids.get(jid.user_base())
                        {
                            return format!("{pn}@s.whatsapp.net");
                        }
                        jid.to_non_ad_string()
                    };
                    let mut participants = Vec::new();
                    let mut admins = Vec::new();
                    let mut admin = false;
                    for participant in &metadata.participants {
                        let id = participant
                            .phone_number
                            .as_ref()
                            .map(canonical)
                            .unwrap_or_else(|| canonical(&participant.jid));
                        let mine = me.contains(&id)
                            || participant
                                .lid
                                .as_ref()
                                .is_some_and(|lid| me.contains(&lid.to_non_ad_string()))
                            || me.contains(&participant.jid.to_non_ad_string());
                        if mine && participant.is_admin() {
                            admin = true;
                        }
                        if participant.is_admin() {
                            // An admin may write under any of these ids.
                            admins.push(id.clone());
                            admins.push(canonical(&participant.jid));
                            admins.extend(participant.lid.as_ref().map(Jid::to_non_ad_string));
                        }
                        participants.push(id);
                    }
                    let _ = commands.send(Command::GroupInfo {
                        chat,
                        name: metadata
                            .subject
                            .clone()
                            .filter(|name| !name.trim().is_empty()),
                        participants,
                        admins,
                        read_only: metadata.is_announcement && !admin,
                    });
                }
                Err(error) => {
                    let text = error.to_string();
                    // Missing, forbidden, and unauthorized groups do not retry.
                    let permanent = ["item-not-found", "forbidden", "not-authorized"]
                        .iter()
                        .any(|word| text.contains(word));
                    log::warn!("no metadata for {chat}: {text}");
                    let _ = commands.send(Command::GroupInfoFailed { chat, permanent });
                }
            }
        });
    }

    // --- WhatsApp events -------------------------------------------------

    async fn handle_bot_event(&mut self, event: BotEvent) {
        if event.generation == self.bot_generation {
            self.handle_wa_event(event.event).await;
        }
    }

    async fn handle_wa_event(&mut self, event: Arc<wa_events::Event>) {
        use wa_events::Event as E;
        match &*event {
            E::PairingQrCode(qr) => {
                self.qr = Some(qr.code.clone());
                let status = self.unlinked();
                self.set_status(status);
            }
            E::PairingCode(code) => {
                self.pair_code = Some(code.code.clone());
                let status = self.unlinked();
                self.set_status(status);
            }
            E::PairingCodeError(error) => {
                self.pair_code = None;
                self.pairing_phone = None;
                self.emit(Event::Error(format!(
                    "Could not link by phone number: {}",
                    error.error
                )));
                let status = self.unlinked();
                self.set_status(status);
            }
            E::PairingQrCodesExhausted(exhausted)
                if matches!(self.status, LinkStatus::Unlinked { .. }) =>
            {
                self.qr = None;
                let status = self.unlinked();
                self.set_status(status);
                if exhausted.disconnected {
                    // The library calls disconnect(), which permanently ends
                    // this Client. reconnect_immediately() cannot revive it.
                    // Queue recovery so a completed pairing can supersede it.
                    let _ = self.commands.send(Command::RestartPairing {
                        generation: self.bot_generation,
                    });
                }
            }
            E::PairSuccess(pair) => {
                self.qr = None;
                self.pair_code = None;
                self.pairing_phone = None;
                self.remember_identity(Some(pair.id.clone()), Some(pair.lid.clone()), None);
                self.set_status(LinkStatus::Connecting);
            }
            E::Connected(_) => {
                let (pn, lid, name) = match &self.client {
                    Some(client) => (client.pn(), client.lid(), Some(client.push_name())),
                    None => (None, None, None),
                };
                self.remember_identity(pn, lid, name);
                self.set_status(LinkStatus::Connected);
                self.rearm_avatars();
                self.retry_avatars();
                self.pump_read_sync();
                if let Some(chat) = self.presence_wanted.clone() {
                    let chat = self.canonical_str(&chat);
                    self.subscribe_presence(&chat);
                }
                if let Some(client) = self.client.clone() {
                    let me = self.me_pn.clone().and_then(|pn| Self::jid_of(&pn));
                    let commands = self.commands.clone();
                    let announce = !self.presence_hidden;
                    tokio::spawn(async move {
                        if announce && let Err(error) = client.presence().set_available().await {
                            log::debug!("presence not announced: {error}");
                        }
                        // whatsapp-rust also enforces the account privacy setting.
                        match client.fetch_privacy_settings().await {
                            Ok(settings) => {
                                let disabled = !account_allows_receipts(&settings);
                                let _ = commands.send(Command::ReceiptsPrivacy { disabled });
                            }
                            Err(error) => log::debug!("privacy settings not fetched: {error}"),
                        }
                        if let Some(me) = me {
                            match client
                                .contacts()
                                .get_user_info(std::slice::from_ref(&me))
                                .await
                            {
                                Ok(info) => {
                                    let about = info
                                        .get(&me)
                                        .and_then(|info| info.status.clone())
                                        .filter(|about| !about.is_empty());
                                    let _ = commands.send(Command::MeInfo { about });
                                }
                                Err(error) => log::debug!("own info not fetched: {error}"),
                            }
                        }
                    });
                }
            }
            E::Disconnected(disconnected) => {
                if matches!(self.status, LinkStatus::Connected | LinkStatus::Connecting) {
                    self.set_status(LinkStatus::Disconnected {
                        reason: disconnected.reason.to_string(),
                    });
                }
            }
            E::LoggedOut(_) => self.on_logged_out().await,
            E::ConnectFailure(failure) => {
                if !failure.reason.is_logged_out() {
                    let detail = failure
                        .message
                        .as_ref()
                        .map(|message| format!(": {message}"))
                        .unwrap_or_default();
                    self.emit(Event::Error(format!(
                        "WhatsApp connection failed ({:?}){detail}",
                        failure.reason
                    )));
                }
            }
            E::StreamReplaced(_) => {
                self.emit(Event::Error(
                    "Another WhatsApp Web session replaced this one".to_owned(),
                ));
            }
            E::TemporaryBan(ban) => {
                self.set_status(LinkStatus::Failed(format!(
                    "WhatsApp has temporarily blocked this account ({:?})",
                    ban.code
                )));
            }
            E::ClientOutdated(_) => {
                self.set_status(LinkStatus::Failed(
                    "WhatsApp rejected this version of Whatsapp. Update the app".to_owned(),
                ));
            }
            E::Messages(batch) => {
                for inbound in batch.messages.iter() {
                    self.ingest(&inbound.message, &inbound.info);
                }
            }
            E::UndecryptableMessage(undecryptable) => {
                self.ingest_undecryptable(
                    &undecryptable.info,
                    undecryptable.unavailable_type == wa_events::UnavailableType::ViewOnce,
                );
            }
            E::Receipt(receipt) => self.on_receipt(receipt),
            E::ChatPresence(presence) => {
                self.learn_source(&presence.source);
                self.emit(Event::Typing {
                    chat: self.canonical(&presence.source.chat),
                    sender: self.canonical(&presence.source.sender),
                    composing: matches!(presence.state, ChatPresence::Composing),
                });
            }
            E::Presence(presence) => {
                self.emit(Event::Presence {
                    id: self.canonical(&presence.from),
                    online: !presence.unavailable,
                    last_seen: presence.last_seen.map(|when| when.timestamp()),
                });
            }
            E::ContactUpdate(update) => self.on_contact_update(update),
            E::GroupUpdate(update) => {
                let chat = self.canonical(&update.group_jid);
                if let whatsapp_rust::wacore::stanza::groups::GroupNotificationAction::Ephemeral {
                    expiration,
                    ..
                } = update.action.as_ref()
                    && let Some(timer) =
                        disappearing::timer(*expiration, update.timestamp.timestamp())
                {
                    self.remember_timer(&chat, timer);
                }
                self.request_group_info(&chat, true);
            }
            E::ArchiveUpdate(update) => {
                let chat = self.canonical(&update.jid);
                let _ = self
                    .archive
                    .set_archived(&chat, update.action.archived.unwrap_or(false));
                self.emit_chat(&chat);
            }
            E::PinUpdate(update) => {
                let chat = self.canonical(&update.jid);
                let _ = self
                    .archive
                    .set_pinned(&chat, update.action.pinned.unwrap_or(false));
                self.emit_chat(&chat);
            }
            E::MuteUpdate(update) => {
                let chat = self.canonical(&update.jid);
                let until = if update.action.muted.unwrap_or(false) {
                    Some(seconds(update.action.mute_end_timestamp.unwrap_or(0)))
                } else {
                    None
                };
                let _ = self.archive.set_muted(&chat, until);
                self.emit_chat(&chat);
            }
            E::MarkChatAsReadUpdate(update) => {
                let chat = self.canonical(&update.jid);
                self.ensure_chat(&chat, None);
                if update.action.read.unwrap_or(true) {
                    let through = update
                        .action
                        .message_range
                        .as_option()
                        .and_then(|range| range.last_message_timestamp);
                    if let Some(through) = through {
                        let _ = self.archive.mark_read_through(&chat, seconds(through));
                    } else {
                        let _ = self.archive.mark_read(&chat);
                    }
                } else {
                    let _ = self.archive.finish_read_sync(&chat, i64::MAX);
                    let unread = self
                        .archive
                        .chat(&chat)
                        .ok()
                        .flatten()
                        .map_or(1, |row| row.unread.max(1));
                    let _ = self.archive.set_unread(&chat, unread);
                }
                self.emit_chat(&chat);
            }
            E::HistorySync(lazy) => self.on_history_sync(lazy).await,
            E::PictureUpdate(update) => {
                let id = self.canonical(&update.jid);
                let _ = std::fs::remove_file(self.avatar_file(&id, false));
                let _ = std::fs::remove_file(self.avatar_file(&id, true));
                if update.removed {
                    self.emit(Event::Avatar {
                        id: id.clone(),
                        full: false,
                        path: None,
                    });
                    self.emit(Event::Avatar {
                        id,
                        full: true,
                        path: None,
                    });
                } else {
                    self.fetch_avatar(id.clone(), false);
                    self.fetch_avatar(id, true);
                }
            }
            E::SelfPushNameUpdated(update) => {
                self.me_name = Some(update.new_name.clone());
                let _ = self.archive.set_meta("me_name", &update.new_name);
                self.emit(Event::Me {
                    id: self.me(),
                    name: self.me_name.clone(),
                    about: self.me_about.clone(),
                });
            }
            E::OfflineSyncCompleted(_) => {
                // Bot events are handled in order, so every queued message
                // before this marker has already been archived.
                self.emit_chats();
                self.emit(Event::CaughtUp);
            }
            _ => {}
        }
    }

    fn remember_identity(&mut self, pn: Option<Jid>, lid: Option<Jid>, name: Option<String>) {
        if let Some(pn) = pn {
            let pn = pn.to_non_ad_string();
            let _ = self.archive.set_meta("me_pn", &pn);
            self.me_pn = Some(pn);
        }
        if let Some(lid) = lid {
            let lid = lid.to_non_ad_string();
            let _ = self.archive.set_meta("me_lid", &lid);
            self.me_lid = Some(lid);
        }
        if let (Some(pn), Some(lid)) = (self.me_pn.clone(), self.me_lid.clone())
            && let (Some(pn), Some(lid)) = (Self::jid_of(&pn), Self::jid_of(&lid))
        {
            self.learn_pair(&lid, &pn);
        }
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            let _ = self.archive.set_meta("me_name", &name);
            self.me_name = Some(name);
        }
        self.emit(Event::Me {
            id: self.me(),
            name: self.me_name.clone(),
            about: self.me_about.clone(),
        });
    }

    async fn on_logged_out(&mut self) {
        self.stop_bot().await;
        if let Err(error) = self.archive.clear() {
            log::warn!("could not clear the archive: {error}");
        }
        self.early.clear();
        self.downloads.clear();
        self.stickers_requested = false;
        self.sticker_failed.clear();
        self.sticker_download_failed.clear();
        self.sticker_download_expired.clear();
        self.sticker_fetches.clear();
        self.sticker_downloads.clear();
        self.sticker_pace = Default::default();
        self.sticker_cursor = None;
        self.lid_to_pn.clear();
        self.contacts.clear();
        self.group_info_requested.clear();
        self.group_info_queue.clear();
        self.group_info_tries.clear();
        self.group_info_retry.clear();
        self.presence_subscribed.clear();
        self.presence_wanted = None;
        self.read_syncs.clear();
        self.pending_older.clear();
        self.pending_avatars.clear();
        self.local_revokes.clear();
        self.admin_revokes.clear();
        self.send_tails.clear();
        self.older_warned.clear();
        self.me_pn = None;
        self.me_lid = None;
        self.me_name = None;
        self.me_about = None;
        self.qr = None;
        self.pair_code = None;
        self.pairing_phone = None;
        self.set_syncing(false);
        let session = self.dirs.session_db();
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut path = session.clone().into_os_string();
            path.push(suffix);
            let _ = std::fs::remove_file(path);
        }
        let _ = std::fs::remove_dir_all(self.dirs.avatar_cache_dir());
        let _ = std::fs::remove_dir_all(self.dirs.media_cache_dir());
        let _ = std::fs::remove_dir_all(self.dirs.sticker_cache_dir());
        self.emit(Event::Chats(Vec::new()));
        self.set_status(LinkStatus::LoggedOut);
        // Recreate the store so the next connection starts linking.
        self.start_bot().await;
    }

    fn on_contact_update(&mut self, update: &wa_events::ContactUpdate) {
        if let (Some(lid), Some(pn)) = (&update.action.lid_jid, &update.action.pn_jid)
            && let (Some(lid), Some(pn)) = (Self::jid_of(lid), Self::jid_of(pn))
        {
            self.learn_pair(&lid, &pn);
        }
        let id = self.canonical(&update.jid);
        let name = update
            .action
            .full_name
            .clone()
            .or_else(|| update.action.first_name.clone())
            .filter(|name| !name.is_empty());
        let contact = self.contacts.entry(id.clone()).or_insert_with(|| Contact {
            id: id.clone(),
            full_name: None,
            push_name: None,
        });
        if contact.full_name == name {
            return;
        }
        contact.full_name = name;
        let contact = contact.clone();
        if let Err(error) = self.archive.upsert_contact(&contact) {
            log::warn!("could not save a contact: {error}");
        }
        self.emit(Event::Contacts(vec![contact]));
        self.refresh_chat_name(&id);
    }

    fn on_receipt(&mut self, receipt: &wa_events::Receipt) {
        self.learn_source(&receipt.source);
        let chat = self.canonical(&receipt.source.chat);
        log::debug!(
            "receipt {:?} from {} (chat {chat}, from me: {}, offline: {}) for {:?}",
            receipt.r#type,
            receipt.source.sender,
            receipt.source.is_from_me,
            receipt.offline,
            receipt.message_ids
        );
        let status = match receipt.r#type {
            ReceiptType::Delivered => Delivery::Delivered,
            // An inactive-device receipt still means delivered.
            ReceiptType::Inactive => Delivery::Delivered,
            ReceiptType::Read => Delivery::Read,
            ReceiptType::Played => Delivery::Played,
            ReceiptType::ReadSelf | ReceiptType::PlayedSelf => {
                // The receipt time is when the phone read, not the position
                // it read through. A delayed receipt must leave newer messages.
                for id in &receipt.message_ids {
                    match self.archive.message(&chat, id) {
                        Ok(Some(message)) if !message.from_me => {
                            let _ = self.archive.mark_read_to(&chat, id);
                            // The phone plays a view-once message by opening it.
                            if matches!(receipt.r#type, ReceiptType::PlayedSelf) {
                                self.open_view_once(message);
                            }
                        }
                        Ok(None) if !receipt.source.chat.is_status_broadcast() => {
                            self.early.wait_read(&chat, id);
                        }
                        _ => {}
                    }
                }
                self.emit_chat(&chat);
                return;
            }
            // Own-device delivery counts as read only in the self chat.
            ReceiptType::Sender if chat == self.me() => Delivery::Read,
            _ => return,
        };
        let at = receipt.timestamp.timestamp();
        if ChatKind::from_id(&chat) == ChatKind::Group {
            let recipient = self.canonical(&receipt.source.sender);
            if self.is_me(&recipient) {
                return;
            }
            for id in &receipt.message_ids {
                if !self
                    .archive
                    .message(&chat, id)
                    .ok()
                    .flatten()
                    .is_some_and(|row| row.from_me)
                {
                    continue;
                }
                match self
                    .archive
                    .group_receipt(&chat, id, &recipient, status, at)
                {
                    Ok(true) => {
                        self.emit_message(&chat, id);
                        if let Ok(Some(message)) = self.archive.message(&chat, id) {
                            self.open_view_once(message);
                        }
                    }
                    Ok(false) => {}
                    Err(error) => log::warn!("could not file a group receipt: {error}"),
                }
            }
            self.emit_chat(&chat);
            return;
        }
        let mut newest = 0;
        let mut changed = 0;
        for id in &receipt.message_ids {
            match self.archive.set_status(&chat, id, status, at) {
                Ok(true) => {
                    changed += 1;
                    self.emit_message(&chat, id);
                }
                Ok(false) => {}
                Err(error) => log::warn!("could not file a receipt for {id}: {error}"),
            }
            if let Ok(Some(message)) = self.archive.message(&chat, id) {
                newest = newest.max(message.timestamp);
                if message.from_me {
                    self.open_view_once(message);
                }
            }
        }
        log::debug!(
            "receipt moved {changed} of {} messages in {chat} to {status:?}",
            receipt.message_ids.len()
        );
        // Read receipts advance all earlier messages.
        if status >= Delivery::Read
            && newest > 0
            && let Ok(ids) = self.archive.advance_statuses(&chat, newest, status, at)
        {
            for id in ids {
                self.emit_message(&chat, &id);
            }
        }
        self.emit_chat(&chat);
    }

    /// Shows a played view-once message as opened: ours once every recipient
    /// played it, another's when our phone reports playing it.
    fn open_view_once(&mut self, mut message: Message) {
        if message.from_me && message.status != Delivery::Played {
            return;
        }
        let Content::ViewOnce { opened, .. } = &mut message.content else {
            return;
        };
        if *opened {
            return;
        }
        *opened = true;
        match self
            .archive
            .set_content(&message.chat, &message.id, &message.content, message.edited)
        {
            Ok(_) => self.emit_message(&message.chat, &message.id),
            Err(error) => log::warn!("could not mark a view-once message opened: {error}"),
        }
    }

    /// Returns raw mention tokens and canonical ids.
    fn mentions_of(&self, raw: &[String]) -> Vec<MentionRef> {
        raw.iter()
            .filter_map(|jid| {
                let user = jid.split('@').next()?.to_owned();
                if user.is_empty() {
                    return None;
                }
                Some(MentionRef {
                    user,
                    id: self.canonical_str(jid),
                })
            })
            .collect()
    }

    fn ingest(&mut self, message: &Arc<wa::Message>, info: &MessageInfo) {
        self.learn_source(&info.source);
        if info.source.chat.is_status_broadcast() {
            return;
        }
        let chat = self.canonical(&info.source.chat);
        let from_me = info.source.is_from_me;
        let sender = if from_me {
            self.me()
        } else {
            self.canonical(&info.source.sender)
        };
        let push_name = (!info.push_name.is_empty()).then(|| info.push_name.clone());
        let base = message.get_base_message();

        if (base.protocol_message.is_set()
            || (!from_me
                && ChatKind::from_id(&chat) == ChatKind::Direct
                && self.archive.chat_timer(&chat).ok().flatten().is_none()))
            && let Some(timer) = disappearing::from_message(base, info.timestamp.timestamp())
        {
            self.remember_timer(&chat, timer);
        }
        if let Some(protocol) = base.protocol_message.as_option() {
            let Some(target) = protocol.key.as_option().and_then(|key| key.id.clone()) else {
                return;
            };
            use wa::message::protocol_message::Type;
            let revoke = protocol.r#type == Some(Type::REVOKE);
            if revoke || protocol.r#type == Some(Type::MESSAGE_EDIT) {
                let Ok(Some(existing)) = self.archive.message(&chat, &target) else {
                    return;
                };
                let author = self.canonical_str(&existing.sender);
                let change = ProtocolChange {
                    from_me,
                    sender: &sender,
                    revoke,
                    admin_revoke: info.edit == EditAttribute::AdminRevoke,
                };
                if !change.may_modify(&existing, &author) {
                    if change.claims_admin_delete(&existing) {
                        self.hold_admin_revoke(&chat, target, &sender);
                    } else {
                        log::debug!("ignored a protocol change from a non-author");
                    }
                    return;
                }
            }
            match protocol.r#type {
                Some(Type::REVOKE) => self.apply_revoke(&chat, &target),
                Some(Type::MESSAGE_EDIT) => {
                    if let Some(edited) = protocol.edited_message.as_option()
                        && let Some(mut content) = classify(edited)
                    {
                        // Preserve downloaded media when updating a caption.
                        if let Ok(Some(existing)) = self.archive.message(&chat, &target)
                            && let (Some(new), Some(old)) =
                                (content.media_mut(), existing.content.media())
                        {
                            new.path = old.path.clone();
                        }
                        let mentions = self.mentions_of(&mentioned_of(edited.get_base_message()));
                        if let Ok(true) = self
                            .archive
                            .set_edited_text(&chat, &target, &content, &mentions)
                        {
                            self.emit_message(&chat, &target);
                            self.emit_chat(&chat);
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        if let Some(reaction) = base.reaction_message.as_option() {
            let Some(target) = reaction.key.as_option().and_then(|key| key.id.clone()) else {
                return;
            };
            let emoji = reaction.text.clone().unwrap_or_default();
            let reaction = WaitingReaction::new(
                &chat,
                &target,
                &sender,
                from_me,
                emoji,
                reaction
                    .sender_timestamp_ms
                    .unwrap_or_else(|| info.timestamp.timestamp_millis()),
            );
            self.file_reaction(reaction);
            return;
        }
        let Some(content) = classify(message) else {
            return;
        };
        let quoted = self.quoted_of(base);
        let mentions = self.mentions_of(&mentioned_of(base));
        let row = Message {
            id: info.id.to_string(),
            chat: chat.clone(),
            sender,
            sender_name: if from_me {
                None
            } else {
                push_name.as_ref().map(ToString::to_string)
            },
            from_me,
            timestamp: info.timestamp.timestamp(),
            content,
            status: if from_me {
                Delivery::Sent
            } else {
                Delivery::None
            },
            delivered_at: None,
            read_at: None,
            quoted,
            reactions: Vec::new(),
            edited: false,
            mentions,
            forwarded: forwarded_of(base),
            thumbnail: thumbnail_of(base),
        };
        self.store_message(row, Some(message.encode_to_vec()), push_name.as_deref());
    }

    /// Files a stand-in for a message this device cannot read. A view-once
    /// message never reaches linked devices, ours included, so its stub is final.
    fn ingest_undecryptable(&mut self, info: &MessageInfo, view_once: bool) {
        self.learn_source(&info.source);
        let from_me = info.source.is_from_me;
        if info.source.chat.is_status_broadcast() || (from_me && !view_once) {
            return;
        }
        let chat = self.canonical(&info.source.chat);
        if self
            .archive
            .message(&chat, &info.id)
            .ok()
            .flatten()
            .is_some()
        {
            return;
        }
        let push_name = (!from_me && !info.push_name.is_empty()).then(|| info.push_name.clone());
        let row = Message {
            id: info.id.to_string(),
            chat,
            sender: if from_me {
                self.me()
            } else {
                self.canonical(&info.source.sender)
            },
            sender_name: push_name.as_ref().map(ToString::to_string),
            from_me,
            timestamp: info.timestamp.timestamp(),
            content: if view_once {
                Content::ViewOnce {
                    what: ViewOnce::Message,
                    opened: false,
                }
            } else {
                Content::Unsupported {
                    what: AWAITED.to_owned(),
                }
            },
            status: if from_me {
                Delivery::Sent
            } else {
                Delivery::None
            },
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        };
        self.store_message(row, None, push_name.as_deref());
    }

    /// Archives a message and emits chat and row updates.
    fn store_message(&mut self, message: Message, raw: Option<Vec<u8>>, push_name: Option<&str>) {
        let chat = message.chat.clone();
        self.ensure_chat(&chat, if message.from_me { None } else { push_name });
        if let Some(push_name) = push_name
            && !message.from_me
        {
            let sender = message.sender.clone();
            self.remember_push_name(&sender, push_name);
        }
        let is_new = self
            .archive
            .message(&chat, &message.id)
            .ok()
            .flatten()
            .is_none();
        if let Err(error) = self.archive.insert_message(&message, raw.as_deref()) {
            log::warn!("could not store a message: {error}");
            return;
        }
        let already_read = self.settle_early_events(&chat, &message.id, message.from_me);
        let unread = is_new
            && !already_read
            && !message.from_me
            && self
                .archive
                .read_through(&chat)
                .ok()
                .flatten()
                // A new live message may share the read message's second. Its
                // distinct id already passed the duplicate check above.
                .is_none_or(|through| message.timestamp >= through);
        if unread {
            let _ = self.archive.bump_unread(&chat);
        } else if message.from_me
            && matches!(
                message.status,
                Delivery::Sent | Delivery::Delivered | Delivery::Read | Delivery::Played
            )
        {
            // A reply sent from the phone/another companion reads the preceding
            // conversation there. Replayed replies cannot clear newer arrivals.
            let _ = self.archive.mark_read_to(&chat, &message.id);
        }
        let mut stored = self
            .archive
            .message(&chat, &message.id)
            .ok()
            .flatten()
            .unwrap_or(message);
        self.polish_mentions(&mut stored);
        // Notify only for live incoming messages, not history replay.
        let incoming = (unread && !self.syncing).then(|| stored.clone());
        self.emit(Event::Messages {
            chat: chat.clone(),
            messages: vec![stored],
            older: false,
            complete: false,
            requested: false,
        });
        self.emit_chat(&chat);
        if let Some(message) = incoming {
            self.emit(Event::Incoming {
                chat,
                message: Box::new(message),
            });
        }
    }

    fn file_reaction(&mut self, reaction: WaitingReaction) {
        match self.archive.set_reaction(
            &reaction.chat,
            &reaction.target,
            &reaction.sender,
            reaction.from_me,
            &reaction.body,
            reaction.sent_at,
        ) {
            Ok(Some(mut updated)) => {
                self.polish_mentions(&mut updated);
                self.emit(Event::MessageUpdated(Box::new(updated)));
            }
            Ok(None) => self.early.wait_reaction(reaction),
            Err(error) => log::warn!("could not store a reaction: {error}"),
        }
    }

    /// Settle only after the row has committed. A failed write leaves its
    /// events waiting; an early phone read must not create a new unread badge.
    fn settle_early_events(&mut self, chat: &str, id: &str, from_me: bool) -> bool {
        let read = self.early.take_read(chat, id) && !from_me;
        if read && let Err(error) = self.archive.mark_read_to(chat, id) {
            self.early.wait_read(chat, id);
            log::warn!("could not apply a phone read: {error}");
        }
        for reaction in self.early.take_reactions(chat, id) {
            self.file_reaction(reaction);
        }
        read
    }

    fn quoted_of(&self, base: &wa::Message) -> Option<Quoted> {
        let context = context_of(base)?;
        let id = context.stanza_id.clone().filter(|id| !id.is_empty())?;
        let sender = context
            .participant
            .as_deref()
            .map(|participant| self.canonical_str(participant))
            .unwrap_or_default();
        let (summary, listed) = context
            .quoted_message
            .as_option()
            .map(|quoted| {
                let base = quoted.get_base_message();
                (
                    classify(quoted)
                        .map(|content| content.summary())
                        .unwrap_or_default(),
                    self.mentions_of(&mentioned_of(base)),
                )
            })
            .unwrap_or_default();
        // Recover quote mentions from `@user` tokens when metadata is missing.
        let summary = self.pn_tokens(&summary);
        let mentions = if listed.is_empty() {
            self.mention_tokens(&summary)
        } else {
            listed
        };
        Some(Quoted {
            sender_name: self.name_for(&sender),
            id,
            sender,
            summary,
            mentions,
        })
    }

    /// Replaces known privacy ids in `@user` tokens with phone-number ids.
    fn pn_tokens(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find('@') {
            out.push_str(&rest[..at]);
            out.push('@');
            let after = &rest[at + 1..];
            let digits = after
                .char_indices()
                .find(|(_, c)| !c.is_ascii_digit())
                .map_or(after.len(), |(index, _)| index);
            match self.lid_to_pn.get(&after[..digits]) {
                Some(pn) if digits > 0 => {
                    out.push_str(pn);
                    rest = &after[digits..];
                }
                _ => rest = after,
            }
        }
        out.push_str(rest);
        out
    }

    /// Infers canonical mention ids from `@user` tokens.
    fn mention_tokens(&self, text: &str) -> Vec<MentionRef> {
        let mut found = Vec::new();
        let mut rest = text;
        while let Some(at) = rest.find('@') {
            let after = &rest[at + 1..];
            let digits = after
                .char_indices()
                .find(|(_, c)| !c.is_ascii_digit())
                .map_or(after.len(), |(index, _)| index);
            let user = &after[..digits];
            if digits >= 5 {
                let id = match self.lid_to_pn.get(user) {
                    Some(pn) => format!("{pn}@s.whatsapp.net"),
                    None => format!("{user}@s.whatsapp.net"),
                };
                let id = self.canonical_str(&id);
                if !found.iter().any(|known: &MentionRef| known.user == user) {
                    found.push(MentionRef {
                        user: user.to_owned(),
                        id,
                    });
                }
            }
            rest = after;
        }
        found
    }

    // --- history ---------------------------------------------------------

    async fn on_history_sync(&mut self, lazy: &wa_events::LazyHistorySync) {
        let on_demand =
            lazy.sync_type() == ON_DEMAND || lazy.peer_data_request_session_id().is_some();
        if !on_demand {
            self.sync_deadline = Some(Instant::now() + SYNC_QUIET);
            self.set_syncing(true);
            if let Some(progress) = lazy.progress() {
                self.emit(Event::SyncProgress(progress.min(100)));
            }
        }
        let compressed = lazy.compressed_bytes().clone();
        let parsed = tokio::task::spawn_blocking(move || parse_history(&compressed)).await;
        match parsed {
            Ok(Ok(parsed)) => {
                let filed = self.apply_history(parsed, !on_demand);
                if on_demand {
                    self.answer_older(filed);
                }
            }
            Ok(Err(error)) => {
                log::warn!("a history chunk could not be read: {error}");
                self.emit(Event::Error(format!(
                    "Could not read part of the chat history: {error}"
                )));
            }
            Err(error) => log::warn!("history parsing panicked: {error}"),
        }
        if !on_demand && lazy.progress().is_some_and(|progress| progress >= 100) {
            self.sync_deadline = Some(Instant::now() + Duration::from_secs(3));
        }
        // An on-demand page already sent ChatUpdated for each chat it filed.
        if !on_demand {
            self.emit_chats();
        }
    }

    fn store_history_batch(&mut self, batch: &mut Vec<(Message, Vec<u8>)>) {
        if batch.is_empty() {
            return;
        }
        let mut failed_rows = HashSet::new();
        if let Err(error) = self.archive.insert_messages(
            batch
                .iter()
                .map(|(message, raw)| (message, Some(raw.as_slice()))),
        ) {
            log::warn!("could not store a history batch: {error}");
            // The transaction rolled back. Preserve the previous per-message
            // behavior if one malformed row prevents the whole batch committing.
            let mut failed = false;
            for (message, raw) in batch.iter() {
                if let Err(error) = self.archive.insert_message(message, Some(raw)) {
                    log::warn!("could not store a history message: {error}");
                    failed = true;
                    failed_rows.insert((&message.chat, &message.id));
                }
            }
            if failed {
                self.emit(Event::Error(
                    "Some history could not be saved. Check available disk space.".into(),
                ));
            }
        }
        for (message, _) in batch.iter() {
            if !failed_rows.contains(&(&message.chat, &message.id)) {
                self.settle_early_events(&message.chat, &message.id, message.from_me);
            }
        }
        batch.clear();
    }

    /// Archives a history chunk. `metadata` controls chat-state updates.
    /// Returns each chat's message count and whether the phone has more.
    fn apply_history(
        &mut self,
        parsed: ParsedHistory,
        metadata: bool,
    ) -> Vec<(ChatId, usize, Option<bool>)> {
        for (lid, pn) in &parsed.lids {
            if let (Some(lid), Some(pn)) = (Self::jid_of(lid), Self::jid_of(pn)) {
                self.learn_pair(&lid, &pn);
            }
        }
        if !parsed.stickers.is_empty() {
            log::info!(
                "the phone listed {} recently used stickers",
                parsed.stickers.len()
            );
        }
        for sticker in &parsed.stickers {
            let Some(hash) = sticker_hash(
                sticker.file_sha256.as_deref(),
                sticker.file_enc_sha256.as_deref(),
            ) else {
                continue;
            };
            if let Err(error) = self.archive.upsert_phone_sticker(
                &hash,
                &sticker.encode_to_vec(),
                seconds(sticker.last_sticker_sent_ts.unwrap_or(0)),
                sticker.weight.unwrap_or(0.0),
            ) {
                log::warn!("could not store sticker {hash}: {error}");
            }
        }
        for chat in &parsed.chats {
            if let (Some(lid), Some(pn)) = (&chat.lid_jid, &chat.pn_jid)
                && let (Some(lid), Some(pn)) = (Self::jid_of(lid), Self::jid_of(pn))
            {
                self.learn_pair(&lid, &pn);
            }
        }
        let mut filed = Vec::new();
        for (id, name) in &parsed.push_names {
            let id = self.canonical_str(id);
            self.remember_push_name(&id, name);
        }
        for chat in parsed.chats {
            let id = self.canonical_str(&chat.id);
            if id.ends_with("@broadcast") {
                continue;
            }
            if let Some(timer) = chat.timer {
                self.remember_timer(&id, timer);
            }
            let existing = self.archive.chat(&id).ok().flatten();
            if existing.as_ref().is_some_and(|chat| chat.started_here) {
                // A chat started here has history on the phone only if this
                // chunk predates every archived message or reports more there.
                let oldest = self
                    .archive
                    .oldest(&id)
                    .ok()
                    .flatten()
                    .map(|message| message.timestamp);
                let earlier = chat
                    .messages
                    .iter()
                    .any(|message| oldest.is_none_or(|oldest| message.timestamp < oldest));
                if (earlier || chat.more_on_phone == Some(true))
                    && let Err(error) = self.archive.mark_synced(&id)
                {
                    log::warn!("could not record a synced chat: {error}");
                }
            }
            if metadata || existing.is_none() {
                let name = match chat.name.filter(|name| !name.is_empty()) {
                    Some(name) if ChatKind::from_id(&id) == ChatKind::Group => name,
                    Some(name) => {
                        // Prefer the phone's address-book name for direct chats.
                        let contact = self.contacts.entry(id.clone()).or_insert_with(|| Contact {
                            id: id.clone(),
                            full_name: None,
                            push_name: None,
                        });
                        if contact.full_name.is_none()
                            && !name
                                .chars()
                                .all(|c| c.is_ascii_digit() || c == '+' || c == ' ')
                        {
                            contact.full_name = Some(name.clone());
                            let contact = contact.clone();
                            let _ = self.archive.upsert_contact(&contact);
                            self.emit(Event::Contacts(vec![contact]));
                        }
                        self.chat_name(&id, None)
                    }
                    None => self.chat_name(&id, None),
                };
                let mut row = Chat::new(id.clone(), name);
                row.last_activity = chat.last_activity;
                row.unread = existing.as_ref().map_or(0, |existing| existing.unread);
                row.archived = chat.archived;
                row.pinned = chat.pinned;
                row.muted_until = chat.muted_until;
                if let Err(error) = self.archive.upsert_chat(&row) {
                    log::warn!("could not store chat {id}: {error}");
                    continue;
                }
            }
            if ChatKind::from_id(&id) == ChatKind::Group {
                self.request_group_info(&id, false);
            }
            let count = chat.messages.len();
            let mut batch = Vec::with_capacity(256);
            for message in chat.messages {
                let sender = if message.from_me {
                    self.me()
                } else {
                    message
                        .sender
                        .as_deref()
                        .map(|sender| self.canonical_str(sender))
                        .unwrap_or_else(|| id.clone())
                };
                if let Some(push_name) = message.push_name.as_deref()
                    && !message.from_me
                {
                    self.remember_push_name(&sender, push_name);
                }
                let reactions = message
                    .reactions
                    .into_iter()
                    .map(|(who, from_me, emoji, sent_at)| Reaction {
                        sender: if from_me {
                            self.me()
                        } else {
                            who.as_deref()
                                .map(|who| self.canonical_str(who))
                                .unwrap_or_else(|| id.clone())
                        },
                        from_me,
                        emoji,
                        sent_at,
                    })
                    .collect();
                let quoted = message.quoted.map(|quoted| {
                    let sender = self.canonical_str(&quoted.sender);
                    Quoted {
                        sender_name: self.name_for(&sender),
                        sender,
                        ..quoted
                    }
                });
                let mentions = self.mentions_of(&message.mentions);
                let row = Message {
                    id: message.id,
                    chat: id.clone(),
                    sender,
                    sender_name: if message.from_me {
                        None
                    } else {
                        message.push_name
                    },
                    from_me: message.from_me,
                    timestamp: message.timestamp,
                    content: message.content,
                    status: message.status,
                    delivered_at: None,
                    read_at: None,
                    quoted,
                    reactions,
                    edited: false,
                    mentions,
                    forwarded: message.forwarded,
                    thumbnail: message.thumbnail,
                };
                batch.push((row, message.raw));
                if batch.len() == 256 {
                    self.store_history_batch(&mut batch);
                }
            }
            self.store_history_batch(&mut batch);
            for revoked in chat.revoked {
                let _ = self
                    .archive
                    .set_content(&id, &revoked, &Content::Revoked, false);
            }
            if (metadata || existing.is_none())
                && let Some(snapshot_unread) = chat.unread
            {
                if snapshot_unread == 0 {
                    let _ = self.archive.mark_read_through(&id, chat.last_activity);
                } else {
                    let unread = self
                        .archive
                        .history_unread(&id, snapshot_unread)
                        .unwrap_or(0);
                    let unread = existing
                        .as_ref()
                        .map_or(unread, |existing| existing.unread.max(unread));
                    let _ = self.archive.set_unread(&id, unread);
                }
            }
            filed.push((id, count, chat.more_on_phone));
        }
        for (id, _, _) in &filed {
            self.emit_chat(id);
        }
        filed
    }

    /// Completes pending requests covered by an on-demand history chunk.
    fn answer_older(&mut self, filed: Vec<(ChatId, usize, Option<bool>)>) {
        for (chat, count, more_on_phone) in filed {
            let more = count > 0 && more_on_phone != Some(false);
            let Some((_, (before_time, before_id))) = self.pending_older.remove(&chat) else {
                // Late responses are already archived; tell the app to page again.
                self.emit(Event::OlderFetched { chat, more });
                continue;
            };
            match self
                .archive
                .messages(&chat, Some((before_time, &before_id)), 500)
            {
                Ok(mut messages) => {
                    for message in &mut messages {
                        self.polish(message);
                    }
                    self.emit(Event::Messages {
                        chat: chat.clone(),
                        messages,
                        older: true,
                        complete: false,
                        requested: false,
                    })
                }
                Err(error) => log::warn!("could not read older messages: {error}"),
            }
            self.emit(Event::OlderFetched { chat, more });
        }
    }

    /// Times out unanswered phone-history requests.
    fn expire_older_requests(&mut self) {
        let expired: Vec<ChatId> = self
            .pending_older
            .iter()
            .filter(|(_, (asked, _))| asked.elapsed() > PHONE_PATIENCE)
            .map(|(chat, _)| chat.clone())
            .collect();
        for chat in expired {
            self.pending_older.remove(&chat);
            self.emit(Event::OlderFetched {
                chat: chat.clone(),
                more: true,
            });
            // Report the timeout once per chat; later retries back off silently.
            if self.older_warned.insert(chat) {
                self.emit(Event::Error(
                    "Your phone did not send older messages. Check that it is online".to_owned(),
                ));
            }
        }
    }

    fn fetch_older(&mut self, chat: ChatId) {
        if self.pending_older.contains_key(&chat) {
            return;
        }
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            // Offline requests retry after reconnection; the banner shows state.
            self.emit(Event::OlderFetched { chat, more: true });
            return;
        };
        // Chats without messages request history from the current time.
        let (id, from_me, timestamp) = match self.archive.oldest(&chat) {
            Ok(Some(oldest)) => (oldest.id, oldest.from_me, oldest.timestamp),
            _ => (String::new(), false, crate::util::now()),
        };
        self.pending_older
            .insert(chat.clone(), (Instant::now(), (timestamp, id.clone())));
        let commands = self.commands.clone();
        tokio::spawn(async move {
            if let Err(error) = client
                .fetch_message_history(&jid, &id, from_me, timestamp * 1000, PHONE_BATCH)
                .await
            {
                log::warn!("older messages not requested: {error}");
                let _ = commands.send(Command::OlderFailed {
                    chat: chat.clone(),
                    error: format!("Could not request older messages from your phone: {error}"),
                });
            }
        });
    }

    // --- commands --------------------------------------------------------

    async fn handle_command(&mut self, mut command: Command) {
        // A picker, download or send may finish after its chat was merged.
        // Resolve queued work too, so callbacks cannot recreate the alias.
        match &mut command {
            Command::SendText { chat, .. }
            | Command::Composing { chat, .. }
            | Command::MarkRead { chat, .. }
            | Command::ReadSyncFinished { chat, .. }
            | Command::LoadChat { chat, .. }
            | Command::LoadNewer { chat, .. }
            | Command::LoadWindow { chat, .. }
            | Command::LoadWindowAround { chat, .. }
            | Command::FetchOlder(chat)
            | Command::LoadUntil { chat, .. }
            | Command::EnsureChat { chat, .. }
            | Command::Download { chat, .. }
            | Command::OlderFailed { chat, .. }
            | Command::GroupInfoFailed { chat, .. }
            | Command::EditText { chat, .. }
            | Command::Revoke { chat, .. }
            | Command::DeleteLocal { chat, .. }
            | Command::PickFiles(chat)
            | Command::Picked { chat, .. }
            | Command::SendFiles { chat, .. }
            | Command::SendAttachment { chat, .. }
            | Command::AttachmentPrepared { chat, .. }
            | Command::RetrySend { chat, .. }
            | Command::SendImage { chat, .. }
            | Command::SetMuted(chat, _)
            | Command::SendVoice { chat, .. }
            | Command::SendVoiceFile { chat, .. }
            | Command::SendSticker { chat, .. }
            | Command::SendGif { chat, .. }
            | Command::React { chat, .. }
            | Command::SetArchived(chat, _)
            | Command::SetPinned(chat, _)
            | Command::Sent { chat, .. }
            | Command::RestoreMessage { chat, .. }
            | Command::Downloaded { chat, .. }
            | Command::GroupRecipients { chat, .. }
            | Command::PrepareSend { chat, .. }
            | Command::GroupInfo { chat, .. } => *chat = self.canonical_str(chat),
            Command::MarkPlayed { chat, sender, .. } => {
                *chat = self.canonical_str(chat);
                *sender = self.canonical_str(sender);
            }
            Command::Outbound { chat, row, .. } => {
                *chat = self.canonical_str(chat);
                self.polish(row);
            }
            Command::Forward {
                from_chat, to_chat, ..
            } => {
                *from_chat = self.canonical_str(from_chat);
                *to_chat = self.canonical_str(to_chat);
            }
            Command::FetchAvatar { id, .. }
            | Command::AvatarFetched { id, .. }
            | Command::AvatarFailed { id, .. }
            | Command::SaveContact { id, .. }
            | Command::ContactSaved { id, .. } => *id = self.canonical_str(id),
            _ => {}
        }
        match command {
            Command::SendText {
                chat,
                text,
                quoting,
                mentions,
            } => self.send_text(chat, text, quoting, mentions),
            Command::Forward {
                from_chat,
                message,
                to_chat,
            } => self.forward_message(from_chat, message, to_chat),
            Command::Composing { chat, composing } => {
                let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
                    return;
                };
                tokio::spawn(async move {
                    let result = if composing {
                        client.chatstate().send_composing(&jid).await
                    } else {
                        client.chatstate().send_paused(&jid).await
                    };
                    if let Err(error) = result {
                        log::debug!("chat state not sent: {error}");
                    }
                });
            }
            Command::MarkRead { chat, receipts } => self.mark_read(chat, receipts),
            Command::ReadSyncFinished {
                chat,
                through,
                success,
            } => {
                if success {
                    let _ = self.archive.finish_read_sync(&chat, through);
                    self.read_syncs.remove(&chat);
                    self.pump_read_sync();
                } else {
                    self.read_syncs
                        .insert(chat, Some(Instant::now() + Duration::from_secs(30)));
                }
            }
            Command::LoadChat { chat, before } => self.load_chat(chat, before),
            Command::LoadNewer { chat, after } => self.load_newer(chat, after),
            Command::LoadWindowAround { chat, id } => self.load_window_around(chat, id),
            Command::LoadWindow { chat, before } => self.load_chat_page(chat, before, true),
            Command::FetchOlder(chat) => self.fetch_older(chat),
            Command::LoadUntil { chat, id, before } => self.load_until(chat, id, before),
            Command::SearchMessages { query } => self.search_messages(query),
            Command::SearchChat {
                chat,
                query,
                day,
                request,
            } => {
                let chat = self.canonical_str(&chat);
                let mut truncated = false;
                let result = self
                    .archive
                    .search_chat_messages(&chat, &query, day, 201)
                    .map(|mut messages| {
                        truncated = messages.len() > 200;
                        messages.truncate(200);
                        for message in &mut messages {
                            self.polish(message);
                        }
                        messages
                    })
                    .map_err(|_| "Could not search this chat. Try again.".to_owned());
                self.emit(Event::ChatSearchHits {
                    chat,
                    request,
                    result,
                    truncated,
                });
            }
            Command::EnsureChat { chat, name } => {
                if let Err(error) = self.archive.start_chat(&chat, &name) {
                    log::warn!("could not create the chat: {error}");
                }
            }
            Command::Download { chat, message } => {
                self.download(chat, message);
            }
            Command::FetchAvatar { id, full } => self.fetch_avatar(id, full),
            Command::EditText {
                chat,
                id,
                text,
                mentions,
            } => self.edit_text(chat, id, text, mentions),
            Command::Revoke { chat, id } => self.revoke(chat, id),
            Command::DeleteLocal { chat, id } => {
                if let Ok(true) = self.archive.delete_message(&chat, &id) {
                    self.emit(Event::MessageDeleted {
                        chat: chat.clone(),
                        id,
                    });
                    self.emit_chat(&chat);
                }
            }
            #[cfg(not(target_os = "ios"))]
            Command::PickFiles(chat) => {
                let commands = self.commands.clone();
                tokio::task::spawn_blocking(move || {
                    let paths = rfd::FileDialog::new()
                        .set_title("Send to WhatsApp")
                        .pick_files()
                        .unwrap_or_default();
                    let _ = commands.send(Command::Picked { chat, paths });
                });
            }
            Command::Picked { chat, paths } => self.emit(Event::Picked { chat, paths }),
            #[cfg(target_os = "ios")]
            Command::PickFiles(_) | Command::PickStickerArchive => {
                self.emit(Event::Error(
                    "Use the iPhone's attachment picker".to_owned(),
                ));
            }
            Command::SendFiles {
                chat,
                paths,
                caption,
                mentions,
            } => {
                self.send_files(chat, paths, caption, mentions, None);
            }
            Command::SendAttachment {
                chat,
                path,
                caption,
                mentions,
                request,
            } => {
                self.send_files(chat, vec![path], caption, mentions, Some(request));
            }
            Command::AttachmentPrepared {
                chat,
                request,
                result,
            } => {
                let result = result.and_then(|(mut row, raw)| {
                    self.polish(&mut row);
                    let id = row.id.clone();
                    self.outbound(chat.clone(), *row, raw).map(|()| id)
                });
                let (message, error) = match result {
                    Ok(id) => (Some(id), None),
                    Err(error) => (None, Some(error)),
                };
                self.emit(Event::Attachment {
                    chat,
                    request,
                    message,
                    error,
                });
            }
            Command::RetrySend { chat, id } => self.retry_send(chat, id),
            Command::SendImage {
                chat,
                width,
                height,
                rgba,
                source,
                caption,
                mentions,
            } => {
                let still = image::RgbaImage::from_raw(width, height, rgba);
                self.send_pasted_image(chat, still, source, caption, mentions)
            }
            Command::Outbound { chat, row, raw } => {
                if let Err(error) = self.outbound(chat, *row, raw) {
                    self.emit(Event::Error(error));
                }
            }
            Command::SendSticker { chat, path } => self.send_sticker(chat, path),
            Command::SaveSticker { path } => match self.save_sticker(&path) {
                Ok(()) => self.emit_stickers(),
                Err(error) => self.emit(Event::Error(format!("Could not save sticker: {error}"))),
            },
            Command::ForgetSticker { path } => {
                // Restrict deletion to files in the saved-sticker directory.
                if path.starts_with(self.dirs.saved_sticker_dir())
                    && std::fs::remove_file(&path).is_ok()
                {
                    self.emit_stickers();
                }
            }
            Command::ImportStickerUrl { url } => {
                let commands = self.commands.clone();
                let packs = self.packs_dir();
                tokio::task::spawn_blocking(move || {
                    let result =
                        import_guarded(|| super::sticker_import::import_signal_pack(&url, &packs));
                    let _ = commands.send(Command::StickerPackImported { result });
                });
            }
            Command::ImportStickerArchive { path } => {
                let commands = self.commands.clone();
                let packs = self.packs_dir();
                tokio::task::spawn_blocking(move || {
                    let result =
                        import_guarded(|| super::sticker_import::import_archive(&path, &packs));
                    let _ = commands.send(Command::StickerPackImported { result });
                });
            }
            #[cfg(not(target_os = "ios"))]
            Command::PickStickerArchive => {
                let commands = self.commands.clone();
                let packs = self.packs_dir();
                tokio::task::spawn_blocking(move || {
                    let result = match rfd::FileDialog::new()
                        .set_title("Add a sticker pack")
                        .add_filter("Sticker packs", &["wastickers", "zip"])
                        .pick_file()
                    {
                        Some(path) => {
                            import_guarded(|| super::sticker_import::import_archive(&path, &packs))
                        }
                        // Ignore file-picker cancellation.
                        None => Err(String::new()),
                    };
                    let _ = commands.send(Command::StickerPackImported { result });
                });
            }
            Command::SaveContact {
                id,
                full_name,
                first_name,
                to_phone,
            } => {
                let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&id)) else {
                    self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
                    return;
                };
                let commands = self.commands.clone();
                tokio::spawn(async move {
                    let error = client
                        .chat_actions()
                        .save_contact(&jid, Some(full_name.clone()), first_name, to_phone)
                        .await
                        .err()
                        .map(|error| error.to_string());
                    let _ = commands.send(Command::ContactSaved {
                        id,
                        name: full_name,
                        error,
                    });
                });
            }
            Command::ContactSaved { id, name, error } => {
                if let Some(error) = error {
                    self.emit(Event::Error(format!("Could not save contact: {error}")));
                    return;
                }
                let contact = Contact {
                    id: id.clone(),
                    full_name: Some(name.clone()),
                    push_name: None,
                };
                if let Err(error) = self.archive.upsert_contact(&contact) {
                    log::warn!("could not store the contact: {error}");
                }
                // Preserve the stored push name during contact updates.
                let stored = self.archive.contact(&id).ok().flatten().unwrap_or(contact);
                self.emit(Event::Contacts(vec![stored]));
                self.emit(Event::Info(format!("Added {name} to contacts")));
                self.emit_chat(&id);
            }
            Command::NewContact {
                phone,
                full_name,
                first_name,
                to_phone,
            } => {
                let Some(client) = self.client.clone() else {
                    self.emit(Event::ContactFailed("Not connected to WhatsApp".to_owned()));
                    return;
                };
                let commands = self.commands.clone();
                let jid = Jid::pn(&phone);
                tokio::spawn(async move {
                    // Use WhatsApp's registration check before opening the chat.
                    let registered = match client.contacts().is_on_whatsapp(&[jid]).await {
                        Ok(results) => results.iter().any(|result| result.is_registered),
                        Err(error) => {
                            log::debug!("number check failed, trusting the number: {error}");
                            true
                        }
                    };
                    let _ = commands.send(Command::ContactChecked {
                        phone,
                        full_name,
                        first_name,
                        to_phone,
                        registered,
                    });
                });
            }
            Command::ContactChecked {
                phone,
                full_name,
                first_name,
                to_phone,
                registered,
            } => {
                if !registered {
                    self.emit(Event::ContactFailed(format!(
                        "{} is not on WhatsApp",
                        crate::util::phone(&phone)
                    )));
                    return;
                }
                let id = format!("{phone}@s.whatsapp.net");
                if let Some(full_name) = full_name.clone() {
                    let _ = self.commands.send(Command::SaveContact {
                        id: id.clone(),
                        full_name,
                        first_name,
                        to_phone,
                    });
                }
                self.emit(Event::ContactReady {
                    id,
                    name: full_name,
                });
            }
            Command::StickerPackImported { result } => {
                let error = match result {
                    Ok(name) => {
                        self.emit_stickers();
                        self.emit(Event::Info(format!("Added sticker pack \"{name}\"")));
                        None
                    }
                    Err(error) if error.is_empty() => {
                        self.emit_stickers();
                        None
                    }
                    Err(error) => Some(format!("Could not add sticker pack: {error}")),
                };
                self.emit(Event::StickerImportFinished { error });
            }
            Command::DeleteStickerPack { dir } => {
                let root = self.packs_dir();
                if dir.starts_with(&root) && dir != root && std::fs::remove_dir_all(&dir).is_ok() {
                    self.emit_stickers();
                }
            }
            Command::SendVoice {
                chat,
                samples,
                quoting,
            } => self.send_voice(chat, VoiceSource::Samples(samples), quoting, None),
            Command::SendVoiceFile {
                chat,
                path,
                quoting,
                request,
            } => {
                self.send_voice(chat, VoiceSource::File(path), quoting, Some(request));
            }
            Command::MarkPlayed {
                chat,
                message,
                sender,
                receipts,
            } => {
                if receipts {
                    self.mark_played(chat, message, sender);
                }
            }
            Command::SendGif { chat, gif } => self.send_gif(chat, gif),
            Command::SearchGifs { query, key } => {
                let commands = self.commands.clone();
                let dir = self.dirs.cache.join("gifs");
                tokio::task::spawn_blocking(move || {
                    let results = search_gifs(&query, &key, &dir);
                    let _ = commands.send(Command::GifResults { query, results });
                });
            }
            Command::ReceiptsPrivacy { disabled } => {
                self.emit(Event::ReceiptsPrivacy { disabled });
            }
            Command::CheckForUpdates => {
                let events = self.events.clone();
                let waker = self.waker.clone();
                tokio::task::spawn_blocking(move || match crate::updates::newer_release() {
                    Ok(Some(release)) => {
                        let _ = events.send(Event::UpdateAvailable {
                            version: release.version,
                            url: release.url,
                        });
                        waker.wake();
                    }
                    Ok(None) => log::debug!("this is the newest release"),
                    Err(error) => {
                        log::debug!("could not check for a newer release: {error:#}")
                    }
                });
            }
            Command::FetchTikTok {
                link,
                video,
                background,
            } => {
                let events = self.events.clone();
                let waker = self.waker.clone();
                let site = crate::tiktok::Site::of(&link);
                let dir = self.dirs.cache.join(site.folder());
                tokio::task::spawn_blocking(move || {
                    let result = if background {
                        crate::tiktok::fetch_background(&link, &dir, video)
                    } else {
                        crate::tiktok::fetch(&link, &dir, video)
                    };
                    if let Err(error) = &result {
                        log::debug!("{} fetch failed: {error}", site.name());
                    }
                    let _ = events.send(Event::TikTok {
                        link,
                        video,
                        result,
                    });
                    waker.wake();
                });
            }
            Command::GifResults { query, results } => {
                self.emit(Event::Gifs { query, results });
            }
            Command::RecentStickers => {
                self.stickers_requested = true;
                self.sticker_cursor = None;
                self.sticker_failed.clear();
                self.sticker_download_failed.clear();
                self.fetch_missing_stickers();
                self.emit_stickers();
            }
            Command::MediaMeasured { bytes } => {
                if self.media_budget.measured(bytes) {
                    self.prune_media();
                }
            }
            Command::MediaPruned { removed, bytes } => {
                if !removed.is_empty() {
                    log::info!(
                        "removed {} older received attachments to stay within storage",
                        removed.len()
                    );
                }
                for (chat, id, path) in removed {
                    // A merge may have moved the row meanwhile.
                    let chat = self.canonical_str(&chat);
                    // Never clear a replacement download or a merged own row.
                    if let Ok(Some(mut row)) = self.archive.message(&chat, &id)
                        && !row.from_me
                        && let Some(media) = row.content.media_mut()
                        && media.path.as_ref() == Some(&path)
                        && matches!(path.try_exists(), Ok(false))
                    {
                        media.path = None;
                        if let Ok(true) =
                            self.archive
                                .set_content(&chat, &id, &row.content, row.edited)
                        {
                            self.polish_mentions(&mut row);
                            self.emit(Event::MessageUpdated(Box::new(row)));
                        }
                    }
                }
                self.media_budget.pruned(bytes);
            }
            Command::StickerFetched { hash, result } => {
                self.sticker_fetches.remove(&hash);
                match result {
                    Ok(path) => {
                        if let Err(error) = self.archive.set_sticker_path(&hash, &path) {
                            log::warn!("could not file a sticker: {error}");
                            self.sticker_failed.insert(hash);
                        }
                    }
                    Err(error) if sticker_pace::rate_limited(&error) => {
                        self.sticker_pace.limited(Instant::now());
                    }
                    Err(_) => {
                        self.sticker_failed.insert(hash);
                    }
                }
                self.fetch_missing_stickers();
                self.emit_stickers();
            }
            Command::MeInfo { about } => {
                self.me_about = about;
                match &self.me_about {
                    Some(about) => {
                        let _ = self.archive.set_meta("me_about", about);
                    }
                    None => {
                        let _ = self.archive.set_meta("me_about", "");
                    }
                }
                self.emit(Event::Me {
                    id: self.me(),
                    name: self.me_name.clone(),
                    about: self.me_about.clone(),
                });
            }
            Command::React {
                chat,
                message,
                emoji,
            } => self.react(chat, message, emoji),
            Command::SetArchived(chat, archived) => {
                let _ = self.archive.set_archived(&chat, archived);
                self.emit_chat(&chat);
                self.tell_phone(&chat, move |client, jid| async move {
                    if archived {
                        client.chat_actions().archive_chat(&jid, None).await
                    } else {
                        client.chat_actions().unarchive_chat(&jid, None).await
                    }
                    .map_err(|error| error.to_string())
                });
            }
            Command::SetPinned(chat, pinned) => {
                let _ = self.archive.set_pinned(&chat, pinned);
                self.emit_chat(&chat);
                self.tell_phone(&chat, move |client, jid| async move {
                    if pinned {
                        client.chat_actions().pin_chat(&jid).await
                    } else {
                        client.chat_actions().unpin_chat(&jid).await
                    }
                    .map_err(|error| error.to_string())
                });
            }
            Command::SetMuted(chat, until) => {
                let _ = self.archive.set_muted(&chat, until);
                self.emit_chat(&chat);
                self.tell_phone(&chat, move |client, jid| async move {
                    match until {
                        None => client.chat_actions().unmute_chat(&jid).await,
                        Some(0) => client.chat_actions().mute_chat(&jid).await,
                        Some(seconds) => {
                            client
                                .chat_actions()
                                .mute_chat_until(&jid, seconds * 1000)
                                .await
                        }
                    }
                    .map_err(|error| error.to_string())
                });
            }
            Command::PairWithPhone(phone) => {
                let Some(client) = self.client.clone() else {
                    self.emit(Event::Error("Not connected to WhatsApp yet".to_owned()));
                    return;
                };
                self.pairing_phone = Some(phone.clone());
                self.pair_code = None;
                let status = self.unlinked();
                self.set_status(status);
                let commands = self.commands.clone();
                let generation = self.bot_generation;
                tokio::spawn(async move {
                    let result = client
                        .pair_with_code(PairCodeOptions {
                            phone_number: phone,
                            ..Default::default()
                        })
                        .await
                        .map_err(|error| error.to_string());
                    let _ = commands.send(Command::PairCode { generation, result });
                });
            }
            Command::PairCode { generation, .. } if generation != self.bot_generation => {}
            Command::PairCode { result, .. } => match result {
                Ok(code) => {
                    self.pair_code = Some(code);
                    let status = self.unlinked();
                    self.set_status(status);
                }
                Err(error) => {
                    self.pairing_phone = None;
                    self.emit(Event::Error(format!(
                        "Could not link by phone number: {error}"
                    )));
                    let status = self.unlinked();
                    self.set_status(status);
                }
            },
            Command::Unlink => {
                if let Some(client) = self.client.clone() {
                    client.logout().await;
                } else {
                    self.on_logged_out().await;
                }
            }
            Command::Presence { available } => {
                self.presence_hidden = !available;
                // Before the connection this only decides what it announces;
                // afterwards it corrects whatever was announced.
                if self.status == LinkStatus::Connected
                    && let Some(client) = self.client.clone()
                {
                    tokio::spawn(async move {
                        let presence = client.presence();
                        let result = if available {
                            presence.set_available().await
                        } else {
                            presence.set_unavailable().await
                        };
                        if let Err(error) = result {
                            log::debug!("presence not changed: {error}");
                        }
                    });
                }
            }
            Command::Reconnect => {
                if self
                    .client
                    .as_ref()
                    .is_none_or(|client| client.shutdown_signal().is_fired())
                    || matches!(
                        self.status,
                        LinkStatus::Unlinked {
                            qr: None,
                            pair_code: None,
                            pairing_phone: None
                        }
                    )
                {
                    self.restart_bot().await;
                } else if let Some(client) = self.client.clone() {
                    tokio::spawn(async move { client.reconnect_immediately().await });
                }
            }
            Command::RestartPairing { generation } => {
                if generation == self.bot_generation
                    && matches!(self.status, LinkStatus::Unlinked { .. })
                    && !self
                        .client
                        .as_ref()
                        .is_some_and(|client| client.is_logged_in())
                {
                    self.restart_bot().await;
                }
            }
            Command::Shutdown => {}
            Command::OlderFailed { chat, error } => {
                self.pending_older.remove(&chat);
                self.emit(Event::OlderFetched { chat, more: true });
                self.emit(Event::Error(error));
            }
            Command::GroupInfoFailed { chat, permanent } => {
                self.handle_failed_group(chat, permanent);
            }
            Command::PresenceFailed { chat, generation } => {
                if generation == self.bot_generation {
                    self.presence_subscribed.remove(&chat);
                }
            }
            Command::RestoreMessage {
                chat,
                id,
                previous,
                applied,
                error,
            } => {
                // Only undo our own optimistic change, never a newer one.
                let ours = applied != Content::Revoked
                    || self.local_revokes.remove(&(chat.clone(), id.clone()));
                let unchanged = ours
                    && matches!(
                        self.archive.message(&chat, &id),
                        Ok(Some(current)) if current.content == applied
                    );
                if unchanged
                    && self
                        .archive
                        .restore_content(&chat, &id, &previous)
                        .unwrap_or(false)
                {
                    self.emit_message(&chat, &id);
                    self.emit_chat(&chat);
                }
                self.emit(Event::Error(error));
            }
            Command::Sent { chat, id, error } => {
                if id.is_empty() {
                    // This is a command failure, not a failed message send.
                    if let Some(error) = error {
                        self.emit(Event::Error(error));
                    }
                    return;
                }
                let status = match &error {
                    Some(_) => Delivery::Failed,
                    None => Delivery::Sent,
                };
                let _ = self
                    .archive
                    .set_status(&chat, &id, status, crate::util::now());
                self.emit_message(&chat, &id);
                self.emit_chat(&chat);
                if let Some(error) = error {
                    self.emit(Event::Error(format!("Message not sent: {error}")));
                }
            }
            Command::Downloaded {
                chat,
                id,
                token,
                result,
            } => {
                if !self.downloads.finish(&chat, &id, token, result.is_ok()) {
                    return;
                }
                if let Ok(path) = &result {
                    let _ = self.archive.set_media_path(&chat, &id, path);
                    let size = std::fs::metadata(path).map_or(0, |meta| meta.len());
                    if self.media_budget.added(size) {
                        self.prune_media();
                    }
                }
                let for_picker = self.sticker_downloads.remove(&(chat.clone(), id.clone()));
                if for_picker && let Err(error) = &result {
                    if sticker_pace::rate_limited(error) {
                        self.sticker_pace.limited(Instant::now());
                        self.sticker_cursor = None;
                    } else if error == downloads::EXPIRED_NOTICE {
                        self.sticker_download_expired
                            .insert((chat.clone(), id.clone()));
                    } else {
                        self.sticker_download_failed
                            .insert((chat.clone(), id.clone()));
                    }
                }
                self.emit(Event::Media {
                    chat,
                    message: id,
                    result,
                });
                if for_picker {
                    self.fetch_missing_stickers();
                    self.emit_stickers();
                }
            }
            Command::AvatarFetched {
                id,
                full,
                path,
                changed,
            } => {
                self.pending_avatars.remove(&(id.clone(), full));
                if path.is_some() && !changed {
                    // The refresh found the same picture, already shown from
                    // disk; announcing it again would only reload the image.
                    return;
                }
                if path.is_none() {
                    // A successful lookup with no picture is different from a
                    // failed refresh. Persist that removal so a cold launch
                    // cannot restore an obsolete portrait from disk.
                    let file = self.avatar_file(&id, full);
                    if let Some(parent) = file.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if std::fs::write(&file, []).is_err() {
                        let _ = std::fs::remove_file(file);
                    }
                }
                self.emit(Event::Avatar { id, full, path })
            }
            Command::AvatarFailed { id, full, attempts } => {
                // Keep the last local picture, even after giving up a refresh.
                // Carry the count across in-flight requests rather than resetting
                // it whenever retry_avatars removes a queued attempt.
                // After the third failure the key stays as given up: the tick
                // no longer asks, but the next connection re-arms it.
                let retry = if attempts < 3 {
                    AvatarRetry::Pending(attempts)
                } else {
                    AvatarRetry::GaveUp
                };
                self.pending_avatars.insert((id, full), retry);
            }
            Command::PrepareSend {
                chat,
                id,
                generation,
                raw,
                previous_timer,
                group_timer,
                retry,
                prepared,
            } => {
                let result = if generation != self.bot_generation {
                    Err("The connection changed. Retry the message.".to_owned())
                } else {
                    self.prepare_send(&chat, &id, &raw, previous_timer, group_timer, retry)
                };
                let _ = prepared.send(result);
            }
            Command::GroupRecipients {
                chat,
                id,
                recipients,
                lids,
                stored,
            } => {
                for (lid, pn) in lids {
                    self.learn_lid(&lid, &pn);
                }
                let saved = self.save_group_recipients(&chat, &id, &recipients);
                let _ = stored.send(saved);
            }
            Command::GroupInfo {
                chat,
                name,
                participants,
                admins,
                read_only,
            } => {
                self.group_info_tries.remove(&chat);
                let _ =
                    self.archive
                        .set_group_info(&chat, name.as_deref(), &participants, read_only);
                self.emit_chat(&chat);
                self.settle_admin_revokes(&chat, &admins);
            }
        }
    }

    /// Save the same audience the protocol library uses to encrypt the send.
    fn save_group_recipients(&self, chat: &str, id: &str, recipients: &[String]) -> bool {
        let recipients: Vec<_> = recipients
            .iter()
            .map(|id| self.canonical_str(id))
            .filter(|id| !self.is_me(id))
            .collect();
        match self
            .archive
            .snapshot_group_recipients(chat, id, &recipients)
        {
            Ok(()) => true,
            Err(error) => {
                log::warn!("could not save the group message audience: {error}");
                false
            }
        }
    }

    fn send_text(
        &mut self,
        chat: ChatId,
        text: String,
        quoting: Option<String>,
        mentions: Vec<String>,
    ) {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let mut quoted_row = None;
        let context = quoting.as_deref().and_then(|id| {
            let raw = self.archive.raw(&chat, id).ok().flatten()?;
            let quoted = wa::Message::decode_from_slice(&raw).ok()?;
            let row = self.archive.message(&chat, id).ok().flatten()?;
            let sender = Self::jid_of(&row.sender).unwrap_or_else(|| jid.clone());
            let context = whatsapp_rust::wacore::proto_helpers::build_quote_context_with_info(
                row.id.clone(),
                &sender,
                &jid,
                &jid,
                &quoted,
            );
            quoted_row = Some(row);
            Some(context)
        });
        let message = outgoing_text(text.clone(), context, &mentions);
        let mentions = self.mentions_of(&mentions);
        let id = client.generate_message_id();
        let row = Message {
            id: id.clone(),
            chat: chat.clone(),
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp: crate::util::now(),
            content: Content::text(text),
            status: Delivery::Pending,
            delivered_at: None,
            read_at: None,
            quoted: quoted_row.map(|row| Quoted {
                mentions: row.mentions.clone(),
                id: row.id,
                sender_name: if row.from_me {
                    Some("You".to_owned())
                } else {
                    row.sender_name
                        .clone()
                        .or_else(|| self.name_for(&row.sender))
                },
                sender: row.sender,
                summary: row.content.summary(),
            }),
            reactions: Vec::new(),
            edited: false,
            mentions,
            forwarded: false,
            thumbnail: None,
        };
        self.store_message(row, Some(message.encode_to_vec()), None);
        self.queue_send(client, chat, jid, id, message, false);
    }

    fn forward_message(&mut self, from_chat: ChatId, message_id: String, to_chat: ChatId) {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&to_chat)) else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let Ok(Some(mut source)) = self.archive.message(&from_chat, &message_id) else {
            self.emit(Event::Error(
                "This message is not stored on this computer".to_owned(),
            ));
            return;
        };
        if matches!(
            source.content,
            Content::Revoked | Content::ViewOnce { .. } | Content::Unsupported { .. }
        ) {
            self.emit(Event::Error("This message cannot be forwarded".to_owned()));
            return;
        }
        let Ok(Some(raw)) = self.archive.raw(&from_chat, &message_id) else {
            self.emit(Event::Error(
                "The original message data is not available to forward".to_owned(),
            ));
            return;
        };
        let Ok(original) = wa::Message::decode_from_slice(&raw) else {
            self.emit(Event::Error(
                "The original message data could not be read".to_owned(),
            ));
            return;
        };
        // whatsapp-rust owns the forwarding rules: unwrap transient wrappers,
        // strip quote chains and secrets, and retain reusable media metadata.
        let mut message = original.get_base_message().prepare_for_forward();
        // Clear the source policy before archiving: if the metadata query fails,
        // retry must not mistake it for a timer prepared for this destination.
        disappearing::clear_timer(&mut message);
        let id = client.generate_message_id();
        let mentions = self.mentions_of(&mentioned_of(&message));
        let thumbnail = thumbnail_of(&message).or_else(|| source.thumbnail.clone());
        // Protect the file from a concurrent prune before the outgoing
        // reference becomes visible to future archive snapshots.
        if self.media_budget.bounded() {
            self.repair_media_path(&mut source);
        }
        let row = forwarded_row(
            source,
            to_chat.clone(),
            self.me(),
            id.clone(),
            crate::util::now(),
            mentions,
            thumbnail,
        );
        self.store_message(row, Some(message.encode_to_vec()), None);
        self.queue_send(client, to_chat, jid, id, message, false);
    }

    fn mark_read(&mut self, chat: ChatId, receipts: bool) {
        let Ok(Some(row)) = self.archive.chat(&chat) else {
            return;
        };
        // Collect before advancing the archive's read position.
        let ids = if receipts {
            self.archive
                .unread_incoming(&chat, row.unread)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let _ = self.archive.mark_read(&chat);
        self.emit_chat(&chat);
        if row.unread == 0 {
            return;
        }
        let _ = self.archive.queue_read_sync(&chat);
        self.pump_read_sync();
        self.send_read_receipts(chat, ids);
    }

    fn pump_read_sync(&mut self) {
        if !matches!(self.status, LinkStatus::Connected) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        for (chat, through) in self.archive.pending_reads().unwrap_or_default() {
            if self
                .read_syncs
                .get(&chat)
                .is_some_and(|retry| retry.is_none_or(|retry| retry > Instant::now()))
            {
                continue;
            }
            let Some(jid) = Self::jid_of(&chat) else {
                continue;
            };
            self.read_syncs.insert(chat.clone(), None);
            let client = client.clone();
            let commands = self.commands.clone();
            tokio::spawn(async move {
                // This update is private to our devices, even with blue ticks
                // disabled. Keep the original position when retrying offline
                // reads, not the latest message received since the local read.
                let range = whatsapp_rust::message_range(through, None, Vec::new());
                let result = client
                    .chat_actions()
                    .mark_chat_as_read(&jid, true, Some(range))
                    .await;
                if let Err(error) = &result {
                    log::debug!("chat read state not synced: {error}");
                }
                let _ = commands.send(Command::ReadSyncFinished {
                    chat,
                    through,
                    success: result.is_ok(),
                });
            });
        }
    }

    fn send_read_receipts(&self, chat: ChatId, ids: Vec<(String, String)>) {
        if ids.is_empty() {
            return;
        }
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            return;
        };
        let is_group = jid.is_group();
        let mut by_sender: HashMap<Option<String>, Vec<String>> = HashMap::new();
        for (id, sender) in ids {
            by_sender
                .entry(is_group.then_some(sender))
                .or_default()
                .push(id);
        }
        let commands = self.commands.clone();
        tokio::spawn(async move {
            if !receipts_allowed(&client, &jid, &commands).await {
                return;
            }
            for (sender, ids) in by_sender {
                let sender = sender.and_then(|sender| sender.parse::<Jid>().ok());
                let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
                if let Err(error) = client.mark_as_read(&jid, sender.as_ref(), &ids).await {
                    log::debug!("read receipt not sent: {error}");
                }
            }
        });
    }

    /// Older builds saved incoming edits without their updated mention metadata.
    /// Recover missing text/caption tokens only when we already know the person,
    /// leaving the original token and archive untouched for later identity updates.
    fn polish_mentions(&self, message: &mut Message) {
        for mention in &mut message.mentions {
            mention.id = self.canonical_str(&mention.id);
        }
        if !message.edited {
            return;
        }
        let text = match &message.content {
            Content::Text { text, .. } => text.as_str(),
            Content::Image { caption, .. }
            | Content::Video { caption, .. }
            | Content::Document { caption, .. } => caption.as_deref().unwrap_or_default(),
            _ => return,
        };
        for (at, _) in text.match_indices('@') {
            // Do not infer tags inside email addresses, URLs or longer words.
            if text[..at]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_whitespace() && !"([{>\"'*_~".contains(c))
            {
                continue;
            }
            let after = &text[at + 1..];
            let digits = after.bytes().take_while(u8::is_ascii_digit).count();
            let user = &after[..digits];
            let suffix = &after[digits..];
            let boundary = suffix.chars().next().is_none_or(|c| {
                c.is_whitespace()
                    || ")]},;:!?\"'*_~".contains(c)
                    || (c == '.' && suffix[1..].chars().next().is_none_or(char::is_whitespace))
            });
            if digits < 5
                || !boundary
                || message.mentions.iter().any(|mention| mention.user == user)
            {
                continue;
            }
            let lid = format!("{user}@lid");
            let pn = format!("{user}@s.whatsapp.net");
            let id = if self.lid_to_pn.contains_key(user)
                || self.is_me(&lid)
                || self.contacts.contains_key(&lid)
            {
                self.canonical_str(&lid)
            } else if self.is_me(&pn) || self.contacts.contains_key(&pn) {
                self.canonical_str(&pn)
            } else {
                continue;
            };
            message.mentions.push(MentionRef {
                user: user.to_owned(),
                id,
            });
        }
    }

    /// Refreshes stored identities, mentions and local media before UI delivery.
    fn polish(&self, message: &mut Message) {
        self.repair_media_path(message);
        message.chat = self.canonical_str(&message.chat);
        message.sender = self.canonical_str(&message.sender);
        for reaction in &mut message.reactions {
            reaction.sender = self.canonical_str(&reaction.sender);
        }
        if let Some(quoted) = message.quoted.as_mut() {
            let sender = self.canonical_str(&quoted.sender);
            if sender != quoted.sender || quoted.sender_name.is_none() {
                quoted.sender_name = self.name_for(&sender);
                quoted.sender = sender;
            }
            quoted.summary = self.pn_tokens(&quoted.summary);
            for mention in &mut quoted.mentions {
                mention.id = self.canonical_str(&mention.id);
            }
            if quoted.mentions.is_empty() {
                quoted.mentions = self.mention_tokens(&quoted.summary);
            }
        }
        self.polish_mentions(message);
    }

    fn load_chat(&mut self, chat: ChatId, before: Option<super::PageKey>) {
        self.load_chat_page(chat, before, false);
    }

    fn load_chat_page(&mut self, chat: ChatId, before: Option<super::PageKey>, window: bool) {
        let boundary = before.as_ref().map(|(time, id)| (*time, id.as_str()));
        let result = if window {
            self.archive.message_window(&chat, boundary, PAGE + 1)
        } else {
            self.archive.messages(&chat, boundary, PAGE + 1)
        };
        match result {
            Ok(mut messages) => {
                let complete = messages.len() <= PAGE;
                if !complete {
                    messages.remove(0);
                }
                for message in &mut messages {
                    self.polish(message);
                }
                self.emit(Event::Messages {
                    chat: chat.clone(),
                    messages,
                    older: before.is_some(),
                    complete,
                    requested: true,
                });
            }
            Err(error) => self.emit(Event::ChatLoadFailed {
                chat: chat.clone(),
                initial: before.is_none(),
                error: format!("Could not read the chat: {error}"),
            }),
        }
        if before.is_none() && ChatKind::from_id(&chat) == ChatKind::Group {
            // Force group metadata when opening a group.
            self.request_group_info(&chat, false);
        }
        if before.is_none() && ChatKind::from_id(&chat) == ChatKind::Direct && chat != self.me() {
            self.presence_wanted = Some(chat.clone());
            self.subscribe_presence(&chat);
        }
    }

    /// Subscribes to a direct chat's presence once per connected client.
    /// whatsapp-rust renews only subscriptions it sent, so one asked for while
    /// connecting, or that failed, is sent again on the next connection.
    fn subscribe_presence(&mut self, chat: &ChatId) {
        if !matches!(self.status, LinkStatus::Connected) || self.presence_subscribed.contains(chat)
        {
            return;
        }
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(chat)) else {
            return;
        };
        self.presence_subscribed.insert(chat.clone());
        let chat = chat.clone();
        let generation = self.bot_generation;
        let commands = self.commands.clone();
        tokio::spawn(async move {
            if let Err(error) = client.presence().subscribe(jid).await {
                log::debug!("presence not subscribed: {error}");
                let _ = commands.send(Command::PresenceFailed { chat, generation });
            }
        });
    }

    fn load_window_around(&self, chat: ChatId, id: String) {
        let result = (|| -> rusqlite::Result<_> {
            let Some(target) = self.archive.message(&chat, &id)? else {
                return Ok(None);
            };
            let boundary = (target.timestamp, target.id.as_str());
            let mut older = self
                .archive
                .message_window(&chat, Some(boundary), PAGE + 1)?;
            let older_complete = older.len() <= PAGE;
            if !older_complete {
                older.remove(0);
            }
            let mut newer = self.archive.messages_after(&chat, boundary, PAGE + 1)?;
            let newer_complete = newer.len() <= PAGE;
            newer.truncate(PAGE);
            older.push(target);
            older.extend(newer);
            for message in &mut older {
                self.polish(message);
            }
            Ok(Some((older, older_complete, newer_complete)))
        })();
        match result {
            Ok(Some((messages, older_complete, newer_complete))) => {
                self.emit(Event::WindowAround {
                    chat,
                    messages,
                    older_complete,
                    newer_complete,
                })
            }
            Ok(None) => self.emit(Event::ChatLoadFailed {
                chat,
                initial: false,
                error: "That message is not in the downloaded history yet".to_owned(),
            }),
            Err(error) => self.emit(Event::ChatLoadFailed {
                chat,
                initial: false,
                error: format!("Could not read the chat: {error}"),
            }),
        }
    }

    fn load_newer(&self, chat: ChatId, after: super::PageKey) {
        match self
            .archive
            .messages_after(&chat, (after.0, &after.1), PAGE + 1)
        {
            Ok(mut messages) => {
                let complete = messages.len() <= PAGE;
                messages.truncate(PAGE);
                for message in &mut messages {
                    self.polish(message);
                }
                self.emit(Event::NewerMessages {
                    chat,
                    messages,
                    complete,
                });
            }
            Err(error) => self.emit(Event::ChatLoadFailed {
                chat,
                initial: false,
                error: format!("Could not read the chat: {error}"),
            }),
        }
    }

    fn download(&mut self, chat: ChatId, id: String) -> bool {
        let Some(client) = self.client.clone() else {
            self.emit(Event::Media {
                chat,
                message: id,
                result: Err("Not connected to WhatsApp".to_owned()),
            });
            return false;
        };
        let raw = self.archive.raw(&chat, &id).ok().flatten();
        let Some(message) = raw.and_then(|raw| wa::Message::decode_from_slice(&raw).ok()) else {
            self.emit(Event::Media {
                chat,
                message: id,
                result: Err("Attachment download keys are missing".to_owned()),
            });
            return false;
        };
        let base = message.get_base_message().clone();
        let (downloadable, mime, file_name): (Box<dyn Downloadable>, String, Option<String>) =
            if let Some(image) = base.image_message.as_option() {
                (
                    Box::new(image.clone()),
                    image.mimetype.clone().unwrap_or_default(),
                    None,
                )
            } else if let Some(video) = base
                .video_message
                .as_option()
                .or(base.ptv_message.as_option())
            {
                (
                    Box::new(video.clone()),
                    video.mimetype.clone().unwrap_or_default(),
                    None,
                )
            } else if let Some(audio) = base.audio_message.as_option() {
                (
                    Box::new(audio.clone()),
                    audio.mimetype.clone().unwrap_or_default(),
                    None,
                )
            } else if let Some(document) = base.document_message.as_option() {
                (
                    Box::new(document.clone()),
                    document.mimetype.clone().unwrap_or_default(),
                    document.file_name.clone(),
                )
            } else if let Some(sticker) = base.sticker_message.as_option() {
                (
                    Box::new(sticker.clone()),
                    sticker.mimetype.clone().unwrap_or_default(),
                    None,
                )
            } else {
                self.emit(Event::Media {
                    chat,
                    message: id,
                    result: Err("This message has no downloadable file".to_owned()),
                });
                return false;
            };
        // Keep metadata needed for one media re-upload request and retry.
        let media_key = base
            .image_message
            .as_option()
            .and_then(|media| media.media_key.clone())
            .or_else(|| {
                base.video_message
                    .as_option()
                    .or(base.ptv_message.as_option())
                    .and_then(|media| media.media_key.clone())
            })
            .or_else(|| {
                base.audio_message
                    .as_option()
                    .and_then(|media| media.media_key.clone())
            })
            .or_else(|| {
                base.document_message
                    .as_option()
                    .and_then(|media| media.media_key.clone())
            })
            .or_else(|| {
                base.sticker_message
                    .as_option()
                    .and_then(|media| media.media_key.clone())
            })
            .unwrap_or_default();
        let jid = Self::jid_of(&chat);
        let row = self.archive.message(&chat, &id).ok().flatten();
        let is_from_me = row.as_ref().is_some_and(|row| row.from_me);
        let participant = match (&jid, &row) {
            (Some(jid), Some(row)) if jid.is_group() => Self::jid_of(&row.sender),
            _ => None,
        };
        let token = match self.downloads.admit(&chat, &id) {
            Ok(Some(token)) => token,
            Ok(None) => return true,
            Err(()) => {
                self.emit(Event::Media {
                    chat,
                    message: id,
                    result: Err("Download queue is full. Tap to retry.".into()),
                });
                return false;
            }
        };
        let slots = self.downloads.slots.clone();
        let mut fresh_base = base;
        let mut refreshed = move |direct: String| -> Option<Box<dyn Downloadable>> {
            if let Some(media) = fresh_base.image_message.as_option_mut() {
                media.direct_path = Some(direct);
                media.url = None;
                return Some(Box::new(media.clone()));
            }
            if let Some(media) = fresh_base
                .video_message
                .as_option_mut()
                .or(fresh_base.ptv_message.as_option_mut())
            {
                media.direct_path = Some(direct);
                media.url = None;
                return Some(Box::new(media.clone()));
            }
            if let Some(media) = fresh_base.audio_message.as_option_mut() {
                media.direct_path = Some(direct);
                media.url = None;
                return Some(Box::new(media.clone()));
            }
            if let Some(media) = fresh_base.document_message.as_option_mut() {
                media.direct_path = Some(direct);
                media.url = None;
                return Some(Box::new(media.clone()));
            }
            if let Some(media) = fresh_base.sticker_message.as_option_mut() {
                media.direct_path = Some(direct);
                media.url = None;
                return Some(Box::new(media.clone()));
            }
            None
        };
        let dir = self.dirs.media_cache_dir();
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let _permit = slots
                .acquire_owned()
                .await
                .expect("download budget stays open");
            let path = media_path(&dir, &chat, &id, &mime, file_name.as_deref());
            let result = match downloads::to_file_classified(&client, &*downloadable, &path).await {
                Ok(path) => Ok(path),
                Err(failure) => {
                    let reuploadable = failure.expired && !media_key.is_empty();
                    let text = failure.into_text();
                    match (&jid, reuploadable) {
                        (Some(jid), true) => {
                            // Ask the phone to re-upload expired media, then retry once.
                            let request = MediaReuploadRequest {
                                msg_id: &id,
                                chat_jid: jid,
                                media_key: &media_key,
                                is_from_me,
                                participant: participant.as_ref(),
                            };
                            match client.media_reupload().request(&request).await {
                                Ok(MediaRetryResult::Success { direct_path }) => {
                                    match refreshed(direct_path) {
                                        Some(again) => {
                                            downloads::to_file(&client, &*again, &path).await
                                        }
                                        None => Err(text),
                                    }
                                }
                                Ok(_) => Err(downloads::EXPIRED_NOTICE.to_owned()),
                                Err(error) => {
                                    log::info!("media re-upload was not granted: {error}");
                                    Err(downloads::EXPIRED_NOTICE.to_owned())
                                }
                            }
                        }
                        _ => Err(text),
                    }
                }
            };
            let _ = commands.send(Command::Downloaded {
                chat,
                id,
                token,
                result,
            });
        });
        true
    }

    /// Downloads missing recent and archived stickers for the picker.
    fn fetch_missing_stickers(&mut self) {
        if !self.stickers_requested || !matches!(self.status, LinkStatus::Connected) {
            return;
        }
        let mut slots = self.sticker_pace.slots(
            Instant::now(),
            self.sticker_fetches.len() + self.sticker_downloads.len(),
        );
        if slots == 0 {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let phone = match self.archive.phone_stickers() {
            Ok(list) => list,
            Err(error) => {
                log::warn!("could not list the phone's stickers: {error}");
                Vec::new()
            }
        };
        let dir = self.dirs.sticker_cache_dir();
        for sticker in phone.into_iter().filter(|sticker| sticker.path.is_none()) {
            if slots == 0 {
                return;
            }
            if self.sticker_failed.contains(&sticker.hash)
                || !self.sticker_fetches.insert(sticker.hash.clone())
            {
                continue;
            }
            let Ok(meta) = wa::StickerMetadata::decode_from_slice(&sticker.raw) else {
                self.sticker_fetches.remove(&sticker.hash);
                self.sticker_failed.insert(sticker.hash);
                continue;
            };
            let client = client.clone();
            let commands = self.commands.clone();
            let dir = dir.clone();
            let hash = sticker.hash;
            let download_slots = self.downloads.slots.clone();
            slots -= 1;
            tokio::spawn(async move {
                let result = async {
                    let _permit = download_slots
                        .acquire_owned()
                        .await
                        .expect("download budget stays open");
                    let path = dir.join(format!("{hash}.webp"));
                    downloads::to_file(&client, &PhoneSticker(meta), &path).await
                }
                .await;
                let _ = commands.send(Command::StickerFetched { hash, result });
            });
        }
        let exhausted;
        match self
            .archive
            .missing_sticker_page(STICKER_FETCH_LIMIT, self.sticker_cursor.as_ref())
        {
            Ok(list) => {
                exhausted = list.len() < STICKER_FETCH_LIMIT;
                for row in list {
                    if slots == 0 {
                        return;
                    }
                    self.sticker_cursor = Some(row.clone());
                    let (chat, id) = (row.chat, row.id);
                    let key = (chat.clone(), id.clone());
                    if !self.sticker_download_failed.contains(&key)
                        && !self.sticker_download_expired.contains(&key)
                        && self.sticker_downloads.insert((chat.clone(), id.clone()))
                    {
                        if self.download(chat.clone(), id.clone()) {
                            slots -= 1;
                        } else {
                            self.sticker_downloads.remove(&(chat.clone(), id.clone()));
                            self.sticker_download_failed.insert((chat, id));
                        }
                    }
                }
            }
            Err(error) => {
                exhausted = true;
                log::warn!("could not list unfetched stickers: {error}");
            }
        }
        if exhausted && self.sticker_fetches.is_empty() && self.sticker_downloads.is_empty() {
            self.stickers_requested = false;
        }
    }

    /// Returns distinct downloaded stickers by most recent use.
    fn emit_stickers(&mut self) {
        let mut seen = HashSet::new();
        let mut list: Vec<(i64, PathBuf)> = Vec::new();
        if let Ok(phone) = self.archive.phone_stickers() {
            for sticker in phone {
                if let Some(path) = sticker.path
                    && path.exists()
                    && seen.insert(sticker.hash)
                {
                    list.push((sticker.last_used, path));
                }
            }
        }
        match self.archive.recent_stickers(80) {
            Ok(rows) => {
                for sticker in rows {
                    let hash = sticker
                        .raw
                        .as_deref()
                        .and_then(|raw| wa::Message::decode_from_slice(raw).ok())
                        .and_then(|message| {
                            let base = message.get_base_message();
                            let sticker = base.sticker_message.as_option()?;
                            sticker_hash(
                                sticker.file_sha256.as_deref(),
                                sticker.file_enc_sha256.as_deref(),
                            )
                        })
                        .unwrap_or_else(|| sticker.path.display().to_string());
                    if seen.insert(hash) {
                        list.push((sticker.last_used, sticker.path));
                    }
                }
            }
            Err(error) => log::warn!("could not list stickers: {error}"),
        }
        list.sort_by_key(|(when, _)| std::cmp::Reverse(*when));
        self.emit(Event::Stickers {
            saved: self.saved_stickers(),
            packs: self.sticker_packs(),
            recent: list.into_iter().map(|(_, path)| path).collect(),
        });
    }

    /// Root directory for imported sticker packs.
    fn packs_dir(&self) -> PathBuf {
        self.dirs.saved_sticker_dir().join("packs")
    }

    /// Returns imported packs, newest first, with files in name order.
    fn sticker_packs(&self) -> Vec<crate::model::StickerPack> {
        let Ok(entries) = std::fs::read_dir(self.packs_dir()) else {
            return Vec::new();
        };
        let mut packs: Vec<(std::time::SystemTime, crate::model::StickerPack)> = entries
            .flatten()
            .filter_map(|entry| {
                let dir = entry.path();
                if !dir.is_dir() {
                    return None;
                }
                let mut stickers: Vec<PathBuf> = std::fs::read_dir(&dir)
                    .ok()?
                    .flatten()
                    .map(|file| file.path())
                    .filter(|path| {
                        path.extension()
                            .is_some_and(|extension| extension == "webp")
                    })
                    .collect();
                if stickers.is_empty() {
                    return None;
                }
                stickers.sort();
                let when = entry
                    .metadata()
                    .and_then(|metadata| metadata.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                Some((
                    when,
                    crate::model::StickerPack {
                        name: entry.file_name().to_string_lossy().into_owned(),
                        dir,
                        stickers,
                    },
                ))
            })
            .collect();
        packs.sort_by_key(|(when, _)| std::cmp::Reverse(*when));
        packs.into_iter().map(|(_, pack)| pack).collect()
    }

    /// Returns saved sticker files, newest first.
    fn saved_stickers(&self) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(self.dirs.saved_sticker_dir()) else {
            return Vec::new();
        };
        let mut saved: Vec<(std::time::SystemTime, PathBuf)> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                path.extension()
                    .is_some_and(|extension| extension == "webp")
                    .then(|| {
                        let when = entry
                            .metadata()
                            .and_then(|metadata| metadata.modified())
                            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                        (when, path)
                    })
            })
            .collect();
        saved.sort_by_key(|(when, _)| std::cmp::Reverse(*when));
        saved.into_iter().map(|(_, path)| path).collect()
    }

    /// Saves a sticker under its content hash to deduplicate copies.
    fn save_sticker(&self, path: &Path) -> Result<(), String> {
        use sha2::{Digest, Sha256};
        let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
        let hash: String = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let dir = self.dirs.saved_sticker_dir();
        std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
        let target = dir.join(format!("{hash}.webp"));
        if !target.exists() {
            std::fs::write(&target, &bytes).map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn avatar_file(&self, id: &str, full: bool) -> PathBuf {
        self.dirs.avatar_file(id, full)
    }

    fn fetch_avatar(&mut self, id: String, full: bool) {
        self.fetch_avatar_attempt(id, full, 0, true);
    }

    /// `announce` shows the local picture first; a retry passes false because
    /// the first attempt already did, and a repeat would reload its image.
    fn fetch_avatar_attempt(&mut self, id: String, full: bool, attempts: u32, announce: bool) {
        let path = self.avatar_file(&id, full);
        if let Ok(metadata) = std::fs::metadata(&path) {
            // Show the local picture even when offline or while refreshing it.
            if announce {
                self.emit(Event::Avatar {
                    id: id.clone(),
                    full,
                    path: (metadata.len() > 0).then_some(path.clone()),
                });
            }
            if metadata
                .modified()
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age < AVATAR_FRESH)
            {
                return;
            }
        }
        // Try both of our ids for our profile picture.
        let candidates: Vec<Jid> = if self.is_me(&id) || id == self.me() {
            [self.me_pn.clone(), self.me_lid.clone()]
                .into_iter()
                .flatten()
                .filter_map(|id| Self::jid_of(&id))
                .collect()
        } else {
            Self::jid_of(&id).into_iter().collect()
        };
        if candidates.is_empty() {
            self.emit(Event::Avatar {
                id,
                full,
                path: None,
            });
            return;
        }
        let connected = self
            .client
            .as_ref()
            .is_some_and(|client| client.is_connected());
        let Some(client) = self.client.clone().filter(|_| connected) else {
            // Defer profile-picture lookup until connected. A pending count
            // carries across in-flight requests; a given-up key is revived.
            let retry = self
                .pending_avatars
                .entry((id, full))
                .or_insert(AvatarRetry::Pending(attempts));
            if *retry == AvatarRetry::GaveUp {
                *retry = AvatarRetry::Pending(attempts);
            }
            return;
        };
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let fetched = async {
                let mut picture = None;
                let mut failed = false;
                'lookup: for jid in &candidates {
                    for &preview in picture_preview_modes(full) {
                        match client.contacts().get_profile_picture(jid, preview).await {
                            Ok(Some(found)) => {
                                picture = Some(found);
                                break 'lookup;
                            }
                            Ok(None) => {}
                            Err(error) => {
                                log::debug!("picture lookup failed: {error}");
                                failed = true;
                            }
                        }
                    }
                }
                let Some(picture) = picture else {
                    return if failed {
                        Err("lookup failed".to_owned())
                    } else {
                        Ok((None, true))
                    };
                };
                let url = picture.url;
                let bytes = tokio::task::spawn_blocking(move || {
                    http_get(&url)
                        .and_then(|mut response| response.body_mut().read_to_vec())
                        .map_err(|error| error.to_string())
                })
                .await
                .map_err(|error| error.to_string())??;
                let target = path.clone();
                let changed = tokio::task::spawn_blocking(move || store_avatar(&target, &bytes))
                    .await
                    .map_err(|error| error.to_string())??;
                Ok::<(Option<PathBuf>, bool), String>((Some(path.clone()), changed))
            }
            .await;
            match fetched {
                Ok((path, changed)) => {
                    let _ = commands.send(Command::AvatarFetched {
                        id,
                        full,
                        path,
                        changed,
                    });
                }
                Err(error) => {
                    log::debug!("no picture for {id} yet: {error}");
                    let _ = commands.send(Command::AvatarFailed {
                        id,
                        full,
                        attempts: attempts + 1,
                    });
                }
            }
        });
    }

    /// Retries deferred or failed profile-picture requests.
    fn retry_avatars(&mut self) {
        if !self
            .client
            .as_ref()
            .is_some_and(|client| client.is_connected())
        {
            return;
        }
        let due: Vec<((String, bool), u32)> = self
            .pending_avatars
            .iter()
            .filter_map(|(key, retry)| match retry {
                AvatarRetry::Pending(attempts) => Some((key.clone(), *attempts)),
                AvatarRetry::GaveUp => None,
            })
            .collect();
        for ((id, full), attempts) in due {
            self.pending_avatars.remove(&(id.clone(), full));
            self.fetch_avatar_attempt(id, full, attempts, false);
        }
    }

    /// Gives every given-up profile picture one more round of attempts. Only
    /// a fresh connection calls this, so lookups that always fail cannot
    /// cost a periodic query.
    fn rearm_avatars(&mut self) {
        for retry in self.pending_avatars.values_mut() {
            if *retry == AvatarRetry::GaveUp {
                *retry = AvatarRetry::Pending(0);
            }
        }
    }

    /// Loads archived messages needed to scroll to a quote.
    fn search_messages(&mut self, query: String) {
        match self.archive.search_messages(&query, 50) {
            Ok(mut messages) => {
                for message in &mut messages {
                    self.polish(message);
                }
                self.emit(Event::SearchHits { query, messages });
            }
            Err(error) => self.emit(Event::Error(format!("Could not search: {error}"))),
        }
    }

    fn load_until(&mut self, chat: ChatId, id: String, before: super::PageKey) {
        let Ok(Some(target)) = self.archive.message(&chat, &id) else {
            self.emit(Event::Messages {
                chat: chat.clone(),
                messages: Vec::new(),
                older: true,
                complete: false,
                requested: true,
            });
            self.emit(Event::Error(
                "This message is not stored on this computer".to_owned(),
            ));
            return;
        };
        match self
            .archive
            .messages_range(&chat, target.timestamp, (before.0, &before.1), 2000)
        {
            Ok(mut messages) => {
                for message in &mut messages {
                    self.polish(message);
                }
                self.emit(Event::Messages {
                    chat,
                    messages,
                    older: true,
                    complete: false,
                    requested: true,
                });
            }
            Err(error) => self.emit(Event::ChatLoadFailed {
                chat,
                initial: false,
                error: format!("Could not read the chat: {error}"),
            }),
        }
    }

    fn edit_text(&mut self, chat: ChatId, id: String, text: String, mentions: Vec<String>) {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let content = Content::text(text.clone());
        let mention_rows = self.mentions_of(&mentions);
        let previous = self.archive.message(&chat, &id).ok().flatten();
        let mut restore = None;
        if let Ok(true) = self
            .archive
            .set_edited_text(&chat, &id, &content, &mention_rows)
        {
            restore = previous.map(Box::new);
            self.emit_message(&chat, &id);
            self.emit_chat(&chat);
        }
        let message = outgoing_text(text, None, &mentions);
        let commands = self.commands.clone();
        // An edit of a message still queued to send must follow it.
        let (sent_before, done) = self.chain_send(&chat);
        tokio::spawn(async move {
            let _done = done;
            wait_for_previous_send(sent_before).await;
            if let Err(error) = client.edit_message(jid, id.clone(), message).await {
                let error = format!("Could not send the edit: {error}");
                let _ = commands.send(match restore {
                    Some(previous) => Command::RestoreMessage {
                        chat,
                        id,
                        previous,
                        applied: content,
                        error,
                    },
                    None => Command::Sent {
                        chat,
                        id: String::new(),
                        error: Some(error),
                    },
                });
            }
        });
    }

    fn revoke(&mut self, chat: ChatId, id: String) {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let previous = self.archive.message(&chat, &id).ok().flatten();
        let mut restore = None;
        if let Ok(true) = self
            .archive
            .set_content(&chat, &id, &Content::Revoked, false)
        {
            restore = previous.map(Box::new);
            self.local_revokes.insert((chat.clone(), id.clone()));
            self.emit_message(&chat, &id);
            self.emit_chat(&chat);
        }
        let commands = self.commands.clone();
        // A delete of a message still queued to send must follow it, or the
        // recipients drop the delete and then receive the message.
        let (sent_before, done) = self.chain_send(&chat);
        tokio::spawn(async move {
            let _done = done;
            wait_for_previous_send(sent_before).await;
            if let Err(error) = client
                .revoke_message(jid, id.clone(), RevokeType::Sender)
                .await
            {
                let error = format!("Could not delete the message for everyone: {error}");
                let _ = commands.send(match restore {
                    Some(previous) => Command::RestoreMessage {
                        chat,
                        id,
                        previous,
                        applied: Content::Revoked,
                        error,
                    },
                    None => Command::Sent {
                        chat,
                        id: String::new(),
                        error: Some(error),
                    },
                });
            }
        });
    }

    fn send_files(
        &mut self,
        chat: ChatId,
        paths: Vec<PathBuf>,
        caption: Option<String>,
        mentions: Vec<String>,
        request: Option<String>,
    ) {
        // Files prepare in parallel but publish in the order chosen.
        let mut previous = None;
        for (index, path) in paths.into_iter().enumerate() {
            let Some(client) = self.client.clone() else {
                if let Some(request) = request {
                    self.emit(Event::Attachment {
                        chat,
                        request,
                        message: None,
                        error: Some("Not connected to WhatsApp".into()),
                    });
                } else {
                    self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
                }
                return;
            };
            let commands = self.commands.clone();
            let chat = chat.clone();
            let dir = self.dirs.media_cache_dir();
            let me = self.me();
            let budget = self.upload_budget.clone();
            let request = request.clone();
            // Attach the caption to the first file.
            let caption = if index == 0 { caption.clone() } else { None };
            let mentions = if index == 0 {
                mentions.clone()
            } else {
                Vec::new()
            };
            let (done, next) = oneshot::channel();
            let wait = previous.replace(next);
            tokio::spawn(async move {
                // The upload reservation ends with this block, before waiting
                // for earlier files, so a one-job budget cannot deadlock.
                let outcome = async {
                    let size = tokio::fs::metadata(&path)
                        .await
                        .map_err(|_| "Could not read the attachment".to_owned())?
                        .len();
                    let _reservation = budget.reserve(size).await;
                    let bytes = tokio::fs::read(&path)
                        .await
                        .map_err(|error| format!("{}: {error}", path.display()))?;
                    let mime = mime_guess2::from_path(&path)
                        .first_or_octet_stream()
                        .to_string();
                    let file_name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned());
                    // An animated GIF file goes out as a GIF, a still one as before.
                    let animation = if mime == "image/gif" {
                        prepare_animation(&client, bytes, &dir).await?
                    } else {
                        Animation::Still(bytes)
                    };
                    let prepared = match animation {
                        Animation::Video(prepared) => *prepared,
                        Animation::Still(bytes) => {
                            prepare_media(
                                &client,
                                bytes,
                                &mime,
                                file_name.as_deref(),
                                false,
                                Some(path),
                                &dir,
                            )
                            .await?
                        }
                    };
                    Ok::<_, String>(outbound_row(
                        &client, &chat, &me, &dir, prepared, caption, mentions,
                    ))
                }
                .await;
                publish_in_order(wait, done, async move {
                    // Filed only now: a batch cut short while later files wait
                    // their turn leaves none of them in media storage.
                    let outcome = match outcome {
                        Ok(unfiled) => unfiled.store().await,
                        Err(error) => Err(error),
                    };
                    // Stamped on publish, so times follow the chosen order.
                    let outcome = outcome.map(|(mut row, raw)| {
                        row.timestamp = crate::util::now();
                        (row, raw)
                    });
                    if let Some(request) = request {
                        let result = outcome.map(|(row, raw)| (Box::new(row), raw));
                        let _ = commands.send(Command::AttachmentPrepared {
                            chat,
                            request,
                            result,
                        });
                        return;
                    }
                    match outcome {
                        Ok((row, raw)) => {
                            let _ = commands.send(Command::Outbound {
                                chat,
                                row: Box::new(row),
                                raw,
                            });
                        }
                        Err(error) => {
                            let _ = commands.send(Command::Sent {
                                chat,
                                id: String::new(),
                                error: Some(format!("Could not send the file: {error}")),
                            });
                        }
                    }
                })
                .await;
            });
        }
    }

    fn send_pasted_image(
        &mut self,
        chat: ChatId,
        still: Option<image::RgbaImage>,
        source: Option<String>,
        caption: Option<String>,
        mentions: Vec<String>,
    ) {
        let Some(client) = self.client.clone() else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let commands = self.commands.clone();
        let dir = self.dirs.media_cache_dir();
        let me = self.me();
        let budget = self.upload_budget.clone();
        tokio::spawn(async move {
            let outcome = async {
                // A browser copies only the first frame of a web GIF. Its
                // original goes out as a GIF; anything else keeps the still.
                let animated = match source {
                    Some(source) => {
                        let _reservation = budget.reserve(crate::gif_video::MAX_BYTES as u64).await;
                        match tokio::task::spawn_blocking(move || fetch_animation(&source)).await {
                            Ok(Ok(bytes)) => match prepare_animation(&client, bytes, &dir).await? {
                                Animation::Video(prepared) => Some(*prepared),
                                Animation::Still(_) => None,
                            },
                            Ok(Err(reason)) => {
                                log::info!("Sending the copied still: {reason}");
                                None
                            }
                            Err(_) => None,
                        }
                    }
                    None => None,
                };
                let prepared = match animated {
                    Some(prepared) => prepared,
                    None => {
                        let encoded = tokio::task::spawn_blocking(move || {
                            let image = still
                                .ok_or_else(|| "Clipboard image data is invalid".to_owned())?;
                            encode_jpeg(&image::DynamicImage::ImageRgba8(image), 88, None)
                        })
                        .await
                        .map_err(|error| error.to_string())??;
                        prepare_media(&client, encoded, "image/jpeg", None, false, None, &dir)
                            .await?
                    }
                };
                file_outbound(&client, &chat, &me, &dir, prepared, caption, mentions).await
            }
            .await;
            match outcome {
                Ok((row, raw)) => {
                    let _ = commands.send(Command::Outbound {
                        chat,
                        row: Box::new(row),
                        raw,
                    });
                }
                Err(error) => {
                    let _ = commands.send(Command::Sent {
                        chat,
                        id: String::new(),
                        error: Some(format!("Could not send the picture: {error}")),
                    });
                }
            }
        });
    }

    /// Encodes and sends an OGG/Opus voice message with optional quote.
    fn send_voice(
        &mut self,
        chat: ChatId,
        source: VoiceSource,
        quoting: Option<String>,
        request: Option<String>,
    ) {
        let Some(client) = self.client.clone() else {
            if let Some(request) = request {
                self.emit(Event::Attachment {
                    chat,
                    request,
                    message: None,
                    error: Some("Not connected to WhatsApp".into()),
                });
            } else {
                self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            }
            return;
        };
        let quote = quoting.as_deref().and_then(|id| {
            let raw = self.archive.raw(&chat, id).ok().flatten()?;
            let quoted = wa::Message::decode_from_slice(&raw).ok()?;
            let row = self.archive.message(&chat, id).ok().flatten()?;
            let jid = Self::jid_of(&chat)?;
            let sender = Self::jid_of(&row.sender).unwrap_or_else(|| jid.clone());
            let context = whatsapp_rust::wacore::proto_helpers::build_quote_context_with_info(
                row.id.clone(),
                &sender,
                &jid,
                &jid,
                &quoted,
            );
            let shown = Quoted {
                mentions: row.mentions.clone(),
                id: row.id,
                sender_name: if row.from_me {
                    Some("You".to_owned())
                } else {
                    row.sender_name
                        .clone()
                        .or_else(|| self.name_for(&row.sender))
                },
                sender: row.sender,
                summary: row.content.summary(),
            };
            Some((context, shown))
        });
        let (context, shown) = match quote {
            Some((context, shown)) => (Some(Box::new(context)), Some(shown)),
            None => (None, None),
        };
        let commands = self.commands.clone();
        let dir = self.dirs.media_cache_dir();
        let me = self.me();
        let budget = self.upload_budget.clone();
        tokio::spawn(async move {
            let outcome = async {
                let size = match &source {
                    VoiceSource::Samples(samples) => (samples.len() * 4) as u64,
                    VoiceSource::File(path) => tokio::fs::metadata(path)
                        .await
                        .map_err(|_| "Could not read the voice recording".to_owned())?
                        .len(),
                };
                let _reservation = budget.reserve(size).await;
                let (bytes, seconds, waveform) = tokio::task::spawn_blocking(move || {
                    let mut samples = match source {
                        VoiceSource::Samples(samples) => samples,
                        VoiceSource::File(path) => crate::voice::read_pcm(&path)?,
                    };
                    crate::voice::normalize(&mut samples);
                    let seconds = (samples.len() as f64 / f64::from(crate::voice::RATE))
                        .round()
                        .max(1.0) as u32;
                    let waveform = crate::voice::waveform(&samples);
                    crate::voice::encode(&samples).map(|bytes| (bytes, seconds, waveform))
                })
                .await
                .map_err(|error| error.to_string())??;
                let prepared = prepare_voice(&client, bytes, seconds, waveform, context).await?;
                file_outbound(&client, &chat, &me, &dir, prepared, None, Vec::new()).await
            }
            .await;
            if let Some(request) = request {
                let result = outcome.map(|(mut row, raw)| {
                    row.quoted = shown;
                    (Box::new(row), raw)
                });
                let _ = commands.send(Command::AttachmentPrepared {
                    chat,
                    request,
                    result,
                });
                return;
            }
            match outcome {
                Ok((mut row, raw)) => {
                    row.quoted = shown;
                    let _ = commands.send(Command::Outbound {
                        chat,
                        row: Box::new(row),
                        raw,
                    });
                }
                Err(error) => {
                    let _ = commands.send(Command::Sent {
                        chat,
                        id: String::new(),
                        error: Some(format!("Could not send the voice message: {error}")),
                    });
                }
            }
        });
    }

    /// Sends a played receipt for an incoming voice message.
    fn mark_played(&mut self, chat: ChatId, message: String, sender: String) {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            return;
        };
        let sender = if jid.is_group() {
            sender.parse::<Jid>().ok()
        } else {
            None
        };
        let commands = self.commands.clone();
        tokio::spawn(async move {
            if !receipts_allowed(&client, &jid, &commands).await {
                return;
            }
            if let Err(error) = client
                .mark_as_played(&jid, sender.as_ref(), &[message.as_str()])
                .await
            {
                log::debug!("played receipt not sent: {error}");
            }
        });
    }

    fn send_sticker(&mut self, chat: ChatId, path: PathBuf) {
        let Some(client) = self.client.clone() else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let commands = self.commands.clone();
        let dir = self.dirs.media_cache_dir();
        let me = self.me();
        tokio::spawn(async move {
            let outcome = async {
                let bytes = tokio::fs::read(&path)
                    .await
                    .map_err(|error| error.to_string())?;
                let prepared = prepare_sticker(&client, bytes).await?;
                file_outbound(&client, &chat, &me, &dir, prepared, None, Vec::new()).await
            }
            .await;
            match outcome {
                Ok((row, raw)) => {
                    let _ = commands.send(Command::Outbound {
                        chat,
                        row: Box::new(row),
                        raw,
                    });
                }
                Err(error) => {
                    let _ = commands.send(Command::Sent {
                        chat,
                        id: String::new(),
                        error: Some(format!("Could not send the sticker: {error}")),
                    });
                }
            }
        });
    }

    fn send_gif(&mut self, chat: ChatId, gif: Gif) {
        let Some(client) = self.client.clone() else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let commands = self.commands.clone();
        let dir = self.dirs.media_cache_dir();
        let me = self.me();
        tokio::spawn(async move {
            let outcome = async {
                let url = gif.mp4.clone();
                let bytes = tokio::task::spawn_blocking(move || {
                    http_get(&url)
                        .and_then(|mut response| response.body_mut().read_to_vec())
                        .map_err(|error| error.to_string())
                })
                .await
                .map_err(|error| error.to_string())??;
                let mut prepared =
                    prepare_media(&client, bytes, "video/mp4", None, true, None, &dir).await?;
                if let Content::Video { media, .. } = &mut prepared.content {
                    media.width = Some(gif.width);
                    media.height = Some(gif.height);
                }
                if let Some(video) = prepared.message.video_message.as_option_mut() {
                    video.width = Some(gif.width);
                    video.height = Some(gif.height);
                }
                file_outbound(&client, &chat, &me, &dir, prepared, None, Vec::new()).await
            }
            .await;
            match outcome {
                Ok((row, raw)) => {
                    let _ = commands.send(Command::Outbound {
                        chat,
                        row: Box::new(row),
                        raw,
                    });
                }
                Err(error) => {
                    let _ = commands.send(Command::Sent {
                        chat,
                        id: String::new(),
                        error: Some(format!("Could not send the GIF: {error}")),
                    });
                }
            }
        });
    }

    /// Archives and sends an uploaded attachment message.
    fn outbound(&mut self, chat: ChatId, row: Message, raw: Vec<u8>) -> Result<(), String> {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            return Err("Not connected to WhatsApp".to_owned());
        };
        let Ok(message) = wa::Message::decode_from_slice(&raw) else {
            return Err("Could not encode the attachment".to_owned());
        };
        let id = row.id.clone();
        self.store_message(row, Some(raw), None);
        if self.archive.raw(&chat, &id).ok().flatten().is_none() {
            return Err("Could not save the attachment. Keep it and retry.".to_owned());
        }
        self.queue_send(client, chat, jid, id, message, false);
        Ok(())
    }

    fn retry_send(&mut self, chat: ChatId, id: String) {
        let Some(row) = self.archive.message(&chat, &id).ok().flatten() else {
            return;
        };
        if !row.from_me || row.status != Delivery::Failed {
            return;
        }
        let (Some(client), Some(jid), Some(raw)) = (
            self.client.clone(),
            Self::jid_of(&chat),
            self.archive.raw(&chat, &id).ok().flatten(),
        ) else {
            return;
        };
        let Ok(message) = wa::Message::decode_from_slice(&raw) else {
            return;
        };
        if self.archive.retry_failed(&chat, &id).ok() != Some(true) {
            return;
        }
        self.emit_message(&chat, &id);
        self.queue_send(client, chat, jid, id, message, true);
    }

    fn react(&mut self, chat: ChatId, id: String, emoji: String) {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let Ok(Some(target)) = self.archive.message(&chat, &id) else {
            return;
        };
        let me = self.me();
        // No send time: our clock must not outrank a later change from the phone.
        if let Ok(Some(mut updated)) = self.archive.set_reaction(&chat, &id, &me, true, &emoji, 0) {
            self.polish_mentions(&mut updated);
            self.emit(Event::MessageUpdated(Box::new(updated)));
        }
        let key = wa::MessageKey {
            remote_jid: Some(chat.clone()),
            from_me: Some(target.from_me),
            id: Some(id),
            participant: (jid.is_group() && !target.from_me).then(|| target.sender.clone()),
        };
        tokio::spawn(async move {
            if let Err(error) = client.send_reaction(jid, key, &emoji).await {
                log::warn!("reaction not sent: {error}");
            }
        });
    }
}

// --- free helpers ----------------------------------------------------------

/// Runs `publish` after the previous file in a batch has published, failed or
/// been dropped, then releases the next file.
async fn publish_in_order(
    wait: Option<oneshot::Receiver<()>>,
    done: oneshot::Sender<()>,
    publish: impl Future<Output = ()>,
) {
    if let Some(wait) = wait {
        let _ = wait.await;
    }
    publish.await;
    drop(done);
}

/// How long a send waits for the previous send to the same chat.
const SEND_PATIENCE: Duration = Duration::from_secs(30);

/// Runs a sticker pack import so that a panic over a malformed pack still
/// reports a result; the interface waits for one before it stops its spinner.
fn import_guarded(import: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(import))
        .unwrap_or_else(|_| Err("the pack could not be read".to_owned()))
}

/// Waits for the send queued before this one in the chat. A finished, failed
/// or dropped predecessor releases it; a stuck one stops holding the chat
/// after a while.
async fn wait_for_previous_send(previous: Option<oneshot::Receiver<()>>) {
    if let Some(previous) = previous {
        let _ = tokio::time::timeout(SEND_PATIENCE, previous).await;
    }
}

async fn send_outgoing(
    client: Arc<Client>,
    commands: mpsc::UnboundedSender<Command>,
    chat: ChatId,
    jid: Jid,
    id: String,
    message: wa::Message,
    mut state: SendState,
) {
    wait_for_previous_send(state.previous.take()).await;
    let result = async {
        // Group settings are separate from the library's slim routing cache.
        // A fresh query also repairs existing chats whose timers older builds
        // discarded. Concurrent sends share the library's metadata request.
        let group_timer = if jid.is_group() {
            let observed_at = crate::util::now();
            let metadata = client.groups().fetch_metadata(&jid).await.map_err(|_| {
                "Could not check the chat's disappearing-message timer. Retry when connected."
                    .to_owned()
            })?;
            Some(crate::archive::DisappearingTimer {
                seconds: disappearing::group_duration(metadata.ephemeral)?,
                updated_at: observed_at,
            })
        } else {
            None
        };
        let (prepared, mut ready) = mpsc::unbounded_channel();
        commands
            .send(Command::PrepareSend {
                chat: chat.clone(),
                id: id.clone(),
                generation: state.generation,
                raw: message.encode_to_vec(),
                previous_timer: state.timer,
                group_timer,
                retry: state.retry,
                prepared,
            })
            .map_err(|_| "The application is shutting down".to_owned())?;
        let raw = ready
            .recv()
            .await
            .ok_or_else(|| "The application is shutting down".to_owned())??;
        let message = wa::Message::decode_from_slice(&raw)
            .map_err(|_| "Could not prepare the message".to_owned())?;
        if jid.is_group() {
            // Uses whatsapp-rust's send cache; only a miss queries the server,
            // exactly as encryption would. No separate burst of metadata queries.
            let group = client
                .groups()
                .routing_info(&jid)
                .await
                .map_err(|error| error.to_string())?;
            let lids = group
                .participants
                .iter()
                .filter(|jid| jid.is_lid())
                .filter_map(|lid| {
                    group
                        .phone_jid_for_lid_user(lid.user_base())
                        .map(|pn| (lid.user_base().to_owned(), pn.user_base().to_owned()))
                })
                .collect();
            let recipients = group
                .participants
                .iter()
                .map(Jid::to_non_ad_string)
                .collect();
            let (stored, mut saved) = mpsc::unbounded_channel();
            commands
                .send(Command::GroupRecipients {
                    chat: chat.clone(),
                    id: id.clone(),
                    recipients,
                    lids,
                    stored,
                })
                .map_err(|_| "The application is shutting down".to_owned())?;
            if saved.recv().await != Some(true) {
                return Err("Could not save the group message recipients".to_owned());
            }
        }
        client
            .send_message_with_options(
                jid,
                message,
                SendOptions::default().with_message_id(id.clone()),
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(())
    }
    .await;
    let _ = commands.send(Command::Sent {
        chat,
        id,
        error: result.err(),
    });
    drop(state.done);
}

/// An incoming edit or delete-for-everyone, checked against the row it names.
/// whatsapp-rust does not attribute these, and the archive is the only copy.
struct ProtocolChange<'a> {
    from_me: bool,
    /// Canonical sender of the protocol message.
    sender: &'a str,
    revoke: bool,
    /// The stanza's `edit="8"`: a group admin deleting someone else's message.
    admin_revoke: bool,
}

impl ProtocolChange<'_> {
    /// Only the author edits. The author or any of our own devices (which
    /// may act as a group admin) deletes. `author` is the row's canonical
    /// sender; our own rows are matched by `from_me`, since our own id may be
    /// a phone number or a privacy id. Another admin's delete is not decided
    /// here: see `claims_admin_delete`.
    fn may_modify(&self, existing: &Message, author: &str) -> bool {
        let by_author = existing.from_me == self.from_me && (self.from_me || author == self.sender);
        if !self.revoke {
            return by_author && !matches!(existing.content, Content::Revoked);
        }
        by_author || self.from_me
    }

    /// Whether this is a delete that claims a group admin's authority. The
    /// claim has to be checked against the group's admins before it applies.
    fn claims_admin_delete(&self, existing: &Message) -> bool {
        self.revoke
            && self.admin_revoke
            && ChatKind::from_id(&existing.chat) == ChatKind::Group
            && !matches!(existing.content, Content::Revoked)
    }
}

/// Held admin deletes per group; the oldest gives way.
const ADMIN_REVOKES_HELD: usize = 256;

fn forwarded_row(
    mut source: Message,
    chat: ChatId,
    sender: String,
    id: String,
    timestamp: i64,
    mentions: Vec<MentionRef>,
    thumbnail: Option<Vec<u8>>,
) -> Message {
    source.id = id;
    source.chat = chat;
    source.sender = sender;
    source.sender_name = None;
    source.from_me = true;
    source.timestamp = timestamp;
    source.status = Delivery::Pending;
    source.delivered_at = None;
    source.read_at = None;
    source.quoted = None;
    source.reactions.clear();
    source.edited = false;
    source.mentions = mentions;
    source.forwarded = true;
    source.thumbnail = thumbnail;
    source
}

/// Fallback chat name from a phone number or bare id.
fn fallback_name(id: &str) -> String {
    match crate::model::phone_of(id) {
        Some(digits) => crate::util::phone(digits),
        None if ChatKind::from_id(id) == ChatKind::Group => "Group".to_owned(),
        None => id.split('@').next().unwrap_or(id).to_owned(),
    }
}

/// Normalizes WhatsApp timestamps to seconds.
fn seconds(timestamp: i64) -> i64 {
    if timestamp > 100_000_000_000 {
        timestamp / 1000
    } else {
        timestamp.max(0)
    }
}

fn sanitize(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn extension_for(mime: &str, file_name: Option<&str>) -> String {
    if let Some(extension) = file_name
        .and_then(|name| Path::new(name).extension())
        .and_then(|extension| extension.to_str())
        .filter(|extension| !extension.is_empty() && extension.len() <= 8)
    {
        return extension.to_ascii_lowercase();
    }
    // Pictures, videos and audio arrive without a file name, so their
    // extension comes from this table. A type whose subtype is not the
    // extension its files normally carry is listed here: otherwise a QuickTime
    // video would be saved as `.quicktime`, which no app is registered for and
    // which `open_policy` only reveals in Finder.
    let mime = mime.split(';').next().unwrap_or(mime).trim();
    match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/3gpp" | "audio/3gpp" => "3gp",
        "video/3gpp2" => "3g2",
        "video/quicktime" => "mov",
        "video/x-m4v" => "m4v",
        "video/x-matroska" => "mkv",
        "video/x-msvideo" => "avi",
        "audio/ogg" => "ogg",
        "audio/mpeg" => "mp3",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "m4a",
        "audio/aac" | "audio/x-aac" => "aac",
        "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave" => "wav",
        "audio/x-flac" => "flac",
        "audio/x-aiff" => "aiff",
        "audio/x-caf" => "caf",
        "application/pdf" => "pdf",
        "text/plain" => "txt",
        _ => mime.rsplit('/').next().unwrap_or("bin"),
    }
    .to_owned()
}

/// Keeps a file-name part short: names come from the sender, and a path
/// component over 255 bytes cannot be created.
fn clipped(part: String, chars: usize) -> String {
    part.chars().take(chars).collect()
}

fn media_path(dir: &Path, chat: &str, id: &str, mime: &str, file_name: Option<&str>) -> PathBuf {
    let extension = clipped(extension_for(mime, file_name), 8);
    let id = clipped(sanitize(id), 80);
    let stem = match file_name.and_then(|name| Path::new(name).file_stem()?.to_str()) {
        Some(name) => format!("{id}-{}", clipped(sanitize(name), 80)),
        None => format!("{}-{id}", clipped(sanitize(chat), 80)),
    };
    dir.join(format!("{stem}.{extension}"))
}

fn media(
    mime: Option<&String>,
    size: Option<u64>,
    width: Option<u32>,
    height: Option<u32>,
) -> Media {
    Media {
        mime: mime.cloned().unwrap_or_default(),
        size: size.unwrap_or(0),
        width,
        height,
        path: None,
        state: Default::default(),
    }
}

fn non_empty(text: &Option<String>) -> Option<String> {
    text.clone().filter(|text| !text.trim().is_empty())
}

/// Builds a text body with optional quote and mention context.
fn outgoing_text(
    text: String,
    mut context: Option<wa::ContextInfo>,
    mentions: &[String],
) -> wa::Message {
    if !mentions.is_empty() {
        context.get_or_insert_default().mentioned_jid = mentions.to_vec();
    }
    match context {
        Some(context) => wa::Message::text_with_context(text, context),
        None => wa::Message::text(text),
    }
}

/// Extracts context from the message types the app displays and forwards.
fn context_of(base: &wa::Message) -> Option<&wa::ContextInfo> {
    if let Some(text) = base.extended_text_message.as_option() {
        return text.context_info.as_option();
    }
    if let Some(image) = base.image_message.as_option() {
        return image.context_info.as_option();
    }
    if let Some(video) = base
        .video_message
        .as_option()
        .or(base.ptv_message.as_option())
    {
        return video.context_info.as_option();
    }
    if let Some(audio) = base.audio_message.as_option() {
        return audio.context_info.as_option();
    }
    if let Some(document) = base.document_message.as_option() {
        return document.context_info.as_option();
    }
    if let Some(sticker) = base.sticker_message.as_option() {
        return sticker.context_info.as_option();
    }
    if let Some(location) = base.location_message.as_option() {
        return location.context_info.as_option();
    }
    if let Some(location) = base.live_location_message.as_option() {
        return location.context_info.as_option();
    }
    if let Some(contact) = base.contact_message.as_option() {
        return contact.context_info.as_option();
    }
    if let Some(contacts) = base.contacts_array_message.as_option() {
        return contacts.context_info.as_option();
    }
    if let Some(poll) = base
        .poll_creation_message
        .as_option()
        .or(base.poll_creation_message_v2.as_option())
        .or(base.poll_creation_message_v3.as_option())
    {
        return poll.context_info.as_option();
    }
    None
}

/// Returns raw JIDs mentioned by a message.
fn mentioned_of(base: &wa::Message) -> Vec<String> {
    context_of(base)
        .map(|context| context.mentioned_jid.clone())
        .unwrap_or_default()
}

fn forwarded_of(base: &wa::Message) -> bool {
    context_of(base).is_some_and(|context| {
        context.is_forwarded.unwrap_or(false) || context.forwarding_score.unwrap_or(0) > 0
    })
}

/// Finds the first web address when preview metadata omits its URL.
fn first_link(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|token| token.starts_with("http://") || token.starts_with("https://"))
        .map(|token| token.trim_end_matches(['.', ',', ')', ']']).to_owned())
}

/// Whether `value` starts with `host:port`, as opposed to a scheme such as
/// `mailto:` or `javascript:`. A colon after the first `/`, `?` or `#` belongs
/// to the path and does not make a scheme.
fn is_host_port(value: &str) -> bool {
    let authority = value.split(['/', '?', '#']).next().unwrap_or_default();
    match authority.split_once(':') {
        Some((host, port)) => {
            !host.is_empty() && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
        }
        None => true,
    }
}

/// The address a link preview opens: a bare host gets `https://`, and any
/// other scheme than http or https is refused.
fn preview_url(url: String) -> Option<String> {
    // Look for a scheme only before the first `/`, `?` or `#`; a `://` later
    // on belongs to the path or query of a scheme-less link.
    let has_scheme = url
        .find("://")
        .is_some_and(|at| !url[..at].contains(['/', '?', '#']));
    let url = if has_scheme {
        url
    } else if url.contains(':') && !is_host_port(&url) {
        return None;
    } else {
        format!("https://{url}")
    };
    LinkPreview::is_web_url(&url).then_some(url)
}

/// Extracts the attachment or link-preview thumbnail.
fn thumbnail_of(base: &wa::Message) -> Option<Vec<u8>> {
    let bytes = if let Some(image) = base.image_message.as_option() {
        image.jpeg_thumbnail.clone()
    } else if let Some(video) = base
        .video_message
        .as_option()
        .or(base.ptv_message.as_option())
    {
        video.jpeg_thumbnail.clone()
    } else if let Some(document) = base.document_message.as_option() {
        document.jpeg_thumbnail.clone()
    } else if let Some(text) = base.extended_text_message.as_option() {
        text.jpeg_thumbnail.clone()
    } else {
        None
    };
    bytes.filter(|bytes| !bytes.is_empty())
}

/// Converts a protocol message to visible content, or `None` for internal traffic.
fn classify(message: &wa::Message) -> Option<Content> {
    let base = message.get_base_message();
    // Only the phone may open view-once media, so its keys are never used here.
    if message.is_view_once() {
        let what = if base.image_message.is_set() {
            ViewOnce::Photo
        } else if base.video_message.is_set() || base.ptv_message.is_set() {
            ViewOnce::Video
        } else if base.audio_message.is_set() {
            ViewOnce::Voice
        } else {
            ViewOnce::Message
        };
        return Some(Content::ViewOnce {
            what,
            opened: false,
        });
    }
    if let Some(text) = base.text_content() {
        let preview = base.extended_text_message.as_option().and_then(|extended| {
            let title = non_empty(&extended.title);
            let description = non_empty(&extended.description);
            let has_picture = extended
                .jpeg_thumbnail
                .as_ref()
                .is_some_and(|bytes| !bytes.is_empty());
            if title.is_none() && description.is_none() && !has_picture {
                return None;
            }
            let url = non_empty(&extended.matched_text).or_else(|| first_link(text))?;
            let url = preview_url(url)?;
            Some(LinkPreview {
                url,
                title,
                description,
            })
        });
        return Some(Content::Text {
            text: text.to_owned(),
            preview,
        });
    }
    if let Some(image) = base.image_message.as_option() {
        return Some(Content::Image {
            caption: non_empty(&image.caption),
            media: media(
                image.mimetype.as_ref(),
                image.file_length,
                image.width,
                image.height,
            ),
        });
    }
    if let Some(video) = base
        .video_message
        .as_option()
        .or(base.ptv_message.as_option())
    {
        return Some(Content::Video {
            caption: non_empty(&video.caption),
            media: media(
                video.mimetype.as_ref(),
                video.file_length,
                video.width,
                video.height,
            ),
            seconds: video.seconds,
            gif: video.gif_playback.unwrap_or(false),
        });
    }
    if let Some(audio) = base.audio_message.as_option() {
        return Some(Content::Audio {
            media: media(audio.mimetype.as_ref(), audio.file_length, None, None),
            seconds: audio.seconds,
            voice_note: audio.ptt.unwrap_or(false),
            waveform: audio.waveform.clone().unwrap_or_default(),
        });
    }
    if let Some(document) = base.document_message.as_option() {
        let file_name = non_empty(&document.file_name)
            .or_else(|| non_empty(&document.title))
            .unwrap_or_else(|| "Document".to_owned());
        return Some(Content::Document {
            media: media(document.mimetype.as_ref(), document.file_length, None, None),
            file_name,
            caption: non_empty(&document.caption),
            pages: document.page_count,
        });
    }
    if let Some(sticker) = base.sticker_message.as_option() {
        return Some(Content::Sticker {
            media: media(
                sticker.mimetype.as_ref(),
                sticker.file_length,
                sticker.width,
                sticker.height,
            ),
            animated: sticker.is_animated.unwrap_or(false),
        });
    }
    if let Some(location) = base.location_message.as_option() {
        return Some(Content::Location {
            latitude: location.degrees_latitude.unwrap_or(0.0),
            longitude: location.degrees_longitude.unwrap_or(0.0),
            name: non_empty(&location.name),
            address: non_empty(&location.address),
        });
    }
    if let Some(live) = base.live_location_message.as_option() {
        return Some(Content::Location {
            latitude: live.degrees_latitude.unwrap_or(0.0),
            longitude: live.degrees_longitude.unwrap_or(0.0),
            name: Some("Live location".to_owned()),
            address: None,
        });
    }
    if let Some(contact) = base.contact_message.as_option() {
        return Some(Content::Contact {
            display_name: non_empty(&contact.display_name).unwrap_or_else(|| "Contact".to_owned()),
            vcard: contact.vcard.clone().unwrap_or_default(),
        });
    }
    if let Some(contacts) = base.contacts_array_message.as_option() {
        let count = contacts.contacts.len();
        return Some(Content::Contact {
            display_name: non_empty(&contacts.display_name)
                .unwrap_or_else(|| format!("{count} contacts")),
            vcard: contacts
                .contacts
                .iter()
                .filter_map(|contact| contact.vcard.clone())
                .collect::<Vec<_>>()
                .join("\n"),
        });
    }
    if let Some(poll) = base
        .poll_creation_message
        .as_option()
        .or(base.poll_creation_message_v2.as_option())
        .or(base.poll_creation_message_v3.as_option())
    {
        return Some(Content::Poll {
            question: non_empty(&poll.name).unwrap_or_else(|| "Poll".to_owned()),
            options: poll
                .options
                .iter()
                .filter_map(|option| non_empty(&option.option_name))
                .collect(),
        });
    }
    let unsupported = |what: &str| {
        Some(Content::Unsupported {
            what: what.to_owned(),
        })
    };
    if base.album_message.is_set() {
        return None;
    }
    if base.group_invite_message.is_set() {
        return unsupported("group invite");
    }
    if base.event_message.is_set() {
        return unsupported("event");
    }
    if base.sticker_pack_message.is_set() {
        return unsupported("sticker pack");
    }
    if base.interactive_message.is_set()
        || base.buttons_message.is_set()
        || base.list_message.is_set()
        || base.template_message.is_set()
        || base.buttons_response_message.is_set()
        || base.list_response_message.is_set()
        || base.interactive_response_message.is_set()
        || base.template_button_reply_message.is_set()
    {
        return unsupported("interactive message");
    }
    if base.product_message.is_set() || base.order_message.is_set() {
        return unsupported("product");
    }
    if base.send_payment_message.is_set()
        || base.request_payment_message.is_set()
        || base.payment_invite_message.is_set()
        || base.invoice_message.is_set()
    {
        return unsupported("payment");
    }
    if base.call_log_messsage.is_set() || base.scheduled_call_creation_message.is_set() {
        return unsupported("call");
    }
    if base.lottie_sticker_message.is_set() {
        return unsupported("animated sticker");
    }
    if base.poll_update_message.is_set()
        || base.enc_reaction_message.is_set()
        || base.enc_comment_message.is_set()
        || base.enc_event_response_message.is_set()
        || base.keep_in_chat_message.is_set()
        || base.pin_in_chat_message.is_set()
        || base.sender_key_distribution_message.is_set()
        || base
            .fast_ratchet_key_sender_key_distribution_message
            .is_set()
        || base.sticker_sync_rmr_message.is_set()
        || base.message_context_info.is_set()
        || base.device_sent_message.is_set()
        || base.placeholder_message.is_set()
        || base.secret_encrypted_message.is_set()
        || base.message_history_bundle.is_set()
        || base.message_history_notice.is_set()
        || base.bot_invoke_message.is_set()
    {
        return None;
    }
    if *base == wa::Message::default() {
        return None;
    }
    unsupported("message")
}

/// Uploaded attachment protobuf and archive content.
struct Prepared {
    message: wa::Message,
    content: Content,
    thumbnail: Option<Vec<u8>>,
    body: Body,
    mime: String,
    file_name: Option<String>,
}

/// The local copy of a sent attachment, filed in media storage after upload.
enum Body {
    Bytes(Vec<u8>),
    /// Written before a large upload, so the upload can take the only buffer.
    Staged(Staged),
}

impl Body {
    async fn store(self, path: &Path) -> Result<(), String> {
        match self {
            Body::Bytes(bytes) => tokio::fs::write(path, &bytes).await,
            Body::Staged(staged) => tokio::fs::rename(&staged.0, path).await,
        }
        .map_err(|error| error.to_string())
    }
}

/// A hidden sibling file holding an outgoing attachment; removed on drop
/// unless it was renamed into place first.
struct Staged(PathBuf);

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Writes `bytes` to a new hidden file in `dir`, the directory its final copy
/// is renamed into.
async fn stage_outgoing(dir: &Path, bytes: &[u8]) -> Result<Staged, String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|error| error.to_string())?;
    let staged = Staged(dir.join(format!(
        ".outgoing-{}-{}.part",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )));
    tokio::fs::write(&staged.0, bytes)
        .await
        .map_err(|error| error.to_string())?;
    Ok(staged)
}

/// Whether `name` is a transfer's staging file (a download, an outgoing copy,
/// a GIF conversion or a profile picture) written by a process other than
/// this one. Staging names carry their writer's process id.
fn stale_staging(name: &str) -> bool {
    let Some((writer, rest)) = [".download-", ".outgoing-", ".avatar-", ".gif-"]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .and_then(|rest| rest.split_once('-'))
    else {
        return false;
    };
    let numbered = rest
        .strip_suffix(".part")
        .or_else(|| rest.strip_suffix(".mp4"))
        .is_some_and(|serial| !serial.is_empty() && serial.bytes().all(|b| b.is_ascii_digit()));
    numbered
        && writer
            .parse::<u32>()
            .is_ok_and(|writer| writer != std::process::id())
}

/// Removes the staging files an earlier process left in `dir` when it was
/// killed mid-transfer, and returns how many. This process's own are kept, as
/// is every file that is not a staging file.
fn sweep_stale_staging(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| entry.file_name().to_str().is_some_and(stale_staging))
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter(|entry| std::fs::remove_file(entry.path()).is_ok())
        .count()
}

/// Encodes JPEG bytes, tagging them with `icc` (an RGB colour profile carried
/// over from the source) so wide-gamut pictures keep their colours.
fn encode_jpeg(
    image: &image::DynamicImage,
    quality: u8,
    icc: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    use image::ImageEncoder as _;
    let mut bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality);
    if let Some(profile) = icc {
        // An encoder that cannot embed it still produces a usable picture.
        let _ = encoder.set_icc_profile(profile.to_vec());
    }
    encoder
        .encode_image(&image.to_rgb8())
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

/// Builds the pre-download attachment thumbnail.
fn thumbnail_jpeg(image: &image::DynamicImage, icc: Option<&[u8]>) -> Option<Vec<u8>> {
    let small = image.thumbnail(THUMBNAIL_SIDE, THUMBNAIL_SIDE);
    encode_jpeg(&small, 60, icc).ok()
}

/// Uploads a recording and builds a push-to-talk message with waveform.
async fn prepare_voice(
    client: &Client,
    bytes: Vec<u8>,
    seconds: u32,
    waveform: Vec<u8>,
    context: Option<Box<wa::ContextInfo>>,
) -> Result<Prepared, String> {
    let mime = "audio/ogg; codecs=opus".to_owned();
    let size = bytes.len() as u64;
    let upload = client
        .upload(bytes.clone(), MediaType::Audio, UploadOptions::default())
        .await
        .map_err(|error| error.to_string())?;
    let message = audio_message(
        upload,
        AudioOptions {
            mimetype: Some(mime.clone()),
            duration_seconds: Some(seconds),
            ptt: Some(true),
            waveform: Some(waveform.clone()),
            context_info: context,
        },
    );
    Ok(Prepared {
        message,
        content: Content::Audio {
            media: media(Some(&mime), Some(size), None, None),
            seconds: Some(seconds),
            voice_note: true,
            waveform,
        },
        thumbnail: None,
        body: Body::Bytes(bytes),
        mime,
        file_name: None,
    })
}

/// The mimetype an attached audio file is sent under as an audio message,
/// or `None` when phones cannot play it inline (WAV, FLAC, AIFF, WMA and the
/// like), so it goes as a document and arrives as the original file (#162).
/// WhatsApp's audio messages are MP3, AAC, M4A, AMR and OGG.
fn whatsapp_audio_mime(mime: &str) -> Option<&'static str> {
    match mime {
        "audio/mpeg" | "audio/mp3" => Some("audio/mpeg"),
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => Some("audio/mp4"),
        "audio/aac" => Some("audio/aac"),
        "audio/amr" => Some("audio/amr"),
        "audio/ogg" => Some("audio/ogg"),
        _ => None,
    }
}

/// A decoded upload picture and its embedded RGB colour profile, if any.
type UploadPicture = (image::DynamicImage, Option<Vec<u8>>);

fn decode_upload_picture(bytes: &[u8], mobile: bool) -> Result<UploadPicture, String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| error.to_string())?;
    if mobile {
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(96 * 1024 * 1024);
        reader.limits(limits);
    }
    // Honour the EXIF orientation, because re-encoding drops the tag.
    let mut decoder = reader.into_decoder().map_err(|error| error.to_string())?;
    let orientation = image::ImageDecoder::orientation(&mut decoder)
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    // Only an RGB profile describes the RGB pixels that get re-encoded.
    let icc = image::ImageDecoder::icc_profile(&mut decoder)
        .ok()
        .flatten()
        .filter(|profile| profile.get(16..20) == Some(b"RGB ".as_slice()));
    let mut decoded =
        image::DynamicImage::from_decoder(decoder).map_err(|error| error.to_string())?;
    decoded.apply_orientation(orientation);
    Ok((decoded, icc))
}

/// JPEG bytes, thumbnail, width and height of a picture ready to upload.
type UploadJpeg = (Vec<u8>, Option<Vec<u8>>, u32, u32);

/// Re-encodes a picture as JPEG, which also drops EXIF and other metadata
/// such as location. Returns the JPEG, its thumbnail and its dimensions.
fn upload_jpeg(bytes: &[u8], mobile: bool) -> Result<UploadJpeg, String> {
    let (decoded, icc) = decode_upload_picture(bytes, mobile)?;
    Ok((
        encode_jpeg(&decoded, 88, icc.as_deref())?,
        thumbnail_jpeg(&decoded, icc.as_deref()),
        decoded.width(),
        decoded.height(),
    ))
}

/// What became of a GIF or WebP that may animate.
enum Animation {
    /// Uploaded as WhatsApp's looping GIF video.
    Video(Box<Prepared>),
    /// A still image, or one that could not be encoded; the source comes back.
    Still(Vec<u8>),
}

/// Encodes an animated GIF or WebP as an MP4 on the blocking pool and uploads
/// it as a GIF. The staging file is removed before returning.
async fn prepare_animation(
    client: &Client,
    bytes: Vec<u8>,
    dir: &Path,
) -> Result<Animation, String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if bytes.len() > crate::gif_video::MAX_BYTES
        || !crate::gif_video::is_animation_container(&bytes)
    {
        return Ok(Animation::Still(bytes));
    }
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let staging = dir.join(format!(".gif-{}-{next}.mp4", std::process::id()));
    let path = staging.clone();
    let (encoded, bytes) = tokio::task::spawn_blocking(move || {
        // A crashed earlier run may have left the same name behind.
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(&path));
        let _ = std::fs::remove_file(&path);
        (crate::gif_video::encode(&bytes, &path), bytes)
    })
    .await
    .map_err(|error| error.to_string())?;
    if !encoded {
        return Ok(Animation::Still(bytes));
    }
    let prepared = match tokio::fs::read(&staging).await {
        Ok(video) => prepare_media(
            client,
            video,
            "video/mp4",
            None,
            true,
            Some(staging.clone()),
            dir,
        )
        .await
        .map(|prepared| Animation::Video(Box::new(prepared))),
        Err(_) => Ok(Animation::Still(bytes)),
    };
    let _ = tokio::fs::remove_file(&staging).await;
    prepared
}

/// Which `preview` flags to try for a profile picture lookup. A full-size
/// lookup asks once; a thumbnail lookup falls back to the full picture.
fn picture_preview_modes(full: bool) -> &'static [bool] {
    if full { &[false] } else { &[true, false] }
}

/// Saves a downloaded profile picture through a sibling file renamed over the
/// old one, so a reader never sees it half-written. Identical bytes only
/// renew the file's age. Returns whether the picture changed.
fn store_avatar(path: &Path, bytes: &[u8]) -> Result<bool, String> {
    use std::io::Write;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if std::fs::read(path).is_ok_and(|existing| existing == bytes) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(std::time::SystemTime::now()))
            .map_err(|error| error.to_string())?;
        return Ok(false);
    }
    let parent = path.parent().ok_or("Missing avatar directory")?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let staging = parent.join(format!(
        ".avatar-{}-{}.part",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let written = std::fs::File::create_new(&staging)
        .and_then(|mut file| file.write_all(bytes))
        .and_then(|()| std::fs::rename(&staging, path));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&staging);
        return Err(error.to_string());
    }
    Ok(true)
}

/// Longest a plain HTTP fetch (avatars, GIF search and sending) may take.
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// A GET that gives up after `timeout`, so a stalled server cannot pin a thread.
fn http_get_within(
    url: &str,
    timeout: Duration,
) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
    ureq::get(url)
        .config()
        .timeout_global(Some(timeout))
        .build()
        .call()
}

fn http_get(url: &str) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
    http_get_within(url, HTTP_TIMEOUT)
}

/// Fetches a copied web image's original, bounded like any attachment source.
/// Only HTTPS GIF and WebP responses are kept.
fn fetch_animation(url: &str) -> Result<Vec<u8>, &'static str> {
    if !url.starts_with("https://") {
        return Err("the original is not on HTTPS");
    }
    let mut response = ureq::get(url)
        .config()
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .call()
        .map_err(|_| "could not fetch the original")?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(crate::gif_video::MAX_BYTES as u64)
        .read_to_vec()
        .map_err(|_| "could not read the original")?;
    if crate::gif_video::is_animation_container(&bytes) {
        Ok(bytes)
    } else {
        Err("the original is not a GIF or WebP")
    }
}

/// Uploads a file and builds its message. Images are encoded as JPEG.
async fn prepare_media(
    client: &Client,
    bytes: Vec<u8>,
    mime: &str,
    file_name: Option<&str>,
    gif: bool,
    source: Option<PathBuf>,
    dir: &Path,
) -> Result<Prepared, String> {
    let kind = mime.split('/').next().unwrap_or_default();
    let is_picture = matches!(
        mime,
        "image/jpeg" | "image/png" | "image/webp" | "image/bmp" | "image/tiff"
    );
    if is_picture {
        let (jpeg, thumbnail, width, height) =
            tokio::task::spawn_blocking(move || upload_jpeg(&bytes, cfg!(target_os = "ios")))
                .await
                .map_err(|error| error.to_string())??;
        let upload = client
            .upload(jpeg.clone(), MediaType::Image, UploadOptions::default())
            .await
            .map_err(|error| error.to_string())?;
        let mut message = image_message(
            upload,
            ImageOptions {
                caption: None,
                mimetype: Some("image/jpeg".to_owned()),
                jpeg_thumbnail: thumbnail.clone(),
                context_info: None,
            },
        );
        if let Some(image) = message.image_message.as_option_mut() {
            image.width = Some(width);
            image.height = Some(height);
        }
        return Ok(Prepared {
            message,
            content: Content::Image {
                caption: None,
                media: media(
                    Some(&"image/jpeg".to_owned()),
                    Some(jpeg.len() as u64),
                    Some(width),
                    Some(height),
                ),
            },
            thumbnail,
            body: Body::Bytes(jpeg),
            mime: "image/jpeg".to_owned(),
            file_name: None,
        });
    }
    let size = bytes.len() as u64;
    let mime_owned = mime.to_owned();
    if kind == "video" {
        let poster = if let Some(path) = source {
            tokio::task::spawn_blocking(move || crate::video_metadata::read(&path))
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let thumbnail = poster.as_ref().and_then(|p| p.thumbnail.clone());
        let seconds = poster.as_ref().map(|p| p.seconds);
        let width = poster.as_ref().map(|p| p.width);
        let height = poster.as_ref().map(|p| p.height);
        // The archive copy goes to disk first, so the upload takes the only buffer.
        let staged = stage_outgoing(dir, &bytes).await?;
        let upload = client
            .upload(bytes, MediaType::Video, UploadOptions::default())
            .await
            .map_err(|error| error.to_string())?;
        let mut message = video_message(
            upload,
            VideoOptions {
                mimetype: Some(mime_owned.clone()),
                gif_playback: Some(gif),
                jpeg_thumbnail: thumbnail.clone(),
                duration_seconds: seconds,
                ..Default::default()
            },
        );
        if let Some(video) = message.video_message.as_option_mut() {
            video.width = width;
            video.height = height;
        }
        return Ok(Prepared {
            message,
            content: Content::Video {
                caption: None,
                media: media(Some(&mime_owned), Some(size), width, height),
                seconds,
                gif,
            },
            thumbnail,
            body: Body::Staged(staged),
            mime: mime_owned,
            file_name: file_name.map(str::to_owned),
        });
    }
    if let Some(audio_mime) = whatsapp_audio_mime(mime) {
        let mime_owned = audio_mime.to_owned();
        let staged = stage_outgoing(dir, &bytes).await?;
        let upload = client
            .upload(bytes, MediaType::Audio, UploadOptions::default())
            .await
            .map_err(|error| error.to_string())?;
        let message = audio_message(
            upload,
            AudioOptions {
                mimetype: Some(mime_owned.clone()),
                ptt: Some(false),
                ..Default::default()
            },
        );
        return Ok(Prepared {
            message,
            content: Content::Audio {
                media: media(Some(&mime_owned), Some(size), None, None),
                seconds: None,
                voice_note: false,
                waveform: Vec::new(),
            },
            thumbnail: None,
            body: Body::Staged(staged),
            mime: mime_owned,
            file_name: file_name.map(str::to_owned),
        });
    }
    let staged = stage_outgoing(dir, &bytes).await?;
    let upload = client
        .upload(bytes, MediaType::Document, UploadOptions::default())
        .await
        .map_err(|error| error.to_string())?;
    let name = file_name.unwrap_or("file").to_owned();
    let message = document_message(
        upload,
        DocumentOptions {
            mimetype: Some(mime_owned.clone()),
            file_name: Some(name.clone()),
            title: Some(name.clone()),
            ..Default::default()
        },
    );
    Ok(Prepared {
        message,
        content: Content::Document {
            media: media(Some(&mime_owned), Some(size), None, None),
            file_name: name.clone(),
            caption: None,
            pages: None,
        },
        thumbnail: None,
        body: Body::Staged(staged),
        mime: mime_owned,
        file_name: Some(name),
    })
}

/// Uploads a WebP sticker and builds its message without a library builder.
async fn prepare_sticker(client: &Client, bytes: Vec<u8>) -> Result<Prepared, String> {
    let (animated, width, height) = tokio::task::spawn_blocking({
        let bytes = bytes.clone();
        move || {
            let decoder = image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&bytes))
                .map_err(|error| error.to_string())?;
            let animated = decoder.has_animation();
            let (width, height) = image::ImageDecoder::dimensions(&decoder);
            Ok::<_, String>((animated, width, height))
        }
    })
    .await
    .map_err(|error| error.to_string())??;
    let upload = client
        .upload(bytes.clone(), MediaType::Sticker, UploadOptions::default())
        .await
        .map_err(|error| error.to_string())?;
    let message = wa::Message {
        sticker_message: MessageField::some(wa::message::StickerMessage {
            url: Some(upload.url),
            direct_path: Some(upload.direct_path),
            media_key: Some(upload.media_key.to_vec()),
            file_enc_sha256: Some(upload.file_enc_sha256.to_vec()),
            file_sha256: Some(upload.file_sha256.to_vec()),
            file_length: Some(upload.file_length),
            mimetype: Some("image/webp".to_owned()),
            media_key_timestamp: Some(upload.media_key_timestamp),
            is_animated: Some(animated),
            width: Some(width),
            height: Some(height),
            ..Default::default()
        }),
        ..Default::default()
    };
    Ok(Prepared {
        message,
        content: Content::Sticker {
            media: media(
                Some(&"image/webp".to_owned()),
                Some(bytes.len() as u64),
                Some(width),
                Some(height),
            ),
            animated,
        },
        thumbnail: None,
        body: Body::Bytes(bytes),
        mime: "image/webp".to_owned(),
        file_name: None,
    })
}

fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Searches GIPHY and downloads result stills. Empty queries list trending GIFs.
fn search_gifs(query: &str, key: &str, dir: &Path) -> Result<Vec<Gif>, GifError> {
    let plain = |message: String| GifError {
        message,
        bad_key: false,
    };
    if key.is_empty() {
        return Err(GifError {
            message: "GIF search needs a GIPHY API key.".to_owned(),
            bad_key: true,
        });
    }
    let url = if query.trim().is_empty() {
        format!("https://api.giphy.com/v1/gifs/trending?api_key={key}&limit=24&rating=pg-13")
    } else {
        format!(
            "https://api.giphy.com/v1/gifs/search?api_key={key}&q={}&limit=24&rating=pg-13",
            percent_encode(query.trim())
        )
    };
    let body = match http_get(&url) {
        Ok(mut response) => response
            .body_mut()
            .read_to_string()
            .map_err(|error| plain(format!("GIPHY request failed: {error}")))?,
        // Treat 401 and 403 as API-key failures for the picker.
        Err(ureq::Error::StatusCode(code @ (401 | 403))) => {
            return Err(GifError {
                message: format!("GIPHY rejected the API key (error {code})."),
                bad_key: true,
            });
        }
        Err(error) => return Err(plain(format!("GIPHY request failed: {error}"))),
    };
    let json: serde_json::Value = serde_json::from_str(&body)
        .map_err(|error| plain(format!("Invalid GIPHY response: {error}")))?;
    if let Some(message) = json["meta"]["msg"].as_str()
        && let Some(status) = json["meta"]["status"]
            .as_u64()
            .filter(|status| *status >= 400)
    {
        return Err(GifError {
            message: format!("GIPHY: {message}"),
            bad_key: status == 401 || status == 403,
        });
    }
    let data = json["data"]
        .as_array()
        .ok_or_else(|| plain("GIPHY response contained no results".to_owned()))?;
    std::fs::create_dir_all(dir).map_err(|error| plain(error.to_string()))?;
    let mut gifs: Vec<(Gif, Option<String>)> = data
        .iter()
        .filter_map(|item| {
            let id = item["id"].as_str()?.to_owned();
            let images = &item["images"];
            let pick = |names: &[&str], field: &str| {
                names
                    .iter()
                    .find_map(|name| images[*name][field].as_str().map(str::to_owned))
            };
            let mp4 = pick(&["fixed_width", "downsized_small", "original"], "mp4")?;
            let still = pick(
                &[
                    "fixed_width_small_still",
                    "fixed_width_still",
                    "original_still",
                ],
                "url",
            );
            let number = |name: &str| {
                images["fixed_width"][name]
                    .as_str()
                    .and_then(|value| value.parse::<u32>().ok())
                    .unwrap_or(200)
            };
            Some((
                Gif {
                    id,
                    still: None,
                    mp4,
                    width: number("width"),
                    height: number("height"),
                },
                still,
            ))
        })
        .collect();
    std::thread::scope(|scope| {
        for (gif, still) in &mut gifs {
            let Some(url) = still.clone() else {
                continue;
            };
            let path = dir.join(format!("{}.jpg", sanitize(&gif.id)));
            if path.exists() {
                gif.still = Some(path);
                continue;
            }
            let slot = &mut gif.still;
            scope.spawn(move || {
                let fetched =
                    http_get(&url).and_then(|mut response| response.body_mut().read_to_vec());
                if let Ok(bytes) = fetched
                    && std::fs::write(&path, bytes).is_ok()
                {
                    *slot = Some(path);
                }
            });
        }
    });
    Ok(gifs.into_iter().map(|(gif, _)| gif).collect())
}

/// Copies a sent attachment to media storage and builds its archive row.
async fn file_outbound(
    client: &Client,
    chat: &str,
    me: &str,
    dir: &Path,
    prepared: Prepared,
    caption: Option<String>,
    mentions: Vec<String>,
) -> Result<(Message, Vec<u8>), String> {
    outbound_row(client, chat, me, dir, prepared, caption, mentions)
        .store()
        .await
}

/// A sent attachment's archive row, with the local copy its media path names
/// still to be written.
struct Unfiled {
    row: Message,
    raw: Vec<u8>,
    body: Body,
    path: PathBuf,
}

impl Unfiled {
    /// Files the local copy. Until this runs, nothing is in media storage, so
    /// a row that is never published leaves no file without a message.
    async fn store(self) -> Result<(Message, Vec<u8>), String> {
        if let Some(dir) = self.path.parent() {
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(|error| error.to_string())?;
        }
        self.body.store(&self.path).await?;
        Ok((self.row, self.raw))
    }
}

/// Builds a sent attachment's archive row without touching media storage.
fn outbound_row(
    client: &Client,
    chat: &str,
    me: &str,
    dir: &Path,
    mut prepared: Prepared,
    caption: Option<String>,
    mentions: Vec<String>,
) -> Unfiled {
    if let Some(caption) = caption.filter(|caption| !caption.trim().is_empty()) {
        match &mut prepared.content {
            Content::Image { caption: slot, .. }
            | Content::Video { caption: slot, .. }
            | Content::Document { caption: slot, .. } => *slot = Some(caption.clone()),
            _ => {}
        }
        if let Some(image) = prepared.message.image_message.as_option_mut() {
            image.caption = Some(caption.clone());
        }
        if let Some(video) = prepared.message.video_message.as_option_mut() {
            video.caption = Some(caption.clone());
        }
        if let Some(document) = prepared.message.document_message.as_option_mut() {
            document.caption = Some(caption);
        }
    }
    if !mentions.is_empty() {
        prepared.message.set_context_info(wa::ContextInfo {
            mentioned_jid: mentions.clone(),
            ..Default::default()
        });
    }
    let id = client.generate_message_id();
    let path = media_path(
        dir,
        chat,
        &id,
        &prepared.mime,
        prepared.file_name.as_deref(),
    );
    let mut content = prepared.content;
    if let Some(media) = content.media_mut() {
        media.path = Some(path.clone());
    }
    let row = Message {
        id,
        chat: chat.to_owned(),
        sender: me.to_owned(),
        sender_name: None,
        from_me: true,
        timestamp: crate::util::now(),
        content,
        status: Delivery::Pending,
        delivered_at: None,
        read_at: None,
        quoted: None,
        reactions: Vec::new(),
        edited: false,
        mentions: mentions
            .into_iter()
            .filter_map(|id| {
                let user = id.split('@').next()?.to_owned();
                (!user.is_empty()).then_some(MentionRef { user, id })
            })
            .collect(),
        forwarded: false,
        thumbnail: prepared.thumbnail,
    };
    Unfiled {
        row,
        raw: prepared.message.encode_to_vec(),
        body: prepared.body,
        path,
    }
}

/// Decodes a history chunk off the worker thread.
fn parse_history(compressed: &[u8]) -> Result<ParsedHistory, String> {
    let mut stream = HistorySyncStream::new(compressed, MAX_DECOMPRESSED);
    let mut chats = Vec::new();
    loop {
        let conversation = match stream.next_conversation() {
            Ok(Some(conversation)) => conversation,
            Ok(None) => break,
            Err(error) => return Err(error.to_string()),
        };
        chats.push(parse_conversation(conversation));
    }
    let remainder = stream.remainder().map_err(|error| error.to_string())?;
    let push_names = remainder
        .pushnames
        .iter()
        .filter_map(|entry| Some((entry.id.clone()?, entry.pushname.clone()?)))
        .collect();
    let lids = remainder
        .phone_number_to_lid_mappings
        .iter()
        .filter_map(|entry| Some((entry.lid_jid.clone()?, entry.pn_jid.clone()?)))
        .collect();
    Ok(ParsedHistory {
        chats,
        push_names,
        lids,
        stickers: remainder.recent_stickers,
    })
}

fn parse_conversation(conversation: wa::Conversation) -> ParsedChat {
    let mut messages = Vec::new();
    let mut revoked = Vec::new();
    let mut newest = 0;
    let mut timer = conversation.ephemeral_expiration.and_then(|seconds| {
        disappearing::timer(
            seconds,
            conversation.ephemeral_setting_timestamp.unwrap_or(0),
        )
    });
    for entry in &conversation.messages {
        let Some(info) = entry.message.as_option() else {
            continue;
        };
        let Some(key) = info.key.as_option() else {
            continue;
        };
        let Some(id) = key.id.clone().filter(|id| !id.is_empty()) else {
            continue;
        };
        let Some(message) = info.message.as_option() else {
            continue;
        };
        let from_me = key.from_me.unwrap_or(false);
        let timestamp = info.message_timestamp.unwrap_or(0) as i64;
        newest = newest.max(timestamp);
        let base = message.get_base_message();
        if let Some(protocol) = base.protocol_message.as_option() {
            if let Some(update) = disappearing::from_message(base, timestamp)
                && timer.is_none_or(|known| update.updated_at >= known.updated_at)
            {
                timer = Some(update);
            }
            if protocol.r#type == Some(wa::message::protocol_message::Type::REVOKE)
                && let Some(target) = protocol.key.as_option().and_then(|key| key.id.clone())
            {
                revoked.push(target);
            }
            continue;
        }
        if base.reaction_message.is_set() {
            continue;
        }
        let Some(mut content) = classify(message) else {
            continue;
        };
        let sender = info
            .participant
            .clone()
            .or_else(|| key.participant.clone())
            .filter(|sender| !sender.is_empty())
            .or_else(|| key.remote_jid.clone());
        use wa::web_message_info::Status;
        // The phone files a view-once message as played once it was opened.
        if let Content::ViewOnce { opened, .. } = &mut content {
            *opened = matches!(info.status, Some(Status::PLAYED));
        }
        let mut status = if from_me {
            match info.status {
                Some(Status::READ) => Delivery::Read,
                Some(Status::PLAYED) => Delivery::Played,
                Some(Status::DELIVERY_ACK) => Delivery::Delivered,
                Some(Status::SERVER_ACK) => Delivery::Sent,
                // The phone is still sending it. Pending here means a send of
                // our own, which a restart fails and offers to retry.
                Some(Status::PENDING) => Delivery::Sent,
                Some(Status::ERROR) => Delivery::Failed,
                _ => Delivery::Sent,
            }
        } else {
            Delivery::None
        };
        // A group's individual receipts may be only a partial list. Only the
        // phone's aggregate status proves delivery/read for historical groups.
        if from_me
            && ChatKind::from_id(&conversation.id) != ChatKind::Group
            && status < Delivery::Read
        {
            if info
                .user_receipt
                .iter()
                .any(|receipt| receipt.read_timestamp.is_some())
            {
                status = Delivery::Read;
            } else if status < Delivery::Delivered
                && info
                    .user_receipt
                    .iter()
                    .any(|receipt| receipt.receipt_timestamp.is_some())
            {
                status = Delivery::Delivered;
            }
        }
        let quoted = context_of(base).and_then(|context| {
            let id = context.stanza_id.clone().filter(|id| !id.is_empty())?;
            Some(Quoted {
                mentions: Vec::new(),
                id,
                sender: context.participant.clone().unwrap_or_default(),
                sender_name: None,
                summary: context
                    .quoted_message
                    .as_option()
                    .and_then(classify)
                    .map(|content| content.summary())
                    .unwrap_or_default(),
            })
        });
        let reactions = info
            .reactions
            .iter()
            .filter_map(|reaction| {
                let text = reaction.text.clone().filter(|text| !text.is_empty())?;
                let key = reaction.key.as_option();
                let from_me = key.and_then(|key| key.from_me).unwrap_or(false);
                let who = key.and_then(|key| key.participant.clone());
                Some((
                    who,
                    from_me,
                    text,
                    reaction.sender_timestamp_ms.unwrap_or_default(),
                ))
            })
            .collect();
        messages.push(ParsedMessage {
            id,
            sender,
            from_me,
            push_name: non_empty(&info.push_name),
            timestamp,
            content,
            status,
            quoted,
            reactions,
            mentions: mentioned_of(base),
            forwarded: forwarded_of(base),
            thumbnail: thumbnail_of(base),
            raw: message.encode_to_vec(),
        });
    }
    let last_activity = conversation
        .conversation_timestamp
        .or(conversation.last_msg_timestamp)
        .map(|timestamp| timestamp as i64)
        .unwrap_or(0)
        .max(newest);
    use wa::conversation::EndOfHistoryTransferType as End;
    let more_on_phone = conversation
        .end_of_history_transfer_type
        .map(|end| match end {
            End::COMPLETE_BUT_MORE_MESSAGES_REMAIN_ON_PRIMARY
            | End::COMPLETE_ON_DEMAND_SYNC_BUT_MORE_MSG_REMAIN_ON_PRIMARY => true,
            End::COMPLETE_AND_NO_MORE_MESSAGE_REMAIN_ON_PRIMARY
            | End::COMPLETE_ON_DEMAND_SYNC_WITH_MORE_MSG_ON_PRIMARY_BUT_NO_ACCESS => false,
        });
    ParsedChat {
        id: conversation.id.clone(),
        name: non_empty(&conversation.display_name).or_else(|| non_empty(&conversation.name)),
        unread: conversation.unread_count,
        archived: conversation.archived.unwrap_or(false),
        pinned: conversation.pinned.unwrap_or(0) > 0,
        muted_until: conversation
            .mute_end_time
            .filter(|end| *end > 0)
            .map(|end| seconds(end as i64)),
        last_activity,
        pn_jid: conversation.pn_jid.clone(),
        lid_jid: conversation.lid_jid.clone(),
        more_on_phone,
        timer,
        messages,
        revoked,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_full_size_picture_lookup_is_not_repeated() {
        assert_eq!(picture_preview_modes(true), &[false]);
        assert_eq!(picture_preview_modes(false), &[true, false]);
    }

    #[test]
    fn a_stalled_http_server_times_out_instead_of_hanging() {
        // Accepts the connection and never answers.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let started = std::time::Instant::now();
        let result = http_get_within(&url, Duration::from_millis(300));
        assert!(matches!(result, Err(ureq::Error::Timeout(_))), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
        drop(listener);
    }

    #[test]
    fn link_previews_only_open_web_addresses() {
        assert_eq!(
            preview_url("example.com/a".into()).as_deref(),
            Some("https://example.com/a")
        );
        assert_eq!(
            preview_url("localhost:8080/x".into()).as_deref(),
            Some("https://localhost:8080/x")
        );
        assert_eq!(
            preview_url("HTTP://example.com".into()).as_deref(),
            Some("HTTP://example.com")
        );
        assert_eq!(
            preview_url("en.wikipedia.org/wiki/Help:Contents".into()).as_deref(),
            Some("https://en.wikipedia.org/wiki/Help:Contents")
        );
        assert_eq!(
            preview_url("example.com/a?t=1:2".into()).as_deref(),
            Some("https://example.com/a?t=1:2")
        );
        assert_eq!(
            preview_url("example.com/redirect?u=http://x".into()).as_deref(),
            Some("https://example.com/redirect?u=http://x")
        );
        assert_eq!(
            preview_url("example.com#a://b".into()).as_deref(),
            Some("https://example.com#a://b")
        );
        for bad in [
            "file:///etc/hosts",
            "data:text/html,a://b",
            "mailto:a@b.c?u=http://x",
            "smb://server/share",
            "someapp://do?x=1",
            "mailto:a@b.c",
            "javascript:alert(1)",
        ] {
            assert_eq!(preview_url(bad.into()), None, "{bad}");
        }
    }

    #[test]
    fn uploaded_jpegs_lose_their_metadata_but_keep_their_orientation() {
        let picture = image::RgbImage::from_pixel(8, 4, image::Rgb([90, 120, 200]));
        let mut plain = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut plain)
            .encode_image(&picture)
            .expect("fixture");
        // APP1 with a big-endian TIFF header: orientation 6 (rotate 90) and a
        // marker string standing in for location data.
        let mut exif =
            b"Exif\0\0MM\0\x2A\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0SECRET-GPS"
                .to_vec();
        let length = (exif.len() + 2) as u16;
        let mut tagged = plain[..2].to_vec();
        tagged.extend_from_slice(&[0xFF, 0xE1]);
        tagged.extend_from_slice(&length.to_be_bytes());
        tagged.append(&mut exif);
        tagged.extend_from_slice(&plain[2..]);
        assert!(tagged.windows(10).any(|window| window == b"SECRET-GPS"));
        let (jpeg, _, width, height) = upload_jpeg(&tagged, false).expect("encodes");
        assert!(!jpeg.windows(10).any(|window| window == b"SECRET-GPS"));
        assert!(!jpeg.windows(4).any(|window| window == b"Exif"));
        assert_eq!((width, height), (4, 8), "rotated upright before encoding");
    }

    #[test]
    fn uploaded_jpegs_keep_their_rgb_colour_profile() {
        use image::ImageEncoder as _;
        let picture = image::RgbImage::from_pixel(8, 4, image::Rgb([90, 120, 200]));
        // A minimal stand-in profile: 128 bytes with the "RGB " colour space.
        let mut profile = vec![0u8; 128];
        profile[16..20].copy_from_slice(b"RGB ");
        profile[36..40].copy_from_slice(b"acsp");
        profile[100..110].copy_from_slice(b"MARK-P3-XY");
        let mut tagged = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut tagged);
        encoder.set_icc_profile(profile.clone()).expect("profile");
        encoder.encode_image(&picture).expect("fixture");
        let (jpeg, thumbnail, _, _) = upload_jpeg(&tagged, false).expect("encodes");
        let carries = |bytes: &[u8]| bytes.windows(10).any(|window| window == b"MARK-P3-XY");
        assert!(carries(&jpeg), "full picture keeps its profile");
        assert!(carries(&thumbnail.expect("thumbnail")));
        // A profile for another colour space is not carried over.
        let mut cmyk = profile;
        cmyk[16..20].copy_from_slice(b"CMYK");
        let mut other = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut other);
        encoder.set_icc_profile(cmyk).expect("profile");
        encoder.encode_image(&picture).expect("fixture");
        let (jpeg, _, _, _) = upload_jpeg(&other, false).expect("encodes");
        assert!(!carries(&jpeg));
    }

    #[test]
    fn phone_picture_limits_reject_extreme_dimensions_before_decoding_pixels() {
        let image = image::DynamicImage::new_rgb8(8193, 1);
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        assert!(decode_upload_picture(bytes.get_ref(), true).is_err());
        assert!(decode_upload_picture(bytes.get_ref(), false).is_ok());
    }

    #[test]
    fn only_phone_playable_audio_is_sent_as_an_audio_message() {
        let sent_as = |name: &str| {
            let mime = mime_guess2::from_path(name)
                .first_or_octet_stream()
                .to_string();
            whatsapp_audio_mime(&mime)
        };
        assert_eq!(sent_as("song.mp3"), Some("audio/mpeg"));
        assert_eq!(sent_as("memo.m4a"), Some("audio/mp4"));
        assert_eq!(sent_as("clip.aac"), Some("audio/aac"));
        assert_eq!(sent_as("note.ogg"), Some("audio/ogg"));
        assert_eq!(sent_as("note.opus"), Some("audio/ogg"));
        // These would arrive as an unplayable audio message converted on the
        // phone, not as the file that was attached (#162).
        for document in ["take.wav", "album.flac", "loop.aiff", "old.wma", "x.weba"] {
            assert_eq!(sent_as(document), None, "{document}");
        }
    }

    use super::*;

    #[test]
    fn fallback_names_read_as_phones_or_ids() {
        assert_eq!(
            fallback_name("393331234567@s.whatsapp.net"),
            "+39 333 123 456 7"
        );
        assert_eq!(fallback_name("1-2@g.us"), "Group");
        assert_eq!(fallback_name("42@lid"), "42");
    }

    #[test]
    fn media_paths_keep_document_names_and_map_mimes() {
        let dir = Path::new("/cache");
        assert_eq!(
            media_path(dir, "1@s.whatsapp.net", "ABC", "image/jpeg", None),
            PathBuf::from("/cache/1_s_whatsapp_net-ABC.jpg")
        );
        assert_eq!(
            media_path(
                dir,
                "1@s.whatsapp.net",
                "ABC",
                "application/pdf",
                Some("tax return.pdf")
            ),
            PathBuf::from("/cache/ABC-tax_return.pdf")
        );
        assert_eq!(extension_for("audio/ogg; codecs=opus", None), "ogg");
        assert_eq!(extension_for("application/x-unknown", None), "x-unknown");
    }

    #[test]
    fn media_paths_stay_within_the_file_name_limit() {
        let dir = Path::new("/cache");
        let long = format!("{}.pdf", "\u{e9}".repeat(300));
        let name = |chat: &str, id: &str, mime: &str, file: Option<&str>| {
            media_path(dir, chat, id, mime, file)
                .file_name()
                .unwrap()
                .len()
        };
        assert!(name("1@s.whatsapp.net", "ABC", "application/pdf", Some(&long)) <= 255);
        let ascii = format!("{}.pdf", "a".repeat(400));
        assert!(name("1@s.whatsapp.net", "ABC", "application/pdf", Some(&ascii)) <= 255);
        assert!(name(&"c".repeat(400), &"i".repeat(400), "image/jpeg", None) <= 255);
        assert!(
            name(
                "1@s.whatsapp.net",
                "ABC",
                &format!("x/{}", "e".repeat(300)),
                None
            ) <= 255
        );
        assert_eq!(
            media_path(
                dir,
                "1@s.whatsapp.net",
                "ABC",
                "application/pdf",
                Some("tax return.pdf")
            ),
            PathBuf::from("/cache/ABC-tax_return.pdf"),
            "ordinary names are unchanged"
        );
    }

    #[test]
    fn media_without_a_file_name_is_saved_under_an_extension_that_opens() {
        for (mime, extension) in [
            ("video/quicktime", "mov"),
            ("video/x-m4v", "m4v"),
            ("video/x-matroska", "mkv"),
            ("video/x-msvideo", "avi"),
            ("video/3gpp2", "3g2"),
            ("audio/3gpp", "3gp"),
            ("audio/x-wav", "wav"),
            ("audio/wave", "wav"),
            ("audio/x-m4a", "m4a"),
            ("audio/x-aac", "aac"),
            ("audio/x-flac", "flac"),
            ("audio/x-aiff", "aiff"),
            ("audio/x-caf", "caf"),
        ] {
            assert_eq!(extension_for(mime, None), extension, "{mime}");
        }

        // A click on downloaded media opens it only when `open_policy` knows
        // the extension. These are the types WhatsApp clients and this app
        // send as inline pictures, video and audio.
        let saved =
            |mime: &str| media_path(Path::new("/cache"), "1@s.whatsapp.net", "ABC", mime, None);
        for mime in [
            "image/jpeg",
            "image/png",
            "image/webp",
            "image/gif",
            "image/heic",
            "video/mp4",
            "video/3gpp",
            "video/quicktime",
            "video/webm",
            "video/x-matroska",
            "audio/ogg; codecs=opus",
            "audio/mpeg",
            "audio/mp3",
            "audio/mp4",
            "audio/x-m4a",
            "audio/aac",
            "audio/amr",
            "audio/wav",
            "audio/x-wav",
            "audio/flac",
        ] {
            let path = saved(mime);
            assert!(
                crate::open_policy::opens_in_viewer(&path),
                "{mime} is saved as {}, which a click would not open",
                path.display()
            );
        }

        // SVG can carry script and opens in a browser, so it keeps a name
        // that is only revealed in Finder.
        assert!(!crate::open_policy::opens_in_viewer(&saved(
            "image/svg+xml"
        )));
    }

    #[test]
    fn copied_originals_are_only_fetched_over_https() {
        // Rejected before any request is made.
        for url in [
            "http://media.example/a.gif",
            "file:///tmp/a.gif",
            "ftp://x/a.gif",
        ] {
            assert!(fetch_animation(url).is_err(), "{url}");
        }
    }

    #[test]
    fn classification_covers_text_and_media() {
        let text = wa::Message::text("hello");
        assert_eq!(classify(&text), Some(Content::text("hello")));
        let image = wa::Message {
            image_message: whatsapp_rust::prelude::MessageField::some(wa::message::ImageMessage {
                caption: Some("look".into()),
                mimetype: Some("image/jpeg".into()),
                file_length: Some(10),
                width: Some(4),
                height: Some(3),
                jpeg_thumbnail: Some(vec![0xff, 0xd8]),
                ..Default::default()
            }),
            ..Default::default()
        };
        match classify(&image) {
            Some(Content::Image { caption, media }) => {
                assert_eq!(caption.as_deref(), Some("look"));
                assert_eq!(media.mime, "image/jpeg");
                assert_eq!((media.width, media.height), (Some(4), Some(3)));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(thumbnail_of(&image), Some(vec![0xff, 0xd8]));
        assert_eq!(classify(&wa::Message::default()), None);
    }

    #[test]
    fn view_once_media_is_classified_as_view_once_wherever_it_appears() {
        let view_once = |what| {
            Some(Content::ViewOnce {
                what,
                opened: false,
            })
        };
        let flagged = wa::Message {
            image_message: MessageField::some(wa::message::ImageMessage {
                mimetype: Some("image/jpeg".into()),
                view_once: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(classify(&flagged), view_once(ViewOnce::Photo));
        let wrapped = wa::Message {
            view_once_message_v2: MessageField::some(wa::message::FutureProofMessage {
                message: MessageField::some(wa::Message {
                    video_message: MessageField::some(Default::default()),
                    ..Default::default()
                }),
            }),
            ..Default::default()
        };
        assert_eq!(classify(&wrapped), view_once(ViewOnce::Video));
        let voice = wa::Message {
            audio_message: MessageField::some(wa::message::AudioMessage {
                ptt: Some(true),
                view_once: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(classify(&voice), view_once(ViewOnce::Voice));
        // A reply carries the quoted view-once photo, never its media.
        let (worker, _events, _inbox, _wa) = super::receipt_tests::worker();
        let reply = wa::Message::text_with_context(
            "Duh",
            wa::ContextInfo {
                stanza_id: Some("opened".into()),
                quoted_message: MessageField::some(flagged),
                ..Default::default()
            },
        );
        let quoted = worker.quoted_of(reply.get_base_message()).expect("quote");
        assert_eq!(quoted.summary, "View once photo");
    }

    #[test]
    fn link_previews_and_mentions_come_from_extended_text() {
        let message = wa::Message {
            extended_text_message: whatsapp_rust::prelude::MessageField::some(
                wa::message::ExtendedTextMessage {
                    text: Some("see spotifast.rocks @123456@lid".into()),
                    matched_text: Some("https://spotifast.rocks/".into()),
                    title: Some("spotifast.rocks".into()),
                    description: Some("Spotify, native and fast".into()),
                    context_info: whatsapp_rust::prelude::MessageField::some(wa::ContextInfo {
                        mentioned_jid: vec!["123456@lid".into()],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            ),
            ..Default::default()
        };
        match classify(&message) {
            Some(Content::Text { preview, .. }) => {
                let preview = preview.expect("preview");
                assert_eq!(preview.url, "https://spotifast.rocks/");
                assert_eq!(preview.title.as_deref(), Some("spotifast.rocks"));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(mentioned_of(&message), vec!["123456@lid".to_owned()]);
    }

    #[test]
    fn outgoing_mentions_share_context_with_a_quote() {
        let mentions = vec!["491702222222@s.whatsapp.net".to_owned()];
        let message = outgoing_text(
            "hello @491702222222".to_owned(),
            Some(wa::ContextInfo {
                stanza_id: Some("quoted".to_owned()),
                ..Default::default()
            }),
            &mentions,
        );

        assert_eq!(message.text_content(), Some("hello @491702222222"));
        let context = context_of(&message).expect("text context");
        assert_eq!(context.stanza_id.as_deref(), Some("quoted"));
        assert_eq!(context.mentioned_jid, mentions);
    }

    #[test]
    fn forwarded_rows_keep_content_but_reset_conversation_state() {
        let source = Message {
            id: "source".into(),
            chat: "one@s.whatsapp.net".into(),
            sender: "one@s.whatsapp.net".into(),
            sender_name: Some("Ada".into()),
            from_me: false,
            timestamp: 10,
            content: Content::text("hello"),
            status: Delivery::Read,
            delivered_at: Some(11),
            read_at: Some(12),
            quoted: Some(Quoted {
                id: "quoted".into(),
                sender: "two@s.whatsapp.net".into(),
                sender_name: Some("Bob".into()),
                summary: "earlier".into(),
                mentions: Vec::new(),
            }),
            reactions: vec![Reaction {
                sender: "two@s.whatsapp.net".into(),
                from_me: false,
                emoji: "👍".into(),
                sent_at: 0,
            }],
            edited: true,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: Some(vec![1]),
        };
        let mention = MentionRef {
            user: "3".into(),
            id: "3@s.whatsapp.net".into(),
        };

        let forwarded = forwarded_row(
            source,
            "target@g.us".into(),
            "me@s.whatsapp.net".into(),
            "new".into(),
            20,
            vec![mention.clone()],
            Some(vec![2]),
        );

        assert_eq!(forwarded.id, "new");
        assert_eq!(forwarded.chat, "target@g.us");
        assert_eq!(forwarded.sender, "me@s.whatsapp.net");
        assert!(forwarded.from_me && forwarded.forwarded);
        assert_eq!(forwarded.timestamp, 20);
        assert_eq!(forwarded.status, Delivery::Pending);
        assert!(forwarded.delivered_at.is_none() && forwarded.read_at.is_none());
        assert!(forwarded.quoted.is_none() && forwarded.reactions.is_empty());
        assert!(!forwarded.edited);
        assert_eq!(forwarded.mentions, vec![mention]);
        assert_eq!(forwarded.thumbnail, Some(vec![2]));
        assert_eq!(forwarded.content, Content::text("hello"));
    }

    #[test]
    fn pictures_get_a_thumbnail_and_a_jpeg_body() {
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            300,
            200,
            image::Rgba([200, 30, 30, 255]),
        ));
        let jpeg = encode_jpeg(&image, 80, None).expect("encodes");
        assert_eq!(&jpeg[..2], &[0xff, 0xd8]);
        let thumbnail = thumbnail_jpeg(&image, None).expect("thumbnail");
        let small = image::load_from_memory(&thumbnail).expect("decodes");
        assert!(small.width() <= THUMBNAIL_SIDE && small.height() <= THUMBNAIL_SIDE);
    }

    #[test]
    fn millisecond_timestamps_are_normalised() {
        assert_eq!(seconds(1_700_000_000), 1_700_000_000);
        assert_eq!(seconds(1_700_000_000_000), 1_700_000_000);
        assert_eq!(seconds(-1), 0);
    }
}

#[cfg(test)]
mod receipt_tests {
    use super::*;
    use crate::model::{Content, Delivery, Message};

    const ME: &str = "15550001111@s.whatsapp.net";
    const PEER: &str = "4917663430455@s.whatsapp.net";
    const PEER_LID: &str = "167650256810092@lid";

    #[tokio::test]
    async fn worker_tick_does_not_burst_after_a_stall() {
        assert_eq!(
            worker_tick().missed_tick_behavior(),
            tokio::time::MissedTickBehavior::Delay
        );
    }

    /// Creates a test worker with an in-memory archive and open channels.
    #[test]
    fn group_questions_wait_in_line() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker
            .archive
            .ensure_chat("1-1@g.us", "Group")
            .expect("chat");
        worker
            .archive
            .ensure_chat("2-2@g.us", "Group")
            .expect("chat");
        worker.request_group_info("1-1@g.us", false);
        worker.request_group_info("2-2@g.us", false);
        worker.request_group_info("1-1@g.us", false);
        assert_eq!(worker.group_info_queue.len(), 2, "asked once each");
        // A group already asked about is not queued again, even if still unnamed.
        worker
            .archive
            .ensure_chat("3-3@g.us", "Group")
            .expect("chat");
        worker.group_info_requested.insert("3-3@g.us".into());
        worker.request_group_info("3-3@g.us", false);
        assert_eq!(worker.group_info_queue.len(), 2, "already asked");
        // Forced requests go to the front.
        worker.request_group_info("1-1@g.us", true);
        assert_eq!(
            worker.group_info_queue.front().map(String::as_str),
            Some("1-1@g.us")
        );
        // Without a client, processing schedules a retry.
        worker.pump_group_info();
        assert!(worker.group_info_queue.is_empty() || worker.group_info_retry.len() >= 2);
        // Permanent failures are not requeued, nor asked again unforced.
        worker.group_info_retry.clear();
        worker.group_info_queue.clear();
        worker
            .archive
            .ensure_chat("gone@g.us", "Group")
            .expect("chat");
        worker.group_info_requested.insert("gone@g.us".into());
        worker.handle_failed_group("gone@g.us".to_owned(), true);
        assert!(worker.group_info_retry.is_empty());
        worker.request_group_info("gone@g.us", false);
        assert!(worker.group_info_queue.is_empty(), "final failure");
        // A group update still asks, once, however many arrive.
        worker.request_group_info("2-2@g.us", false);
        worker.request_group_info("gone@g.us", true);
        worker.request_group_info("gone@g.us", true);
        assert_eq!(
            Vec::from(worker.group_info_queue.clone()),
            ["gone@g.us", "2-2@g.us"]
        );
        // Retry transient failures after their delay.
        worker.group_info_requested.insert("busy@g.us".into());
        worker.handle_failed_group("busy@g.us".to_owned(), false);
        assert_eq!(worker.group_info_retry.len(), 1);
        assert_eq!(worker.group_info_tries.get("busy@g.us"), Some(&1));
        assert!(!worker.group_info_requested.contains("busy@g.us"));
        // Forcing a group with a pending retry drops the retry.
        worker.request_group_info("busy@g.us", true);
        assert!(worker.group_info_retry.is_empty());
        assert_eq!(
            worker.group_info_queue.front().map(String::as_str),
            Some("busy@g.us")
        );
    }

    pub(super) fn worker() -> (
        Worker,
        std::sync::mpsc::Receiver<Event>,
        mpsc::UnboundedReceiver<Command>,
        mpsc::UnboundedReceiver<BotEvent>,
    ) {
        let (events, events_rx) = std::sync::mpsc::channel();
        let (commands, inbox) = mpsc::unbounded_channel();
        let (wa_sender, wa_events) = mpsc::unbounded_channel();
        let root =
            std::env::temp_dir().join(format!("whatsapp-worker-test-{}", std::process::id()));
        let worker = Worker {
            downloads: Default::default(),
            upload_budget: Default::default(),
            media_budget: media_budget::MediaBudget::new(None),
            dirs: AppDirs::under(&root),
            events,
            commands,
            waker: Waker::default(),
            archive: Archive::in_memory().expect("archive"),
            client: None,
            handle: None,
            wa_sender,
            bot_generation: 0,
            me_pn: Some(ME.to_owned()),
            me_lid: None,
            me_name: None,
            me_about: None,
            lid_to_pn: HashMap::new(),
            contacts: HashMap::new(),
            status: LinkStatus::Connected,
            pairing_phone: None,
            pair_code: None,
            qr: None,
            syncing: false,
            sync_deadline: None,
            group_info_requested: HashSet::new(),
            group_info_queue: std::collections::VecDeque::new(),
            group_info_tries: HashMap::new(),
            group_info_retry: Vec::new(),
            presence_subscribed: HashSet::new(),
            presence_wanted: None,
            presence_hidden: false,
            send_tails: HashMap::new(),
            pending_older: HashMap::new(),
            local_revokes: HashSet::new(),
            admin_revokes: HashMap::new(),
            older_warned: HashSet::new(),
            pending_avatars: HashMap::new(),
            sticker_pace: Default::default(),
            sticker_cursor: None,
            stickers_requested: false,
            sticker_failed: HashSet::new(),
            sticker_download_failed: HashSet::new(),
            sticker_download_expired: HashSet::new(),
            sticker_fetches: HashSet::new(),
            sticker_downloads: HashSet::new(),
            read_syncs: HashMap::new(),
            early: Default::default(),
            link_watch: Default::default(),
        };
        (worker, events_rx, inbox, wa_events)
    }

    #[tokio::test]
    async fn over_budget_prunes_old_received_attachments_and_tells_the_interface() {
        let (mut worker, events, mut inbox, _wa) = worker();
        let root = tempfile::tempdir().unwrap();
        worker.dirs = AppDirs::under(root.path());
        worker.media_budget = media_budget::MediaBudget::new(Some(1000));
        worker.archive.ensure_chat(PEER, "Fixture").unwrap();
        let dir = worker.dirs.media_cache_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let long_ago = std::time::SystemTime::now() - Duration::from_secs(3 * 86_400);
        let stored = |id: &str, from_me: bool| {
            let path = dir.join(format!("{id}.jpg"));
            std::fs::write(&path, vec![0u8; 800]).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_times(
                    std::fs::FileTimes::new()
                        .set_modified(long_ago)
                        .set_accessed(long_ago),
                )
                .unwrap();
            let mut message = own_message(id, 100);
            message.from_me = from_me;
            message.sender = if from_me { ME.into() } else { PEER.into() };
            message.content = Content::Image {
                caption: None,
                media: Media {
                    path: Some(path.clone()),
                    ..media(None, None, None, None)
                },
            };
            worker.archive.insert_message(&message, None).unwrap();
            path
        };
        let received = stored("received", false);
        let sent = stored("sent", true);
        worker
            .handle_command(Command::MediaMeasured { bytes: 1600 })
            .await;
        let pruned = tokio::time::timeout(Duration::from_secs(10), inbox.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(&pruned, Command::MediaPruned { removed, bytes: 800 } if removed == &[(PEER.to_owned(), "received".to_owned(), received.clone())])
        );
        worker.handle_command(pruned).await;
        assert!(
            !received.exists(),
            "the received picture can be downloaded again"
        );
        assert!(sent.exists(), "our own attachment is never deleted");
        let row = worker.archive.message(PEER, "received").unwrap().unwrap();
        assert!(row.content.media().unwrap().path.is_none());
        assert!(events.try_iter().any(|event| matches!(
            event,
            Event::MessageUpdated(message) if message.id == "received" && message.content.media().unwrap().path.is_none()
        )));
        // Under budget again, a new download does not prune.
        assert!(!worker.media_budget.added(100));
        // A late completion must not erase a subsequently downloaded file.
        std::fs::write(&received, b"again").unwrap();
        worker
            .archive
            .set_media_path(PEER, "received", &received)
            .unwrap();
        worker
            .handle_command(Command::MediaPruned {
                removed: vec![(PEER.into(), "received".into(), received.clone())],
                bytes: 805,
            })
            .await;
        assert_eq!(
            worker
                .archive
                .message(PEER, "received")
                .unwrap()
                .unwrap()
                .content
                .media()
                .unwrap()
                .path
                .as_ref(),
            Some(&received)
        );
    }

    #[test]
    fn requested_media_repairs_moved_files_and_clears_missing_files() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.dirs = AppDirs::under(
            &std::env::temp_dir().join(format!("whatsapp-media-test-{}", std::process::id())),
        );
        worker.archive.ensure_chat(PEER, "Fixture").unwrap();
        let dir = worker.dirs.media_cache_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fixture.jpg");
        std::fs::write(&path, b"fixture").unwrap();
        let mut message = own_message("image", 100);
        message.content = Content::Image {
            caption: None,
            media: Media {
                path: Some(dir.join("old-container/fixture.jpg")),
                ..media(None, None, None, None)
            },
        };
        worker.archive.insert_message(&message, None).unwrap();
        worker.polish(&mut message);
        assert_eq!(message.content.media().unwrap().path.as_ref(), Some(&path));
        assert_eq!(
            worker
                .archive
                .message(PEER, "image")
                .unwrap()
                .unwrap()
                .content
                .media()
                .unwrap()
                .path
                .as_ref(),
            Some(&path)
        );
        std::fs::remove_file(&path).unwrap();
        worker.polish(&mut message);
        assert!(message.content.media().unwrap().path.is_none());
        assert!(
            worker
                .archive
                .message(PEER, "image")
                .unwrap()
                .unwrap()
                .content
                .media()
                .unwrap()
                .path
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&worker.dirs.cache);
    }

    #[test]
    fn cached_avatar_is_available_without_a_network_client() {
        let (mut worker, events, _inbox, _wa) = worker();
        worker.dirs = AppDirs::under(
            &std::env::temp_dir().join(format!("whatsapp-avatar-test-{}", std::process::id())),
        );
        let path = worker.avatar_file(PEER, false);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"fixture").unwrap();
        worker.fetch_avatar(PEER.into(), false);
        assert!(events.try_iter().any(
            |event| matches!(event, Event::Avatar { path: Some(found), .. } if found == path)
        ));
        let _ = std::fs::remove_dir_all(&worker.dirs.cache);
    }

    #[tokio::test]
    async fn failed_avatar_refresh_keeps_the_cached_picture_and_stops_retrying() {
        let (mut worker, events, _inbox, _wa) = worker();
        let root = tempfile::tempdir().unwrap();
        worker.dirs = AppDirs::under(root.path());
        let path = worker.avatar_file(PEER, false);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"cached portrait").unwrap();
        for attempts in 1..=3 {
            worker
                .handle_command(Command::AvatarFailed {
                    id: PEER.into(),
                    full: false,
                    attempts,
                })
                .await;
            assert_eq!(
                worker.pending_avatars.get(&(PEER.into(), false)).copied(),
                Some(if attempts < 3 {
                    AvatarRetry::Pending(attempts)
                } else {
                    AvatarRetry::GaveUp
                })
            );
        }
        assert!(events.try_iter().next().is_none());
        assert_eq!(std::fs::read(&path).unwrap(), b"cached portrait");
        worker.fetch_avatar(PEER.into(), false);
        assert!(events.try_iter().any(
            |event| matches!(event, Event::Avatar { path: Some(found), .. } if found == path)
        ));
    }

    #[tokio::test]
    async fn opening_the_picker_retries_failed_stickers_but_not_expired_ones() {
        let (mut worker, _events, _inbox, _wa) = worker();
        for (id, error) in [
            ("expired", downloads::EXPIRED_NOTICE),
            ("failed", "connection reset"),
        ] {
            worker.stickers_requested = true;
            worker.sticker_downloads.insert((PEER.into(), id.into()));
            let token = worker.downloads.admit(PEER, id).unwrap().unwrap();
            worker
                .handle_command(Command::Downloaded {
                    chat: PEER.into(),
                    id: id.into(),
                    token,
                    result: Err(error.into()),
                })
                .await;
        }
        let expired = (PEER.to_owned(), "expired".to_owned());
        let failed = (PEER.to_owned(), "failed".to_owned());
        assert!(worker.sticker_download_expired.contains(&expired));
        assert!(!worker.sticker_download_failed.contains(&expired));
        assert!(worker.sticker_download_failed.contains(&failed));
        assert!(!worker.sticker_download_expired.contains(&failed));
        worker.handle_command(Command::RecentStickers).await;
        assert!(worker.sticker_download_failed.is_empty());
        assert!(worker.sticker_download_expired.contains(&expired));
    }

    #[tokio::test]
    async fn given_up_avatar_is_rearmed_on_reconnect_only() {
        let (mut worker, events, _inbox, _wa) = worker();
        let root = tempfile::tempdir().unwrap();
        worker.dirs = AppDirs::under(root.path());
        let key = (PEER.to_owned(), false);
        for attempts in 1..=3 {
            worker
                .handle_command(Command::AvatarFailed {
                    id: PEER.into(),
                    full: false,
                    attempts,
                })
                .await;
        }
        assert_eq!(
            worker.pending_avatars.get(&key).copied(),
            Some(AvatarRetry::GaveUp)
        );
        // The periodic retry leaves a given-up lookup alone.
        worker.retry_avatars();
        assert_eq!(
            worker.pending_avatars.get(&key).copied(),
            Some(AvatarRetry::GaveUp)
        );
        worker.rearm_avatars();
        assert_eq!(
            worker.pending_avatars.get(&key).copied(),
            Some(AvatarRetry::Pending(0))
        );
        // A fresh request while offline revives a given-up key too.
        worker
            .pending_avatars
            .insert(key.clone(), AvatarRetry::GaveUp);
        worker.fetch_avatar(PEER.into(), false);
        assert_eq!(
            worker.pending_avatars.get(&key).copied(),
            Some(AvatarRetry::Pending(0))
        );
        // ...but keeps an existing count rather than resetting it.
        worker
            .pending_avatars
            .insert(key.clone(), AvatarRetry::Pending(2));
        worker.fetch_avatar(PEER.into(), false);
        assert_eq!(
            worker.pending_avatars.get(&key).copied(),
            Some(AvatarRetry::Pending(2))
        );
        assert!(events.try_iter().next().is_none());
    }

    #[tokio::test]
    async fn a_staged_outgoing_file_is_moved_into_place_or_removed() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("media");
        let files = || {
            std::fs::read_dir(&dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect::<Vec<_>>()
        };
        let abandoned = stage_outgoing(&dir, b"failed upload").await.unwrap();
        assert!(abandoned.0.starts_with(&dir));
        assert!(abandoned.0.extension().is_some_and(|ext| ext == "part"));
        assert_eq!(std::fs::read(&abandoned.0).unwrap(), b"failed upload");
        drop(abandoned);
        assert!(files().is_empty());

        let staged = stage_outgoing(&dir, b"large video").await.unwrap();
        let target = dir.join("sent.mp4");
        Body::Staged(staged).store(&target).await.unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"large video");
        let plain = dir.join("sent.jpg");
        Body::Bytes(b"small picture".to_vec())
            .store(&plain)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&plain).unwrap(), b"small picture");
        let mut names = files();
        names.sort();
        assert_eq!(names, ["sent.jpg", "sent.mp4"]);
    }

    #[test]
    fn avatar_is_replaced_atomically_and_unchanged_bytes_only_renew_its_age() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("avatars").join("peer.jpg");
        assert_eq!(store_avatar(&path, b"first"), Ok(true));
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        let old = std::time::SystemTime::now() - Duration::from_secs(3 * 24 * 60 * 60);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(store_avatar(&path, b"first"), Ok(false));
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        assert!(std::fs::metadata(&path).unwrap().modified().unwrap() > old);
        assert_eq!(store_avatar(&path, b"second"), Ok(true));
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["peer.jpg"]);
    }

    #[tokio::test]
    async fn unchanged_avatar_refresh_is_not_announced_again() {
        let (mut worker, events, _inbox, _wa) = worker();
        let root = tempfile::tempdir().unwrap();
        worker.dirs = AppDirs::under(root.path());
        let path = worker.avatar_file(PEER, false);
        worker
            .pending_avatars
            .insert((PEER.into(), false), AvatarRetry::Pending(1));
        worker
            .handle_command(Command::AvatarFetched {
                id: PEER.into(),
                full: false,
                path: Some(path.clone()),
                changed: false,
            })
            .await;
        assert!(worker.pending_avatars.is_empty());
        assert!(events.try_iter().next().is_none());
        worker
            .handle_command(Command::AvatarFetched {
                id: PEER.into(),
                full: false,
                path: Some(path.clone()),
                changed: true,
            })
            .await;
        assert!(events.try_iter().any(
            |event| matches!(event, Event::Avatar { path: Some(found), .. } if found == path)
        ));
    }

    #[tokio::test]
    async fn successful_avatar_removal_cannot_restore_an_old_picture_on_relaunch() {
        let (mut worker, events, _inbox, _wa) = worker();
        let root = tempfile::tempdir().unwrap();
        worker.dirs = AppDirs::under(root.path());
        let path = worker.avatar_file(PEER, false);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"old portrait").unwrap();
        worker
            .pending_avatars
            .insert((PEER.into(), false), AvatarRetry::Pending(2));
        worker
            .handle_command(Command::AvatarFetched {
                id: PEER.into(),
                full: false,
                path: None,
                changed: true,
            })
            .await;
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        assert!(worker.pending_avatars.is_empty());
        worker.fetch_avatar(PEER.into(), false);
        let pictures: Vec<_> = events.try_iter().collect();
        assert_eq!(pictures.len(), 2);
        assert!(
            pictures
                .iter()
                .all(|event| matches!(event, Event::Avatar { path: None, .. }))
        );
        assert!(worker.pending_avatars.is_empty());
    }

    #[test]
    fn quote_window_contains_target_and_is_bounded_in_both_directions() {
        let (worker, events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Fixture").unwrap();
        for n in 0..1000 {
            worker
                .archive
                .insert_message(&own_message(&format!("{n:05}"), n), None)
                .unwrap();
        }
        worker.load_window_around(PEER.into(), "00500".into());
        let result = events
            .try_iter()
            .find_map(|event| match event {
                Event::WindowAround {
                    messages,
                    older_complete,
                    newer_complete,
                    ..
                } => Some((messages, older_complete, newer_complete)),
                _ => None,
            })
            .unwrap();
        assert_eq!(result.0.len(), PAGE * 2 + 1);
        assert!(result.0.iter().any(|m| m.id == "00500"));
        assert!(!result.1 && !result.2);
    }

    #[test]
    fn a_distant_load_until_returns_the_chunk_next_to_the_loaded_window() {
        let (mut worker, events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Fixture").unwrap();
        for n in 0..5000 {
            worker
                .archive
                .insert_message(&own_message(&format!("{n:05}"), n), None)
                .unwrap();
        }
        worker.load_until(PEER.into(), "00000".into(), (4900, "04900".into()));
        let pages: Vec<_> = events
            .try_iter()
            .filter_map(|event| match event {
                Event::Messages {
                    messages,
                    older,
                    requested,
                    complete,
                    ..
                } => Some((messages, older, requested, complete)),
                _ => None,
            })
            .collect();
        assert_eq!(pages.len(), 1);
        let (messages, older, requested, complete) = &pages[0];
        assert!(*older && *requested && !*complete);
        assert_eq!(messages.len(), 2000);
        assert_eq!(messages.first().unwrap().id, "02900");
        assert_eq!(messages.last().unwrap().id, "04899");
    }

    #[tokio::test]
    async fn qr_exhaustion_restarts_only_the_expired_qr_session() {
        for disconnected in [true, false] {
            let (mut worker, _events, mut inbox, _wa) = worker();
            worker.qr = Some("synthetic-qr".into());
            if !disconnected {
                worker.pair_code = Some("TEST1234".into());
                worker.pairing_phone = Some("synthetic-phone".into());
            }
            worker.status = worker.unlinked();
            worker
                .handle_bot_event(BotEvent {
                    generation: worker.bot_generation,
                    event: Arc::new(wa_events::Event::PairingQrCodesExhausted(
                        wa_events::PairingQrCodesExhausted::builder()
                            .disconnected(disconnected)
                            .build(),
                    )),
                })
                .await;
            assert!(worker.qr.is_none());
            if disconnected {
                assert!(matches!(
                    inbox.try_recv(),
                    Ok(Command::RestartPairing { generation: 0 })
                ));
            } else {
                assert!(inbox.try_recv().is_err());
                assert_eq!(worker.pair_code.as_deref(), Some("TEST1234"));
                assert_eq!(worker.pairing_phone.as_deref(), Some("synthetic-phone"));
            }
        }
    }

    #[tokio::test]
    async fn files_publish_in_the_chosen_order_whatever_finishes_first() {
        #[derive(Clone, Copy, PartialEq)]
        enum Middle {
            Sent,
            Failed,
            Dropped,
        }
        async fn batch(middle: Middle) -> Vec<usize> {
            let published = Arc::new(std::sync::Mutex::new(Vec::new()));
            let mut previous = None;
            let mut tasks = Vec::new();
            for index in 0..3usize {
                let (done, next) = oneshot::channel();
                let wait = previous.replace(next);
                let published = published.clone();
                let middle = if index == 1 { middle } else { Middle::Sent };
                tasks.push(tokio::spawn(async move {
                    // Later files finish preparing first.
                    tokio::time::sleep(Duration::from_millis(30 - 10 * index as u64)).await;
                    if middle == Middle::Dropped {
                        // A task that ends without publishing still releases.
                        return;
                    }
                    publish_in_order(wait, done, async move {
                        if middle == Middle::Sent {
                            published.lock().unwrap().push(index);
                        }
                    })
                    .await;
                }));
            }
            for task in tasks {
                task.await.unwrap();
            }
            Arc::try_unwrap(published).unwrap().into_inner().unwrap()
        }
        assert_eq!(batch(Middle::Sent).await, [0, 1, 2]);
        // A failed file reports in its turn and the next one still follows.
        assert_eq!(batch(Middle::Failed).await, [0, 2]);
        let mut released = batch(Middle::Dropped).await;
        released.sort_unstable();
        assert_eq!(released, [0, 2]);
    }

    #[tokio::test]
    async fn sends_to_one_chat_wait_for_the_one_before() {
        let (mut worker, _events, _inbox, _wa) = worker();
        let (first_wait, first_done) = worker.chain_send(PEER);
        assert!(first_wait.is_none());
        let (second_wait, second_done) = worker.chain_send(PEER);
        let mut second_wait = second_wait.unwrap();
        // Another chat does not wait.
        let (other_wait, _other_done) = worker.chain_send("123-456@g.us");
        assert!(other_wait.is_none());
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut second_wait)
                .await
                .is_err()
        );
        drop(first_done);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), second_wait)
                .await
                .is_ok()
        );
        // A predecessor that already finished, or failed, releases at once.
        let (third_wait, _third_done) = worker.chain_send(PEER);
        drop(second_done);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), third_wait.unwrap())
                .await
                .is_ok()
        );
    }

    #[test]
    fn launch_removes_only_staging_files_left_by_an_earlier_process() {
        let root = tempfile::tempdir().unwrap();
        let ours = std::process::id();
        let theirs = ours.wrapping_add(1);
        let stale = [
            format!(".outgoing-{theirs}-3.part"),
            format!(".download-{theirs}-0.part"),
            format!(".avatar-{theirs}-12.part"),
            format!(".gif-{theirs}-1.mp4"),
        ];
        let kept = [
            // This process's own transfers are still running.
            format!(".outgoing-{ours}-0.part"),
            format!(".download-{ours}-7.part"),
            // Not staging names: attachments, and files that merely resemble them.
            "3EB0FIXTURE.jpg".to_owned(),
            ".outgoing-notes.part".to_owned(),
            format!(".download-{theirs}-x.part"),
            format!(".gif-{theirs}-1.mov"),
            format!("outgoing-{theirs}-3.part"),
        ];
        for name in stale.iter().chain(&kept) {
            std::fs::write(root.path().join(name), b"fixture").unwrap();
        }
        // A directory is never removed, whatever it is called.
        let folder = root.path().join(format!(".download-{theirs}-9.part"));
        std::fs::create_dir(&folder).unwrap();

        assert_eq!(sweep_stale_staging(root.path()), stale.len());
        for name in &stale {
            assert!(!root.path().join(name).exists(), "{name}");
        }
        for name in &kept {
            assert!(root.path().join(name).exists(), "{name}");
        }
        assert!(folder.is_dir());
        assert_eq!(sweep_stale_staging(&root.path().join("missing")), 0);
    }

    #[tokio::test]
    async fn an_attachment_is_filed_only_when_it_is_stored() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("media").join("FIXTURE.bin");
        let unfiled = Unfiled {
            row: own_message("FIXTURE", 10),
            raw: vec![1, 2, 3],
            body: Body::Bytes(b"synthetic attachment".to_vec()),
            path: path.clone(),
        };
        // Built but not stored: nothing is in media storage yet, so dropping
        // the row (a batch cut short) leaves no file without a message.
        assert!(!path.exists());
        let (row, raw) = unfiled.store().await.unwrap();
        assert_eq!((row.id.as_str(), raw), ("FIXTURE", vec![1, 2, 3]));
        assert_eq!(std::fs::read(&path).unwrap(), b"synthetic attachment");
    }

    #[test]
    fn a_panicking_sticker_import_still_reports_a_failure() {
        assert_eq!(import_guarded(|| Ok("Pack".into())), Ok("Pack".into()));
        let failed = import_guarded(|| panic!("synthetic decoder panic"));
        assert_eq!(failed, Err("the pack could not be read".into()));
    }

    #[tokio::test]
    async fn a_send_queued_under_an_alias_still_orders_the_merged_chat() {
        let (mut worker, _events, _inbox, _wa) = worker();
        let (_, queued_done) = worker.chain_send(PEER_LID);
        worker.learn_lid("167650256810092", "4917663430455");
        let (wait, _done) = worker.chain_send(PEER);
        let mut wait = wait.expect("the alias's queued send is still ahead");
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut wait)
                .await
                .is_err()
        );
        drop(queued_done);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), wait)
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn presence_is_marked_subscribed_only_once_sent_and_until_it_fails() {
        let (mut worker, _events, _inbox, _wa) = worker();
        // No client yet: nothing is sent, so nothing is marked.
        worker
            .handle_command(Command::LoadChat {
                chat: PEER.into(),
                before: None,
            })
            .await;
        assert!(worker.presence_subscribed.is_empty());
        assert_eq!(worker.presence_wanted.as_deref(), Some(PEER));

        worker.presence_subscribed.insert(PEER.into());
        // A failure from an earlier client does not touch the current one.
        worker
            .handle_command(Command::PresenceFailed {
                chat: PEER.into(),
                generation: worker.bot_generation.wrapping_sub(1),
            })
            .await;
        assert!(worker.presence_subscribed.contains(PEER));
        worker
            .handle_command(Command::PresenceFailed {
                chat: PEER.into(),
                generation: worker.bot_generation,
            })
            .await;
        assert!(worker.presence_subscribed.is_empty());
    }

    #[tokio::test]
    async fn stopped_bot_callbacks_and_pair_codes_cannot_replace_the_current_qr() {
        let (mut worker, _events, mut inbox, _wa) = worker();
        worker.bot_generation = 2;
        worker.qr = Some("current-qr".into());
        worker.status = worker.unlinked();
        worker
            .handle_bot_event(BotEvent {
                generation: 1,
                event: Arc::new(wa_events::Event::PairingQrCodesExhausted(
                    wa_events::PairingQrCodesExhausted::builder()
                        .disconnected(true)
                        .build(),
                )),
            })
            .await;
        worker
            .handle_command(Command::PairCode {
                generation: 1,
                result: Ok("old-code".into()),
            })
            .await;
        worker
            .handle_command(Command::RestartPairing { generation: 1 })
            .await;
        assert_eq!(worker.qr.as_deref(), Some("current-qr"));
        assert!(worker.pair_code.is_none());
        assert!(inbox.try_recv().is_err());
        worker
            .handle_bot_event(BotEvent {
                generation: 2,
                event: Arc::new(wa_events::Event::PairingQrCode(
                    wa_events::PairingQrCode::builder()
                        .code("fresh-qr".into())
                        .timeout(Duration::from_secs(60))
                        .build(),
                )),
            })
            .await;
        assert_eq!(worker.qr.as_deref(), Some("fresh-qr"));
    }

    #[tokio::test]
    async fn presence_can_be_withheld_before_connecting_and_restored() {
        let (mut worker, _events, _inbox, _wa) = worker();
        assert!(!worker.presence_hidden, "announced by default");
        worker
            .handle_command(Command::Presence { available: false })
            .await;
        assert!(worker.presence_hidden);
        worker
            .handle_command(Command::Presence { available: true })
            .await;
        assert!(!worker.presence_hidden);
    }

    #[tokio::test]
    async fn the_end_of_the_offline_backlog_reports_caught_up_after_the_chat_list() {
        let (mut worker, events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Peer").unwrap();
        while events.try_recv().is_ok() {}
        worker
            .handle_bot_event(BotEvent {
                generation: worker.bot_generation,
                event: Arc::new(wa_events::Event::OfflineSyncCompleted(
                    wa_events::OfflineSyncCompleted::builder().count(3).build(),
                )),
            })
            .await;
        let emitted: Vec<Event> = events.try_iter().collect();
        let chats = emitted
            .iter()
            .position(|event| matches!(event, Event::Chats(chats) if chats.iter().any(|chat| chat.id == PEER)))
            .expect("the refreshed chat list");
        let caught_up = emitted
            .iter()
            .position(|event| matches!(event, Event::CaughtUp))
            .expect("caught up");
        assert!(chats < caught_up, "the list is current before caught up");

        // A stale bot's marker does not describe the current connection.
        worker
            .handle_bot_event(BotEvent {
                generation: worker.bot_generation + 1,
                event: Arc::new(wa_events::Event::OfflineSyncCompleted(
                    wa_events::OfflineSyncCompleted::builder().count(0).build(),
                )),
            })
            .await;
        assert!(
            !events
                .try_iter()
                .any(|event| matches!(event, Event::CaughtUp))
        );
    }

    #[tokio::test]
    async fn completed_pairing_supersedes_a_queued_qr_restart() {
        let (mut worker, _events, mut inbox, _wa) = worker();
        worker
            .handle_command(Command::RestartPairing { generation: 0 })
            .await;
        worker
            .handle_bot_event(BotEvent {
                generation: 0,
                event: Arc::new(wa_events::Event::PairingQrCodesExhausted(
                    wa_events::PairingQrCodesExhausted::builder()
                        .disconnected(true)
                        .build(),
                )),
            })
            .await;
        assert_eq!(worker.status, LinkStatus::Connected);
        assert_eq!(worker.bot_generation, 0);
        assert!(inbox.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_failed_delete_or_edit_restores_the_message() {
        let (mut worker, events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Peer").unwrap();
        let original = own_message("m1", 10);
        worker.archive.insert_message(&original, None).unwrap();
        // The optimistic local delete, then the failed send.
        worker
            .archive
            .set_content(PEER, "m1", &Content::Revoked, false)
            .unwrap();
        worker.local_revokes.insert((PEER.into(), "m1".into()));
        worker
            .handle_command(Command::RestoreMessage {
                chat: PEER.into(),
                id: "m1".into(),
                previous: Box::new(original.clone()),
                applied: Content::Revoked,
                error: "Could not delete the message for everyone: offline".into(),
            })
            .await;
        let back = worker.archive.message(PEER, "m1").unwrap().unwrap();
        assert_eq!(back.content, original.content);
        assert_eq!(back.edited, original.edited);
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, Event::Error(text) if text.contains("offline")))
        );

        // A newer change is left alone.
        worker
            .archive
            .set_content(PEER, "m1", &Content::text("newer"), true)
            .unwrap();
        worker
            .handle_command(Command::RestoreMessage {
                chat: PEER.into(),
                id: "m1".into(),
                previous: Box::new(original.clone()),
                applied: Content::Revoked,
                error: "x".into(),
            })
            .await;
        assert_eq!(
            worker.archive.message(PEER, "m1").unwrap().unwrap().content,
            Content::text("newer")
        );
    }

    #[tokio::test]
    async fn a_failed_delete_does_not_undo_a_remote_revoke() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Peer").unwrap();
        let original = own_message("m1", 10);
        worker.archive.insert_message(&original, None).unwrap();
        worker
            .archive
            .set_content(PEER, "m1", &Content::Revoked, false)
            .unwrap();
        worker.local_revokes.insert((PEER.into(), "m1".into()));
        // Another device of ours deletes it while our own delete is in flight.
        receive_protocol(
            &mut worker,
            PEER,
            ME,
            true,
            EditAttribute::SenderRevoke,
            revoke("m1"),
        );
        worker
            .handle_command(Command::RestoreMessage {
                chat: PEER.into(),
                id: "m1".into(),
                previous: Box::new(original),
                applied: Content::Revoked,
                error: "offline".into(),
            })
            .await;
        assert_eq!(
            worker.archive.message(PEER, "m1").unwrap().unwrap().content,
            Content::Revoked
        );
    }

    #[tokio::test]
    async fn a_failed_delete_is_restored_after_its_chat_identity_merges() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER_LID, "Unknown").unwrap();
        let original = Message {
            chat: PEER_LID.into(),
            ..own_message("m1", 10)
        };
        worker.archive.insert_message(&original, None).unwrap();
        worker
            .archive
            .set_content(PEER_LID, "m1", &Content::Revoked, false)
            .unwrap();
        worker.local_revokes.insert((PEER_LID.into(), "m1".into()));
        worker.learn_lid("167650256810092", "4917663430455");
        worker
            .handle_command(Command::RestoreMessage {
                chat: PEER_LID.into(),
                id: "m1".into(),
                previous: Box::new(original.clone()),
                applied: Content::Revoked,
                error: "offline".into(),
            })
            .await;
        assert_eq!(
            worker.archive.message(PEER, "m1").unwrap().unwrap().content,
            original.content
        );
        assert!(worker.local_revokes.is_empty());
    }

    #[tokio::test]
    async fn late_identity_mapping_repairs_history_and_redirects_queued_results() {
        let (mut worker, events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER_LID, "Unknown").unwrap();
        worker.archive.ensure_chat(PEER, "Peer").unwrap();
        let mut earlier = own_message("earlier", 10);
        earlier.chat = PEER_LID.into();
        worker
            .archive
            .insert_message(&earlier, Some(b"old keys"))
            .unwrap();
        worker
            .archive
            .insert_message(&incoming("reply", 20), Some(b"new keys"))
            .unwrap();
        worker.learn_lid("167650256810092", "4917663430455");
        assert!(events.try_iter().any(|event| matches!(event, Event::ChatMerged { from, into } if from == PEER_LID && into == PEER)));
        worker
            .handle_command(Command::Sent {
                chat: PEER_LID.into(),
                id: "earlier".into(),
                error: None,
            })
            .await;
        worker
            .handle_command(Command::EnsureChat {
                chat: PEER_LID.into(),
                name: "stale callback".into(),
            })
            .await;
        assert!(worker.archive.chat(PEER_LID).unwrap().is_none());
        assert_eq!(worker.archive.messages(PEER, None, 100).unwrap().len(), 2);
        assert_eq!(
            worker
                .archive
                .message(PEER, "earlier")
                .unwrap()
                .unwrap()
                .status,
            Delivery::Sent
        );
        worker
            .handle_command(Command::LoadChat {
                chat: PEER_LID.into(),
                before: None,
            })
            .await;
        assert!(events.try_iter().any(|event| matches!(event, Event::Messages { chat, messages, .. } if chat == PEER && messages.len() == 2)));
    }

    #[test]
    fn startup_fails_sends_the_previous_session_left_pending() {
        let (mut worker, events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Peer").unwrap();
        let pending = Message {
            status: Delivery::Pending,
            ..own_message("m1", 10)
        };
        worker
            .archive
            .insert_message(&pending, Some(b"keys"))
            .unwrap();
        worker.load_state();
        assert_eq!(
            worker.archive.message(PEER, "m1").unwrap().unwrap().status,
            Delivery::Failed
        );
        assert!(events.try_iter().any(|event| matches!(
            event,
            Event::Chats(chats) if chats.iter().any(|chat| chat.id == PEER)
        )));
    }

    #[test]
    fn startup_repairs_already_known_aliases_without_pairing_again() {
        let (mut worker, events, _inbox, _wa) = worker();
        // Reproduce an older build: mapping recorded, alias rows still present.
        worker
            .archive
            .put_lid("167650256810092", "4917663430455")
            .unwrap();
        worker.archive.ensure_chat(PEER_LID, "Unknown").unwrap();
        let mut earlier = own_message("earlier", 10);
        earlier.chat = PEER_LID.into();
        worker
            .archive
            .insert_message(&earlier, Some(b"old keys"))
            .unwrap();
        worker.load_state();
        assert!(worker.archive.chat(PEER_LID).unwrap().is_none());
        assert_eq!(
            worker.archive.raw(PEER, "earlier").unwrap().unwrap(),
            b"old keys"
        );
        assert!(worker.archive.pending_lid_merges().unwrap().is_empty());
        let chats = events
            .try_iter()
            .find_map(|event| match event {
                Event::Chats(chats) => Some(chats),
                _ => None,
            })
            .unwrap();
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].id, PEER);
        // Even after repair, send aliases so a persisted last-chat id resolves.
        worker.load_state();
        assert!(events.try_iter().any(|event| matches!(event, Event::ChatMerged { from, into } if from == PEER_LID && into == PEER)));
    }

    pub(super) fn own_message(id: &str, timestamp: i64) -> Message {
        Message {
            id: id.into(),
            chat: PEER.into(),
            sender: ME.into(),
            sender_name: None,
            from_me: true,
            timestamp,
            content: Content::text("hi"),
            status: Delivery::Sent,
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

    fn receive_edit(worker: &mut Worker, chat: &str, id: &str, edited: wa::Message) {
        receive_protocol(
            worker,
            chat,
            PEER,
            false,
            EditAttribute::MessageEdit,
            edit(id, edited),
        );
    }

    fn revoke(id: &str) -> wa::message::ProtocolMessage {
        wa::message::ProtocolMessage {
            r#type: Some(wa::message::protocol_message::Type::REVOKE),
            key: MessageField::some(wa::MessageKey {
                id: Some(id.into()),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn edit(id: &str, edited: wa::Message) -> wa::message::ProtocolMessage {
        wa::message::ProtocolMessage {
            r#type: Some(wa::message::protocol_message::Type::MESSAGE_EDIT),
            edited_message: MessageField::some(edited),
            ..revoke(id)
        }
    }

    fn receive_protocol(
        worker: &mut Worker,
        chat: &str,
        sender: &str,
        is_from_me: bool,
        edit: EditAttribute,
        protocol: wa::message::ProtocolMessage,
    ) {
        worker.ingest(
            &Arc::new(wa::Message {
                protocol_message: MessageField::some(protocol),
                ..Default::default()
            }),
            &MessageInfo {
                source: MessageSource {
                    chat: chat.parse().unwrap(),
                    sender: sender.parse().unwrap(),
                    is_from_me,
                    is_group: chat.ends_with("@g.us"),
                    ..Default::default()
                },
                edit,
                ..Default::default()
            },
        );
    }

    #[test]
    fn only_the_author_edits_and_only_the_author_or_an_admin_deletes() {
        const OTHER: &str = "4915550002222@s.whatsapp.net";
        let (mut worker, events, _inbox, _wa) = worker();
        let text = |body: &str| wa::Message {
            conversation: Some(body.into()),
            ..Default::default()
        };
        let content = |worker: &Worker, chat: &str, id: &str| {
            let row = worker.archive.message(chat, id).unwrap().unwrap();
            (row.content, row.edited)
        };
        worker.archive.ensure_chat(PEER, "Peer").unwrap();
        worker
            .archive
            .insert_message(&own_message("mine", 10), None)
            .unwrap();
        worker
            .archive
            .insert_message(&incoming("theirs", 20), None)
            .unwrap();
        // The other party cannot rewrite or delete our message.
        receive_protocol(
            &mut worker,
            PEER,
            PEER,
            false,
            EditAttribute::MessageEdit,
            edit("mine", text("forged")),
        );
        receive_protocol(
            &mut worker,
            PEER,
            PEER,
            false,
            EditAttribute::AdminRevoke,
            revoke("mine"),
        );
        assert_eq!(content(&worker, PEER, "mine"), (Content::text("hi"), false));
        assert!(
            !events
                .try_iter()
                .any(|event| matches!(event, Event::MessageUpdated(_)))
        );
        // Nor can our own devices edit theirs, but the author can.
        receive_protocol(
            &mut worker,
            PEER,
            ME,
            true,
            EditAttribute::MessageEdit,
            edit("theirs", text("forged")),
        );
        assert_eq!(
            content(&worker, PEER, "theirs"),
            (Content::text("hi"), false)
        );
        receive_protocol(
            &mut worker,
            PEER,
            PEER,
            false,
            EditAttribute::MessageEdit,
            edit("theirs", text("fixed")),
        );
        assert_eq!(
            content(&worker, PEER, "theirs"),
            (Content::text("fixed"), true)
        );

        let group = "123-456@g.us";
        worker.archive.ensure_chat(group, "Group").unwrap();
        for id in ["a", "b", "c", "d"] {
            let row = Message {
                chat: group.into(),
                sender: OTHER.into(),
                ..incoming(id, 30)
            };
            worker.archive.insert_message(&row, None).unwrap();
        }
        receive_protocol(
            &mut worker,
            group,
            PEER,
            false,
            EditAttribute::MessageEdit,
            edit("a", text("forged")),
        );
        receive_protocol(
            &mut worker,
            group,
            PEER,
            false,
            EditAttribute::SenderRevoke,
            revoke("a"),
        );
        assert_eq!(content(&worker, group, "a"), (Content::text("hi"), false));
        // An admin's delete, ours from another device, and the author's own.
        receive_protocol(
            &mut worker,
            group,
            PEER,
            false,
            EditAttribute::AdminRevoke,
            revoke("b"),
        );
        receive_protocol(
            &mut worker,
            group,
            ME,
            true,
            EditAttribute::AdminRevoke,
            revoke("c"),
        );
        receive_protocol(
            &mut worker,
            group,
            OTHER,
            false,
            EditAttribute::SenderRevoke,
            revoke("d"),
        );
        for id in ["c", "d"] {
            assert_eq!(content(&worker, group, id).0, Content::Revoked);
        }
        // Another member's claim to be an admin waits for the group's admins.
        assert_eq!(content(&worker, group, "b"), (Content::text("hi"), false));
        assert_eq!(
            worker.admin_revokes[group],
            [("b".to_owned(), PEER.to_owned())]
        );
        assert_eq!(
            worker.group_info_queue.front().map(String::as_str),
            Some(group)
        );
        // A deleted message cannot be edited back.
        receive_protocol(
            &mut worker,
            group,
            OTHER,
            false,
            EditAttribute::MessageEdit,
            edit("d", text("back")),
        );
        assert_eq!(content(&worker, group, "d").0, Content::Revoked);
    }

    #[tokio::test]
    async fn an_admin_delete_applies_only_once_the_group_names_the_sender_an_admin() {
        const AUTHOR: &str = "4915550002222@s.whatsapp.net";
        const MEMBER: &str = "4915550003333@s.whatsapp.net";
        let (mut worker, _events, _inbox, _wa) = worker();
        let group = "123-456@g.us";
        worker.archive.ensure_chat(group, "Group").unwrap();
        for id in ["by-admin", "by-member", "by-lid-admin"] {
            let row = Message {
                chat: group.into(),
                sender: AUTHOR.into(),
                ..incoming(id, 30)
            };
            worker.archive.insert_message(&row, None).unwrap();
        }
        let deleted = |worker: &Worker, id: &str| {
            worker.archive.message(group, id).unwrap().unwrap().content == Content::Revoked
        };
        let claim = |worker: &mut Worker, sender: &str, id: &str| {
            receive_protocol(
                worker,
                group,
                sender,
                false,
                EditAttribute::AdminRevoke,
                revoke(id),
            );
        };
        claim(&mut worker, PEER, "by-admin");
        claim(&mut worker, MEMBER, "by-member");
        // An admin writing under a privacy id whose phone number is not known yet.
        claim(&mut worker, PEER_LID, "by-lid-admin");
        assert!(!deleted(&worker, "by-admin"), "held until confirmed");
        assert_eq!(
            worker
                .group_info_queue
                .iter()
                .filter(|id| *id == group)
                .count(),
            1,
            "one question for the burst"
        );

        // The mapping arrives before the metadata; the admin list names the
        // phone number only.
        worker.learn_lid("167650256810092", "4917663430455");
        worker
            .handle_command(Command::GroupInfo {
                chat: group.into(),
                name: None,
                participants: vec![PEER.into(), MEMBER.into(), AUTHOR.into()],
                admins: vec![PEER.into()],
                read_only: false,
            })
            .await;
        assert!(deleted(&worker, "by-admin"));
        assert!(deleted(&worker, "by-lid-admin"));
        assert!(!deleted(&worker, "by-member"), "an ordinary member's claim");
        assert!(worker.admin_revokes.is_empty());

        // A group that can no longer be read confirms nobody.
        claim(&mut worker, MEMBER, "by-member");
        worker
            .handle_command(Command::GroupInfoFailed {
                chat: group.into(),
                permanent: true,
            })
            .await;
        assert!(worker.admin_revokes.is_empty());
        assert!(!deleted(&worker, "by-member"));
    }

    #[test]
    fn incoming_edits_add_replace_and_remove_mentions_in_archive_and_events() {
        let (mut worker, events, _inbox, _wa) = worker();
        let group = "123-456@g.us";
        worker.archive.ensure_chat(group, "Fixture").unwrap();
        worker
            .lid_to_pn
            .insert("167650256810092".into(), "4917663430455".into());
        let original = Message {
            chat: group.into(),
            ..incoming("edited", 100)
        };
        worker
            .archive
            .insert_message(&original, Some(b"original keys"))
            .unwrap();
        for (text, jid, expected) in [
            (
                "Hello @167650256810092",
                Some(PEER_LID),
                vec![MentionRef {
                    user: "167650256810092".into(),
                    id: PEER.into(),
                }],
            ),
            (
                "Hello @15550001111",
                Some(ME),
                vec![MentionRef {
                    user: "15550001111".into(),
                    id: ME.into(),
                }],
            ),
            ("Hello everyone", None, vec![]),
        ] {
            let mentions = jid.map(str::to_owned).into_iter().collect::<Vec<_>>();
            receive_edit(
                &mut worker,
                group,
                "edited",
                outgoing_text(text.into(), None, &mentions),
            );
            let stored = worker.archive.message(group, "edited").unwrap().unwrap();
            assert!(stored.edited);
            assert_eq!(stored.content, Content::text(text));
            assert_eq!(stored.mentions, expected);
            assert_eq!(
                worker.archive.raw(group, "edited").unwrap().unwrap(),
                b"original keys"
            );
            let updated = events
                .try_iter()
                .find_map(|event| match event {
                    Event::MessageUpdated(message) => Some(message),
                    _ => None,
                })
                .expect("edited message event");
            assert_eq!(updated.mentions, expected);
            assert_eq!(updated.content, stored.content);
        }
    }

    #[test]
    fn incoming_caption_edits_keep_downloads_and_attachment_keys_with_new_mentions() {
        let (mut worker, events, _inbox, _wa) = worker();
        worker.dirs = AppDirs::under(&std::env::temp_dir().join(format!(
            "whatsapp-edited-caption-test-{}",
            std::process::id()
        )));
        worker.archive.ensure_chat(PEER, "Fixture").unwrap();
        let dir = worker.dirs.media_cache_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fixture.bin");
        std::fs::write(&path, b"fixture").unwrap();
        let caption = Some("Hello @15550001111".to_owned());
        let context_info = MessageField::some(wa::ContextInfo {
            mentioned_jid: vec![ME.into()],
            ..Default::default()
        });
        for edited in [
            wa::Message {
                image_message: MessageField::some(wa::message::ImageMessage {
                    caption: caption.clone(),
                    context_info: context_info.clone(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            wa::Message {
                video_message: MessageField::some(wa::message::VideoMessage {
                    caption: caption.clone(),
                    context_info: context_info.clone(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            wa::Message {
                document_message: MessageField::some(wa::message::DocumentMessage {
                    caption,
                    context_info,
                    ..Default::default()
                }),
                ..Default::default()
            },
        ] {
            let mut original = incoming("caption", 100);
            original.content = classify(&edited).unwrap();
            original.content.media_mut().unwrap().path = Some(path.clone());
            worker
                .archive
                .insert_message(&original, Some(b"attachment keys"))
                .unwrap();
            receive_edit(&mut worker, PEER, "caption", edited);
            let stored = worker.archive.message(PEER, "caption").unwrap().unwrap();
            assert!(stored.edited);
            assert_eq!(stored.content.media().unwrap().path.as_ref(), Some(&path));
            assert_eq!(
                stored.mentions,
                vec![MentionRef {
                    user: "15550001111".into(),
                    id: ME.into()
                }]
            );
            assert_eq!(
                worker.archive.raw(PEER, "caption").unwrap().unwrap(),
                b"attachment keys"
            );
            assert!(events.try_iter().any(|event| matches!(event, Event::MessageUpdated(message) if message.mentions == stored.mentions && message.content == stored.content)));
        }
        let _ = std::fs::remove_dir_all(&worker.dirs.cache);
    }

    #[test]
    fn old_edited_mentions_recover_on_read_and_stay_resolved_after_updates() {
        let (mut worker, events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Fixture").unwrap();
        worker
            .lid_to_pn
            .insert("167650256810092".into(), "4917663430455".into());
        let text = "@167650256810092 thanks!\n(@15550001111), @167650256810092.";
        let old = Message {
            content: Content::text(text),
            edited: true,
            // Older edits could also leave a partial, stale mention list.
            mentions: vec![MentionRef {
                user: "15550001111".into(),
                id: ME.into(),
            }],
            ..incoming("old-edit", 100)
        };
        worker.archive.insert_message(&old, None).unwrap();
        let expected = vec![
            old.mentions[0].clone(),
            MentionRef {
                user: "167650256810092".into(),
                id: PEER.into(),
            },
        ];
        worker.load_chat(PEER.into(), None);
        let loaded = events
            .try_iter()
            .find_map(|event| match event {
                Event::Messages { messages, .. } => Some(messages),
                _ => None,
            })
            .unwrap();
        assert_eq!(loaded[0].mentions, expected);
        assert_eq!(
            loaded[0].content, old.content,
            "raw body tokens must not change"
        );
        let mut twice = loaded[0].clone();
        worker.polish(&mut twice);
        assert_eq!(twice, loaded[0], "repair is idempotent");
        worker.emit_message(PEER, "old-edit");
        assert!(events.try_iter().any(
            |event| matches!(event, Event::MessageUpdated(message) if message.mentions == expected)
        ));
        worker.ingest(
            &Arc::new(wa::Message {
                reaction_message: MessageField::some(wa::message::ReactionMessage {
                    key: MessageField::some(wa::MessageKey {
                        id: Some("old-edit".into()),
                        ..Default::default()
                    }),
                    text: Some("👍".into()),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            &MessageInfo {
                source: MessageSource {
                    chat: PEER.parse().unwrap(),
                    sender: PEER.parse().unwrap(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        assert!(events.try_iter().any(
            |event| matches!(event, Event::MessageUpdated(message) if message.mentions == expected)
        ));
        worker.store_message(old.clone(), None, None);
        assert!(events.try_iter().any(|event| matches!(event, Event::Messages { messages, .. } if messages[0].mentions == expected)));
        assert_eq!(
            worker
                .archive
                .message(PEER, "old-edit")
                .unwrap()
                .unwrap()
                .mentions,
            old.mentions,
            "recovery does not rewrite historical metadata"
        );
    }

    #[test]
    fn mention_recovery_uses_known_identities_and_respects_token_boundaries() {
        let (mut worker, _events, _inbox, _wa) = worker();
        let mut old = Message {
            content: Content::text("Thanks @167650256810092"),
            edited: true,
            ..incoming("old-edit", 100)
        };
        worker.polish(&mut old);
        assert!(
            old.mentions.is_empty(),
            "do not guess an unknown id is a phone number"
        );
        worker
            .lid_to_pn
            .insert("167650256810092".into(), "4917663430455".into());
        worker.polish(&mut old);
        assert_eq!(
            old.mentions,
            vec![MentionRef {
                user: "167650256810092".into(),
                id: PEER.into()
            }]
        );
        for text in [
            "email@167650256810092.example",
            "https://example.test/@167650256810092",
            "@167650256810092.example",
            "@167650256810092/path",
            "@167650256810092abc",
            "@1234",
            "@999999999999999",
            "ordinary text",
            "café@167650256810092",
        ] {
            let mut message = Message {
                content: Content::text(text),
                mentions: vec![],
                ..old.clone()
            };
            worker.polish(&mut message);
            assert!(message.mentions.is_empty(), "{text}");
            assert_eq!(message.content, Content::text(text));
        }
        let mut unedited = Message {
            edited: false,
            mentions: vec![],
            ..old.clone()
        };
        worker.polish(&mut unedited);
        assert!(
            unedited.mentions.is_empty(),
            "only repair the affected edited rows"
        );
        worker.contacts.insert(
            PEER.into(),
            Contact {
                id: PEER.into(),
                full_name: Some("Fixture Person".into()),
                push_name: None,
            },
        );
        let mut caption = Message {
            content: Content::Image {
                caption: Some("*@4917663430455* and @15550001111".into()),
                media: media(None, None, None, None),
            },
            mentions: vec![],
            ..old
        };
        worker.polish(&mut caption);
        assert_eq!(
            caption.mentions,
            vec![
                MentionRef {
                    user: "4917663430455".into(),
                    id: PEER.into()
                },
                MentionRef {
                    user: "15550001111".into(),
                    id: ME.into()
                },
            ]
        );
    }

    fn receipt(chat: &str, ids: &[&str], kind: ReceiptType) -> wa_events::Receipt {
        let chat: Jid = chat.parse().expect("jid");
        wa_events::Receipt::builder()
            .message_ids(ids.iter().map(|id| (*id).into()).collect())
            .source(MessageSource {
                chat: chat.clone(),
                sender: chat,
                ..Default::default()
            })
            .timestamp(whatsapp_rust::wacore::time::now_utc())
            .r#type(kind)
            .offline(false)
            .build()
    }

    #[test]
    fn group_checks_wait_for_every_recipient_and_do_not_read_earlier_messages() {
        let (mut worker, _events, _inbox, _wa) = worker();
        let group = "123-456@g.us";
        let other = "12025550123@s.whatsapp.net";
        worker.archive.ensure_chat(group, "Group").unwrap();
        worker
            .archive
            .set_group_info(
                group,
                None,
                &[ME.into(), PEER_LID.into(), other.into()],
                false,
            )
            .unwrap();
        for (id, timestamp) in [("old", 100), ("new", 200)] {
            worker.store_message(
                Message {
                    chat: group.into(),
                    ..own_message(id, timestamp)
                },
                None,
                None,
            );
            assert!(worker.save_group_recipients(
                group,
                id,
                &[ME.into(), PEER_LID.into(), other.into()]
            ));
        }
        let send = |worker: &mut Worker, sender: &str, kind| {
            let mut receipt = receipt(group, &["new"], kind);
            receipt.source.sender = sender.parse().unwrap();
            receipt.source.is_group = true;
            worker.on_receipt(&receipt);
        };
        let status =
            |worker: &Worker, id| worker.archive.message(group, id).unwrap().unwrap().status;
        send(&mut worker, PEER_LID, ReceiptType::Read);
        send(&mut worker, ME, ReceiptType::Read);
        send(&mut worker, "12025550999@s.whatsapp.net", ReceiptType::Read);
        assert_eq!(status(&worker, "new"), Delivery::Sent);
        // A new alias or device is not another reader. Learning a mapping after
        // the first receipt must also merge its saved audience entry.
        worker.learn_lid("167650256810092", "4917663430455");
        send(&mut worker, PEER, ReceiptType::Read);
        send(
            &mut worker,
            "4917663430455:2@s.whatsapp.net",
            ReceiptType::Read,
        );
        assert_eq!(status(&worker, "new"), Delivery::Sent);
        send(&mut worker, other, ReceiptType::Delivered);
        assert_eq!(status(&worker, "new"), Delivery::Delivered);
        // Departures and joins do not rewrite the message's original audience.
        worker
            .archive
            .set_group_info(group, None, &[ME.into(), PEER.into()], false)
            .unwrap();
        send(&mut worker, PEER, ReceiptType::Read);
        assert_eq!(status(&worker, "new"), Delivery::Delivered);
        send(&mut worker, other, ReceiptType::Read);
        assert_eq!(status(&worker, "new"), Delivery::Read);
        assert_eq!(status(&worker, "old"), Delivery::Sent);
        send(&mut worker, PEER, ReceiptType::Delivered);
        assert_eq!(status(&worker, "new"), Delivery::Read);
    }

    #[tokio::test]
    async fn only_earlier_history_clears_the_started_here_mark() {
        use wa::conversation::EndOfHistoryTransferType as End;
        let (mut worker, _events, _inbox, _wa) = worker();
        let other = "15550009999@s.whatsapp.net";
        for chat in [PEER, other] {
            worker
                .handle_command(Command::EnsureChat {
                    chat: chat.into(),
                    name: "Started".into(),
                })
                .await;
        }
        let marked =
            |worker: &Worker, chat| worker.archive.chat(chat).unwrap().unwrap().started_here;
        assert!(marked(&worker, PEER));
        worker.store_message(incoming("first", 100), None, None);
        let chunk = |chat: &str, id: Option<&str>, end: Option<End>| ParsedHistory {
            chats: vec![parse_conversation(wa::Conversation {
                id: chat.into(),
                end_of_history_transfer_type: end,
                messages: id
                    .map(|id| wa::HistorySyncMsg {
                        message: MessageField::some(wa::WebMessageInfo {
                            key: MessageField::some(wa::MessageKey {
                                id: Some(id.into()),
                                from_me: Some(true),
                                ..Default::default()
                            }),
                            message: MessageField::some(wa::Message {
                                conversation: Some("hello".into()),
                                ..Default::default()
                            }),
                            message_timestamp: Some(if id == "earlier" { 50 } else { 100 }),
                            ..Default::default()
                        }),
                        ..Default::default()
                    })
                    .into_iter()
                    .collect(),
                ..Default::default()
            })],
            push_names: Vec::new(),
            lids: Vec::new(),
            stickers: Vec::new(),
        };
        worker.apply_history(chunk(PEER, Some("first"), None), false);
        worker.apply_history(
            chunk(
                PEER,
                None,
                Some(End::COMPLETE_AND_NO_MORE_MESSAGE_REMAIN_ON_PRIMARY),
            ),
            false,
        );
        assert!(
            marked(&worker, PEER),
            "a replay of what is already here proves nothing older"
        );
        worker.apply_history(chunk(PEER, Some("earlier"), None), false);
        assert!(!marked(&worker, PEER));
        worker.apply_history(
            chunk(
                other,
                None,
                Some(End::COMPLETE_BUT_MORE_MESSAGES_REMAIN_ON_PRIMARY),
            ),
            false,
        );
        assert!(!marked(&worker, other));
    }

    #[test]
    fn partial_group_history_receipts_do_not_override_the_phone_aggregate() {
        use wa::web_message_info::Status;
        let parsed = |chat: &str, status| {
            parse_conversation(wa::Conversation {
                id: chat.into(),
                messages: vec![wa::HistorySyncMsg {
                    message: MessageField::some(wa::WebMessageInfo {
                        key: MessageField::some(wa::MessageKey {
                            id: Some("history".into()),
                            from_me: Some(true),
                            ..Default::default()
                        }),
                        message: MessageField::some(wa::Message {
                            conversation: Some("hello".into()),
                            ..Default::default()
                        }),
                        status: Some(status),
                        user_receipt: vec![wa::UserReceipt {
                            user_jid: PEER.into(),
                            read_timestamp: Some(123),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            })
        };
        assert_eq!(
            parsed("123-456@g.us", Status::SERVER_ACK).messages[0].status,
            Delivery::Sent
        );
        assert_eq!(
            parsed("123-456@g.us", Status::DELIVERY_ACK).messages[0].status,
            Delivery::Delivered
        );
        assert_eq!(
            parsed("123-456@g.us", Status::READ).messages[0].status,
            Delivery::Read
        );
        assert_eq!(
            parsed(PEER, Status::SERVER_ACK).messages[0].status,
            Delivery::Read
        );
    }

    fn incoming(id: &str, timestamp: i64) -> Message {
        Message {
            from_me: false,
            sender: PEER.into(),
            status: Delivery::None,
            ..own_message(id, timestamp)
        }
    }

    #[test]
    fn local_page_responses_are_distinct_from_durable_live_updates() {
        let (mut worker, events, _inbox, _wa) = worker();
        worker.store_message(incoming("first", 100), Some(vec![1, 2, 3]), None);
        assert!(worker.archive.message(PEER, "first").unwrap().is_some());
        assert!(events.try_iter().any(|event| matches!(
            event,
            Event::Messages {
                requested: false,
                older: false,
                ..
            }
        )));
        worker.load_chat(PEER.into(), None);
        assert!(events.try_iter().any(|event| matches!(
            event,
            Event::Messages {
                requested: true,
                older: false,
                complete: true,
                ..
            }
        )));
        worker.load_chat(PEER.into(), Some((200, "later".into())));
        assert!(events.try_iter().any(|event| matches!(
            event,
            Event::Messages {
                requested: true,
                older: true,
                ..
            }
        )));
        worker.load_until(PEER.into(), "first".into(), (200, "later".into()));
        assert!(events.try_iter().any(|event| matches!(
            event,
            Event::Messages {
                requested: true,
                older: true,
                ..
            }
        )));
    }

    #[test]
    fn unknown_or_disabled_account_privacy_never_permits_receipts() {
        use whatsapp_rust::wacore::iq::privacy::{
            PrivacyCategory, PrivacySetting, PrivacySettingsResponse, PrivacyValue,
        };
        let mut settings = PrivacySettingsResponse {
            settings: Vec::new(),
        };
        assert!(!account_allows_receipts(&settings));
        settings.settings.push(PrivacySetting {
            category: PrivacyCategory::ReadReceipts,
            value: PrivacyValue::None,
        });
        assert!(!account_allows_receipts(&settings));
        settings.settings[0].value = PrivacyValue::All;
        assert!(account_allows_receipts(&settings));
        settings.settings[0].value = PrivacyValue::None;
        assert!(
            !account_allows_receipts(&settings),
            "a phone privacy change takes effect without reconnecting"
        );
    }

    fn unread(worker: &Worker) -> u32 {
        worker.archive.chat(PEER).unwrap().unwrap().unread
    }

    fn history(unread: u32) -> ParsedHistory {
        ParsedHistory {
            chats: vec![parse_conversation(wa::Conversation {
                id: PEER.into(),
                unread_count: Some(unread),
                conversation_timestamp: Some(200),
                ..Default::default()
            })],
            push_names: Vec::new(),
            lids: Vec::new(),
            stickers: Vec::new(),
        }
    }

    #[test]
    fn reading_without_blue_ticks_still_queues_private_sync_and_survives_history() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.store_message(incoming("a", 100), None, None);
        worker.store_message(incoming("b", 200), None, None);
        assert_eq!(unread(&worker), 2);
        worker.mark_read(PEER.into(), false);
        assert_eq!(unread(&worker), 0);
        assert_eq!(
            worker.archive.pending_reads().unwrap(),
            vec![(PEER.into(), 200)]
        );
        worker.apply_history(history(2), true);
        assert_eq!(
            unread(&worker),
            0,
            "stale history must not resurrect badges"
        );
        worker.store_message(incoming("late", 150), None, None);
        assert_eq!(unread(&worker), 0, "a delayed read message stays read");
        worker.store_message(incoming("new", 300), None, None);
        worker.apply_history(history(2), false);
        assert_eq!(
            unread(&worker),
            1,
            "paging old history preserves a new unread message"
        );
    }

    #[tokio::test]
    async fn a_failed_read_sync_stays_queued_until_it_succeeds() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.store_message(incoming("a", 100), None, None);
        worker.mark_read(PEER.into(), false);
        worker
            .handle_command(Command::ReadSyncFinished {
                chat: PEER.into(),
                through: 100,
                success: false,
            })
            .await;
        assert_eq!(
            worker.archive.pending_reads().unwrap(),
            vec![(PEER.into(), 100)]
        );
        assert!(worker.read_syncs[PEER].is_some_and(|retry| retry > Instant::now()));
        worker
            .handle_command(Command::ReadSyncFinished {
                chat: PEER.into(),
                through: 100,
                success: true,
            })
            .await;
        assert!(worker.archive.pending_reads().unwrap().is_empty());
        assert!(!worker.read_syncs.contains_key(PEER));
    }

    #[test]
    fn replying_on_the_phone_reads_only_preceding_messages() {
        let (mut worker, events, _inbox, _wa) = worker();
        worker.store_message(incoming("old", 100), None, None);
        worker.store_message(incoming("new", 300), None, None);
        worker.store_message(
            Message {
                status: Delivery::Failed,
                ..own_message("failed", 400)
            },
            None,
            None,
        );
        assert_eq!(unread(&worker), 2, "a failed send does not read the chat");
        worker.store_message(own_message("reply", 200), None, None);
        assert_eq!(unread(&worker), 1);
        worker.store_message(own_message("reply2", 400), None, None);
        assert_eq!(unread(&worker), 0);
        worker.store_message(own_message("reply", 200), None, None);
        assert_eq!(worker.archive.read_through(PEER).unwrap(), Some(400));
        while events.try_recv().is_ok() {}
        worker.store_message(incoming("late", 150), None, None);
        assert_eq!(unread(&worker), 0);
        assert!(
            !events
                .try_iter()
                .any(|event| matches!(event, Event::Incoming { .. }))
        );
    }

    #[test]
    fn an_immediate_download_failure_does_not_reserve_a_sticker_slot() {
        let (mut worker, events, _inbox, _wa) = worker();
        assert!(!worker.download(PEER.into(), "missing".into()));
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, Event::Media { result: Err(_), .. }))
        );
        assert_eq!(
            worker.sticker_pace.slots(
                Instant::now(),
                worker.sticker_fetches.len() + worker.sticker_downloads.len()
            ),
            2
        );
    }

    #[tokio::test]
    async fn failed_native_voice_preparation_acknowledges_the_retained_job() {
        let (mut worker, events, _inbox, _wa) = worker();
        worker
            .handle_command(Command::SendVoiceFile {
                chat: PEER.into(),
                path: "/fixture/recording.f32".into(),
                quoting: None,
                request: "recording-job".into(),
            })
            .await;
        assert!(events.try_iter().any(|event| matches!(event, Event::Attachment { request, message: None, error: Some(_), .. } if request == "recording-job")));
        worker
            .handle_command(Command::AttachmentPrepared {
                chat: PEER.into(),
                request: "recording-job".into(),
                result: Err("Synthetic upload failure".into()),
            })
            .await;
        assert!(events.try_iter().any(|event| matches!(event, Event::Attachment { request, message: None, error: Some(_), .. } if request == "recording-job")));
        assert!(worker.archive.messages(PEER, None, 60).unwrap().is_empty());
    }

    #[test]
    fn early_phone_reads_and_reactions_settle_for_live_and_batched_history() {
        let (mut worker, events, _inbox, _wa) = worker();
        worker.on_receipt(&receipt(PEER, &["early"], ReceiptType::ReadSelf));
        worker.file_reaction(WaitingReaction::new(
            PEER,
            "early",
            PEER,
            false,
            "👍".into(),
            2,
        ));
        worker.file_reaction(WaitingReaction::new(
            PEER,
            "early",
            PEER,
            false,
            "❤️".into(),
            1,
        ));
        worker.store_message(incoming("early", 100), None, None);
        assert_eq!(unread(&worker), 0);
        assert!(
            !events
                .try_iter()
                .any(|e| matches!(e, Event::Incoming { .. }))
        );
        assert_eq!(
            worker
                .archive
                .message(PEER, "early")
                .unwrap()
                .unwrap()
                .reactions[0]
                .emoji,
            "👍"
        );
        worker.store_message(incoming("new", 300), None, None);
        worker.on_receipt(&receipt(PEER, &["history"], ReceiptType::ReadSelf));
        worker.file_reaction(WaitingReaction::new(
            PEER,
            "history",
            PEER,
            false,
            "👍".into(),
            3,
        ));
        worker.file_reaction(WaitingReaction::new(
            PEER,
            "history",
            PEER,
            false,
            "".into(),
            4,
        ));
        let mut row = incoming("history", 200);
        row.reactions.push(Reaction {
            sender: PEER.into(),
            from_me: false,
            emoji: "👍".into(),
            sent_at: 0,
        });
        worker.store_history_batch(&mut vec![(row, vec![])]);
        assert_eq!(unread(&worker), 1, "newer arrivals remain unread");
        assert!(
            worker
                .archive
                .message(PEER, "history")
                .unwrap()
                .unwrap()
                .reactions
                .is_empty()
        );
    }

    #[test]
    fn early_events_follow_late_identity_mapping_without_reading_outgoing_messages() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.early.wait_read(PEER_LID, "old");
        worker.file_reaction(WaitingReaction::new(
            PEER_LID,
            "old",
            PEER_LID,
            false,
            "👍".into(),
            1,
        ));
        worker.store_message(incoming("old", 100), None, None);
        worker.learn_lid("167650256810092", "4917663430455");
        assert_eq!(unread(&worker), 0);
        let row = worker.archive.message(PEER, "old").unwrap().unwrap();
        assert_eq!(row.reactions[0].sender, PEER);
        worker.store_message(incoming("unread", 200), None, None);
        worker.early.wait_read(PEER, "failed-send");
        let mut failed = own_message("failed-send", 300);
        failed.status = Delivery::Failed;
        worker.store_message(failed, None, None);
        assert_eq!(unread(&worker), 1);
    }

    #[test]
    fn delayed_phone_receipts_preserve_newer_unread_messages() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.learn_lid("167650256810092", "4917663430455");
        worker.store_message(incoming("old", 100), None, None);
        worker.store_message(incoming("new", 300), None, None);
        worker.on_receipt(&receipt(PEER_LID, &["old"], ReceiptType::ReadSelf));
        assert_eq!(unread(&worker), 1);
        worker.on_receipt(&receipt(PEER_LID, &["unknown"], ReceiptType::ReadSelf));
        assert_eq!(
            unread(&worker),
            1,
            "an unknown receipt has no known read position"
        );
        worker.on_receipt(&receipt(PEER_LID, &["new"], ReceiptType::ReadSelf));
        assert_eq!(unread(&worker), 0);
    }

    #[test]
    fn rapid_messages_keep_distinct_read_positions_within_the_same_second() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.store_message(incoming("first", 100), None, None);
        worker.mark_read(PEER.into(), false);
        worker.store_message(incoming("second", 100), None, None);
        worker.store_message(incoming("third", 100), None, None);
        assert_eq!(unread(&worker), 2);
        worker.on_receipt(&receipt(PEER, &["first"], ReceiptType::ReadSelf));
        assert_eq!(unread(&worker), 2);
        worker.on_receipt(&receipt(PEER, &["second"], ReceiptType::ReadSelf));
        assert_eq!(unread(&worker), 1);
        assert_eq!(
            worker.archive.unread_incoming(PEER, 1).unwrap(),
            vec![("third".into(), PEER.into())]
        );
        worker.on_receipt(&receipt(PEER, &["third"], ReceiptType::ReadSelf));
        assert_eq!(unread(&worker), 0);
    }

    #[test]
    fn a_phone_history_snapshot_can_clear_stale_unread_counts() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.store_message(incoming("a", 100), None, None);
        worker.store_message(incoming("b", 200), None, None);
        worker.store_message(incoming("new", 300), None, None);
        worker.apply_history(history(0), true);
        assert_eq!(
            unread(&worker),
            1,
            "a read snapshot preserves later arrivals"
        );
        worker.apply_history(history(2), true);
        assert_eq!(
            unread(&worker),
            1,
            "older unread history cannot undo a read snapshot"
        );
    }

    #[tokio::test]
    async fn phone_read_updates_cover_their_range_even_before_history_arrives() {
        let (mut worker, _events, _inbox, _wa) = worker();
        let event = wa_events::MarkChatAsReadUpdate::builder()
            .jid(PEER.parse().unwrap())
            .timestamp(whatsapp_rust::wacore::time::now_utc())
            .from_full_sync(false)
            .action(Box::new(wa::sync_action_value::MarkChatAsReadAction {
                read: Some(true),
                message_range: MessageField::some(whatsapp_rust::message_range(
                    200,
                    None,
                    Vec::new(),
                )),
            }))
            .build();
        worker
            .handle_wa_event(Arc::new(wa_events::Event::MarkChatAsReadUpdate(event)))
            .await;
        worker.apply_history(history(2), true);
        worker.store_message(incoming("late", 100), None, None);
        worker.store_message(incoming("new", 300), None, None);
        assert_eq!(unread(&worker), 1);
    }

    #[test]
    fn a_read_receipt_from_the_peers_privacy_id_moves_our_messages() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "R").expect("chat");
        for (id, when) in [("A1", 100), ("A2", 200), ("A3", 300)] {
            worker
                .archive
                .insert_message(&own_message(id, when), None)
                .expect("stored");
        }
        worker.learn_lid("167650256810092", "4917663430455");
        worker.on_receipt(&receipt(PEER_LID, &["A2"], ReceiptType::Read));
        let status = |id: &str| {
            worker
                .archive
                .message(PEER, id)
                .expect("read")
                .expect("row")
                .status
        };
        assert_eq!(status("A2"), Delivery::Read, "the named message");
        assert_eq!(status("A1"), Delivery::Read, "and everything before it");
        assert_eq!(status("A3"), Delivery::Sent, "not what came after");
    }

    #[test]
    fn inactive_counts_as_delivered_and_sender_only_in_the_chat_with_ourselves() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "R").expect("chat");
        worker.archive.ensure_chat(ME, "Me").expect("chat");
        worker
            .archive
            .insert_message(&own_message("C1", 100), None)
            .expect("stored");
        let mut to_self = own_message("S1", 100);
        to_self.chat = ME.into();
        worker
            .archive
            .insert_message(&to_self, None)
            .expect("stored");
        worker.on_receipt(&receipt(PEER, &["C1"], ReceiptType::Inactive));
        assert_eq!(
            worker
                .archive
                .message(PEER, "C1")
                .expect("read")
                .expect("row")
                .status,
            Delivery::Delivered,
            "an inactive device still received it"
        );
        worker.on_receipt(&receipt(PEER, &["C1"], ReceiptType::Sender));
        assert_eq!(
            worker
                .archive
                .message(PEER, "C1")
                .expect("read")
                .expect("row")
                .status,
            Delivery::Delivered,
            "our own other device says nothing about the peer"
        );
        worker.on_receipt(&receipt(ME, &["S1"], ReceiptType::Sender));
        assert_eq!(
            worker
                .archive
                .message(ME, "S1")
                .expect("read")
                .expect("row")
                .status,
            Delivery::Read,
            "a message to ourselves is read once the phone has it"
        );
    }

    #[test]
    fn a_delivery_receipt_from_the_phone_number_moves_only_the_named_message() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "R").expect("chat");
        for (id, when) in [("B1", 100), ("B2", 200)] {
            worker
                .archive
                .insert_message(&own_message(id, when), None)
                .expect("stored");
        }
        worker.on_receipt(&receipt(PEER, &["B2"], ReceiptType::Delivered));
        let status = |id: &str| {
            worker
                .archive
                .message(PEER, id)
                .expect("read")
                .expect("row")
                .status
        };
        assert_eq!(status("B2"), Delivery::Delivered);
        assert_eq!(status("B1"), Delivery::Sent);
    }

    fn view_once_info(id: &str, from_me: bool) -> MessageInfo {
        MessageInfo {
            source: MessageSource {
                chat: PEER.parse().unwrap(),
                sender: if from_me { ME } else { PEER }.parse().unwrap(),
                is_from_me: from_me,
                ..Default::default()
            },
            id: id.into(),
            ..Default::default()
        }
    }

    fn content_of(worker: &Worker, id: &str) -> Option<Content> {
        Some(worker.archive.message(PEER, id).unwrap()?.content)
    }

    #[test]
    fn a_reaction_on_a_waiting_message_survives_its_decryption() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.ingest_undecryptable(&view_once_info("late", false), false);
        worker.file_reaction(WaitingReaction::new(
            PEER,
            "late",
            PEER,
            false,
            "+1".into(),
            1,
        ));
        let mut message = incoming("late", 0);
        message.content = Content::text("decrypted");
        worker.store_message(message, Some(b"keys".to_vec()), None);
        let stored = worker.archive.message(PEER, "late").unwrap().unwrap();
        assert_eq!(stored.content, Content::text("decrypted"));
        assert_eq!(stored.reactions.len(), 1);
        assert_eq!(stored.reactions[0].emoji, "+1");
    }

    #[test]
    fn view_once_stubs_are_filed_and_opened_by_played_receipts() {
        let (mut worker, _events, _inbox, _wa) = worker();
        let unopened = Some(Content::ViewOnce {
            what: ViewOnce::Message,
            opened: false,
        });
        let opened = Some(Content::ViewOnce {
            what: ViewOnce::Message,
            opened: true,
        });
        worker.ingest_undecryptable(&view_once_info("theirs", false), true);
        worker.ingest_undecryptable(&view_once_info("unread", false), true);
        worker.ingest_undecryptable(&view_once_info("mine", true), true);
        worker.ingest_undecryptable(&view_once_info("failed", false), false);
        worker.ingest_undecryptable(&view_once_info("own failure", true), false);
        assert_eq!(content_of(&worker, "theirs"), unopened);
        assert_eq!(
            content_of(&worker, "failed"),
            Some(Content::Unsupported {
                what: AWAITED.into()
            })
        );
        assert_eq!(content_of(&worker, "own failure"), None);
        let mine = worker.archive.message(PEER, "mine").unwrap().unwrap();
        assert!(mine.from_me);
        assert_eq!((mine.sender.as_str(), mine.status), (ME, Delivery::Sent));
        assert_eq!(content_of(&worker, "mine"), unopened);

        // Reading is not opening; our phone opening it plays it.
        worker.on_receipt(&receipt(PEER, &["unread"], ReceiptType::ReadSelf));
        worker.on_receipt(&receipt(PEER, &["theirs"], ReceiptType::PlayedSelf));
        assert_eq!(content_of(&worker, "unread"), unopened);
        assert_eq!(content_of(&worker, "theirs"), opened);
        // Ours opens when the recipient plays it.
        worker.on_receipt(&receipt(PEER, &["mine"], ReceiptType::Read));
        assert_eq!(content_of(&worker, "mine"), unopened);
        worker.on_receipt(&receipt(PEER, &["mine"], ReceiptType::Played));
        assert_eq!(content_of(&worker, "mine"), opened);

        // Filing the same message again keeps it opened.
        let refiled = Message {
            content: Content::ViewOnce {
                what: ViewOnce::Photo,
                opened: false,
            },
            ..incoming("theirs", 100)
        };
        worker.archive.insert_message(&refiled, None).unwrap();
        assert_eq!(
            content_of(&worker, "theirs"),
            Some(Content::ViewOnce {
                what: ViewOnce::Photo,
                opened: true
            })
        );
    }

    #[test]
    fn history_files_a_played_view_once_message_as_opened() {
        use wa::web_message_info::Status;
        let parsed = |status| {
            parse_conversation(wa::Conversation {
                id: PEER.into(),
                messages: vec![wa::HistorySyncMsg {
                    message: MessageField::some(wa::WebMessageInfo {
                        key: MessageField::some(wa::MessageKey {
                            id: Some("history".into()),
                            from_me: Some(false),
                            ..Default::default()
                        }),
                        message: MessageField::some(wa::Message {
                            image_message: MessageField::some(wa::message::ImageMessage {
                                view_once: Some(true),
                                ..Default::default()
                            }),
                            ..Default::default()
                        }),
                        status: Some(status),
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .messages
            .remove(0)
            .content
        };
        for (status, opened) in [(Status::PLAYED, true), (Status::READ, false)] {
            assert_eq!(
                parsed(status),
                Content::ViewOnce {
                    what: ViewOnce::Photo,
                    opened
                }
            );
        }
    }

    #[test]
    fn history_never_files_the_phones_unsent_message_as_a_pending_send_of_ours() {
        use wa::web_message_info::Status;
        let status = parse_conversation(wa::Conversation {
            id: PEER.into(),
            messages: vec![wa::HistorySyncMsg {
                message: MessageField::some(wa::WebMessageInfo {
                    key: MessageField::some(wa::MessageKey {
                        id: Some("queued-on-phone".into()),
                        from_me: Some(true),
                        ..Default::default()
                    }),
                    message: MessageField::some(wa::Message {
                        conversation: Some("synthetic".into()),
                        ..Default::default()
                    }),
                    status: Some(Status::PENDING),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        })
        .messages
        .remove(0)
        .status;
        // The startup sweep fails Pending rows and offers Retry; the phone's
        // own queued message must not be resent from here.
        assert_eq!(status, Delivery::Sent);
    }

    #[test]
    fn history_reactions_carry_when_they_were_sent() {
        let reactions = parse_conversation(wa::Conversation {
            id: PEER.into(),
            messages: vec![wa::HistorySyncMsg {
                message: MessageField::some(wa::WebMessageInfo {
                    key: MessageField::some(wa::MessageKey {
                        id: Some("reacted".into()),
                        from_me: Some(true),
                        ..Default::default()
                    }),
                    message: MessageField::some(wa::Message {
                        conversation: Some("synthetic".into()),
                        ..Default::default()
                    }),
                    reactions: vec![wa::Reaction {
                        key: MessageField::some(wa::MessageKey {
                            from_me: Some(false),
                            ..Default::default()
                        }),
                        text: Some("+1".into()),
                        sender_timestamp_ms: Some(1_750_000_000_123),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        })
        .messages
        .remove(0)
        .reactions;
        assert_eq!(
            reactions,
            [(None, false, "+1".to_owned(), 1_750_000_000_123)]
        );
    }

    #[test]
    fn backfill_hides_archived_view_once_media_and_names_quoted_stubs() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "R").unwrap();
        let photo = wa::Message {
            image_message: MessageField::some(wa::message::ImageMessage {
                mimetype: Some("image/jpeg".into()),
                view_once: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };
        let as_photo = Content::Image {
            caption: None,
            media: Media {
                mime: "image/jpeg".into(),
                size: 0,
                width: None,
                height: None,
                path: None,
                state: Default::default(),
            },
        };
        // Older builds filed these as ordinary photos.
        let sent = Message {
            content: as_photo.clone(),
            status: Delivery::Played,
            ..own_message("sent", 100)
        };
        let received = Message {
            content: as_photo,
            ..incoming("received", 110)
        };
        let stub = Message {
            content: Content::Unsupported {
                what: AWAITED.into(),
            },
            ..incoming("stub", 120)
        };
        let reply = wa::Message::text_with_context(
            "Duh they all do",
            wa::ContextInfo {
                stanza_id: Some("stub".into()),
                quoted_message: MessageField::some(photo.clone()),
                ..Default::default()
            },
        );
        let raw = photo.encode_to_vec();
        for (message, raw) in [
            (&sent, Some(raw.as_slice())),
            (&received, Some(raw.as_slice())),
            (&stub, None),
            (&own_message("reply", 130), Some(&reply.encode_to_vec()[..])),
        ] {
            worker.archive.insert_message(message, raw).unwrap();
        }
        worker.backfill();
        let view_once = |opened| {
            Some(Content::ViewOnce {
                what: ViewOnce::Photo,
                opened,
            })
        };
        assert_eq!(content_of(&worker, "sent"), view_once(true));
        assert_eq!(content_of(&worker, "received"), view_once(false));
        assert_eq!(content_of(&worker, "stub"), view_once(false));
    }
}
