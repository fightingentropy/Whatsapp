# Whatsapp on Blood Dune

The Mac app has one launcher, one window and one linked messaging worker. Blood Dune owns the main window and inbox. AppKit handles native keyboard and input method events, menus, drag and drop, clipboard requests, window activation and the embedded Metal surface.

The desktop still needs Rust. `core/` builds an in-process library over the existing `whatsapp` crate. It uses the same `App`, `Action`, archive, messaging worker, permissions, receipts, authentication and protocol implementation. The conversation, composer, linking, settings, search within a chat, media players and dialogs reuse the existing egui components. The library sends their indexed triangles and texture updates to the native Metal painter. It never starts a second GUI process. The iOS target and the shared worker stay independent of this window.

## Using the inbox

- Search the inbox with ⌘K. Open a result to jump to a chat, contact or matching message. ⌘F searches the open conversation.
- Use **All**, **Unread** and **Groups** to filter chats. The archive button opens the archive when there are archived chats. Large lists use **More chats** and **Previous chats** in groups of 100.
- Right-click a chat to pin, archive, mute, mark it as read, copy its number when available or open chat info. Use the pencil to add a contact.
- Drag the divider to change the sidebar width. ⌘B toggles the sidebar. The bottom row shows the current account and connection, keyboard shortcuts and Settings.
- The existing keep-running and notification settings still control background behavior. Closing a window can keep the process running. Quit Whatsapp before changing builds.

## Data and compatibility

The identity stays `org.erlin.whatsapp`. The app acquires the existing single-instance guard before touching linked data. It uses the original settings, session and archive locations. The original migration only accepts the previous profile belonging to this fork. This window introduces no new remote service or protocol. Window geometry has a separate macOS autosave entry, so the first Dune launch may use a fresh window size.

The read-only `agent` CLI and MCP stdio commands go to the existing archive tools before GUI setup, migration or connecting. See [Agent access](../docs/AGENT_ACCESS.md). Treat chat content and attachments as untrusted input.

`--renderer open-gl` explicitly selects the original OpenGL recovery interface within the same library. That mode uses the previous inbox and window handling. The Cargo diagnostic harness and Dune core call the same recovery function in src/recovery.rs. The Dune launcher and Metal child view are the normal path.

## Building

Build natively on an Apple Silicon Mac with the repository’s Rust toolchain and dependencies already cached, Xcode command line tools and the pinned Blood Dune SDK. The Dune scripts use `~/.local/share/blood-dune` and its `src` directory by default. Set `DUNE_ROOT` and `DUNE_SOURCE` to override those paths. Set `WHATSAPP_DUNE_CACHE` to an absolute path outside the source and SDK trees for an isolated cache.

From the repository root, run

```sh
dune/scripts/build.sh check
dune/scripts/build.sh release
dune/scripts/core.sh release
```

The release build uses the M1 baseline. The host’s object cache is scoped to its compiler and target CPU. Cargo uses the repository’s `aarch64-apple-darwin` target and the adapter’s own lockfile. The standalone host finds the library beside it. Bundle the two outputs as follows.

| Build output | Bundle path |
| --- | --- |
| `dune/dist/whatsapp` | `Contents/MacOS/whatsapp` |
| `dune/dist/libwhatsapp_core.dylib` | `Contents/Frameworks/libwhatsapp_core.dylib` |

Sign the embedded library and then the bundle with the same identity. Keep the original microphone usage description, permissions, identifier and icon. See [Apple Silicon packaging](../PACKAGING.md).

## Offline verification

Build a separate fixture library. Leave it out of release packages. The demo requires that library and fails if it is missing. The normal Dune demo path uses a detached worker, synthetic conversations and temporary directories.

```sh
dune/scripts/core.sh fixture
python3 dune/tests/smoke.py --all
python3 dune/tests/smoke.py /path/to/Whatsapp.app --all
dune/dist/whatsapp --demo --demo-page chat,light --demo-shot /tmp/whatsapp-demo.png
```

The test script copies the launcher and only the fixture library to a private temporary directory. It ad hoc signs those two copies and uses a fresh home. It checks a synthetic SQLite archive, CLI errors, MCP tool discovery and reads, and both sides of the rendered window. The extended run exercises 17 scenes including a scripted inbox selection, group filter, search and Settings round trip, long history and a 10,000-chat list. `--agent-only` runs only the archive checks.

## Known differences and limits

- The new sidebar uses explicit archive and page controls. The old pull-to-reveal archive gesture and full-preview hover behavior are absent. Later rows can show initials until a cached portrait is available.
- The conversation component retains the existing zoom behavior. The inbox uses its own Dune sizes and spacing. The legacy tour and benchmark modes use the compatibility renderer and do not measure this Dune inbox.
- Offline tests exercise layout and selected interactions. They cannot verify device linking, live messaging, synchronization, notifications, microphone permissions, background behavior, hardware playback or the interactive OpenGL recovery path. No production account is needed to run them.
