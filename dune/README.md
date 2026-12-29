# Whatsapp on Blood Dune

The Mac app runs one launcher, one window and one linked messaging worker. Blood Dune draws the inbox, conversation header, empty view, in-chat search, date picker and main Settings page. It also draws **About** and **Controls and shortcuts**. AppKit handles menus, input methods, clipboard, drag and drop, previews and the embedded Metal surface.

## What runs in Blood

- `src/directory.blood` selects and orders chats, contacts and forwarding destinations for the main inbox, keyboard navigation, full-window list and forwarding picker. An empty query reads only flags and timestamps. For a search the host passes normalized display fields in one buffer. Blood checks each field separately, includes recent message summaries for inbox searches, caps contact suggestions at 15, and excludes broadcasts and read-only destinations when forwarding.
- `src/catalog.blood` pages the selection and formats previews. Only the selected page needs row details and avatars. `src/navigation.blood` reveals the selected chat or search hit after layout, including on pages with extra labels and controls.
- `src/dialogs.blood` chooses the controls, captions and layout for group and contact information, the forwarding picker, menus and full-window inbox rows. It shares guide text with the main About and shortcut sheets. The library presents virtualized rows and binds clicks to the selected contact or message. `src/archive_pull.blood` tracks a pointer or wheel gesture and settles the recovery list's archive row with a spring.
- `src/conversation.blood` and `src/search.blood` render presence, group typing, chat controls and local search results. The recovery window uses the same presence priority, captions and chat menu commands. The calendar sends a civil date to the archive, which computes the time range in the local time zone.
- `src/transcript.blood` runs inside the rich message layout loop. It determines sender grouping, bubble and card widths, image and sticker dimensions, reaction grouping, timestamp placement and selection edge scrolling.
- `src/cards.blood` plans the contents of a message bubble in both renderers. It decides how quotes, captions and media share space, when a link replaces a preview and which non-text rows to include when copying. It selects download, retry, playback and scrubbing controls, lays out the voice waveform and distinguishes a cover thumbnail from a photo the user can open. The native library checks the download preference and size limit and binds each action to the displayed attachment.
- `src/playback.blood` schedules animated stickers, GIFs and short video previews. It searches cumulative frame times, holds the last available frame until decoding completes and chooses the next repaint. Invisible streams expire after one second. Completed loops expire after twenty seconds. Under memory pressure it selects the oldest eligible clips and protects the visible set.
- `src/clip_images.blood` checks GIF and extended WebP dimensions before decoder allocation, fits previews within 320 pixels and converts packed BGRA pixels to RGBA. `src/preview.blood` gates H.264 hardware selection, validates AVCC packets, plans up to four submissions per batch and orders the resulting frames by presentation time. It also converts length-prefixed NALs for OpenH264.
- `src/viewer.blood` fits images and videos to the measured window, preserves the point under the pointer while zooming and decides when the expanded player's controls should appear. It keeps the controls visible during keyboard navigation. The image toolbar and expanded video use the same preview state as their chat bubbles.
- `src/window.blood` schedules message layout from exact measurements. It reuses a row only after its height has settled to within half a point with the same predecessor. Jumps, nearby photos and selections without cached geometry still get full layout. It accounts for the 16 MiB per-chat selection budget, invalidates stale measurements, tracks the first visible row and corrects scroll offsets after an edit, prepend or resize. The same pass controls following new messages, releasing that behavior on manual scrolling, and requesting earlier history.
- `src/paging.blood` decides when to request a first or older page, retry a failed query, continue a search or quote jump, and ask the linked phone for more history. It keeps the initial query open across live arrivals. Empty phone responses increase the delay up to ten minutes. Reclaiming a window preserves that delay. The existing worker performs the archive and phone operations.
- `src/merge.blood` combines incoming and archived rows in timestamp order. It preserves equal-time ordering and handles overlaps differently for older history and live updates. When identities merge, the new page can replace a stale window while preserving pending transfers and reply or edit targets. The pager fills any gap from the incoming page boundary. The model supplies only per-call equality tokens, timestamps and flags. Blood returns swaps between existing and incoming rows, so the host keeps ownership of message bodies and media.
- `src/eviction.blood` excludes open chats, active dialogs, pending loads and transfers. It releases the oldest eligible in-memory histories first until at most eight chats and an estimated 32 MiB remain. Equal visit times use the chat ID as a tie-breaker. The host measures retained allocations and releases the selected rows and unshared textures. Drafts, phone-history backoff, archive rows and attachment files survive eviction.
- `src/markup.blood` and `src/entities.blood` identify formatted runs, fenced blocks, quotes, bullets, links, email addresses and named mentions. Each source character receives a role. The renderer applies the font, color and resolved display name, then maps the visible characters to glyphs. Previews and selectable message bodies use the same parser.
- `src/selection.blood` controls pointer capture outside the viewport and keeps incoming and outgoing bubbles in a shared selection column. `src/copy.blood` reconstructs selected transcript lines, including partial endpoints, crossed attachments, reply context, reactions and emoji. It uses an explicit stack to handle long histories. The copy hook supplies only registered rows, using borrowed buffers during the call. No text goes to another process.
- `src/controls.blood` describes the editable, read-only, reply, edit, attachment and voice strips, picker tabs and the right-click menu. It chooses the controls, captions and available actions for the current state. `src/composer.blood` handles field sizing, Enter and Escape, emoji ranking and keyboard navigation. Keyboard submission requires a focused editor. The library binds a click to the actual chat and message before queuing an action.
- `src/suggestions.blood` searches a read-only emoji catalog shared by the picker and inline completions. Each operation passes the catalog once. Inline search keeps the six highest-ranked items in catalog order on ties. The picker preserves categories and short final rows, and accommodates toned recents. Names, shortcodes and their lowercase forms come from the pinned emoji library.
- `src/draft.blood` opens and closes the completion lists as the cursor moves, resets selection on edits and restores focus outside media previews. It inserts picker choices at a Unicode cursor, checks stale byte ranges and membership before replacing a trigger, and returns the edited text and caret together. The worker retains message delivery and the existing mention encoding.
- `src/members.blood` sorts group members, assembles the subtitle order and filters mention choices by name or number. The existing revision cache now shares normalized names across those operations. A settings change or contact update invalidates the index with the displayed names.
- `src/guide.blood` draws the full-window shortcut and About sheets. The shortcut list follows the current Enter preference. Choose **Done**, press Escape or click the surrounding space to return.
- `src/preferences.blood` handles settings search, appearance and thirteen switches. Only non-secret preferences cross the settings interface.
- `src/agent.blood` validates typed JSON and positional arguments for all six tools, resolves duplicate fields consistently, bounds requests, escapes literal searches and chooses trigram phrases. `src/archive_policy.blood` parses headless commands, encodes and decodes unpadded cursors, classifies attachment headers and calculates UTF-8 text pages by Unicode scalar. `src/archive_response.blood` builds the public response envelope, status and pagination fields, and the closed vocabulary of errors.
- `src/tools.blood` defines the catalog for both `agent tools` and MCP `tools/list`. `src/mcp.blood` frames UTF-8 input, negotiates versions, validates per-request metadata, correlates IDs and emits text, structured content and image blocks. It handles cancellations and applies backpressure at 32 calls. A cancelled queued call is removed before execution. An in-flight read can finish, with its reply suppressed.

