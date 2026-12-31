//! Sheet commands have the same bounded UTF-8 framing as the composer.
//! No widget pointers, backend handles or model references are shared.

#[cfg(any(not(blood_text), feature = "demo", test))]
mod portable;

pub(in crate::ui) type Sheet = Plan<2048>;

#[derive(PartialEq)]
pub(in crate::ui) struct Plan<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Plan<N> {
    pub(in crate::ui) fn new(kind: u32, flags: u32) -> Self {
        if let Some(engine) = crate::desktop_text::current() {
            let mut sheet = Self {
                bytes: [0; N],
                len: 0,
            };
            sheet.len =
                (engine.layout.controls)(kind, flags, sheet.bytes.as_mut_ptr(), sheet.bytes.len())
                    as usize;
            assert!(sheet.len <= sheet.bytes.len());
            #[cfg(feature = "demo")]
            portable::check(kind, flags, &sheet);
            return sheet;
        }
        #[cfg(any(not(blood_text), feature = "demo", test))]
        return portable::sheet(kind, flags);
        #[cfg(all(blood_text, not(any(feature = "demo", test))))]
        unreachable!("desktop dialog engine missing")
    }
    pub(in crate::ui) fn items(&self) -> impl Iterator<Item = (u8, &str)> {
        let mut bytes = &self.bytes[..self.len];
        std::iter::from_fn(move || {
            let role = *bytes.first()?;
            let end = usize::from(*bytes.get(1)?) + 2;
            let label = std::str::from_utf8(bytes.get(2..end)?).ok()?;
            bytes = &bytes[end..];
            Some((role, label))
        })
    }
    pub(in crate::ui) fn has(&self, role: u8) -> bool {
        self.items().any(|(r, _)| r == role)
    }
    pub(in crate::ui) fn label(&self, role: u8) -> &str {
        self.items().find(|e| e.0 == role).map_or("", |e| e.1)
    }
}

// Layout queries are either fixed sheet dimensions or the widths of
// the remaining native buttons on a row. Only the first width is replaced.
pub(super) fn layout(op: u32, width: f32, spacing: f32, values: &mut [f32]) -> usize {
    if let Some(engine) = crate::desktop_text::current() {
        #[cfg(feature = "demo")]
        let mut expected = values.to_vec();
        let count =
            (engine.layout.dialog)(op, width, spacing, values.as_mut_ptr(), values.len()) as usize;
        #[cfg(feature = "demo")]
        {
            assert_eq!(count, portable::layout(op, width, spacing, &mut expected));
            assert_eq!(values, expected);
        }
        return count;
    }
    #[cfg(any(not(blood_text), feature = "demo", test))]
    return portable::layout(op, width, spacing, values);
    #[cfg(all(blood_text, not(any(feature = "demo", test))))]
    unreachable!("desktop dialog engine missing")
}

pub(super) fn dimensions(kind: u32, ui: &egui::Ui) -> [f32; 8] {
    let mut values = [0.; 8];
    layout(kind, ui.ctx().content_rect().height(), 0., &mut values);
    values
}
#[cfg(feature = "demo")]
pub(super) fn verify() {
    for flags in 0..16384 {
        Sheet::new(10, flags);
    }
    for kind in [14, 15] {
        for bits in 0..64 {
            let flags = (bits & 1) << 3 | (bits & 14) << 5 | (bits & 48) << 10;
            Sheet::new(kind, flags);
        }
    }
    for flags in 0..2 {
        Sheet::new(16, flags);
        let shortcuts = Sheet::new(12, flags);
        assert_eq!(
            shortcuts.label(2),
            if flags == 0 { "⌘ Enter" } else { "Enter" }
        );
        assert!(shortcuts.items().any(|(_, label)| label == "⌘ Q"));
    }
    for kind in 17..=20 {
        for flags in 0..1024 {
            Sheet::new(kind, flags);
        }
    }
    for flags in 0..8 {
        Sheet::new(21, flags);
    }
    assert!(Sheet::new(13, 0).label(4).contains("Blood, Rust"));
    for h in [0., 320., 420., 600., 730., 920., 1320.] {
        for kind in [10, 11, 12] {
            layout(kind, h, 0., &mut [0.; 8]);
        }
    }
    for w in [0., 80., 153.5, 160., 192., 240., 360., 700.] {
        for gap in [0., 4., 8., 13.5] {
            for n in 1..=6 {
                layout(1, w, gap, &mut [81., 72.5, 121., 63., 100., 51.][..n]);
            }
        }
    }
}
