# Whatsapp for iPhone

A native SwiftUI companion for a personal iPhone, backed by this repository's
existing Rust WhatsApp worker and SQLite archive. No web view, hosted backend,
telemetry or additional account service. Requires iOS 18 or later and an Apple
Silicon Mac to build. This is a personal-device build, not an App Store release.

## Included

- Link with a phone-number code, or scan a QR code from another primary phone.
- Native chat list, unread counts, profile pictures, pinning, archive/unarchive,
  mute durations and mark-as-read. Pull down the chat list to reveal Archived.
- Compact, content-sized message bubbles group consecutive messages from the
  same sender within five minutes. Sender names start a group, portraits finish
  it, and day changes always separate groups. Reaction pills and unframed stickers
  keep the conversation light. Chat dates distinguish today, yesterday and older
  conversations; both light and dark appearances use matching native controls.
- Search chat names and the downloaded message archive; open a result or quoted
  reply at its original message, loading earlier local history as needed.
- Text messages, quoted replies, group mentions and typing/presence indicators.
  Long-press a message to react, edit, forward, copy, inspect delivery/reaction
  details, select several messages for a dated transcript, or delete. Editing
  and deletion for everyone use the same time windows as desktop. Deletion asks
  for confirmation; forwarding requires choosing a destination and pressing Forward.
- Outgoing text, replies and attachments use the chat's disappearing-message
  timer. The shared sender checks current group settings before sending and
  retains direct-chat settings synced from the phone. A failed group check keeps
  the message retryable. Forwards use the destination timer, and retries preserve
  an already prepared expiration. Previously sent permanent messages are not
  changed; automatic removal from this app's local archive is not implemented yet.
- Bold, italic, strike-through, monospace, lists, quotes, links and resolved
  mentions. Native previews for links, locations, contact cards and read-only polls.
  Formatted text is reused in a memory-only cache with a 512-entry / approximately
  8 MiB cost budget; edits, resolved mention names, size and appearance form its
  key. Memory warnings and unlinking clear it. Incoming updates preserve the
  existing order and merge interleaved chat snapshots once per batch;
  requested history pages, deletions and identity changes retain their ordering.
  Short conversations align to the bottom of the available space so the latest
  message stays above the composer when the keyboard or attachment panel opens.
  Long conversations keep one stable lazy row per message, including its day
  separator, so scrolling does not construct every off-screen bubble.
- Photos, videos and files from the system pickers, plus explicit Paste photo,
  with captions. Up to 30 files per send, each up to 100 MB. Adding attachments
  clears a quoted reply: the shared file sender does not support quoted attachments.
  Local videos include a small JPEG preview, dimensions and duration when Apple
  can decode them, prepared off the UI and engine-control queues.
  Uploads are processed one at a time on iPhone and stay visible while queued or
  uploading. Failed uploads keep their source and caption with Retry/Remove;
  failures after archiving can be retried from the message menu with the same ID.
  Photos and pasted/camera images are downsampled to a 4,096-pixel edge before
  encoding. Images imported as documents have bounded decoder dimensions/memory.
- Text drafts, reply targets and staged attachments survive relaunch in a private
  atomic local snapshot. Interrupted uploads require an explicit retry after
  checking the chat; they are never automatically resent after a process restart.
  Archived attachment acknowledgements release temporary originals. Unreferenced
  outgoing files older than seven days are pruned; draft/failed-upload files and
  archived media are retained. If the snapshot cannot be read, is over 4 MiB
  or uses an unsupported version, the app warns you and leaves it and the
  temporary files untouched. Draft saving, uploads and cleanup of temporary
  outgoing files pause until a relaunch can read the snapshot.
  Sending a voice recording uses this same durable queue, including its quoted
  reply. Failed recordings stay visible as Voice message with Retry/Remove and
  survive relaunch. PCM validation and encoding run on the bounded upload worker,
  outside the engine-control queue, without a second whole-recording byte buffer.
