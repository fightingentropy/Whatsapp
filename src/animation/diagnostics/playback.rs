//! Detached differential checks. Uses two synthetic, bundled H.264 clips,
//! no external paths, audio device, worker or account.
use crate::animation::*;
use anyhow::ensure;
use serde_json::{Value, json};
use std::hint::black_box;

fn timeline() -> Playing {
    let now = Instant::now();
    let mut clip = Playing::new(now);
    for i in 0..MAX_FRAMES {
        let image = ColorImage::filled([1, 1], egui::Color32::RED);
        clip.accept(
            Update::Frame(image, Duration::from_millis(20 + (i * 79 % 973) as u64)),
            now,
        );
    }
    clip
}

fn deadlines() {
    let mut clip = timeline();
    for complete in [false, true] {
        clip.complete = complete;
        for end in &clip.ends {
            for at in [
                0,
                *end - 1,
                *end,
                *end + 1,
                *end + clip.total.as_nanos() as u64,
                u64::MAX,
            ] {
                // The detached tick compares against an independent linear scan.
                clip.tick(Duration::from_nanos(at));
            }
        }
    }
    let now = Instant::now();
    // A fallback reset arrives while a decoder is streaming, before EOF.
    clip.complete = false;
    clip.accept(Update::Reset, now);
    assert!(clip.ends.is_empty());
    clip.accept(
        Update::Frame(
            ColorImage::filled([1, 1], egui::Color32::BLUE),
            Duration::from_millis(33),
        ),
        now,
    );
    assert_eq!(clip.tick(Duration::from_millis(40)), (0, None));
    clip.accept(Update::Complete(true), now);
    assert_eq!(
        clip.tick(Duration::from_millis(40)),
        (0, Some(Duration::from_millis(26)))
    );
}

fn eviction() {
    let now = Instant::now();
    let mut state = 0xbebacf01u64;
    let mut next = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        state >> 32
    };
    for n in 0..512 {
        let mut old: HashMap<PathBuf, Playing> = HashMap::new();
        let mut new = HashMap::with_hasher(old.hasher().clone());
        for i in 0..n % 40 {
            let age = match next() % 8 {
                0 => 0,
                1 => 999_999_999,
                2 => 1_000_000_000,
                3 => 19_999_999_999,
                4 => 20_000_000_000,
                _ => next() * 6,
            };
            let bytes = next() as usize % 1_000_000;
            let complete = next() % 2 == 0;
            for map in [&mut old, &mut new] {
                let mut p = Playing::new(now);
                p.last_drawn = now - Duration::from_nanos(age);
                p.complete = complete;
                p.bytes = bytes;
                map.insert(PathBuf::from(i.to_string()), p);
            }
        }
        let budget = if n % 8 == 0 {
            0
        } else {
            next() as usize % 10_000_000
        };
        let expected = standalone_retire(&mut old, now, budget);
        assert_eq!(retire(&mut new, now, budget), expected);
        assert_eq!(old.len(), new.len());
        assert!(old.keys().all(|k| new.contains_key(k)));
    }
}

fn canvas_checks() {
    let mut header = [0u8; 30];
    header[..4].copy_from_slice(b"RIFF");
    header[8..16].copy_from_slice(b"WEBPVP8X");
    for n in 0..30 {
        assert_eq!(canvas(&header[..n], true), None);
    }
    for i in [0, 1, 2, 3, 8, 9, 10, 11, 12, 13, 14, 15] {
        header[i] ^= 1;
        assert_eq!(canvas(&header, true), None);
        header[i] ^= 1;
    }
    let mut gif = *b"GIF89a\x00\x00\x00\x00";
    for n in 0..10 {
        assert_eq!(canvas(&gif[..n], false), None);
    }
    for w in [0u32, 1, 15, 319, 320, 321, 2048, 2049, 65535, u32::MAX] {
        for h in [0u32, 1, 31, 178, 320, 1000, 2048, 2049, 65535, u32::MAX] {
            let _ = preview_size(w, h);
            gif[6..8].copy_from_slice(&w.to_le_bytes()[..2]);
            gif[8..].copy_from_slice(&h.to_le_bytes()[..2]);
            let _ = canvas(&gif, false);
            header[24..27].copy_from_slice(&w.wrapping_sub(1).to_le_bytes()[..3]);
            header[27..].copy_from_slice(&h.wrapping_sub(1).to_le_bytes()[..3]);
            let _ = canvas(&header, true);
        }
    }
}

pub fn check_playback() {
    canvas_checks();
    assert!(crate::desktop_text::current().is_some());
    deadlines();
    eviction();
    // Every truncate point keeps only complete NALs. Include zero-sized
    // and oversized suffixes as well as a caller's existing prefix.
    for n in 1..=64 {
        let mut bytes = Vec::new();
        for size in [n, 1, n + 1] {
            bytes.extend_from_slice(&(size as u32).to_be_bytes());
            bytes.resize(bytes.len() + size, 0x65);
        }
        for end in 0..=bytes.len() {
            let mut out = vec![1, 2, 3];
            avcc_to_annex_b(&mut out, &bytes[..end]);
            assert_eq!(&out[..3], &[1, 2, 3]);
        }
        for suffix in [[0; 4], [255; 4]] {
            let mut malformed = bytes.clone();
            malformed.extend_from_slice(&suffix);
            avcc_to_annex_b(&mut Vec::new(), &malformed);
        }
    }
}