The app still requires Rust. `core/` builds an in-process library over the existing `whatsapp` crate. Rust owns the shared model, archive, account and credential controls, startup guard, protocol, authentication, background worker and storage. It paints the Blood control descriptions in egui, resolves names from the model, handles clicks on links, shapes glyphs and caches exact offscreen row geometry. It retains the multiline editor, egui selection plugin, attachment preparation, media playback, voice recording, account and new contact dialogs, and the full-window recovery renderer. It sends indexed triangles and texture updates to the native Metal painter. The iOS target stays independent of this window.

## Using the inbox

- Search the inbox with ⌘K. Use the arrows to highlight a chat, contact or matching message, then press Enter to open it. Escape clears the query and returns to the current chat. ⌘F searches the open conversation or Settings. In a conversation, use Enter or ↓ for the next result, Shift+Enter or ↑ for the previous one.
- ⌥↑ and ⌥↓ switch between chats in the current folder or search, using the active filter and crossing page boundaries. The selected row scrolls into view. Contacts and message hits remain available through inbox search.
- Dropping regular files stages them in order. The chat header shows the drop target. If there is no open chat, an edit is in progress or the chat is read-only, a warning appears and the draft stays intact.
- Use **All**, **Unread** and **Groups** to filter chats. The archive button opens the archive. A downward pull at the top can also reveal an Archived row. Large lists use **More chats** and **Previous chats** in groups of 100.
- Right-click a chat to pin, archive, mute, mark it as read, copy its number when available or open chat info. Use the pencil to add a contact.
- Drag the divider to change the sidebar width. ⌘B toggles the sidebar. The bottom row shows the current account and connection, keyboard shortcuts and Settings.
- The existing keep-running and notification settings still control background behavior. Closing a window can keep the process running. Quit Whatsapp before changing builds.