- A compact composer with an inline sticker control, separate camera button and
  green microphone/send button. Plus opens a rounded attachment panel beneath
  the composer; its keyboard control returns to typing without losing the draft.
  The panel offers Photos, Camera, Document, Paste photo, Emoji, GIFs and Stickers,
  plus Mention in groups. Only supported actions are shown.
- Native camera photo capture, requesting camera permission only when tapped.
  Captures are staged as upright JPEGs in private outgoing storage, with a
  maximum edge of 4,096 pixels; review the attachment and tap Send to send it.
- Voice recording, playback, seeking, waveform and played receipts. Recordings
  and OGG/Opus playback are limited to ten minutes to bound mobile memory use.
  Leaving the app pauses playback and stops the microphone, retaining an unsent
  recording in its original chat until it is sent or discarded. Recording asks
  for microphone permission only when you tap the microphone.
  Opus playback preparation streams PCM on a separate worker, leaving connection
  commands responsive. WAV previews are keyed by file revision and capped at
  16 files / approximately 192 MiB, preserving the two most recent player files.
- The desktop's 1,914-entry emoji catalog, searchable names/shortcodes, recent
  emoji, `:shortcode:` expansion and `@` group-member suggestions. Command-Return
  sends from a hardware keyboard; the iPhone Return key inserts a new line.
- GIF search and sending through GIPHY with your API key in Settings. Saved and
  recent stickers, animated stickers/GIFs, and pack imports from signal.art links
  or .wastickers/ZIP files. Recent/received sticker downloads share two slots and
  back off together on server rate limits. Missing-sticker paging continues past
  failed items to reach older stickers. Imported pack deletion asks for confirmation.
- New conversations by phone number, synced contact names, optional saving to the
  primary phone's address book, full profile pictures and group member details.
- Recent conversations reopen from a memory cache of at most four chats and
  approximately 16 MiB of owned message data, restoring the visible message.
  Inactive snapshots are invalidated by message changes, identity merges,
  worker restarts and memory warnings. History remains in SQLite.
- Page local history in both directions, then request older history from the
  primary phone. Active history targets 600 messages / approximately 8 MiB;
  visible messages, selections, quotes, edits and pending sends/downloads are
  protected. Search and quote jumps load a bounded window around their target.
- Contact names and chat lookup use indexes. SwiftUI observes individual identities,
  so a portrait, name, typing or presence update only invalidates its subscribers.
  Conversation headers and details also subscribe to their own chat; updates to
  another chat do not invalidate that lookup.
  It also observes separate store properties and chat rows, keeping
  typing, connection and avatar changes out of unrelated screen updates.
- The first 64 saved chat pictures are restored with the local chat list on cold
  launch, before reconnection; remaining paths are restored in small yielding
  batches. Up to 16 visible portraits and four recent downloaded
  photos are downsampled off the main thread before their rows appear; other
  images load from disk on demand. Decoded thumbnails share a 24 MiB memory
  budget and show immediately when reused. Concurrent requests for the same file
  revision and size share one decode, with at most two asynchronous decodes active.
  Disappearing rows release their request; the last reader cancels queued work
  and native video-frame generation. Refresh failures retain saved
  portraits; a confirmed removal clears the disk entry. Same-filename picture
  updates invalidate their thumbnails. Attachment paths are repaired when their
  messages are loaded, including after an app update moves the container. History
  replays preserve downloaded paths. Early phone reads and reactions wait in bounded
  memory (512 each, up to one hour) until their target is archived. File
  descriptors/revisions are reused while drawing rows.
  Opening a conversation keeps its latest photo and caption above the composer
  as the image rows finish layout, preserving the position in older history.
- Animated stickers share at most 32 MiB of decoded-frame reservations, reuse
  matching decodes and evict idle clips first. Decoding is serialized and video
  loops are limited to two at once. Low Power Mode and Reduce Motion use still
  previews; backgrounding releases active playback and memory warnings clear
  reusable caches.
