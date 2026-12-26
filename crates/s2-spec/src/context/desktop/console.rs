use linqr::prelude::*;
use serde::{Deserialize, Serialize};

/// Queryable metadata row describing a discovered kernel virtual terminal (`system.console.inventory`).
#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleVtRecord {
    #[linqr(key)]
    pub id: String,
    pub index: u32,
    pub active: bool,
    pub cols: u32,
    pub rows: u32,
    pub cursor_x: u32,
    pub cursor_y: u32,
    pub unicode: bool,
    pub readable: bool,
    pub device_path: String,
}

/// Live text-mode snapshot of a virtual console (`system.console` or `system.console/tty1`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleScreen {
    pub id: String,
    pub index: u32,
    pub active: bool,
    pub cols: u32,
    pub rows: u32,
    pub cursor_x: u32,
    pub cursor_y: u32,
    /// True when character glyphs were read from a Unicode console buffer (`/dev/vcsu*`).
    pub unicode: bool,
    /// True when VGA/ANSI color attributes were extracted alongside characters.
    pub has_color: bool,
    /// Clean plain UTF-8 lines (trailing spaces preserved or trimmed per row).
    pub lines: Vec<String>,
    /// ANSI SGR-encoded lines preserving foreground/background colors (empty when `!has_color`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ansi_lines: Vec<String>,
    /// Unix epoch timestamp in milliseconds when the console buffer was read.
    pub observed_at_ms: u64,
}

impl ConsoleScreen {
    /// Returns the console contents joined as plain UTF-8 text.
    pub fn plain_text(&self) -> String {
        self.lines.join("\n")
    }

    /// Returns the console contents joined with ANSI SGR color escapes (falling back to plain text).
    pub fn ansi_text(&self) -> String {
        if self.ansi_lines.is_empty() {
            self.plain_text()
        } else {
            self.ansi_lines.join("\n")
        }
    }

    /// Computes a compact changed-line diff against an optional previous [`ConsoleScreen`].
    ///
    /// Returns `None` when nothing changed (same dimensions, cursor, and lines).
    pub fn diff_from(
        &self,
        prev: Option<&ConsoleScreen>,
        seq: u64,
        timestamp_ms: u64,
    ) -> Option<ConsoleDiffEvent> {
        let full = match prev {
            None => true,
            Some(p) => p.id != self.id || p.cols != self.cols || p.rows != self.rows,
        };

        let mut changed_lines = Vec::new();
        for (idx, line) in self.lines.iter().enumerate() {
            let ansi = self
                .ansi_lines
                .get(idx)
                .cloned()
                .unwrap_or_else(|| line.clone());
            let changed = if full {
                true
            } else if let Some(p) = prev {
                let prev_line = p.lines.get(idx).map(String::as_str).unwrap_or("");
                let prev_ansi = p
                    .ansi_lines
                    .get(idx)
                    .map(String::as_str)
                    .unwrap_or(prev_line);
                prev_line != line.as_str() || prev_ansi != ansi.as_str()
            } else {
                true
            };
            if changed {
                changed_lines.push(ConsoleLineChange {
                    row: idx as u32,
                    text: line.clone(),
                    ansi,
                });
            }
        }

        let cursor_moved = prev.is_some_and(|p| {
            p.cursor_x != self.cursor_x || p.cursor_y != self.cursor_y || p.active != self.active
        });

        if !full && changed_lines.is_empty() && !cursor_moved {
            return None;
        }

        Some(ConsoleDiffEvent {
            seq,
            timestamp_ms,
            id: self.id.clone(),
            cols: self.cols,
            rows: self.rows,
            cursor_x: self.cursor_x,
            cursor_y: self.cursor_y,
            full,
            changed_lines,
        })
    }
}

/// Single changed row inside a [`ConsoleDiffEvent`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleLineChange {
    pub row: u32,
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ansi: String,
}

/// Incremental diff frame emitted by `s2 watch console` / `GET /api/watch/console`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleDiffEvent {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub id: String,
    pub cols: u32,
    pub rows: u32,
    pub cursor_x: u32,
    pub cursor_y: u32,
    pub full: bool,
    pub changed_lines: Vec<ConsoleLineChange>,
}