## Data and compatibility

The identity stays `org.erlin.whatsapp`. The app acquires the existing single-instance guard before touching linked data. It uses the original settings, session and archive locations. The original migration only accepts the previous profile belonging to this fork. This window introduces no new remote service or protocol. Window geometry has a separate macOS autosave entry, so the first Dune launch may use a fresh window size.

Valid `agent status`, `agent tools`, `agent call` and `agent mcp` commands bypass the GUI library entirely. The installed app still uses Clap for help, suggestions and invalid command diagnostics. `native/Agent.m` handles stdio and one asynchronous read at a time. `AgentStore.h` binds parameters to fixed read-only SQLite statements in a fresh snapshot, with a 500 ms busy timeout, five-second progress budget and bounded pages. It closes the snapshot before extracting any attachment. If macOS SQLite cannot open a checkpointed WAL archive without creating sidecars, the reader tries a monitored read of the main database. That retry requires both sidecars and the rollback journal to be absent before and after the read. A change to the database discards the result and retries ordinary SQLite under the same deadline. `AgentMedia.h` projects only known fields and checks file containment and size. PDFKit and ImageIO only see bytes from a validated local descriptor. See [Agent access](../docs/AGENT_ACCESS.md). Treat chat content and attachments as untrusted input.

The standalone Cargo CLI retains its independent implementation through the `standalone` feature. The Mac GUI core and both fixtures omit `rmcp` and `schemars`. Build the launcher together with ABI 135 for the live core and ABI 136 for detached fixtures.

`--renderer open-gl` explicitly selects the original OpenGL recovery interface within the same library. That mode uses the previous inbox and window handling. The launcher installs the text, layout and composer callbacks before selecting either renderer. The release core excludes the standalone markup parser, transcript matcher, pointer rules, member sorting, picker search, completion state, draft insertion, virtualized row scheduling, history eviction, card and menu selection, player controls and preview geometry rules. The independent Cargo diagnostic harness keeps its own implementation, also used by the detached fixture for differential checks. The Dune launcher and Metal child view are the normal path.

The desktop library uses `native/Clip.m` for VideoToolbox and CoreMedia. The Rust adapter reads MP4 samples, retains the decoded images and publishes them to the cancellable worker mailbox. An asynchronous callback may only populate a frame slot. The worker waits for decoding, retrieves a complete presentation prefix, then sends it outside the callback lock. An incomplete final flush or more than 24 delayed frames triggers the existing software fallback and resets any partial frames. This applies to animated previews in both window renderers. The ordinary inline video player keeps its own audio and playback clock.

## Building

Build natively on an Apple Silicon Mac with the repository’s Rust toolchain and dependencies already cached, Xcode command line tools and the pinned Blood Dune SDK. The Dune scripts use `~/.local/share/blood-dune` and its `src` directory by default. Set `DUNE_ROOT` and `DUNE_SOURCE` to override those paths. Set `WHATSAPP_DUNE_CACHE` to an absolute path outside the source and SDK trees for an isolated cache.

From the repository root, run

```sh
dune/scripts/build.sh check
dune/scripts/build.sh release
dune/scripts/core.sh release
```