- Download and share attachments; preview images and files supported by iOS Quick
  Look. Visible attachments up to 64 MB can download automatically. Failed
  downloads remain in their message with a retry action. Attachment transfers
  share two active slots, coalesce duplicate pending requests and stream to
  private temporary files. Only verified, completed files replace saved media.
  When the attachment folder exceeds 1 GiB, the app removes the least recently
  used received files toward a target of 768 MiB. Those messages show a download
  option again. Files accessed in the last ten minutes and files used by your
  outgoing messages, including forwards, stay on disk. A local index of messages
  with attachment paths is built on the first cleanup. Linked
  TikTok/Facebook videos have their own 256 MB per-site caches.
- Ordinary videos play inside their message with native playback and seeking
  controls. Only an explicit Play starts playback; one player is active, scrolling
  away pauses it, and leaving the chat/backgrounding releases it.
- TikTok and Facebook video links play inside the message, as on the Mac: a
  portrait player for TikToks and Facebook reels, landscape for other Facebook
  videos, with the cover, author and caption, and the site's logo in the corner
  that opens the post.
  The shared Rust core reads the site's public page (only the link is sent, only
  to that site) when the bubble appears and downloads the video on tap or with
  automatic downloads; TikTok photo posts swipe through their pictures. Media &
  downloads has a switch for each site.
- Quoted messages preserve mention identities and resolve names like message
  bodies. Message/quote/composer fonts follow system Dynamic Type as well as the
  app's size setting; accessibility sizes move camera and stickers into Plus.
- Dark/light/system appearance, message text size, sender pictures, contact-name
  preference, read receipts, typing indicators, automatic downloads and optional
  local notifications. Read and played receipts respect the shared privacy rules.
  Settings groups these controls under Appearance, Privacy & contacts, Media &
  downloads and Notifications. Appearance includes a live message-size preview.
- Local SQLite history and device keys in Application Support/Whatsapp, excluded
  from backup with iOS data protection. No desktop credentials are copied.
- Shared connection recovery detects a silent link while the app is active and
  includes the protocol library's stalled-write timeout. WAV, FLAC and other
  unsupported inline audio attachments are sent as documents to preserve the file.
- Reconnect and confirmed unlink controls. Calls, status posts, group
  administration and poll voting are unsupported, as on the desktop client.

Messages arrive while the app is open. UIKit provides a short, bounded grace
period for active work when leaving it; the app then stops its connection and
reconnects when reopened. While closed, the app also asks iOS for Background App
Refresh: when iOS grants a slot (it decides how often, from your usage, battery
and the Background App Refresh setting), the app connects without appearing
online, takes the messages WhatsApp queued for it, archives them, shows the usual
local notifications and disconnects within about 25 seconds. With automatic
downloads on, background prefetch shares two slots across attachments and linked
TikTok/Facebook posts. Each background session admits up to 24 items within a
64 MiB allowance. Pictures, voice messages and stickers count their declared
size up to 8 MiB, and videos up to 16 MiB. Each linked post reserves 16 MiB
for all its media, including covers, photos and retries. Page requests and
protocol overhead are separate. Attachments of unknown size and items beyond
the allowance wait until you open the app. The app also asks iOS for a longer
catch-up of up to a minute while the iPhone is charging and idle.

On a cold launch, the launch mark pulses while the app reads the chat list
and the latest pages of the top three chats from the archive, up to 2.5 seconds.
Reconnecting skips unchanged identity mappings. Empty pages and pages that
cannot stay in the cache wait for a change before another automatic read.
Failed automatic reads have a one-minute retry delay. You can always open a
chat directly. A spinner appears only if the first page takes more than
0.4 seconds to load. The connection status row appears only when reconnecting
takes more than two seconds. Local notifications require a running connection
and respect muted chats.
**No push delivery or always-on background connection**: refreshes are
opportunistic, so a message can still wait until the next refresh or launch. Desktop tray behavior,
desktop window shortcuts and the Mac updater do not apply to iOS; install a new
signed build to update this personal companion.
Brief app switches reuse the still-running worker and visible conversation;
after actual suspension, reopening starts the worker and reloads history once.
The app requests that allowance before leaving the foreground and watches the
remaining time, reserving time to close the connection safely. An interrupted
pairing clears its expired code and explains how to retry. The last 32 connection
and lifecycle stages are saved locally in app preferences for troubleshooting;
they contain timestamps and background time only, never codes, phone numbers,
account identifiers, messages or error payloads. They are not transmitted.
No background audio workaround or remote notification server is used; the only
background modes are `fetch` and `processing`, for the refresh and the
charging catch-up above.
Removing the app removes its local history. Unlink this companion in Settings or
from the official app's Linked Devices settings when finished using it.

