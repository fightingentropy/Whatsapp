# Whatsapp agent guide

Whatsapp is an independent Apple Silicon Mac client derived from ZapFast: Rust, egui, and the
[whatsapp-rust](https://github.com/oxidezap/whatsapp-rust) library for the
protocol. These notes are for coding agents and new contributors.

`ios/` adds a personal iPhone companion in SwiftUI, using the same Rust backend
and archive. This is an explicit additional target; keep the Mac build intact.

## Product boundaries

- Keep it a small native client. No browser engine, no telemetry, no
  hosted backend, no second account system.
- The protocol comes from whatsapp-rust. Do not reimplement pieces of it
  here, and do not advertise a capability merely because a protobuf field
  for it exists.
- Do not broaden a task into adjacent features or a general refactor.
  Preserve existing user behaviour unless the task changes it.

## Architecture

- `ios/rust` compiles the shared worker, archive, models and codecs into a static
  library, exposing only validated UI commands and versioned JSON events through
  `CoreBridge.h`. Native sources are reused by path, not copied. The iOS Waker
  schedules coalesced main-queue drains. All FFI calls run on one serial engine
  queue; shutdown must never block Swift's main actor. Pairing payloads and event
  JSON must never be logged. iOS uses a separate container and linked session,
  with no Mac migration, telemetry, browser or push relay. A bounded UIKit
  background task finishes active work before stopping the connection; foreground
  activation restarts it. A `BGAppRefreshTask` (`BackgroundRefresh`) runs only
  when no worker is running: it connects with presence withheld
  (`Command::Presence`), waits for `Event::CaughtUp` (the offline backlog has been
  archived) up to 18 s, settles receipts and stops; opening the app during it keeps
  that connection and restores presence. While not in the foreground, new messages'
  small attachments (and linked clips) download within that allowance
  (`prefetchInBackground`, bounded) and the refresh waits for them before stopping.
  A `BGProcessingTask` (`BackgroundRefresh.chargingIdentifier`, external power and
  network required, registered in the App's init) runs the same catch-up with a
  60 s limit while the phone charges.
  A cold launch shows `LaunchSplash` (the launch screen's `LaunchMark`, pulsing)
  until chats load and the top three chats' latest pages are prefetched into the
  conversation cache (`prefetch` page tickets share the FIFO), at most 2.5 s.
  TikTok/Facebook players reuse the shared `tiktok`/`facebook` modules through
  the `clip` command/event; `message_json` names the canonical link (`clip`).
  Do not claim background delivery. Test with `--demo`
  and fixtures, never send live messages as an automated check.

- The iPhone uses Observation for property-scoped view updates. Recent chat
  snapshots are bounded to four chats / approximately 16 MiB and invalidated on
  inactive message mutations, identity merges, worker restart and memory pressure.
  Active history uses bidirectional SQLite windows (600 messages / approximately
  8 MiB), protecting visible rows and selection/edit/in-flight operations; a
  reply quote is held by value, not as a window row.
  iPhone windows order equal timestamps by message ID in both Swift and SQLite;
  desktop paging retains its existing ordering. Quote jumps replace the window
  around their target. Never join a live message onto an older window across an
  unloaded gap. Page commands (load/around/newer) take FIFO tickets: the worker
  must answer each accepted one with exactly one page reply, in order, and never
  send an unrequested page. Opening, closing or merging the open chat abandons
  outstanding tickets. `wa_stop` returns the events never polled; only
  non-page, non-link ones are applied after a stop. An update that cannot be
  decoded stops the worker, so the next start never reuses one whose replies
  the store has already forgotten.
  Attachment paths are repaired on access, not by a startup scan.
  Animated sticker reservations share a 32 MiB cap; pause/release them for
  backgrounding, Low Power Mode and Reduce Motion.
  The first 64 cached portrait paths are restored before publishing chat batches;
  remaining portraits use yielding slices with worker-generation cancellation.
  the engine queue predecodes at most 16 portraits and four recent photos per
  batch. LocalImage uses its 24 MiB thumbnail cache on the first render and
  keys refreshes by file revision. Asynchronous thumbnail readers share a keyed
  decode with two active slots; cancel the job only when its last reader leaves.
  Network refresh failures preserve portraits;
  only a successful missing-picture result writes the empty cache marker.
- iPhone identity/name lookups are indexed and each identity has observable
  presentation state. Interleaved chat snapshots merge once per batch, with
  requested history, identity changes and mutation events as ordering barriers.
  Native drafts, reply targets and attachment jobs use atomic private snapshots.
  Upload sources, including submitted voice PCM and quote targets, remain in
  durable jobs until a worker acknowledgement confirms archive storage;
  interrupted jobs require explicit retry. Retry archived failures with the same
  message ID. File preparation reserves a shared byte budget before reading;
  iPhone allows one job, desktop two. Voice PCM is validated/read on that worker,
  never on the FFI control queue. Never prune referenced outgoing files or
  archived originals. The one exception is `worker/media_budget.rs`: on the
  iPhone only, received attachments beyond 1 GiB are deleted least recently used
  first (never our own, unreferenced or used in the last ten minutes) and their
  rows lose the path, so they download again. Opus-to-WAV runs on a bounded, cancellable worker outside
  the FFI control queue and streams PCM. Native inline video owns one AVPlayer,
  pauses offscreen and releases on chat close/background. Test with synthetic
  frames and decoded audio, never live messages.
- `src/ui/` draws views and pushes `model::Action`s; `src/app.rs` applies
  them after the frame. Never mutate application state from inside a view
  beyond the view's own fields (composer text, search text, flags).
- `src/backend.rs` is the interface's handle to a tokio runtime on its own
  thread; `src/backend/worker.rs` runs there. It owns the whatsapp-rust
  `Bot`, the message archive, downloads, and profile pictures. The two
  sides talk only through `Command` (interface to runtime) and `Event`
  (runtime to interface); every event wakes the window through `Waker`.
  Worker events use `Waker::wake_batched`: the first after a quiet spell
  repaints at once, the rest of a burst share one frame per 33 ms. Sends,
  edits and deletes for one chat leave in order through the worker's per-chat
  send chain (30 s patience, rekeyed on identity merges).
- `src/archive.rs` is the SQLite store of chats, messages, contacts, and
  privacy-id mappings. WhatsApp replays history once, at link time, so the
  archive is the only copy. It keeps each message's raw protobuf because
  the keys to fetch an attachment live in it. Partial indexes back identity
  merges, the sticker picker and read receipts; SQLite uses one only when the
  query repeats its condition verbatim, so those queries are shared constants
  with query-plan tests. A re-filed row keeps a deleted or edited body, and per
  person the newer reaction (`Reaction::sent_at`, zero when unknown); our own
  optimistic reaction stays undated so this clock never outranks the phone.
  An incoming edit or delete applies only from the message's author. A delete
  claiming a group admin's authority is held (`admin_revokes`) until freshly
  fetched metadata names the sender an admin; the stanza's marker alone is the
  sender's claim. Own rows still Pending at startup become Failed for an
  explicit retry; history files the phone's unsent rows as Sent.
- `src/archive/disappearing.rs` stores chat timers separately, including explicit
  off, ordered by setting timestamp and merged with privacy identities. History,
  keyless ephemeral controls and group notifications update them. Shared sends
  fetch full group metadata (the routing cache omits timers), then return to the
  worker to apply whatsapp-rust's expiration helper and durably save the final
  pending protobuf before sending. A concurrent live setting wins over that query;
  stale worker generations cannot prepare a send. Forwards use the destination
  policy and retries retain a positive prepared expiration. Direct-chat upgrade
  hints read only the latest non-forwarded received body, capped at 256 KiB; never
  scan on startup or look past a newer untimed/missing/oversized body. This fixes
  outgoing metadata only; local archive expiration is not implemented. Test with
  synthetic archives, not sends.
- `src/agent.rs` exposes read-only archive tools through `whatsapp agent mcp`
  (stdio MCP) and `whatsapp agent call` (JSON). This branch runs before GUI,
  logging, migration, or single-instance setup. Never construct an App, Worker
  or `Archive::open` there: use `agent/store.rs`'s read-only SQLite snapshots.
  Queries are bounded, parameterized, and paginated by timestamp/chat/message ID.
  No send, mark-read, download, network listener, raw protobuf or session-key
  access is allowed. Attachment paths must resolve under the app's media/sticker
  folders; PDFKit extracts local page text. Treat every returned chat field and
  attachment as untrusted data. Test with isolated synthetic archives and stdio
  subprocesses, not live chats. See `docs/AGENT_ACCESS.md` for the tool contract.
- `src/app/cache.rs` limits inactive conversation payloads to eight chats and
  approximately 32 MiB of owned messages/layouts. The selected chat, dialog source
  and active local/phone loads, sends and downloads are protected. Eviction keeps
  lightweight phone-history exhaustion/backoff state and drafts, resets local
  paging, and releases egui thumbnails and unshared file images without deleting
  files. Unopened/evicted chats do not absorb background message payloads; the
  worker has already archived them. `Event::Messages.requested` distinguishes
  local query replies from live/phone events, so a live message cannot complete
  an outstanding first-page query. Local read failures clear their loading flags
  and allow reopening/reconnection to retry. `Conversation::message_mut` also
  invalidates cached memory size and pending-operation state.
  `LoadUntil` returns the chunk adjoining the loaded window and the app chains
  chunks until the target arrives. The first page after an identity merge
  replaces the window; a row kept before it (reply/edit target, download)
  starts a contiguous fill (`fill_gap_to`), never a join across the gap.
- The open chat owns staged attachments and a recording. Every path that
  switches or closes it goes through `open_chat`/`close_open_chat`, which
  discard them with a notice; an identity merge keeps them. Edit mode and
  staged attachments exclude each other. Group member names are cached per
  names revision, bumped by every event and applied action: code that changes
  contacts, chats or `me` any other way must call `App::invalidate_names`.
  Row heights are cleared only when a name actually changed.
- `src/model.rs` holds the app's own types. Views never touch a protobuf;
  the worker translates in `classify()` and `parse_conversation()`.
- Chat ids are canonical strings: a chat behind a privacy id (`@lid`) is
  filed under its phone number once the mapping is known. Use
  `Worker::canonical` for anything that arrives as a `Jid`. Learning a mapping
  transactionally merges existing chat/message/contact rows; startup also repairs
  aliases left by older builds. `Event::ChatMerged` moves open UI state and drafts.
  Queued commands and asynchronous results must resolve their ids again before
  touching the archive, since a mapping can arrive while they are in flight.
- `src/theme.rs` owns colours, fonts, and icons; `src/ui/widgets.rs` the
  shared controls. New icons go in `assets/icons/` as 24px Lucide-style SVGs
  and in the `icons!` table.
- `src/markup.rs` turns WhatsApp's text markup, links, and mentions into an
  egui `LayoutJob`; `src/emoji.rs` swaps every emoji for a placeholder
  glyph at layout time and paints the desktop's colour emoji bitmap over
  it afterwards (resolving sequences through the font's GSUB ligatures).
  Any text that can hold an emoji goes through `widgets::line` /
  `widgets::rich_text` or `markup::layout`, never a bare `Label`.
- `src/animation.rs` plays animated stickers and GIFs. WebP/GIF decode
  in-process; `mp4` demuxes H.264 previews for VideoToolbox hardware decoding
  with OpenH264 as the software fallback (AVCC converted to Annex B).
  VideoToolbox requests preview-sized output, limits in-flight submissions to
  four and sorts output by presentation time. Both paths flush delayed frames.
  `ffmpeg` is only a fallback for other codecs. `openh264` compiles
  its C++ from source with the C++ compiler of the host; `nasm` is
  optional and only adds the SIMD paths (the AUR recipes leave it out,
  the build works without it). Frames share one playback texture per clip on the interface
  thread. The CPU frame cache is bounded by bytes and expires unseen clips.
  Decoders publish ordered frames through an eight-frame mailbox with backpressure.
  The worker blocks outside native callbacks; dropping the receiver cancels work.
  A stalled mailbox times out so an abandoned egui context cannot hold a decoder
  slot forever. Pending streams hold their last frame until more arrive, then
  loop only after EOF. A failed backend resets published frames before fallback.
- `src/ui/conversation/rows.rs` caches exact settled row heights. Invalidate a
  message and its next neighbour when changing content/grouping; use
  `Conversation::message_mut` rather than mutating an existing message directly.
  Contact/name changes invalidate layouts too. Unsettled image rows keep measuring.
  Explicit per-message UI IDs survive prepended history. During selection, an
  offscreen bubble can skip layout only if its cached glyph geometry and transcript
  are registered in full and in order. This optional cache has a 16 MiB per-chat
  budget included in inactive-history accounting; misses use full layout. Cached
  galleys have no paint meshes and must never render visible text. Preserve the
  first visible row when earlier content changes height. Never truncate the rows
  supplied to egui during cross-message selection or copy.
- `src/renderer.rs` configures the native renderer. The `metal` feature is on by
  default and makes a Metal-only wgpu backend the default renderer;
  `--renderer open-gl` (and `--no-default-features`) keep OpenGL for
  comparison/recovery. Keep both. Both are event-driven; the
  offline demo benchmark measures CPU frame time, not GPU time or battery life.
- `src/video.rs` plays one ordinary video through AVFoundation on the main thread.
  Audio and seeking share its native clock; egui draws one current texture bounded
  to 640 pixels per side, honoring the track rotation/mirroring. No whole-movie
  frame cache or native overlay window. Paused players stop scheduling repaints;
  scrolling away pauses, while leaving the chat or hiding the window releases it.
  Only an explicit Play or double-click can autoplay after a download.
  Double-click opens an egui modal sharing that same player, texture and clock;
  its bounds fit the rotated video aspect ratio, with controls over the picture.
  expanded playback stays active when the bubble is offscreen. Closing the preview
  restores the inline player; chat changes and window hiding release both views.
  Test with synthetic media and `inline_video_probe`, including decoded pixels
  and the audio track.
- `src/video_poster.rs` prepares local stills for visible downloaded videos on one
  background worker, without opening a player or downloading anything. Its egui
  texture loader owns at most eight 640px previews; a 64 MiB cache under
  `media/video-posters` is keyed by source path, size and modification time.
  Eviction/forgetting invalidates pending jobs; never prune original attachments.
  Keep the transmitted 96px thumbnail separate and show it until a local still is ready.
- `src/tiktok.rs` plays TikTok links in place (Settings `tiktok_inline`).
  The worker fetches TikTok's public page over plain HTTP (no browser), reads
  `__UNIVERSAL_DATA_FOR_REHYDRATION__`, then the cover and, on click or with
  automatic downloads, the MP4 (with the page's cookies) or a photo post's
  pictures. `/photo/` pages carry no data: photo posts are read through the same
  id's `/video/` address, including after a short link lands on `/photo/`. Only
  the link is sent and only TikTok hosts are contacted. Posts live in
  `cache/tiktok` (256 MiB, LRU). The player has a fixed 9:16 size with its
  controls drawn inside the picture (none below it), so row heights never depend
  on fetch or playback state; the site's logo (`Icon::TikTok`/`Icon::Facebook`,
  filled brand marks rather than Lucide strokes) is the link out. It replaces the link text (`without_link`), but transcript copies
  keep the link. Videos reuse the single `video::Player` keyed by the text
  message; pictures open in the image viewer. Test with `--demo-page tiktok`,
  `tiktok-photos` and parser fixtures, not live links.
- `src/facebook.rs` plays Facebook video links the same way (Settings
  `facebook_inline`), through `tiktok.rs`'s `Site`/`Sites`, `find_playable`,
  `Clip`/`Load`, cache and downloads; app actions/events keep their TikTok
  names. It reads the public page's `<script type="application/json">` blocks
  for `browser_native_hd_url`/`sd_url` of the video whose id the final address
  names (never another video on the page), follows meta-refresh share redirects
  only within facebook.com, and accepts media only from fbcdn.net/facebook.com.
  Reels and `/share/r/` links are 9:16, other Facebook links 16:9, decided from
  the link alone. Cache `cache/facebook`. Test with `--demo-page facebook`,
  `facebook-video` and synthetic pages, not live links.
- `src/sticker_still.rs` decodes a sticker's first frame (at most 320 px) on one
  background worker, for picker tiles and stickers that are not playing; egui's
  own loader would decode every frame on the interface thread. Stills drawn in
  the current pass always load, beyond the 64-entry cache if need be, and a
  decoder panic fails only its own still. Offscreen photos reserve their height
  from the declared dimensions and decode only near the viewport.
- `src/gif_video.rs` turns an animated GIF/WebP into WhatsApp's GIF video (H.264
  MP4, gif_playback) with ImageIO and AVAssetWriter in `apple.m`, on the upload
  worker within the shared budget. Stills return false and keep their old path.
  A browser's Copy Image leaves only the first frame; the paste keeps the lone
  `<img src>` (Safari: plain text) when it is an HTTPS `.gif`/`.webp`, and the
  worker fetches it only on send, bounded to 24 MiB. Test with synthetic GIFs.
- Message bodies paint through `markup::paint_selectable` and single lines
  through `widgets::selectable_rich_text`: both hand the galley to
  `egui::text_selection::LabelSelectionState` (which paints it) and only
  overlay the colour emoji, so text can be swept and copied while
  `style.interaction.selectable_labels` stays false for every other label.
  The response must sense clicks and drags. `SelectionLeash` (an egui
  `input_hook` plugin) clamps a drag that started in the message view to
  just inside its edge once the pointer strays out (the platform keeps
  reporting a grabbed pointer beyond the window), and drops mid-drag
  `PointerGone`, so the selection keeps a row under it while the edge
  scroll brings more past. A copy that sweeps across
  messages is rebuilt by `src/transcript.rs` with `[time, date] Name:`
  per message (the phone's sharing format): every drawn body lands in
  `App::copy_rows` each frame, and the `CopyAnnotator` egui plugin
  rewrites the queued `CopyText` in `output_hook`, the only hook that
  runs after the selection plugin's own end-of-pass flush (plugins run
  in registration order and the built-ins come first, so end-pass
  callbacks fire too early).
  Selection galleys share the message viewport's horizontal bounds while
  retaining their glyph positions: otherwise egui considers short incoming
  and outgoing messages separate columns and will not sweep across them.
- Group names and members come from `groups().get_metadata`, asked one
  turn at a time (two per 5 s tick, `pump_group_info`): dozens of unnamed
  groups arrive with history sync and a burst of queries hits the
  server's rate limit, which once left groups called "Group" forever.
  Failures back off (30 s doubling, seven tries); item-not-found,
  forbidden and not-authorized are final and stop the asking.
- Replayed messages retain same-kind local media paths in SQLite. Phone reads and
  reactions that precede their message wait in bounded worker memory (512 of each,
  one hour), rekey with identity merges and settle only after archive commits.
  All attachment transfers share two iPhone/four desktop slots, deduplicate
  pending chat/message requests and use the protocol library's streaming writer
  with private atomic staging files. Staging names carry their writer's process
  id; launch removes those of earlier processes by name, off the worker loop,
  and nothing else. A sent attachment's local copy is filed when its row is
  published, not while a batch waits its turn. Missing stickers use a stable cursor so a
  failed first page cannot starve older rows. Recent/received sticker downloads
  share two slots and exponential rate-limit
  backoff; synchronous failures release their slot. Local video posters use
  AVFoundation on the bounded upload worker, never the UI/FFI control queue.
  `src/native/apple.m` contains Objective-C exceptions before returning to Rust;
  the Mac event pump retains its existing event-driven wake source.
- A download that answers 403/404/410 goes through
  `client.media_reupload().request(..)` (a server-error receipt; WhatsApp
  has the phone re-upload and answers with a fresh `direct_path`) and is
  fetched once more before the bubble reports "No longer on WhatsApp's
  servers". Download failures never toast; they live in the bubble as
  "... · click to retry". Copied text is refined by
  `transcript::refine`: emoji placeholders map back through each row's
  `placements`.
- History sync can bring a chat with a name and no messages at all; a
  history request for such a chat is anchored at the present with an
  empty message id (`worker::fetch_older`), and the app asks the phone
  as soon as such a chat loads or opens, instead of never. A chat created
  by `Command::EnsureChat` (started here) is stored with `chats.started_here`
  and never asks; the phone does not answer for it. History that predates
  its archived messages, or reports more on the phone, clears the mark.
- `eframe`'s `glow_options` turn vsync off: a Wayland compositor stops
  sending frame callbacks to a window on a hidden workspace, a vsync wait
  there blocks the event loop and its ping replies, and Hyprland then
  calls the app unresponsive. Repaints are event-driven, so nothing spins.
- `src/voice.rs` is the codec for voice messages: OGG/Opus in and out
  (the `ogg` crate for the container, `opus` with libopus bundled and
  built by cmake for the codec, so cmake is a build dependency), plus
  the 64-bar waveform WhatsApp draws and a mono/48 kHz resampler.
  `src/audio.rs` is the sound: `Player` plays one clip at a time through
  rodio (OGG/Opus through `voice`, MP3/M4A/WAV through rodio's decoders,
  decoded on a thread, the device opened on demand and released when the
  clip ends) and `Recorder` reads the default microphone through rodio's
  `Microphone` on a thread, keeping a loudness per 50 ms for the live bars.
  Linux needs ALSA headers to build (`libasound2-dev` on Debian,
  `alsa-lib` on Arch). `Action::PlayVoice/SeekVoice` drive the player from
  the bubble; `StartRecording/CancelRecording/SendRecording` the
  microphone from the composer (the send button is a microphone when there
  is nothing to send); `Command::SendVoice` normalizes
  (`voice::normalize`, quiet takes up to just under full scale, gain
  capped), encodes and sends push-to-talk with the waveform and the reply
  quote if one was open; `Command::MarkPlayed` sends the played receipt
  once per incoming voice message. Own bubbles lay out right-aligned,
  where egui turns `ui.horizontal` right to left: rows like the voice
  player must use an explicit `Layout::left_to_right` at their own width.
  `src/ui/picker.rs` is the emoji/GIF/sticker panel. GIF search uses the
  key from Settings, else one baked in at build time from
  `WHATSAPP_GIPHY_KEY` (`option_env!`); the repository carries none. The
  phone's recently used stickers arrive in `HistorySync.recent_stickers`
  when the device links and live in the archive's `stickers` table as raw
  `StickerMetadata`, fetched when the picker opens; favourite stickers sync
  through app state (`FavoriteSticker`), which whatsapp-rust does not
  surface, so they are not shown.
- Whatsapp uses `org.erlin.whatsapp` storage and bundle identity and the
  fightingentropy/Whatsapp release endpoint. Startup migrates only our previous
  `org.erlin.zapfast-silicon` profile after acquiring the single-instance guard;
  move whole directories with SQLite journals, never merge or overwrite an
  existing destination, and stop on errors. Never adopt an upstream session.
  The guard also understands our previous `zapfast-silicon:` protocol so the
  two app versions cannot open the same linked account during an upgrade.
- `assets/brand/whatsapp-mark.svg` owns the handset-and-chat mark. Run
  `cargo run --locked --example render_icon` to regenerate the committed dark
  macOS SVG and PNG. The menu-bar template uses the transparent mark directly.
- The app outlives the window, as in Spotifast: `main` runs
  `eframe::run_native` in a loop; closing the window with "keep running"
  on sets `hide_intent`, the window is destroyed, and a headless loop keeps
  calling `App::background_frame` (the link, the archive, the tray) until
  the tray, a clicked notification, or another launch sets `wants_show`,
  when a new window is made. `src/tray.rs` is the Linux status notifier
  (ksni), `src/tray_native.rs` the Windows and macOS item (tray-icon; on
  macOS made with the first window and pumped by `tray::idle` while none
  exists). `src/single_instance.rs` holds a loopback port so a second
  launch surfaces the first. `src/notify.rs` sends desktop notifications
  for `Event::Incoming` (live messages from others, not history) when the
  reader is away from that chat. macOS has no title bar: the content runs
  to the top. `src/macos.rs` keeps native application menus alive across window
  recreation and aligns traffic lights with the chat header. Linking retains
  `ui::titlebar_strip`; other headers reserve horizontal space for the buttons.
- Group delivery uses `archive::receipts`: save the recipients when filing an
  outgoing message, record each person's receipt, then take the least advanced
  recipient. Never promote a group from one reader, apply a receipt to earlier
  messages, or infer a historical audience from current membership. History
  trusts the phone's aggregate status, not a partial `user_receipt` list.
- The name and icon under the phone's Linked devices come from
  `DevicePropsOverride` in `start_bot` (`os` is the name shown, the
  platform type picks the icon); WhatsApp reads them at pairing only, so a
  change shows after unlinking and linking again.
- QR exhaustion with `disconnected == true` ends whatsapp-rust's client
  permanently. Restart the bot over the same device store; reconnecting that
  client cannot revive it. Scope callbacks and queued pairing work to the bot
  generation, and preserve an outstanding phone-code flow when exhaustion leaves
  its socket open. `LinkStatus`'s debug formatter deliberately omits all payloads
  because status transitions are logged at info level.
- Older history comes from the phone on demand (`Command::FetchOlder` →
  `Client::fetch_message_history` → a `HistorySync` chunk with
  `sync_type == ON_DEMAND`); the archive is paged first, the phone only
  when it is exhausted.
- The desktop package targets `aarch64-apple-darwin` only, including CI and packaging.
  Keep the M1 baseline; do not use `target-cpu=native` for distributable builds.
  Legacy platform branches can remain for upstream comparison, but they are not
  supported desktop build targets. The separate `ios/rust` package adds
  `aarch64-apple-ios` and `aarch64-apple-ios-sim`; do not make the egui app an iOS target.

Three egui pitfalls this code has already hit:

- `consume_key(Modifiers::NONE, key)` also matches the key with Shift held
  (egui only insists on the modifiers you ask for), so the composer
  inspects the events itself to tell Enter from Shift+Enter.
- `with_layout(..., Align::Center)` directly inside a vertical container
  claims the whole available height; wrap it in `ui.horizontal`.
- `ui.horizontal` inside a right-aligned bubble lays out right to left;
  see `mirrored_row`. A bubble's own click target is registered before its
  contents (from last frame's rect) so links and quotes inside win clicks.
- `Popup::context_menu` opens on the *response's* right-click, which those
  inner widgets take for themselves; the bubble reads the right-click from
  the input over its own rect and opens `Popup::menu` itself, so the menu
  comes up anywhere on the message.

## Releasing

Do not cut a release for every fix. Work accumulates on `main` until
there is something substantial to announce: a feature, or a batch of
fixes worth a changelog entry. Five patch releases in a day is what this
rule exists to prevent. The exception is a regression in something just
released, which goes out as soon as it is fixed.

A release is not finished when the tag is pushed. Do these in order:

1. Bump `version` in `Cargo.toml` and update `Cargo.lock` with a build. Run
   the full checks, commit, and push before tagging so the binaries report
   the right version.
2. Tag `vX.Y.Z` and push the tag. Wait for the Apple Silicon DMG and
   `checksums.txt`; verify signing and notarization, not just compilation.
3. Write release notes about the final user-visible behavior and validation.
   Publish only to fightingentropy/Whatsapp. Do not publish the inherited website,
   upstream packages, AUR or Homebrew repositories from this fork.

## Definition of done

- Add focused tests for changed behaviour. The `demo` feature carries sample
  data and a headless layout test of every screen (`src/demo.rs`); extend
  the sample when a new kind of content or state is added, and use
  `--demo-shot` to look at the result.
- Update the README when user-visible behaviour, settings, files, or network
  access changes.
- Run the full checks before finishing:

  ```sh
  cargo fmt --all --check
  cargo clippy --locked --all-targets -- -D warnings
  cargo clippy --locked --all-targets --all-features -- -D warnings
  cargo test --locked --all-targets
  cargo test --locked --all-targets --all-features
  RUSTDOCFLAGS='-D warnings' cargo doc --locked --all-features --no-deps
  ```

  Do not weaken a lint, delete a test, or add an `allow` merely to make
  them pass without explaining why the rule does not apply.
- Report platform coverage honestly: say what was run and what was only
  compiled.
- Never log message contents, phone numbers, keys, or QR payloads at a
  level that ships. The log file is meant to be attached to bug reports.

## iPhone builds

- Device builds run on the Mac mini: `mini-build ios` (from `~/Developer/mini-build`), run inside this repo. It syncs the repo to `~/Builds/whatsapp` on the mini, generates the Xcode project from `ios/project.yml`, builds the Rust core and a signed Release app there, and installs it on the paired iPhone. Don't build device apps on this Mac; the `xcodebuild` simulator commands in `ios/README.md` stay for the simulator and tests.
