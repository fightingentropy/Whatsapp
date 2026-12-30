<p align="center"><img src="packaging/macos/icon-1024.png" width="112" alt="Whatsapp icon"></p>

# Whatsapp

A small native WhatsApp companion for **Apple Silicon Macs (M1 and newer)**.
Built with Blood Dune, AppKit, Metal, Rust, [egui](https://github.com/emilk/egui) and
[whatsapp-rust](https://github.com/oxidezap/whatsapp-rust). Warm paper and
charcoal surfaces with a single ink accent (shared with health.erlin.org), soft
rounded tiles instead of borders, a large handset-and-chat mark on a dark Dock
icon, and a dark theme by default.

A personal **native iPhone companion** is also available in [`ios/`](ios/README.md).
It uses SwiftUI and the same Rust messaging worker and SQLite archive. It links
as a separate device, with message actions, voice and attachment sending,
archive search, contact/chat controls, rich messages, emoji/GIF/sticker pickers
and inline native video playback. Drafts and attachment queues persist locally;
failed uploads remain available to retry. It receives messages while connected and offers
optional local alerts, and catches up during iOS Background App Refresh when iOS
allows it, but has no always-on background push delivery. See the
iOS README for the supported features, mobile limits and build steps.

The standalone project lives at [fightingentropy/Whatsapp](https://github.com/fightingentropy/Whatsapp).
There is no browser engine, hosted backend, telemetry or extra account.
Build from source below; signed, notarized public downloads will appear under
[Releases](https://github.com/fightingentropy/Whatsapp/releases).

## Apple Silicon changes

- ARM64-only builds, CI, and DMG packaging. The compiler targets the M1 baseline
  so newer M-series Macs can run the same app. The packaged desktop app requires macOS 15 or later;
  current validation runs on newer macOS versions, not every supported OS release.
- A main-run-loop wake source replaces the closed-window 150 ms polling loop.
  Backend messages and native events wake it; pending settings, audio and other
  real deadlines still run. The protocol worker retains its 5-second maintenance
  tick and the protocol library's own network timers. Native AppKit exceptions
  are contained inside the event pump while the window is closed.
- Message search waits 180 ms after typing and uses an FTS5 trigram index for
  literal substrings of three or more characters. A bounded recent-message check
  handles common terms without sorting a large match set. Short searches retain the
  original matching rules. The index is derived from the local archive and
  follows edits, replays, deletions and chat merges. Its initial build and disk
  space are additional costs.
- History is saved in transactions of up to 256 messages with cached SQL
  statements, preserving raw attachment keys and delivery state. Replayed history
  retains downloaded files instead of replacing their local paths.
- Long conversations reuse measured row heights and skip offscreen bubble layout.
  Search jumps, history insertion, edits and resizing preserve the reading position.
  Rows are remeasured when their content or layout changes. During text selection,
  offscreen messages reuse exact glyph positions and share repeated font metrics.
  Every message stays registered for copying. This optional cache is capped at
  16 MiB per conversation, counts toward the inactive-history budget, and falls
  back to full layout when exhausted.
- Chats stop redrawing once they reach the newest message. New messages and
  expanding media keep the view pinned without a continuous idle repaint loop.
- The main list, archive and search results draw only visible rows. Sidebar
  search reuses matching chats and contacts until the query or app state changes.
  Keyboard navigation can still reveal a result anywhere in the list.
- Inactive conversation history keeps up to eight chats within an estimated
  32 MiB message/layout budget. Open chats and active loads, sends and downloads
  are protected and can exceed that budget. Evicted histories reload from SQLite;
  drafts and phone-history backoff survive. Associated thumbnail and unshared
  image-loader allocations are released, while downloaded files stay on disk.
  Renderer, codec and protected-chat allocations are additional memory.
- Animated media keeps one GPU texture per clip and uploads the current frame
  as needed. Decoded pixels have a 128 MiB cache budget, unseen clips expire
  after 20 seconds, and preview width and height are bounded at 320 pixels.
  Playback starts as ordered frames arrive through a bounded queue of eight frames
  per decoder. Invisible unfinished jobs are cancelled; finished clips keep their
  loop cache (up to 150 frames) to avoid decoding on every loop. Decoder buffers,
  unpublished frames and GPU textures are additional memory outside that CPU cache.
- H.264 animated MP4 previews with at least 230,400 source pixels
  (equivalent to 640×360) and eight frames use Apple's VideoToolbox decoder, with a software
  fallback. Smaller clips avoid hardware setup costs. Decoding requests preview-sized output, limits work in
  flight, and preserves reordered frames at the end of a clip.
- Ordinary videos use AVFoundation for decoding and synchronized sound. Only one
  video plays at a time, with one current texture bounded to 640 pixels per side;
  the app does not cache a movie's decoded frames. Native decoder buffers are
  additional memory. Paused playback stops requesting frames, and leaving the
  chat or hiding the window releases the player.
- Downloaded videos get a sharper still preview from one background worker,
  without starting playback. Up to eight preview textures stay resident, bounded
  to 640 pixels per side; a 64 MiB disk cache avoids decoding the video again
  when reopening chats. Previews are prepared only for visible videos.
- System font scanning and emoji indexing start in one background worker during
  native window setup and are reused when the window reopens. Font collections
  share their bytes across faces. Apple Color Emoji
  supplies emoji by default; `--features bundled-emoji` restores the Noto
  compatibility fallback. Demo builds still include Noto for their sample art.
- App identity, data directories, single-instance signalling and update notices
  belong to Whatsapp. Existing ZapFast Silicon users keep their linked device,
  settings, messages and downloads through a one-time local migration. An
  upstream ZapFast installation's session is never adopted.

The window draws with Metal; OpenGL stays available with `--renderer open-gl` (see below).
See [PERFORMANCE.md](PERFORMANCE.md) for measurements, remaining costs and validation details.

## What it does

- **Links to your phone.** Scan a QR code or link with your phone number.
  The connection is renewed after sleep or two minutes without incoming network
  frames; the protocol library also times out stalled keepalive writes.
  Recent history is copied to this computer after linking and stored here.
- **Chats.** See pinned, unread, muted, and archived chats, typing indicators,
  and message status. Open the archive directly from the sidebar button,
  or pull down at the top of the list to reveal the Archived row. Large
  inboxes use Previous chats and More chats to move between pages of 100.
  Search chats, saved messages, and contacts; your own chat also
  answers to "me" and your profile name. Hover a cut-short or
  multiline last-message preview to see more of it, including the sender in groups
  (up to twelve lines). Unsent text drafts appear in the chat list; desktop drafts
  last for the current app session.
  Phone-number and privacy IDs for the same person combine into one chat as
  WhatsApp supplies their mapping. Existing duplicates are repaired on startup,
  preserving saved messages, attachment keys and downloads.
- **Search within a chat.** Press `⌘F` or click the header search icon. A side
  pane searches the local archive while the conversation stays visible. Choose a
  calendar day to narrow the results or browse that day without a search term.
  Click a result to jump to it; Enter/Shift+Enter or the up/down arrows in the
  search field walk the matches. Results show the matching line; searches with
  more than 200 matches explain the limit. `⌘K` and `⌘Shift+F` search all chats.
- **Read state across devices.** Reading a chat syncs its unread badge with
  your phone and other linked devices, including when read receipts are off.
  Reads and reactions arriving before their message wait in bounded memory
  (up to 512 each, for one hour) and settle when that message is archived.
  Replies from another device clear preceding unread messages. The read-receipt
  toggle also controls voice-message played receipts; account privacy is checked
  before sending receipts in direct chats. A hidden window does not read messages.
- **Conversations.** See replies, reactions, edits, deleted messages, read
  receipts, sender names, and group pictures. Older messages load as you
  scroll up, first from the local archive and then from your phone. A chat
  you start here has nothing older on your phone, so it never asks.
  Reaction badges have no outline; clicking your reaction still removes it.
  Group messages show two gray checks after every recipient has received
  them, and blue checks after every recipient has read them. The recipient
  list and individual receipts are saved locally; later membership changes
  do not change that list. If the original recipients are unknown, Whatsapp
  waits for the phone's aggregate status instead of guessing from one reader.
  View-once photos, videos and voice messages show as "View once photo" and
  the like, then "Opened" once your phone opens them (or, for your own, once the
  recipient does). WhatsApp gives their media only to the phone, so they open
  there and cannot be forwarded.
- **WhatsApp formatting.** Bold, italic, strikethrough, code, lists, quotes,
  mentions, and link previews are supported. Clickable links preserve balanced
  parentheses and brackets in their URLs. Emoji use
  Apple Color Emoji (an optional bundled fallback is available), and emoji-only
  messages are larger. Edited messages and captions keep their updated tags;
  older edits with missing tag metadata recover names from known contacts and
  identity mappings when opened, on both Mac and iPhone.
- **Send attachments with captions.** Paste copied files (including PDFs) or a
  picture, drop files, or use the file picker. Copied files attach the original
  document, not Finder's icon preview; filenames do not become captions.
  Each ⌘V or Edit > Paste adds the copied attachment once.
  Dropping files stages the full batch of regular files in order. The window
  warns if you need to open a chat, finish editing or have permission to post.
  Animated GIF files, and GIFs copied with a browser's Copy Image, are sent as
  looping GIFs. Browsers copy only a GIF's first frame. When that frame comes
  with the address of an HTTPS `.gif` or `.webp` original, sending fetches the
  original (up to 24 MiB) and Apple's encoder turns it into the small H.264 video
  WhatsApp uses for GIFs. Stills, other addresses and failed fetches send the
  copied picture as before.
  They stay in the composer until you send them, press Escape, or leave the
  chat: switching or closing the chat discards staged attachments and an unsent
  recording with a notice, so they cannot be sent to another chat. Attachments
  cannot be added while a message is being edited. Local videos
  include a small JPEG preview, dimensions and duration when Apple can decode them;
  metadata preparation runs on the bounded upload worker.
  WAV, FLAC and other audio formats phones cannot play inline are sent as
  documents, preserving the original file; compatible audio keeps its player.
- **Mute chats** for eight hours, one week, or indefinitely. The setting also
  applies on your phone and to desktop notifications.
- **Voice messages.** Play, seek, record, reply with, and send voice messages
  in the chat. The app normalizes quiet recordings and handles OGG/Opus
  without external tools. A recording that ends on its own (the microphone
  goes away, or the length limit is reached) stops its timer, says so, and
  can still be sent.
- **Send messages.** Press Enter to send text and Shift+Enter for a new line.
  You can swap these keys in Settings. The composer is focused when you open
  or return to a conversation; invoking search keeps focus in search, and
  Escape clears search and returns to the composer. Type `:name` to autocomplete
  an emoji without leaving the composer, or `@` in a group to mention a member.
  Reply, react, edit, forward, delete, and check when a message was sent,
  delivered, or read. Sending while reading older messages keeps your place.
- **Send with disappearing timers.** New text and attachments use the chat's
  timer, including captions and quoted replies. Groups check their current
  setting with WhatsApp before sending; a failed check leaves the message
  retryable instead of sending without a timer. Direct chats use settings synced
  from the phone, with a bounded lookup of recent received messages for older
  archives. Forwards use the destination chat's timer; retries retain an already
  prepared expiration. This does not change previously sent permanent messages.
  Automatic removal from this app's local archive is not implemented yet.
- **View attachments.** Whatsapp downloads files up to 64 MB automatically or
  on click. Attachment transfers share four active slots on Mac (two on iPhone),
  merge duplicate pending requests and stream to private temporary files. Only
  verified, completed downloads replace the saved file. Photos, stickers, GIFs,
  voice messages, audio, locations, contacts, polls, and link previews appear in
  the chat. Click a downloaded photo to open
  an in-app preview with zoom, fit, original size, and an external-app button.
  The preview panel wraps the fitted photo and grows with it up to the window's
  limit. Pinch or use the mouse wheel to zoom around the pointer; drag or scroll with
  two fingers to pan. Double-click toggles fit and original size. Copy an image
  from the preview toolbar, with ⌘C, or from its message menu. Clipboard decoding
  runs off the UI thread and rejects images above 16 megapixels or an 8,192-pixel edge.
  Escape closes the preview; typing and paste cannot alter the draft behind it.
  Videos play inside their message bubble with play/pause, seeking and mute.
  Double-click the picture of a video, including a Facebook or TikTok clip, to
  enlarge it inside the app without losing your place or changing the sound.
  The viewer fits the video's aspect ratio, with no surrounding panel;
  controls sit over the picture and hide during playback until you move the pointer.
  Space plays or pauses; Escape, a click outside, or the close button returns to the chat.
  Clicking Play downloads the video if needed and starts it when ready; automatic
  downloads never start playback. Until the video is downloaded and its local
  preview is ready, the bubble shows WhatsApp's small thumbnail, which can look
  blurry when enlarged. Scrolling the video out of view pauses it unless
  it is open in the larger player.
  The message menu still offers opening a video in another app; documents open
  in their default desktop apps. If an attachment has expired, Whatsapp asks your
  phone to upload it again.
- **TikTok links play in the chat.** A message with a TikTok link
  (`vm.tiktok.com`, `vt.tiktok.com`, `tiktok.com/@user/video/…` or `/photo/…`)
  shows a portrait player with the post's cover, author and caption in place of
  the link text; the TikTok logo in its corner opens the post in your browser.
  Videos play in place, with play/pause, a seek bar, the time and mute laid over
  the bottom of the picture while it is paused or under the pointer (otherwise a
  thin progress line). Photo posts page through their pictures with the arrows
  on the picture, and a click opens a picture in the image viewer (their
  soundtrack is not played).
  When the message comes into view, Whatsapp asks TikTok's public web page for
  the cover and details; the video or pictures download when you click, or right
  away while **Download attachments automatically** is on. Only the link is sent,
  only to TikTok's own hosts, and nothing passes through any other service.
  Private or removed posts say so in the player. Turn this off with **Settings ›
  Chats › Play TikTok videos in chats**, which leaves TikTok links as ordinary
  links. TikTok can change its page at any time, so this may stop working until
  the app is updated.
- **Facebook videos play in the chat too.** Facebook video links
  (`facebook.com/share/r/…` and `/share/v/…`, `/reel/…`, `/watch/?v=…`,
  `/{page}/videos/…` and `fb.watch/…`) get the same in-place player: portrait
  for reels and reel share links, landscape for other videos, with the Facebook
  logo in its corner opening the post in your browser. Whatsapp reads
  Facebook's public video page (following its share-link redirect only within
  Facebook) for the thumbnail, author and caption, and downloads Facebook's own
  MP4 (720p, or 360p when the 720p one would be large) when you click or while
  automatic downloads are on. Only the link is sent, only to Facebook's own
  hosts, with no account or login. Videos that need a Facebook login, and posts
  that are not videos, say so in the player or stay ordinary links. Turn this off
  with **Settings › Chats › Play Facebook videos in chats**. Facebook can change
  its page at any time, so this may stop working until the app is updated.
- **Emoji, GIF, and sticker picker.** Search emoji and GIFs, use recent emoji
  and stickers, and save stickers with a right-click. Emoji autocomplete and
  picker search select their first match. Use the arrow keys and Enter to
  choose one. In the composer, `:P` and `:p` suggest 😛 first.
  GIF search needs a free GIPHY API key unless the build includes
  one. Missing sticker history is paged past failed items so older stickers can
  still load. Recent/received sticker downloads share two slots and pause with
  increasing backoff when the server limits requests. Other failures retry when
  the picker reopens.
- **Sticker packs.** Import a pack from a `signal.art` link or `.wastickers`
  file. Animated packs remain animated. Packs are stored as WebP files on your
  computer.
- **Consistent names.** Use names from your address book or public WhatsApp
  profile names across chats, replies, mentions, and notifications.
  With address-book names enabled, unsaved direct chats show their phone number.
- **Groups.** See members, sender names, and sender pictures. Announcement
  groups are read-only for non-admins.
- **Presence.** See online, last-seen, and typing status, and send your typing
  status.
- **Runs in the background.** Closing the window keeps Whatsapp linked in the
  system tray. Reopen it from the tray or by launching it again. Quit from the
  tray or with `⌘Q`, or disable this behavior in Settings.
- **Desktop notifications.** Get notifications when you are away from the open
  chat. Muted chats do not notify you. On macOS, notifications use the installed
  Whatsapp app's name and icon. If macOS cannot find the app, delivery is skipped
  without opening an application chooser.
- **Update notices.** Whatsapp checks GitHub once a day and shows a download
  link when a newer release is available. You can turn this off in Settings.
- **Dark by default**, with light and system options. Zoom with ⌘plus and
  ⌘minus. Settings has its own search field (`⌘F`), matching setting names,
  descriptions and section names. Escape clears that search before leaving Settings.
- **Copy text.** Select part of a message or copy across messages in
  WhatsApp's `[time, date] Name:` format. Contact names and numbers are also
  selectable.
- **Keyboard shortcuts.** `⌘K` focuses inbox search. `Option+↑/↓` switches
  chats in the displayed order, follows the active filter across pages and
  scrolls the selected chat into view. In chat search, Enter and Shift+Enter
  step forward and backward through matches. Escape cancels the current action.
  The keyboard button next to the microphone/send button (or `⌘/`) opens controls,
  formatting help and shortcuts, including your current Enter-key setting.
  Choose **Done**, press Escape or click outside the sheet to return to your draft.
- **Local storage.** Messages are stored in one SQLite file and attachments
  in the cache directory. Unlinking deletes both and removes this device from
  your phone.

## What it does not do yet

- Reply to a message with an attachment.
- Calls, status posts, communities, newsletters, and group administration.

The selected September 2026 upstream ports and deferred changes are recorded in
[UPSTREAM_UPDATES.md](UPSTREAM_UPDATES.md).

## Build and run

Use macOS 15 or newer on Apple Silicon with Xcode Command Line Tools, CMake,
rustup and the `blood` launcher on PATH. Install the Blood Dune SDK in
`~/.local/share/blood` or set `DUNE_ROOT` to its directory.
The repository pins Rust 1.98.0. Prepare locked dependencies once, then build
and test a signed local bundle with the following commands.

~~~sh
rustup run 1.98.0 cargo fetch --locked --manifest-path dune/core/Cargo.toml --target aarch64-apple-darwin
bash packaging/macos/build-app.sh
python3 -IB dune/tests/smoke.py dist/Whatsapp.app --all
~~~

Use `bash packaging/macos/build-app.sh --install` to update ~/Applications/Whatsapp.app.
The installer requires a stable Developer ID, verifies the app and library,
and rolls back if its isolated checks fail. Quit the app first, including
any menu-bar process. For a first installation supply CODESIGN_IDENTITY.

The [Dune desktop](dune/README.md) draws the inbox, conversation header,
in-chat search, calendar, Settings, About and keyboard shortcut sheets.
The inbox, keyboard navigation and forwarding picker share one Blood query
engine. It orders chats, searches local previews and filters writable destinations.
Blood chooses which controls appear in chat and group information, contact
and archive rows and chat menus. It also handles pagination, message layout,
reaction grouping, composer controls and read-only agent query planning.
Blood serves the installed MCP interface over standard input and output.
It negotiates versions, lists the six read-only tools, schedules and cancels
queries, and returns structured content, text and local image blocks.
It builds the emoji picker and completion lists, sorts group members,
filters mention choices and updates draft text and the caret after a selection.
The same Blood engine parses multiline formatting,
links and mentions, constrains selection drags, restores copied emoji and
reconstructs quotes and message headers in both Metal and OpenGL windows.
It schedules row layout using measured heights, preserves the reading position
as history arrives, and decides which inactive chats can release memory.
Blood also merges incoming and archived pages, follows jumps to earlier
messages, and schedules retries after failed loads or empty phone responses.
The two renderers share Blood rules for media cards, linked videos and photo
galleries. Blood lays out voice waveforms, video timelines and expanded
previews, including zooming around the pointer.
The shared Rust library paints egui controls, shapes glyphs, caches selection
geometry and retains the multiline input widget, media controls, archive,
read-only SQLite adapter, device linking and messaging engine. Use `--renderer open-gl` for
renderer recovery. The Cargo diagnostic harness and older measurements in
[PERFORMANCE.md](PERFORMANCE.md) cover the compatibility renderer. Use the
Dune test script above to check the packaged window.

Offline measurements (no linked account required):

```sh
cargo build --locked --release --features demo
./target/aarch64-apple-darwin/release/whatsapp --renderer metal --demo-benchmark /tmp/metal.json
./target/aarch64-apple-darwin/release/whatsapp --renderer open-gl --demo-benchmark /tmp/opengl.json
./target/aarch64-apple-darwin/release/whatsapp --demo --demo-page long --demo-benchmark /tmp/scroll.json --demo-benchmark-scroll
# Compare the same 10,000 messages with offscreen layout enabled:
./target/aarch64-apple-darwin/release/whatsapp --demo --demo-page long --demo-benchmark /tmp/full-scroll.json --demo-benchmark-scroll --demo-full-layout
cargo run --locked --release --features demo --example conversation_probe > /tmp/layout.json
cargo run --locked --release --features demo --example conversation_probe -- 2070 > /tmp/selection.json
cargo run --locked --release --features demo --example sidebar_probe -- project > /tmp/sidebar-search.json
cargo run --locked --release --features demo --example video_probe -- tests/fixtures/h264-bframes.mp4
```

The video probe requires an actual hardware decoder and fails when unavailable;
it never silently measures the software fallback as hardware. It also reports time
to the first ordered CPU frame; this excludes window scheduling and GPU upload.
The conversation probe compares ordinary scrolling, text-selection scrolling and
selection with full bubble layout, using 10,000 synthetic messages by default.
An optional message count lets it match smaller histories. It verifies scrolling,
an active text selection and complete copy registration at native 2× scale. Its
CPU timings exclude native rendering, tessellation and GPU work; they are not
frame-rate measurements.

The sidebar probe accepts an optional search term. `project` matches nearly
every synthetic chat and exercises steady-state scrolling-list layout at
1,000 and 10,000 chats. It measures unchanged UI passes after warmup.

The offline inline-video probe checks decoded frames and the audio track,
pause, forward/backward seeking, mute, replay, switching, failed media,
sharp landscape/rotated portrait previews painted before playback, and
playback continuity when expanding and closing the larger player:

```sh
cargo run --locked --features demo --example inline_video_probe
```

Use `--demo-page inline-video` or `--demo-page portrait-video` with `--demo`
to try the same synthetic clips in the chat. `video-preview` and
`portrait-video-preview` open them in the larger player.
`--demo-page tiktok` shows a TikTok link with the portrait clip already cached,
`tiktok-photos` a two-picture photo post; `tiktok-loading` and `tiktok-failed`
show the other states. `facebook` shows a cached Facebook reel and
`facebook-video` a landscape Facebook video. Use `facebook-preview` or
`facebook-video-preview` to open either in the larger player. None use the network.

For a local test DMG:

```sh
bash packaging/macos/build-local.sh
open "dist/Whatsapp-0.13.1-local-arm64.dmg"
```

The helper signs the app ad hoc in a temporary directory outside iCloud, then
copies the finished DMG back to `dist/`. It does not install or notarize the app.
Public releases require Developer ID signing and notarization; see
[PACKAGING.md](PACKAGING.md).

On first start, use WhatsApp on your phone: **Linked devices → Link a device**.
Scan the QR code, or choose phone-number linking. History arrives from the phone
and remains in this app's local archive. Settings is available with `⌘,`.
When the QR session expires, the app requests a fresh session automatically.
If no code is available, **Get a new QR code** retries without restarting the app
or deleting its data. An outstanding phone-number pairing code is preserved.
The pairing card scrolls in short windows so every linking option stays reachable.

## Agent access

Agents can query chats directly through a **read-only local MCP server** or the
JSON CLI, without screenshots or opening chat windows. The installed Mac app
provides both:

```sh
~/Applications/Whatsapp.app/Contents/MacOS/whatsapp agent status
~/Applications/Whatsapp.app/Contents/MacOS/whatsapp agent tools
~/Applications/Whatsapp.app/Contents/MacOS/whatsapp agent call list_chats '{"query":"Family"}'
```

Tools find chats, page through messages, search text, resolve quoted replies and
read downloaded attachments. Results preserve sender names, timestamps, text,
captions, link previews, reactions and media metadata. PDF pages and UTF-8 files
return text; supported images can be returned directly to an MCP client. Other
documents, audio and video expose a validated local file for the agent's own tools.
There is no automatic transcription, OCR or fetching of posted links.

Agent reads do not send messages, mark chats read, download media, start a linked
session or migrate the archive. They only see history already synced to this Mac;
keep Whatsapp open for new messages to arrive. There is no listening network port.
See [Agent access](docs/AGENT_ACCESS.md) for Codex/other MCP client setup, exact
examples, pagination, attachment limits and privacy details.

## Files

Settings, `session.db`, `archive.db`, saved stickers and logs are under
`~/Library/Application Support/org.erlin.whatsapp/`.
Downloaded media and avatars are under
`~/Library/Caches/org.erlin.whatsapp/`.
Derived video previews are in its `media/video-posters/` subdirectory and are
trimmed independently of the original videos.
TikTok clips, pictures, covers and details are in its `tiktok/` subdirectory,
and Facebook videos in `facebook/`; each is kept to 256 MiB by dropping the
least recently used posts.
Window state uses eframe's independent `whatsapp` app id.
On first launch after upgrading from our previous **ZapFast Silicon** build,
Whatsapp moves only the `org.erlin.zapfast-silicon` profile and cache to these
new locations. Existing destination directories are never overwritten or
merged. SQLite databases move with their journal files; a failed move stops
startup so it cannot silently replace your account with an empty profile.
Quit the previous app before upgrading. Upstream ZapFast data is never moved.
WhatsApp caches a linked device's display name at pairing, so an existing
link may keep its previous name on the phone; the account remains linked.
Connection-status logs record only the state name, omitting QR payloads,
pairing codes, phone numbers and server error details.
The device database and archived raw messages contain account and attachment
keys. Clearing the cache does not remove them; unlinking removes the local account.

## Developing

The standalone diagnostic binary is still named `whatsapp`. Its workspace
package is now `whatsapp-cli`. The commands below run from the repository
root. For a separate Cargo installation on a Mac, use
`cargo install --locked --path cli --features whatsapp/metal`. Omit the
feature for an OpenGL-only build. The signed app uses the Dune packaging
commands above.

```sh
cargo run --locked --features demo -- --demo
cargo run --locked --features demo -- --demo-page login
cargo run --locked --features demo -- --demo-shot shot.png --demo-page chat,light
cargo run --locked --features demo -- --demo-tour
cargo run --locked --example background_probe
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets
cargo test --locked --all-targets --all-features
RUSTDOCFLAGS='-D warnings' cargo doc --locked --all-features --no-deps
```

The demo uses offline sample chats in a fresh temporary directory. It does not
open a linked account, connect to WhatsApp, or register a tray icon. Space starts
or replays its scripted tour. Demo screenshots verify layout, not live messaging.

GIF search uses a key entered in Settings or `WHATSAPP_GIPHY_KEY` at build time.
The source includes no key. `AGENTS.md` describes the architecture and invariants.
The repository contains only the Mac packaging and CI workflows. Icon sources
live in `assets/brand/` and are rebuilt with `cargo run --locked --example render_icon`.
Historical performance reports retain the product name used when measured.

## Disclaimer

Whatsapp is an unofficial client and is not affiliated with WhatsApp or
Meta. Using an unofficial client may be against WhatsApp's terms of service
and could get an account suspended. Use it at your own risk.

## License and credit

Whatsapp is independently maintained by Erlin Hoxha. It began from
[ZapFast by Carmine Paolino](https://github.com/crmne/zapfast) and retains the
original MIT copyright and license in [LICENSE](LICENSE). Inter and Noto
Color Emoji are under the SIL Open Font License; icons are from
[Lucide](https://lucide.dev) (ISC). The handset-and-chat artwork is maintained in this repository. WhatsApp is a trademark of Meta.