GIPHY searches and previews contact GIPHY only when that picker is used; importing
a signal.art link contacts Signal's pack service. The API key and UI preferences
remain in app preferences. Attachment copies, decoded audio previews and imported
stickers stay in the private app container. Text/reply drafts, staged files and
attachment and submitted voice jobs persist locally; a recording that has not
yet been submitted lasts only for the current session. This is not an
always-running offline sender. A queued message is not proof of server delivery:
check its delivery indicator.

## Build and install

Install Xcode, Rust via rustup, CMake, Ninja and XcodeGen. The Rust version is
pinned by the root toolchain file; all dependencies share the root Cargo.lock.

Reuse the shared iPhone for builds and tests. If this Mac has no simulator preference, set `SIMULATOR_UDID` to an existing iPhone ID from `xcrun simctl list devices available`. On Macs with the local `whatsapp-sim` helper, `whatsapp-sim stop` closes the preview and leaves the device available to other apps.

```sh
rustup target add --toolchain 1.98.0 aarch64-apple-ios aarch64-apple-ios-sim
xcodegen generate --spec ios/project.yml
xcodebuild -project ios/Whatsapp.xcodeproj -scheme Whatsapp \
  -configuration Debug -destination "platform=iOS Simulator,id=${SIMULATOR_UDID:-$(defaults read com.apple.iphonesimulator CurrentDeviceUDID)}" \
  -derivedDataPath ios/DerivedData build
```

The Xcode prebuild phase calls `ios/scripts/build-rust.sh` and links the optimized
static library. It uses ARM64 for both device and simulator. The generated Xcode
project, `build/` and `DerivedData/` are ignored; `project.yml` is the source of truth.

The home-screen icon fills the square with an opaque background; iOS applies its
own rounded corners. Regenerate its SVG and RGB PNG from the shared brand mark
with `cargo run --locked --example render_ios_icon`.

For a physical iPhone, select your own Apple development team in `project.yml`,
connect/unlock the device, and build with automatic provisioning:

```sh
xcodebuild -project ios/Whatsapp.xcodeproj -scheme Whatsapp \
  -configuration Release -destination 'generic/platform=iOS' \
  -derivedDataPath ios/DerivedData -allowProvisioningUpdates build
xcrun devicectl device install app --device YOUR_DEVICE_UDID \
  ios/DerivedData/Build/Products/Release-iphoneos/Whatsapp.app
```

Bundle identity is `org.erlin.whatsapp.ios`, independent of the Mac app and the
official WhatsApp app. First, in official WhatsApp, open Settings → Linked
Devices → Link a Device → Link with phone number instead. Return to this app,
enter your number including country code, and copy the new code. Switch back to
official WhatsApp to submit it, then return here straight away to finish linking. Pairing
needs to finish within iOS's background allowance when using the same phone;
request a fresh code if it expires. The linked device is named “Whatsapp for iPhone”.

## Validation

```sh
cargo clippy --locked -p whatsapp-ios-core --all-targets -- -D warnings
cargo test --locked -p whatsapp-ios-core
cargo clippy --locked -p whatsapp-ios-core --target aarch64-apple-ios-sim -- -D warnings
xcodebuild -project ios/Whatsapp.xcodeproj -scheme Whatsapp \
  -destination "platform=iOS Simulator,id=${SIMULATOR_UDID:-$(defaults read com.apple.iphonesimulator CurrentDeviceUDID)}" \
  -derivedDataPath ios/DerivedData test
```

