//! Standalone widget choices and the detached launcher's comparison model.
//! The installed Mac library excludes this entire module.
pub(in crate::ui) fn plan(kind: u32, f: u32, put: &mut impl FnMut(u8, &str)) {
    let bit = |n| f & (1u32 << n) != 0;
    let [
        local,
        busy,
        error,
        allow,
        playing,
        loading,
        failed,
        paused,
        active,
        muted,
        sound,
        duration,
    ] = std::array::from_fn(bit);
    let volume = if muted { 26 } else { 25 };
    match kind {
        30 | 31 => match (busy, error, kind) {
            (true, ..) => put(1, ""),
            (_, true, _) => put(4, "Download failed. Click to retry."),
            (_, _, 31) => put(3, ""),
            _ => {
                put(2, "");
                put(19, "");
            }
        },
        32 => {
            let icon = match (local, loading, busy, error) {
                (true, true, ..) | (false, _, true, _) => 1,
                (true, ..) => 7,
                (_, _, _, true) => 4,
                _ => 5,
            };
            put(icon, "GIF");
            if !local {
                put(19, "");
            }
        }
        33 => {
            put(
                match (playing, loading) {
                    (true, false) => 9,
                    (true, true) => 1,
                    _ if busy => 1,
                    _ if failed => 6,
                    _ => 5,
                },
                "",
            );
            if failed {
                put(18, "Cannot play · click to retry");
            } else if error {
                put(18, "Download failed · click to retry");
            }
            put(
                14,
                if failed {
                    "Retry playback. Open in another app is available in the message menu."
                } else if playing {
                    "Pause video · double-click to enlarge"
                } else {
                    "Play video · double-click to enlarge"
                },
            );
            put(15, "");
        }
        34 => put(
            if local {
                7
            } else if busy {
                1
            } else {
                2
            },
            "",
        ),
        35 => {
            match (local, busy, loading, playing) {
                (false, true, ..) | (true, _, true, _) => put(1, ""),
                (false, ..) => put(2, "Download"),
                (_, _, _, true) => put(8, "Pause"),
                _ => put(5, "Play"),
            }
            if local {
                put(24, "");
                if !loading {
                    put(13, "");
                }
            }
            if playing || paused {
                put(20, "");
            }
            if playing || loading || paused {
                put(21, "");
            }
        }
        36 => {
            if playing {
                put(8, "Pause video");
            } else {
                put(5, "Play video");
            }
            put(volume, if muted { "Unmute video" } else { "Mute video" });
            if duration && !failed {
                put(24, "");
            }
            if sound && !failed {
                put(27, "");
            }
            return;
        }
        37 => {
            let photo = bit(13);
            let clip = bit(17);
            let video = clip && !photo;
            let controls = video && active && !failed && (!playing || bit(15));
            let center = match (playing, loading, failed, photo) {
                (true, false, ..) | (false, _, false, true) if playing || bit(12) => 9,
                (_, true, ..) => 1,
                (_, _, true, _) => 6,
                (_, _, _, true) => 2,
                _ => 5,
            };
            put(center, "");
            if !playing && center != 9 {
                if failed {
                    put(18, " · click to retry");
                } else if photo && !loading {
                    put(18, "Click to load photos");
                }
            }
            let full = bit(16);
            let tip = match (failed, photo, full, playing) {
                (true, ..) => "Try again",
                (_, true, true, _) => "Open photo",
                (_, true, false, _) => "Load photos",
                (_, _, _, true) => "Pause · double-click to enlarge",
                _ => "Play here · double-click to enlarge",
            };
            put(if full && !failed { 33 } else { 34 }, tip);
            if !photo {
                put(15, "");
            }
            if bit(14) {
                put(32, "");
            } else if video && !active && duration {
                put(22, "");
            }
            if clip && !playing && !controls {
                put(28, "");
            }
            if controls {
                put(23, if playing { "Pause" } else { "Play" });
                if sound {
                    put(volume, if muted { "Unmute" } else { "Mute" });
                }
            } else if video && active && duration {
                put(29, "");
            }
            if bit(14) && bit(15) {
                if bit(18) {
                    put(30, "Previous photo");
                }
                if bit(19) {
                    put(31, "Next photo");
                }
            }
            if !bit(20) {
                put(35, "");
            }
            return;
        }
        38 => {
            let family = f & 15;
            let quote = bit(5);
            let gif = family == 2 && bit(10);
            if quote || bit(6) || gif || matches!(family, 3 | 5 | 9) {
                put(20, "");
            }
            if bit(9) {
                put(21, "Forwarded");
            }
            if family == 10 {
                put(22, "");
            }
            if gif {
                put(23, "GIF");
            }
            if family == 0 {
                if bit(7) {
                    put(1, "");
                    put(
                        if bit(8) {
                            4
                        } else if quote {
                            6
                        } else {
                            7
                        },
                        "",
                    );
                } else {
                    if bit(6) {
                        put(2, "");
                    }
                    put(if quote || bit(6) { 6 } else { 5 }, "");
                }
                return;
            }
            if !bit(4) {
                put(3, "");
            }
            match family {
                1..=3 if bit(4) => put(if quote || family == 3 { 6 } else { 8 }, ""),
                4 => {
                    put(11, "Location");
                    put(12, "Open in a map");
                }
                5 => put(13, "Vote on your phone"),
                6 => put(14, "This message was deleted"),
                7 => put(15, "Opened"),
                8 => put(16, "Unsupported: "),
                _ => {}
            }
            return;
        }
        39 => {
            put(1, "Close preview (Esc)");
            put(2, "Open in another app");
            put(3, "Copy image (⌘C)");
            put(4, "");
            put(5, "Zoom in");
            if local {
                put(6, "Show at original size");
            } else {
                put(7, "Fit to the window (0)");
            }
            put(8, "Zoom out");
            return;
        }
        40 => {
            put(
                if local {
                    1
                } else if error {
                    9
                } else if busy {
                    6
                } else {
                    5
                },
                "",
            );
            if busy {
                put(18, "Cannot play · click to retry");
            }
            put(23, "Back to chat (Esc)");
            return;
        }
        _ => unreachable!(),
    }
    if kind >= 34 && error {
        put(18, ". Click to retry.");
    }
    match (local, busy, kind) {
        (_, _, 33) | (true, _, 35) => {}
        (true, ..) => put(12, ""),
        (_, false, _) => put(11, ""),
        _ => {}
    }
    if !local && !busy && !error && (kind == 31 || allow) {
        put(if kind == 35 { 16 } else { 10 }, "");
    }
}

