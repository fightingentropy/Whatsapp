# Whatsapp Blood for Apple Silicon

This is the standalone Mac build. It uses a separate linked device and a private archive. It can run alongside an earlier installation. Keep the earlier app installed until you have verified the features you rely on.

## Build

Use macOS 15 or newer with Xcode Command Line Tools, Python 3, the shared Blood SDK and the Go version in `blood/protocol/go.mod`. The first build needs access to the pinned Go modules. The Go toolchain builds the [whatsmeow](https://github.com/tulir/whatsmeow) adapter and its dependencies into a static archive. App state, layout, event handling, persistence and search are in Blood. AppKit, SQLite and Metal provide platform services. The ARM64 bundle includes its matching signed Blood runtime when needed.

From the repository root, build the ad hoc signed app and run the offline checks.

~~~sh
bash packaging/macos/build-app.sh
bash blood/tests/clean.sh
~~~

The second command builds a clean copy without the legacy engine, with outbound networking and access to the Rust toolchain and its caches denied. It expects the Go modules to have been fetched. Both commands use the default `blood` executable and shared object cache. A standalone DMG can be built with `bash packaging/macos/build-local.sh`.

## Running

The app is in `dist/Whatsapp Blood.app`. For an offline preview, run

~~~sh
"dist/Whatsapp Blood.app/Contents/MacOS/whatsapp" --demo
~~~

On a fresh interactive launch, choose **Connect this Mac** only when you want to link this client. Scan the code from Linked Devices on your phone, or choose **Link with phone number** and enter the pairing code on the phone. If it expires, choose **Connect this Mac** again. This is an unofficial client. Relaunching with its device store present reconnects that profile. Open the profile panel to unlink this Mac, or use Linked Devices on the phone.

Local data lives under `~/Library/Application Support/org.erlin.whatsapp.blood` with a separate device database and one archive per phone account. The read-only agent follows the current account. The demo uses an in-memory database, suppresses the clipboard and file pickers, and never starts a network worker.

To copy an older history, open **Settings → Files → Archive → Import history** and choose the earlier `archive.db`. The import opens the source read-only and checks that the stored phone account matches. It adds missing conversations, contacts, text and supported attachment descriptions in a transaction. It skips existing messages, device keys, raw protocol records and file paths. The earlier client keeps its original attachments and session. The import does not relink a device.

## Saved chats after an in-place migration

When a verified local archive has been prepared for this Mac, choose **Browse
saved chats** on the linking screen. This opens a read-only snapshot. You
can search conversations and open verified copies of previously saved media.
It does not send read receipts or start a network session. Missing attachments
may have only a message or caption.

Choose **Back to linking** and **Connect this Mac** to enable live messaging.
Link the same account. The app checks the account against its archive before
opening it for updates. Linking a different number selects a separate archive.
After a successful link the offline entry button goes away. The original
profile stays separate. Keep its backup until you have checked your data.

## Coverage

The standalone app includes these features.

- The inbox supports drafts, pins, mute, archive, folders, filters, profile pictures and hover previews. Search includes contacts and indexed message matches for phrases of three or more characters. Chat search supports text and dates. On narrow windows, chat search temporarily replaces the sidebar.
- Right-click a message to reply, react, copy, save an attachment, edit an eligible message or delete your own message. Click your reaction to remove it. Replies and edits use the selected chat and message IDs. Chat actions include requesting older history from a linked phone. Changes can depend on the device's connection and group permissions.
- Shift+Enter inserts a new line. Command+Enter sends regardless of the Enter preference. The composer shows up to six lines and supports multiline paste, navigation, undo and redo. A long unbroken line scrolls horizontally.
- Messages support basic inline formatting, quoted text and web links. Use the system character palette for emoji. The info panel shows contact or group details, members and group name editing.
- Files up to 64 MiB can be sent or saved. Open a photo, video, animation or voice message in the conversation. Click a preview to enlarge it. Record a voice note using the microphone control. Background notifications, previews, typing indicators and read receipts are separate preferences.
- The client respects known disappearing-message timers on sends and keeps only a label in the archive for disappearing and view-once messages. It does not display their protected contents. Other local history is available to the read-only CLI and MCP service.

Known differences include click-to-load media, the system emoji palette, no online GIF or sticker search, limited selection and group-management controls, and no OpenGL recovery window. There is no automatic migration of the earlier linked device. The iPhone app links separately.

## Verification

The standalone suite checks signatures, runtime relocation and system library imports. It replays chat switching, list reordering during a click, draft and recipient isolation, quotes, edits, reactions, deletion, failed archive writes, timer handling, phone reads and identity merges. It renders light and dark scenes offline and checks a synthetic QR code with Vision before and after expiry. It also exercises read-only CLI and MCP access against a temporary archive.

~~~sh
bash blood/tests/alerts.sh
bash blood/tests/media.sh
cd blood/protocol
go test -race -tags libsqlite3,sqlite_omit_load_extension ./...
go vet -tags libsqlite3,sqlite_omit_load_extension ./...
~~~

Live pairing, delivery, attachment transfers and old personal archives require separate verification. The build checks never contact a live account. The app includes protocol dependency notices in its Resources folder.
