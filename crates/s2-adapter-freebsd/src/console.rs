//! ANSI foreground and background state for the active terminal.
use std::io;
use std::io::{IsTerminal, Write};

/// Stateful TTY ANSI appearance colors (OSC 10 / OSC 11).
#[derive(Clone, Debug)]
pub struct TtyAppearanceState {
    pub background_color: String,
    pub foreground_color: String,
}

impl Default for TtyAppearanceState {
    fn default() -> Self {
        let (fg, bg) = parse_colorfgbg_env(std::env::var("COLORFGBG").ok().as_deref());
        Self {
            background_color: bg,
            foreground_color: fg,
        }
    }
}

pub fn parse_colorfgbg_env(raw: Option<&str>) -> (String, String) {
    let default_fg = "#ffffff".to_owned();
    let default_bg = "#000000".to_owned();
    let Some(val) = raw else {
        return (default_fg, default_bg);
    };
    let parts: Vec<&str> = val.split(';').collect();
    if parts.len() < 2 {
        return (default_fg, default_bg);
    }
    let map_idx = |tok: &str, fallback: &str| -> String {
        match tok.trim().parse::<u8>() {
            Ok(0) => "#000000".to_owned(),
            Ok(7) => "#c0c0c0".to_owned(),
            Ok(15) => "#ffffff".to_owned(),
            _ => fallback.to_owned(),
        }
    };
    let fg = map_idx(parts[0], "#ffffff");
    let bg = map_idx(parts[parts.len() - 1], "#000000");
    (fg, bg)
}

pub(crate) fn emit_osc_color(code: u8, hex_color: &str) {
    if io::stdout().is_terminal() {
        let mut out = io::stdout();
        let _ = write!(out, "\x1b]{code};{hex_color}\x07");
        let _ = out.flush();
    }
}

pub(crate) fn inventory(host: &str) -> Result<Vec<s2_spec::ConsoleVtRecord>, s2_engine::S2Error> {
    use crate::cmd::{PROBE_TIMEOUT, run_cmd_capture};
    let unavailable = || {
        s2_engine::S2Error::CapabilityUnavailable{
        namespace:"system.console.inventory".into(),host:host.into(),
        reason:"FreeBSD vt(4) requires access to ttyv devices and vidcontrol for active terminal metadata.".into(),siblings:vec![]}
    };
    let active = run_cmd_capture(
        "/bin/sh",
        &["-c", "exec /usr/sbin/vidcontrol -i active </dev/ttyv0"],
        PROBE_TIMEOUT,
    )
    .ok()
    .filter(|out| out.success)
    .and_then(|out| out.stdout_string().trim().parse::<u32>().ok())
    .ok_or_else(unavailable)?;
    let mut rows = Vec::new();
    for index in 1..=32 {
        let id = format!("ttyv{:x}", index - 1);
        let path = format!("/dev/{id}");
        if !std::path::Path::new(&path).exists() {
            continue;
        }
        let Some(size) = run_cmd_capture("/bin/stty", &["-f", &path, "size"], PROBE_TIMEOUT)
            .ok()
            .filter(|o| o.success)
        else {
            continue;
        };
        let dims = size.stdout_string();
        let mut dims = dims
            .split_whitespace()
            .filter_map(|v| v.parse::<u32>().ok());
        if let (Some(height), Some(width)) = (dims.next(), dims.next()) {
            // As on Linux, unreadable screen buffers carry no cursor coordinates.
            rows.push(s2_spec::ConsoleVtRecord {
                id,
                index,
                active: index == active,
                cols: width,
                rows: height,
                cursor_x: 0,
                cursor_y: 0,
                unicode: false,
                readable: false,
                device_path: path,
            });
        }
    }
    if rows.is_empty() {
        return Err(unavailable());
    }
    Ok(rows)
}