pub(super) fn meter(
    op: u32,
    left: f32,
    width: f32,
    f: f32,
    levels: &[f32],
    out: &mut [f32],
) -> usize {
    match op {
        0 | 1 => {
            let count = (width / 3.).floor() as usize;
            let n = if op == 0 {
                count.max(1)
            } else {
                count.min(levels.len())
            };
            let progress = left + width * f;
            out[0] = progress.min(left + width - 5.).max(left + 5.);
            for i in 0..n {
                let x = left + i as f32 * 3. + 1.;
                let height = if op == 0 {
                    (2. + levels[i * levels.len() / n] / 100. * 26.).max(2.)
                } else {
                    2. + (levels[levels.len() - n + i] * 4.).min(1.) * 24.
                };
                out[1 + i * 2] = x;
                out[2 + i * 2] = if op == 1 || x <= progress {
                    -height
                } else {
                    height
                };
            }
            1 + n * 2
        }
        2..=5 => {
            let pick = levels
                .first()
                .filter(|_| op == 5)
                .map(|x| ((x - left) / width.max(1.)).clamp(0., 1.));
            out[..4].copy_from_slice(&[
                if op >= 4 { 5. } else { 3. },
                left + width * pick.unwrap_or(f),
                pick.unwrap_or(-1.),
                if op >= 4 { 6. } else { 0. },
            ]);
            4
        }
        _ => {
            let side = width.min(if op == 6 { 240. } else { 360. }).floor();
            out[0] = side;
            out[1] = if op == 6 {
                (side * 16. / 9.).round()
            } else {
                (side * 9. / 16.).round()
            };
            4
        }
    }
}
