# Performance pass, December 2026

Four changes to what the open Mac app costs. Earlier work: [PERFORMANCE.md](PERFORMANCE.md).

Measured on a MacBook Pro M4 Pro (48 GB), macOS 27.2.1, with the offline demo
only: release builds with `--features demo`, an empty temporary home folder and
no account. "Before" is commit `ac618d8`, which adds only the photo demo page.

## Run it

    python3 scripts/perf.py                    # build this checkout and measure it
    python3 scripts/perf.py --against OLD      # alternate with an older demo build

To make OLD, check out `ac618d8` elsewhere and run
`cargo build --release --locked --features demo --bin whatsapp`. Windows open on
screen, which must be unlocked; leave them in front. A window behind another app has no blinking caret
and does far less, so the script leaves those readings out and says so.

Counted without a window:

    cargo run --release --features demo --example memory_probe -- photos
    cargo run --release --features demo --example memory_probe -- photos paced

## Before and after

Median and interquartile range of 5 alternating runs. "Before again" is a second
copy of the same old build, to show how much a figure moves on its own.

| | Before | Before again | After |
|---|---|---|---|
| Idle, caret blinking: redraws/s | 12.0 ± 0.02 | 12.0 ± 1 | **2.0 ± 0.002** |
| Idle: CPU, one core | 1.30% ± 0.13 | 1.29% ± 0.68 | **0.32% ± 0.07** |
| Idle: power | 28.7 mW ± 3.9 | 28.7 mW ± 15 | **6.4 mW ± 0.9** |
| Idle: footprint | 374 MiB ± 0.03 | 374 MiB ± 0.3 | **312 MiB ± 0.1** |
| 10 fps GIF in view: redraws/s | 79 ± 9 | 75 ± 3 | **12 ± 0.01** |
| GIF in view: CPU, one core | 6.8% ± 0.8 | 6.3% ± 1.3 | **1.7% ± 0.1** |
| GIF in view: power | 183 mW ± 20 | 176 mW ± 22 | **38 mW ± 2** |
| Launch, first 2 s: CPU | 288 ms ± 14 | 280 ms ± 3 | **230 ms ± 4** |
| Launch, first 2 s: energy | 1082 mJ ± 19 | 1082 mJ ± 18 | **820 mJ ± 2** |
| Scrolling 60 photos: peak footprint | 838 MiB ± 31 | 838 MiB ± 15 | **536 MiB ± 1** |
| Held by image caches after those photos | 897 MiB | | **125 MiB** |

The photo rows are byte counts taken on a busy machine; the rest had the machine
to itself. Scrolling costs the same CPU work per frame as before.

## What changed

1. **Timed redraws arrive on time** (`animation::wake_on_time`). egui wakes 1/60 s
   early and expects the display to hold the frame back. This window does not wait
   for the display, so it redrew the same picture until the moment came: about six
   frames per caret blink, and the same before every GIF frame. PERFORMANCE.md saw
   this state (1–3% CPU, about 360 MiB) and took it for stray activity. It is the
   normal state of a window in front.
2. **Photos keep one copy, within a budget** (`photo_memory`). Each photo kept its
   file, its decoded pixels and its texture, without a limit. Now only the texture
   stays, and beyond 128 MiB the photos seen longest ago are dropped. Rows of
   photos are prepared a window height ahead, so scrolling up at 120 frames a
   second showed no loading photo in 400 frames, where 20 to 24 did before.
   The cost: going back past about 17 photos decodes them again.
3. **Linked system fonts are mapped, not copied**: 23 MB less. Arial Unicode sits
   in `/Library/Fonts` as a link to the system volume, and only the link was checked.
4. **The Dock icon is loaded at 512 pixels**: AppKit's copy is 8 MB, not 32 MB. The
   bundle still ships the 1024-pixel icon. It needs a second file kept in step:
   `sips -z 512 512 icon-1024.png --out icon-512.png` in `packaging/macos`.

## Tried and dropped

- Waking a microsecond early, to protect animations: it could cost a second frame
  per blink, and tests show animations also finish without it.
- egui's `reduce_texture_memory`: by its code it would also drop the built-in icons.

## Left to do

- Decode photos at the size they are shown. It would save more memory, but changes
  pixels, so it needs a decision.
- Link preview and TikTok pictures still keep three copies.
- About 160 MB of the footprint is graphics memory marked as reclaimable, in 40
  blocks of 4 MB. None of wgpu's logged requests matches; its owner was not found.
- Not measured: a linked account, the iPhone app, OpenGL, battery life.