/// VGA 16-color palette mapped to standard ANSI SGR foreground (`30..37`, `90..97`) codes.
pub const VGA_TO_SGR_FG: [u8; 16] = [
    30, 34, 32, 36, 31, 35, 33, 37, 90, 94, 92, 96, 91, 95, 93, 97,
];

/// VGA 16-color palette mapped to standard ANSI SGR background (`40..47`, `100..107`) codes.
pub const VGA_TO_SGR_BG: [u8; 16] = [
    40, 44, 42, 46, 41, 45, 43, 47, 100, 104, 102, 106, 101, 105, 103, 107,
];

/// Formats a single row of `(char, vga_attr)` cells into `(plain_line, ansi_line)`.
///
/// Linux `/dev/vcsa*` stores 1-byte VGA attributes: low nibble (`0..3`) = foreground color `0..15`,
/// high nibble (`4..6`) = background color `0..7` (bit 7 = blink/bright bg).
pub fn format_vga_console_row(cells: &[(char, u8)]) -> (String, String) {
    let mut plain = String::with_capacity(cells.len());
    let mut ansi = String::with_capacity(cells.len() + 32);
    let mut active_attr: Option<u8> = None;

    for &(ch, attr) in cells {
        let safe_ch = if ch == '\0' || ch.is_control() {
            ' '
        } else {
            ch
        };
        plain.push(safe_ch);

        // Standard default white-on-black attribute is 0x07.
        let fg_idx = (attr & 0x0F) as usize;
        let bg_idx = ((attr >> 4) & 0x07) as usize;
        let norm_attr = attr & 0x7F;
        if active_attr != Some(norm_attr) {
            if norm_attr == 0x07 {
                if active_attr.is_some() {
                    ansi.push_str("\x1b[0m");
                }
            } else {
                let fg = VGA_TO_SGR_FG[fg_idx];
                let bg = VGA_TO_SGR_BG[bg_idx];
                ansi.push_str(&format!("\x1b[{fg};{bg}m"));
            }
            active_attr = Some(norm_attr);
        }
        ansi.push(safe_ch);
    }

    if active_attr.is_some_and(|a| a != 0x07) {
        ansi.push_str("\x1b[0m");
    }

    let plain_trimmed = plain.trim_end().to_owned();
    let ansi_trimmed = if ansi.ends_with("\x1b[0m") {
        ansi
    } else {
        ansi.trim_end().to_owned()
    };
    (plain_trimmed, ansi_trimmed)
}

/// Pure-Rust minimal 5×7 printable ASCII bitmap font (scaled 2× to crisp 10×14 cells + padding)
/// used when a caller explicitly requests `as image/png` on a text-mode [`ConsoleScreen`].
///
/// Zero external font dependencies, `#![forbid(unsafe_code)]`.
pub fn rasterize_console_rgb(screen: &ConsoleScreen) -> (u32, u32, Vec<u8>) {
    const CELL_W: u32 = 8;
    const CELL_H: u32 = 12;
    const PAD: u32 = 8;

    let cols = screen.cols.clamp(1, 240);
    let rows = screen.rows.clamp(1, 100);
    let width = cols * CELL_W + PAD * 2;
    let height = rows * CELL_H + PAD * 2;

    // Dark slate-black terminal background (#0c1016).
    let bg = [12_u8, 16_u8, 22_u8];
    let fg = [226_u8, 232_u8, 240_u8];
    let cursor_bg = [56_u8, 189_u8, 248_u8];
    let cursor_fg = [12_u8, 16_u8, 22_u8];

    let mut rgb = bg.repeat((width * height) as usize);

    for row in 0..rows {
        let line = screen
            .lines
            .get(row as usize)
            .map(String::as_str)
            .unwrap_or("");
        for (col_idx, ch) in line.chars().take(cols as usize).enumerate() {
            let col = col_idx as u32;
            let is_cursor = col == screen.cursor_x && row == screen.cursor_y;
            let cell_x = PAD + col * CELL_W;
            let cell_y = PAD + row * CELL_H;

            if is_cursor {
                for dy in 0..CELL_H {
                    for dx in 0..CELL_W {
                        put_rgb(&mut rgb, width, cell_x + dx, cell_y + dy, cursor_bg);
                    }
                }
            }

            let glyph = ascii_glyph_5x7(ch);
            let ink = if is_cursor { cursor_fg } else { fg };
            for (gy, &bits) in glyph.iter().enumerate() {
                for gx in 0..5_u32 {
                    if (bits & (1 << (4 - gx))) != 0 {
                        put_rgb(
                            &mut rgb,
                            width,
                            cell_x + 1 + gx,
                            cell_y + 2 + gy as u32,
                            ink,
                        );
                    }
                }
            }
        }

        // Draw cursor block even if cursor rests past end of trimmed line.
        if row == screen.cursor_y
            && screen.cursor_x < cols
            && (screen.cursor_x as usize) >= line.chars().count()
        {
            let cell_x = PAD + screen.cursor_x * CELL_W;
            let cell_y = PAD + row * CELL_H;
            for dy in 0..CELL_H {
                for dx in 0..CELL_W {
                    put_rgb(&mut rgb, width, cell_x + dx, cell_y + dy, cursor_bg);
                }
            }
        }
    }

    (width, height, rgb)
}