fn measured<T>(
    mut run: impl FnMut(bool) -> T,
    mut verify: impl FnMut(T, T) -> anyhow::Result<()>,
) -> anyhow::Result<Value> {
    let mut old = Vec::new();
    let mut new = Vec::new();
    for trial in 0..=11 {
        let mut time = |blood: bool| {
            let start = Instant::now();
            let result = run(blood);
            let elapsed = start.elapsed().as_nanos() as u64;
            if trial != 0 {
                if blood {
                    new.push(elapsed)
                } else {
                    old.push(elapsed)
                }
            }
            result
        };
        let (before, after) = if trial % 2 == 0 {
            (time(false), time(true))
        } else {
            let b = time(true);
            (time(false), b)
        };
        verify(before, after)?;
    }
    let median = |values: &[u64]| {
        let mut sorted = values.to_vec();
        sorted.sort_unstable();
        sorted[sorted.len() / 2]
    };
    Ok(json!({"original_ns":old,"blood_ns":new,"median_ns":[median(&old),median(&new)]}))
}

fn same(a: &Decoded, b: &Decoded) -> anyhow::Result<()> {
    ensure!(
        !a.frames.is_empty() && a.frames.len() == b.frames.len(),
        "fixture frame count"
    );
    for ((image, delay), (other, dt)) in a.frames.iter().zip(&b.frames) {
        ensure!(
            image.size == other.size && image.pixels == other.pixels && delay == dt,
            "fixture frame bytes or delay"
        );
    }
    Ok(())
}

fn benchmark_clip(path: &Path, playback: &Playback, expected: usize) -> anyhow::Result<Value> {
    let decode = |blood: bool| {
        if blood {
            collect(|emit| playback.stream(path, false, emit))
        } else {
            videotoolbox::decode_for_probe(path)
        }
    };
    let hardware = decode(false).is_some();
    ensure!(
        decode(true).is_some() == hardware,
        "hardware availability differs"
    );
    if hardware {
        // Two live slots belong to different jobs. Exercise them together
        // to detect shared callback context or accidental cross-cancellation.
        let (a, b) = std::thread::scope(|scope| {
            let first = scope.spawn(|| decode(true));
            (decode(true), first.join().unwrap())
        });
        let (Some(a), Some(b)) = (a, b) else {
            anyhow::bail!("concurrent hardware jobs failed")
        };
        ensure!(
            a.frames.len() == expected,
            "wrong number of concurrent frames"
        );
        same(&a, &b)?;
    }
    let timings = if hardware {
        let mut received = 0;
        let stopped = playback.stream(path, false, &mut |_| {
            received += 1;
            None
        });
        ensure!(
            stopped.is_none() && received == 1,
            "cancelled consumer was called twice"
        );
        measured(decode, |a, b| {
            let (Some(a), Some(b)) = (a, b) else {
                anyhow::bail!("hardware decoder became unavailable")
            };
            same(&a, &b)
        })?
    } else {
        Value::Null
    };
    let automatic = collect(|emit| hardware_stream(path, emit));
    let original = collect(|emit| videotoolbox::stream(path, emit));
    ensure!(
        automatic.is_some() == original.is_some(),
        "hardware selection"
    );
    if let (Some(a), Some(b)) = (&automatic, &original) {
        same(a, b)?;
    }
    let software =
        decode_mp4(path).ok_or_else(|| anyhow::anyhow!("software fallback unavailable"))?;
    ensure!(software.frames.len() == expected, "software lost frames");
    // The tiny fixture intentionally takes this path after one reset.
    let auto = collect(|emit| decode_video(path, emit))
        .ok_or_else(|| anyhow::anyhow!("automatic decode failed"))?;
    if let Some(reference) = automatic.as_ref() {
        same(&auto, reference)?;
    } else {
        same(&auto, &software)?;
    }
    Ok(
        json!({"hardware":hardware,"use_hardware_by_default":automatic.is_some(),"timing":timings,
        "frames":auto.frames.len(),"size":auto.frames[0].0.size}),
    )
}

pub fn compare_playback() -> anyhow::Result<Value> {
    check_playback();
    let engine = &crate::desktop_text::current().unwrap().playback;
    let mut clip = timeline();
    clip.complete = true;
    let ticks = measured(
        |blood| {
            let mut sum = 0u64;
            for i in 0..50000u64 {
                let dt = black_box(Duration::from_nanos(i * 71000321));
                let (idx, w) = if blood {
                    clip.blood_tick(dt, engine)
                } else {
                    clip.standalone_tick(dt)
                };
                sum += idx as u64 + w.unwrap_or_default().as_nanos() as u64;
            }
            sum
        },
        |x, y| {
            ensure!(x == y, "clock mismatch");
            Ok(())
        },
    )?;
    let mut clips = Vec::new();
    let root = std::env::temp_dir().join(format!(
        "wa-preview-{}-{}",
        std::process::id(),
        jiff::Timestamp::now().as_nanosecond()
    ));
    std::fs::create_dir(&root)?;
    let result = (|| -> anyhow::Result<Value> {
        for (name, data, count) in [
            (
                "h264-preview.mp4",
                include_bytes!("../../../tests/fixtures/h264-preview.mp4").as_slice(),
                12,
            ),
            (
                "h264-bframes.mp4",
                include_bytes!("../../../tests/fixtures/h264-bframes.mp4").as_slice(),
                12,
            ),
            (
                "inline-video.mp4",
                include_bytes!("../../../tests/fixtures/inline-video.mp4").as_slice(),
                144,
            ),
        ] {
            let file = root.join(name);
            std::fs::write(&file, data)?;
            clips.push(benchmark_clip(&file, engine, count)?);
        }
        Ok(json!({"ticks_50000":ticks,"clips":clips}))
    })();
    std::fs::remove_dir_all(root)?;
    result
}
