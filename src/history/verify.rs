//! Differential checks for the detached desktop fixture only.
use super::*;
use egui::{Rect, pos2};

pub fn policies() {
    let viewport = Rect::from_min_max(pos2(0., 50.), pos2(640., 550.));
    for flags in 0..8192 {
        for (previous, offset, content) in [
            (12., 0., 430.),
            (10., 79.9, 1300.),
            (0., 80., 920.),
            (320., 320., 820.),
        ] {
            Window::scroll(flags, previous, offset, 500., content);
        }
    }
    for flags in 0..512 {
        for (opts, y) in [
            (0, -900.),
            (0, -400.),
            (0, 44.),
            (0, 650.),
            (0, 653.),
            (0, 1060.),
            (16, -900.),
            (32, -900.),
        ] {
            for used in [0, 16 * 1024 * 1024] {
                let mut pass = Window::new(viewport, 45., opts);
                let _ = pass.row(y, 40., used, flags);
                pass.observe(0, y + 40.);
                let _ = pass.anchor();
            }
        }
    }
    for flags in 0..64 {
        for delta in [-10., -0.51, -0.5, -0.2, 0., 0.2, 0.5, 0.51, 10.] {
            let mut pass = Window::new(viewport, 50. + delta, flags);
            pass.row(-300., 22., 0, 0);
            pass.observe(0, -278.);
            pass.row(50., 40., 0, 35);
            pass.observe(1, 90.);
            let _ = pass.anchor();
            measure(1, flags, 0, 0, 0, 50., 50. + delta);
        }
    }
    for flags in 0..512 {
        for bits in [0, 1, u64::MAX] {
            measure(0, flags, 0, 0, bits, 0., 0.);
        }
    }
    let cap = 16 * 1024 * 1024;
    for used in [0, 1, cap - 1, cap] {
        for previous in [0, used] {
            for next in [0, 1, cap - 1, cap, cap + 1] {
                measure(2, 0, used, previous as u64, next as u64, 0., 0.);
            }
        }
    }
    for count in [0, 1, 10] {
        for at in [0, 1, 9, 10, u64::MAX] {
            measure(3, 0, count, at, 0, 0., 0.);
        }
    }
    project(0, &(0..128).collect::<Vec<_>>(), &[]);
    // Equal-second timestamps, exact ties and unknown visits. Reorder
    // input on every round to ensure hash map iteration is irrelevant.
    for run in 0..256 {
        let mut ids = Vec::new();
        let mut records = Vec::new();
        for slot in 0..run % 41 {
            let value = (slot * 47 + run) % 43;
            let start = ids.len() as u64;
            let name = format!("{}-{value}", ["a", "A", "短", "🙂", "É"][value % 5]);
            ids.extend_from_slice(name.as_bytes());
            let size = match (value + run) % 7 {
                0 => u64::MAX,
                1 => 0,
                2 => 1024,
                3 => 32 * 1024 * 1024,
                _ => 524287,
            };
            records.extend([
                size,
                (value % 3) as u64,
                (value % 2) as u64,
                start,
                ids.len() as u64,
            ]);
        }
        project(1, &records, &ids);
    }
}
