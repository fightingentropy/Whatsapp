//! Standalone reference used by the independent Rust harness and demo.
use super::{Borrow, Row};
impl Row {
    /// Formats one transcript line from its available parts.
    fn line(&self, body: &str) -> String {
        let mut line = self.header.clone();
        if let Some(quote) = &self.quote {
            line.push_str(quote);
            line.push(' ');
        }
        if let Some(marker) = &self.marker {
            line.push_str(marker);
            if !body.is_empty() {
                line.push(' ');
            }
        }
        line.push_str(body);
        line.push_str(&self.reactions);
        line
    }

    /// Returns the body from `start` with emoji placeholders restored.
    fn restored(&self, start: usize, segment: &str) -> String {
        if self.placements.is_empty() {
            return segment.to_owned();
        }
        let mut next = self.body[..start]
            .chars()
            .filter(|&c| c == crate::emoji::PLACEHOLDER)
            .count();
        let mut out = String::with_capacity(segment.len());
        for character in segment.chars() {
            if character == crate::emoji::PLACEHOLDER {
                match self.placements.get(next) {
                    Some(emoji) => out.push_str(emoji),
                    None => out.push(character),
                }
                next += 1;
            } else {
                out.push(character);
            }
        }
        out
    }
}

/// Restores emoji and adds headers for multi-message selections. Returns
/// `None` for unrelated or unchanged copied text.
pub fn refine(copied: &str, rows: &[impl Borrow<Row>]) -> Option<String> {
    if let Some(annotated) = annotate(copied, rows) {
        return Some(annotated);
    }
    // Single-message selections only need emoji restored.
    if !copied.contains(crate::emoji::PLACEHOLDER) {
        return None;
    }
    for row in rows {
        let row = row.borrow();
        if let Some(start) = row.body.find(copied) {
            return Some(row.restored(start, copied));
        }
    }
    None
}

/// Adds a header per message when copied text spans multiple rows.
///
/// Matches egui's copied tail, complete middle bodies, and final head.
pub fn annotate(copied: &str, rows: &[impl Borrow<Row>]) -> Option<String> {
    for start in 0..rows.len() {
        if let Some(lines) = walk(copied, &rows[start..])
            && lines.len() >= 2
        {
            return Some(lines.join("\n"));
        }
    }
    None
}

/// Parses a copied tail followed by later rows into annotated lines.
fn walk(copied: &str, rows: &[impl Borrow<Row>]) -> Option<Vec<String>> {
    let row = rows.first()?.borrow();
    // Try the longest tail first because the selection continues into the next row.
    for cut in 0..row.body.len() {
        if !row.body.is_char_boundary(cut) {
            continue;
        }
        let part = &row.body[cut..];
        let Some(rest) = copied.strip_prefix(part) else {
            continue;
        };
        let line = row.line(&row.restored(cut, part));
        if rest.is_empty() {
            return Some(vec![line]);
        }
        if let Some(mut tail) = follow(rest, &rows[1..]) {
            tail.insert(0, line);
            return Some(tail);
        }
    }
    None
}

/// Parses complete middle bodies and the final partial body after a separator.
/// Non-text rows crossed by the selection contribute their message kind.
fn follow(copied: &str, rows: &[impl Borrow<Row>]) -> Option<Vec<String>> {
    let remaining = copied
        .strip_prefix("\n\n")
        .or_else(|| copied.strip_prefix('\n'))?;
    if remaining.is_empty() {
        return None;
    }
    let mut passed: Vec<String> = Vec::new();
    for (skipped, row) in rows.iter().enumerate() {
        let row = row.borrow();
        if row.body.is_empty() {
            if row.marker.is_some() {
                passed.push(row.line(""));
            }
            continue;
        }
        // The remaining text is the final body's prefix.
        if row.body.starts_with(remaining) {
            passed.push(row.line(&row.restored(0, remaining)));
            return Some(passed);
        }
        // This complete body is followed by more copied text.
        if let Some(rest) = remaining.strip_prefix(row.body.as_str())
            && let Some(tail) = follow(rest, &rows[skipped + 1..])
        {
            passed.push(row.line(&row.restored(0, &row.body)));
            passed.extend(tail);
            return Some(passed);
        }
    }
    None
}