Also run all six root Mac checks in `AGENTS.md` after shared-source changes.
Swift unit tests cover message actions, mention boundaries, archive search/jumps,
formatting, emoji lookup, attachment limits, drafts, identity merges, receipt
privacy, cancelled audio, logout, paging, sender/day grouping, relative dates and
lifecycle/pairing recovery, cold image restoration, first-render pixels, refresh
invalidation, container boundaries and preload limits. The `--demo-cached-pictures`
fixture and its UI test relaunch using saved fictional portraits and a photo,
without a network session. Rust tests
check command validation, symlink/file boundaries, GIF hosts, sticker deletion
scope, finite voice samples, bounded Opus decoding and native WAV conversion.
Additional regressions cover durable drafts and interrupted uploads, same-ID
retry, upload budgets, contact/identity observation, interleaved event ordering,
and deferred portrait restoration. Voice-recovery tests cover snapshot failures,
relaunch, quoted replies and archive acknowledgement; thumbnail tests cover
shared cold decodes, cancellation and slot limits. `--demo-voice-recovery`
shows the interrupted-recording retry controls using only offline fixtures.
`--demo-inline-video` supplies an eight-second
synthetic video with an audio track; tests require decoded video pixels, decoded
audio samples, advancing playback and player release. UI checks cover inline
playback, quoted names and the largest system accessibility text size.
UI tests launch a Debug `--demo` preview with fictional chats and rich-content
fixtures, exercise editing/forwarding, the composer, emoji search, group details
and interrupted pairing, check the latest message remains visible on opening a
chat, and save dark/light screenshots including large text and multiline drafts.
Composer tests also cover the attachment/keyboard transition, draft preservation,
direct sticker/GIF entry points and camera-image orientation/cancellation. The
offline preview never opens the camera; physical capture is checked manually.
They never link an account or send a real
message. Simulator tests and a signed installation do not establish live account
pairing, sending, history sync or physical-device visual behavior; verify those
separately with the account owner.

### Performance measurements

The `Benchmark` configuration uses Release optimization and the separate
`org.erlin.whatsapp.ios.benchmark` container. It **always uses offline fixtures**,
even without launch arguments. It cannot link or send through a real account.
Normal Release builds do not accept the demo/performance launch arguments.

```sh
xcodegen generate --spec ios/project.yml
xcodebuild -project ios/Whatsapp.xcodeproj -scheme Whatsapp \
  -configuration Benchmark -destination 'platform=iOS,id=YOUR_DEVICE_UDID' \
  -derivedDataPath ios/build/BenchmarkDerivedData -allowProvisioningUpdates \
  -parallel-testing-enabled NO -collect-test-diagnostics never \
  -only-testing:WhatsappTests/PerformanceTests \
  -only-testing:WhatsappTests/OptimizationPerformanceTests \
  -only-testing:WhatsappUITests/PerformanceUITests \
  -resultBundlePath ios/build/Performance.xcresult test
```

Use an unlocked, idle device, the same fixture and configuration before and
after a change, and a new result-bundle path each run. A simulator destination
also works, but its timings and memory do not represent an iPhone. Unit workloads
cover fresh/repeated rich text, 100 live updates in 8,000 messages, and 100 chat
updates across 2,000 chats. The contact, interleaved update and thumbnail checks
run once in ordinary tests. The Benchmark configuration also times repeated
passes after warmup. UI workloads cover first-frame responsiveness with
1,000 chats and scrolling through a 3,000-message conversation, recording CPU,
memory and Apple's scrolling metrics. Scroll duration measures the gesture and
deceleration, not frame smoothness; use hitch metrics on hardware when available.
These offline measurements exclude WhatsApp connection/history-transfer latency
and do not establish battery life or background delivery.

Regenerate the bundled emoji catalog after changing the desktop emoji dependency:

```sh
cargo run --locked --example export_ios_emoji > ios/Whatsapp/emoji_catalog.json
```