The release build uses the M1 baseline. `scripts/core.sh` selects the compiler pinned by `rust-toolchain.toml` and sets `WHATSAPP_DUNE_TEXT=1` for its Cargo build only. This tells the shared crate to require the launcher's engine. Use this script to produce the packaged library. Always rebuild the window and both libraries together when the callback interface changes. Production and fixture libraries have separate ABI numbers, and a mismatch stops startup. The host’s object cache is scoped to its compiler and target CPU. Cargo uses the repository’s `aarch64-apple-darwin` target and the adapter’s own lockfile. The standalone host finds the library beside it. Bundle the two outputs as follows.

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
dune/scripts/core.sh fixture-release
python3 dune/tests/smoke.py /path/to/Whatsapp.app --all --optimized
python3 -IB dune/tests/playback.py --require-hardware
dune/dist/whatsapp --demo --demo-page chat,light --demo-shot /tmp/whatsapp-demo.png
```

The optimized run uses a release-mode fixture. Both fixture libraries have a detached worker and are excluded from the app bundle. The window tests copy the launcher and selected fixture library into a private temporary directory. Headless tests with `--agent-only` deliberately copy only the launcher, with neither Rust library present. Both runs ad hoc sign only their temporary copies and use a fresh home. `--agent-only --all` runs full archive checks including 66 JSON requests and seven pipelined MCP calls, legacy positional arguments, timestamp ties, literal search, cursor scope and attachment confinement. It checks that SQLite files stay unchanged. The wire tests also cover inline discovery, protocol fallback, malformed frames, image blocks, cancellation during a synthetic database lock and 70 pipelined calls.

Run `python3 -IB dune/tests/wal_checks.py /path/to/Whatsapp.app` to test a packaged agent without launching its GUI. It uses a synthetic archive under a temporary home, denies profile writes and network access, tests closed and active WAL databases, and races a local writer across 16 reads. The full smoke run also checks this case.

To compare a previous release and its own detached fixture against the current launcher, put the older `whatsapp` and `libwhatsapp_fixture.dylib` side by side in a reference directory. From the repository root run `python3 -IB dune/tests/agent_compare.py /path/to/reference dune/dist/whatsapp`. The script runs both versions against synthetic data with network and child processes denied, normalizes timestamps and JSON key order, and compares exit codes and typed responses across all archived content variants, missing media, text offsets, image and PDF metadata, invalid requests and cursor boundaries.

The full run exercises 48 views and interactions, including archived search, contacts, a 10,000-chat list, long history, photos, a leap-day selection and Settings changes on disposable data. Fixture builds compare each Dune chat projection with the standalone model. They compare layout decisions on rendered frames, emoji scores, media dimensions and the parsed runs for every rendered message. A dedicated scene checks 3,072 generated markup samples plus named mentions, nested delimiters, Unicode and address boundaries. It also checks 4,096 generated transcript copies, 972 pointer and column cases, and a nonrecursive 8,192-row copy. Another scene drags a selection beyond the viewport and compares copied text from cached and full layout over a 160-message history, in both the embedded and full-window layouts. One additional pass loads an older page in the middle of a drag. Copy commands are inspected in memory before any system clipboard access.

The `dune-preview` fixture runs before window creation. `tests/playback.py` compares 50,000 frame deadlines and three synthetic H.264 files over eleven alternating pairs after a warm-up. Both hardware paths use the same MP4 demuxer and image format. It checks pixels, dimensions and frame delays across 12, 12 and 144 frames, concurrent decode jobs, cancelled output, automatic decoder selection and the software fallback. It never starts audio playback. Drop `--require-hardware` to allow a machine without VideoToolbox hardware support to report its absence and check the software path. Use `--debug` for correctness checks with the development library.

The `dune-media` scene additionally checks GIF and WebP headers, frame boundaries, malformed AVCC packets, tied timestamps, missing B frames, playback resets and 512 generated cache pressure cases. It compares 28,672 attachment and player states, 8,192 linked cards and 2,048 body plans against the standalone renderer. It checks waveform sampling, seek positions, zoom anchors, fit bounds and control visibility. A synthetic click replay targets an attached video, a linked video, a photo carousel and its site badge. It inspects the queued actions in memory before opening a URL or starting playback.

The `dune-inbox` scene compares 312 projections with the standalone selector on 192 chats and 90 contacts. It covers Unicode case conversion, literal wildcard characters, duplicate names, extreme timestamps, tied activity, read-only chats and the contact limit. It also replays 18 list interactions including drag, momentum, click identity after reordering, scrolling and keyboard selection. The `dune-sheets` scene checks 16,384 information states, 128 chat menu states, 4,096 row states and 192 button layouts. It opens a synthetic group member and filters writable destinations through the native controls. This only inspects queued actions in memory.

The `dune-window` scene checks a 240-message jump, prepend, offscreen edit, successor invalidation, name-source switch, window reflow and return to the newest message in both layouts. It checks exact visible geometry with and without virtualization. A separate in-memory model exercises eviction under count and byte pressure, including protected work, drafts, backoff and tied visit times. Decision comparisons cover 32,768 scroll cases, 8,192 row cases, selection admission at the byte limit and 256 synthetic eviction batches.

The `dune-paging` scene compares 1,101,312 history transitions and 2,048 generated merge batches against the standalone implementation. It checks duplicates, equal and extreme timestamps, empty pages and a 10,000-row ordered result that needs no swaps. A detached app replays initial and older page failures, overlapping history, a multi-page jump, replacement with a pending transfer and reply, and a simulated phone cooldown. Requests are captured in memory. No phone or account participates.

The `dune-suggestions` scene opens the emoji grid, types a search, moves selection with the arrow keys and inserts a multi-scalar emoji without submitting the draft. It compares inline suggestions and full grid rows at five column counts with the standalone results. Cases include invalid recents, duplicate aliases, skin tones and empty searches. The same scene checks stale byte ranges and cursor positions, then switches name settings on a synthetic 1,024-member group and compares the order, subtitle and search results. The markup scene exercises trigger and focus transitions for 64 flag combinations at every cursor offset across 17 sample drafts.

Dune replays keyboard and pointer input against both search fields, Settings, the 10,000-chat list and the About and shortcut sheets. They check focus, dismissal, filtered page transitions and offscreen selection. A detached 40-file batch checks warnings, preserved edit text, file order, rejection of directories and relative paths, and clearing the reply when staging. These fixtures bypass the live Finder pasteboard.

The control checks compare all 65,536 message-menu flag combinations, 64 composer states and 256 Escape priorities with the standalone implementation. A detached input replay right-clicks the sample link preview, chooses Reply, cancels the reply, edits and cancels, navigates autocomplete with an arrow, accepts with Tab and continues on a new line with Shift+Enter. Other scenes cover a read-only chat, a long draft, staged files, a simulated recording, and both Enter preferences. No microphone, clipboard, account or live message is needed.

## Comparing two desktop builds

Keep the prior launcher and its matching offline library together in a separate directory. To compare against the current release, run

~~~sh
python3 -IB dune/tests/benchmark.py /path/to/prior/dist dune/dist --rounds 5
# With fixture-release libraries built for both launchers
python3 -IB dune/tests/benchmark.py /path/to/prior/dist dune/dist --rounds 5 --optimized
~~~

Append `--composer` to time a multiline draft, emoji autocomplete, the picker and staged attachments in place of the standard scenes and archive checks. Use `--history` for 10,000 text messages, 60 photos, in-chat search and date-filtered search. Use `--directory` for information, shortcuts, archive and directory paging. Choose one of these suites per invocation. Both builds need to support the selected demo pages. The history suite excludes the newer differential replays so both sides perform the same interactions.

To compare all 48 shared pages with 0baaedd outside the timing loop, run `python3 -IB dune/tests/pixels.py /path/to/prior/dist dune/dist`. It uses both optimized fixtures and matches hashes of the PNG sample layout and uncompressed filtered rows. An exact match confirms identical samples. Differences can also come from filter selection, timing or a blinking cursor. The tool retries both renders on a difference and exits with a list of unresolved pages. Supply `--keep-differences /path/to/new/folder` to inspect just those offline demo frames.

The script stages each launcher with its own fixture library and ad hoc signs only those copies. It prints JSON containing raw timings, peak resident memory and medians. Each of four scenes gets one discarded warm-up pair followed by alternating recorded pairs. Times include process startup, synthetic data generation, the 50 ms screenshot delay, rendering, PNG writing and process exit. The new demo library also performs the differential checks described above. These measurements cannot isolate first paint, steady-state frame rate or linked-account performance.

The archive cases time a separate CLI process per search and requests on an initialized MCP connection. Each uses the same seven-message synthetic SQLite database. The MCP interval starts before writing an encoded request and ends when its response line arrives. It excludes the handshake and client JSON decoding.

## Known differences and limits

- The archive button stays visible when available. Pulling reveals a row after a threshold and omits the original spring animation. Large lists use page controls. Later rows can show initials until a cached portrait is available.
- The zoom preference affects the conversation widget. Dune controls use their own sizes and spacing. Account, file and GIPHY controls open dedicated views in the library. During sync, reconnect, notifications or modal UI the conversation can temporarily return to the existing renderer.
- The legacy tour and benchmark modes use the compatibility renderer. Their measurements do not cover this Dune window.
- Offline tests cover layout and selected interactions. They cannot verify live messaging, device linking, synchronization, notifications, microphone permissions, background operation, hardware playback or interactive OpenGL recovery.
