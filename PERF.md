# Performance pass, December 2026

Four changes to what the open Mac app costs. Earlier work: [PERFORMANCE.md](PERFORMANCE.md).

MacBook Pro M4 Pro (48 GB), macOS 27.2.1, offline demo only: release builds with
`--features demo`, an empty temporary home folder, no account. "Before" is commit
`ac618d8`, which adds only the photo demo page.

## Run it

    python3 scripts/perf.py                    # build this checkout and measure it
    python3 scripts/perf.py --against OLD      # alternate with an older demo build

To make OLD, check out `ac618d8` elsewhere, with its own target folder (cargo can
mix up two checkouts that share one), and run
`cargo build --release --locked --features demo --bin whatsapp`. Windows open on
the screen, which must be unlocked, and must stay in front: readings from a window
that lost the front are left out. Counted without a window:

    cargo run --release --features demo --example memory_probe -- photos
    cargo run --release --features demo --example memory_probe -- photos paced

## Measured twice

By a second, independent check of the final code. The screen was locked, so the
window was hidden. Medians and interquartile ranges of 5 alternating runs, or counts.

| | Before | After |
|---|---|---|
| Launch, hidden, after 4 s: footprint | 202 MiB ± 0.1 | **150 MiB ± 0.6** |
| Launch, hidden, first 4 s: instructions | 3.30 billion ± 0.03 | **2.84 billion ± 0.2** |
| Launch, hidden, first 4 s: CPU and energy | 224 ms, 1009 mJ | 235 ms, 936 mJ: within noise |
| Held by image caches after 60 photos | 897 MiB | **125 MiB** |
| Frames of 400 with a loading photo, first scroll up | 20 | **0** |
| 60 photos up **and back**: instructions | 9.1 billion | 13.5 billion, **49% more** |
| 60 photos up and back: energy | 2.96 J ± 0.17 | 4.16 J ± 0.10, **41% more** |
| Repaints asked for per second, caret blinking | 7 to 10 | **2** |
| Repaints asked for per second, 10 fps GIF | 45 to 57 | **12** |
| Repaints asked for per second, 30 fps video | 124 to 138 | **30**, same pictures shown |

The last three rows drive the whole demo app by its own repaint requests, with 2.8 ms
per frame in place of the display.

## Measured once, in a real window

The first agent's figures, taken before the corrections below. Not rechecked.

| | Before | After |
|---|---|---|
| Idle, caret blinking: redraws/s, CPU, power | 12, 1.30%, 28.7 mW | 2.0, 0.32%, 6.4 mW |
| 10 fps GIF in view: redraws/s, CPU, power | 79, 6.8%, 183 mW | 12, 1.7%, 38 mW |
| Idle footprint | 374 MiB | 312 MiB |
| Launch, first 2 s: CPU, energy | 288 ms, 1082 mJ | 230 ms, 820 mJ |
| Scrolling up 60 photos: peak footprint | 838 MiB | 536 MiB |

## What changed

1. **Timed redraws arrive on time** (`animation::wake_on_time`). egui wakes 1/60 s
   early and expects the display to hold the frame back. This window does not wait for
   the display, so it redrew the same picture until the moment came. The 1–3% CPU that
   PERFORMANCE.md called extra activity was probably this. Correction: spinners, typing
   dots and voice progress had relied on the early wake and lost up to half their frames;
   they ask for their old pace now, and inline video polls in fixed slots.
2. **Photos keep one copy, within a budget** (`photo_memory`): only the texture stays,
   and beyond 128 MiB the photos seen longest ago are dropped. Photo rows are prepared a
   window height ahead. Correction: photos scrolled past while they decoded were kept
   without a limit (232 MiB after one fast scroll); they are cancelled now.
   The cost: going back past about 17 standard photos, or 3 of 12 megapixels, decodes
   them again. A jump to the newest message showed placeholders for 2 frames (6 with 12
   megapixels) and a very fast scroll for about 10 of 40, where photos seen before used
   to show at once.
3. **Linked system fonts are mapped, not copied**: 23 MB less. Arial Unicode sits in
   `/Library/Fonts` as a link to the system volume, and only the link was checked.
4. **The Dock icon is loaded at 512 pixels**, 8 MB in AppKit instead of 32 (first agent's
   figures). The bundle still ships 1024. `render_icon` now writes both files.

## Tried and dropped (first agent)

- Waking a microsecond early, to protect animations: could cost a second frame per blink.
- egui's `reduce_texture_memory`: by its code it would also drop the built-in icons.

## Left to do

- Decode photos at the size they are shown: saves memory and the repeated decoding, but
  changes pixels, so it needs a decision. A larger budget would trade memory for energy.
- Spinners could draw 30 frames a second instead of 60, if that looks good enough.
- Link preview and TikTok pictures still keep three copies.
- About 160 MB of the footprint is reclaimable graphics memory, owner unknown (first agent).
- Not measured: a linked account, the iPhone app, OpenGL, battery life.