#[inline]
fn put_rgb(buf: &mut [u8], width: u32, x: u32, y: u32, color: [u8; 3]) {
    let idx = ((y * width + x) * 3) as usize;
    if idx + 2 < buf.len() {
        buf[idx] = color[0];
        buf[idx + 1] = color[1];
        buf[idx + 2] = color[2];
    }
}

/// Compact 5×7 bitmap glyphs for printable ASCII (`0x20..=0x7E`) plus a box fallback for non-ASCII.
fn ascii_glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '"' => [0x0A, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00],
        '#' => [0x0A, 0x1F, 0x0A, 0x0A, 0x1F, 0x0A, 0x00],
        '$' => [0x04, 0x0F, 0x14, 0x0E, 0x05, 0x1E, 0x04],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '&' => [0x08, 0x14, 0x14, 0x08, 0x15, 0x12, 0x0D],
        '\'' => [0x04, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '*' => [0x00, 0x04, 0x15, 0x0E, 0x15, 0x04, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        ';' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x08],
        '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
        '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
        '@' => [0x0E, 0x11, 0x17, 0x15, 0x17, 0x10, 0x0E],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        '\\' => [0x10, 0x08, 0x08, 0x04, 0x02, 0x02, 0x01],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '^' => [0x04, 0x0A, 0x11, 0x00, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '`' => [0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00],
        'a' => [0x00, 0x00, 0x0E, 0x01, 0x0F, 0x11, 0x0F],
        'b' => [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x1E],
        'c' => [0x00, 0x00, 0x0E, 0x10, 0x10, 0x11, 0x0E],
        'd' => [0x01, 0x01, 0x0F, 0x11, 0x11, 0x11, 0x0F],
        'e' => [0x00, 0x00, 0x0E, 0x11, 0x1F, 0x10, 0x0E],
        'f' => [0x06, 0x08, 0x1E, 0x08, 0x08, 0x08, 0x08],
        'g' => [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'h' => [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'i' => [0x04, 0x00, 0x0C, 0x04, 0x04, 0x04, 0x0E],
        'j' => [0x02, 0x00, 0x06, 0x02, 0x02, 0x12, 0x0C],
        'k' => [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12],
        'l' => [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'm' => [0x00, 0x00, 0x1A, 0x15, 0x15, 0x15, 0x15],
        'n' => [0x00, 0x00, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'o' => [0x00, 0x00, 0x0E, 0x11, 0x11, 0x11, 0x0E],
        'p' => [0x00, 0x00, 0x1E, 0x11, 0x1E, 0x10, 0x10],
        'q' => [0x00, 0x00, 0x0F, 0x11, 0x0F, 0x01, 0x01],
        'r' => [0x00, 0x00, 0x16, 0x18, 0x10, 0x10, 0x10],
        's' => [0x00, 0x00, 0x0F, 0x10, 0x0E, 0x01, 0x1E],
        't' => [0x08, 0x08, 0x1E, 0x08, 0x08, 0x09, 0x06],
        'u' => [0x00, 0x00, 0x11, 0x11, 0x11, 0x13, 0x0D],
        'v' => [0x00, 0x00, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'w' => [0x00, 0x00, 0x11, 0x11, 0x15, 0x15, 0x0A],
        'x' => [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11],
        'y' => [0x00, 0x00, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'z' => [0x00, 0x00, 0x1F, 0x02, 0x04, 0x08, 0x1F],
        '{' => [0x02, 0x04, 0x04, 0x08, 0x04, 0x04, 0x02],
        '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        '}' => [0x08, 0x04, 0x04, 0x02, 0x04, 0x04, 0x08],
        '~' => [0x00, 0x00, 0x08, 0x15, 0x02, 0x00, 0x00],
        // Box-drawing / horizontal / vertical / general Unicode fallback
        '─' | '━' | '═' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '│' | '┃' | '║' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        '┌' | '┏' | '╔' => [0x00, 0x00, 0x00, 0x07, 0x04, 0x04, 0x04],
        '┐' | '┓' | '╗' => [0x00, 0x00, 0x00, 0x1C, 0x04, 0x04, 0x04],
        '└' | '┗' | '╚' => [0x04, 0x04, 0x04, 0x07, 0x00, 0x00, 0x00],
        '┘' | '┛' | '╝' => [0x04, 0x04, 0x04, 0x1C, 0x00, 0x00, 0x00],
        '█' | '▓' | '▒' => [0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F],
        _ => [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_vga_row_preserves_unicode_and_sgr_colors() {
        let cells = vec![
            ('O', 0x0A), // bright green on black
            ('K', 0x0A),
            (' ', 0x07),
            ('─', 0x0E), // bright yellow on black
            (' ', 0x07),
        ];
        let (plain, ansi) = format_vga_console_row(&cells);
        assert_eq!(plain, "OK ─");
        assert!(ansi.contains("\x1b[92;40mOK"));
        assert!(ansi.contains("\x1b[93;40m─"));
    }

    #[test]
    fn console_diff_emits_full_then_only_changed_rows() {
        let s1 = ConsoleScreen {
            id: "tty1".into(),
            index: 1,
            active: true,
            cols: 80,
            rows: 2,
            cursor_x: 0,
            cursor_y: 1,
            unicode: true,
            has_color: true,
            lines: vec!["login: ".into(), "".into()],
            ansi_lines: vec!["login: ".into(), "".into()],
            observed_at_ms: 1000,
        };
        let d1 = s1.diff_from(None, 1, 1000).expect("initial full frame");
        assert!(d1.full);
        assert_eq!(d1.changed_lines.len(), 2);

        // Identical screen -> None
        assert!(s1.diff_from(Some(&s1), 2, 1500).is_none());

        // Single row changed -> emits only row 1
        let mut s2 = s1.clone();
        s2.lines[1] = "Welcome to Alpine Linux".into();
        s2.ansi_lines[1] = "Welcome to Alpine Linux".into();
        let d2 = s2.diff_from(Some(&s1), 3, 2000).expect("row 1 diff");
        assert!(!d2.full);
        assert_eq!(d2.changed_lines.len(), 1);
        assert_eq!(d2.changed_lines[0].row, 1);
        assert_eq!(d2.changed_lines[0].text, "Welcome to Alpine Linux");
    }

    #[test]
    fn console_rgb_rasterizer_renders_non_empty_dimensions_and_cursor() {
        let screen = ConsoleScreen {
            id: "tty1".into(),
            index: 1,
            active: true,
            cols: 20,
            rows: 4,
            cursor_x: 5,
            cursor_y: 0,
            unicode: true,
            has_color: false,
            lines: vec!["Hello".into(), "─│┌┐└┘".into()],
            ansi_lines: Vec::new(),
            observed_at_ms: 1000,
        };
        let (w, h, rgb) = rasterize_console_rgb(&screen);
        assert_eq!(w, 20 * 8 + 16);
        assert_eq!(h, 4 * 12 + 16);
        assert_eq!(rgb.len(), (w * h * 3) as usize);
        // Cursor cell at (5, 0) has sky-blue highlight pixel
        let cx = 8 + 5 * 8;
        let cy = 8;
        let idx = ((cy * w + cx) * 3) as usize;
        assert_eq!(&rgb[idx..idx + 3], &[56, 189, 248]);
    }
}
