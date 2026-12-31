# Whatsapp for iPhone

The iPhone app targets iOS 18 and later on arm64. SwiftUI owns the native
interface. The Blood library in `ios/blood/` validates recipients, routes
commands, handles message visibility, edit and delivery rules, and defines
SQLite queries for paging, search, deduplication and alias reconciliation.
Swift binds query values, persists the archive, and handles iOS lifecycle,
camera, file selection, notifications and audio. The shared Go adapter in
`blood/protocol/` handles WhatsApp communication through whatsmeow.

## Upgrading and linking

The bundle identifier remains `org.erlin.whatsapp.ios`. **Link the new client
again**. The app creates a private `Application Support/Whatsapp/Blood`
directory. It leaves the previous device keys, message database, outbox and
drafts untouched. There is no automatic conversion. Only messages supplied
again by the primary device appear in the new archive. Keep the existing
installation if you need the old data. Uninstalling the app removes its
container.

In the official app open Settings → Linked Devices → Link a Device. Scan the
QR code or select phone-number linking. Enter your number including the
country code here, copy the generated code, submit it in the official app
and return promptly. Background execution time is limited on iPhone. If the
code expires, reconnect for a new one.

Each linked account has a separate archive, download folder and draft
snapshot. Only a verified account from the local protocol store or a new
pairing opens that archive. Unlinking disconnects the companion and retains
the archive and recoverable drafts for that account. The storage directory
is excluded from backups. An interrupted upload requires an explicit retry.
Check the chat first to avoid sending an attachment twice.

## Supported actions and limits

- Browse and search local history, request older messages from the phone,
  reply, edit, react, delete, forward text and downloaded files, and manage
  pin, archive and mute settings. Receipts use both the local preference and
  the account privacy setting. Background refresh depends on iOS scheduling.
- Send and download supported attachments up to 64 MiB. Voice notes use
  Apple AudioConverter to encode Ogg Opus. Save and resend WebP stickers from
  conversations. GIPHY search is optional and uses the key in Settings.
- View-once and disappearing content is represented by a placeholder.
  A new contact name is local to the app. Mentions in received messages
  are displayed. Outgoing mentions are plain text.
- External sticker pack import, in-app social video extraction, contact
  sync to the primary phone, calls, status posts and group administration
  are unavailable. Rich offline fixtures may demonstrate more content
  types than the live adapter supports.

## Build

Install Xcode, XcodeGen, Python 3, the Go version from
`blood/protocol/go.mod` and the [Apple Silicon Blood fork](https://github.com/fightingentropy/blood).
The standard installation uses `~/.local/bin/blood` and
`~/.local/share/blood`. From the repository root, run

```sh
xcodegen generate --spec ios/project.yml
xcodebuild -project ios/Whatsapp.xcodeproj -scheme Whatsapp \
  -configuration Debug -destination 'generic/platform=iOS Simulator' \
  CODE_SIGNING_ALLOWED=NO -derivedDataPath ios/DerivedData build-for-testing
xcodebuild -project ios/Whatsapp.xcodeproj -scheme Whatsapp \
  -configuration Release -destination 'generic/platform=iOS' \
  CODE_SIGNING_ALLOWED=NO -derivedDataPath ios/DerivedData build
```

The prebuild script `ios/scripts/build-blood.sh` targets device and simulator
separately. Both require a static library and generated C header, so Blood
uses the LLVM backend here. Generated files live in Xcode’s intermediate
directory. The script adds license notices for the pinned protocol dependency
graph to the app bundle. For installation on hardware, select the correct
development team and enable signing in Xcode.

## Validation

Use an existing simulator. On this Mac the shared iPhone helper resolves it.

```sh
udid=$("$HOME/.local/bin/shared-iphone" boot)
xcodebuild -project ios/Whatsapp.xcodeproj -scheme Whatsapp \
  -configuration Debug -destination "platform=iOS Simulator,id=$udid" \
  -derivedDataPath ios/DerivedData -parallel-testing-enabled NO \
  -only-testing:WhatsappTests test
```

The unit test host runs offline. If the simulator has a live installation,
give the test build a separate bundle identifier to avoid replacing it.
`BloodSessionTests` exercises the generated C boundary and SQLite using
temporary accounts and synthetic events. The UI tests launch with `--demo`.
These checks do not establish live pairing, sending, history sync, media
transfer or physical-device behavior.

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
