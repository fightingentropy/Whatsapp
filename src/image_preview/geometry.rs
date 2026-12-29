//! The diagnostic renderer computes media geometry independently.
//! This module is not part of the packaged library.
pub(crate) fn layout(op: u32, v: &[f32]) -> [f32; 4] {
    let [w, h, a, b] = v[..4] else { unreachable!() };
    let mut out = [0.; 4];
    match op {
        0 => {
            out[0] = (w * 0.9).clamp(w.min(320.), 1200.).floor().max(1.);
            out[1] = ((h * 0.88).clamp(h.min(260.), 900.) - (b - a))
                .floor()
                .max(1.);
        }
        1 | 6 | 7 if w > 0. && h > 0. => {
            let scale = match op {
                6 => ((a - 48.).max(1.) / w).min((b - 48.).max(1.) / h),
                7 => (a / w).min(b / h),
                _ => (a / w).min(b / h).min(1.),
            };
            out[0] = w * scale;
            out[1] = h * scale;
        }
        7 => {
            out[0] = a;
            out[1] = b;
        }
        2 => {
            out[0] = w.ceil().max(360f32.min(a)).min(a);
            out[1] = h.ceil().max(0.).min(b);
        }
        3 => out[0] = (w * a).clamp(0.25f32.min(h * 0.25), 4.),
        4 => {
            let origin = |view: f32, size: f32| (view.max(size) - size) / 2.;
            for i in 0..2 {
                let (before, after, old, new) = (v[i], v[i + 2], v[i + 4], v[i + 6]);
                let ratio = if old > 0. {
                    (v[i + 8] + v[i + 10] - origin(before, old)) / old
                } else {
                    0.5
                };
                out[i] = (origin(after, new) + ratio * new - v[i + 12])
                    .clamp(0., after.max(new) - after);
            }
        }
        5 => {
            let step = v[6];
            out[0] = if v[4] != 0. {
                w
            } else {
                w.powf(step.ln() / (a * b))
            };
            if v[5] != 0. && h != 0. {
                out[0] *= step.powf(h / b);
                out[1] = 1.;
            }
        }
        8 if w == 0.
            || h != 0.
            || a != 0.
            || b != 0. && (v[4] < 2. || v[5] != 0. || v[6] != 0.) =>
        {
            out[0] = 1.;
            if v[7] >= 160. {
                out[1] = 1.;
            }
        }
        _ => {}
    }
    out
}
