//! VA-API profile evidence from a DRM render node. The caller owns
//! the shared diagnostic deadline. No compositor or framebuffer is opened.
use s2_media::ffmpeg::process::executable;
use s2_spec::DiagnosticReading;

pub(crate) fn collect_profiles(
    id: &str,
    device: &str,
    run: impl FnOnce(&str, &[&str]) -> Option<String>,
    rows: &mut Vec<DiagnosticReading>,
) {
    if let Some(va) = executable("vainfo").as_ref().and_then(|p| p.to_str()) {
        let text = run(va, &["--display", "drm", "--device", device]).unwrap_or_default();
        s2_engine::diagnostics::profiles(id, &text, rows);
    }
}

use s2_media::RawDisplayImage;
use s2_spec::{DisplayCaptureOptions, DisplayMonitorRecord, S2Error};
fn gap() -> S2Error {
    S2Error::CapabilityUnavailable {
        namespace: "system.display.capture".into(),
        host: "freebsd".into(),
        reason: "Run in the authorized display session with grim on Wayland or xrandr and ffmpeg (x11grab) on X11. Select a connected output. With no active X11 monitor, use an unkeyed capture from the desktop with xprop installed.".into(),
        siblings: vec![],
    }
}
pub(crate) fn backend() -> Option<&'static str> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|s| !s.is_empty()) {
        return executable("grim").map(|_| "freebsd/grim");
    }
    if std::env::var("DISPLAY").is_ok_and(|s| s.starts_with(':'))
        && executable("ffmpeg").is_some()
        && executable("xrandr").is_some()
    {
        return Some("freebsd/x11grab");
    }
    None
}
pub(crate) fn monitors() -> Result<Vec<DisplayMonitorRecord>, S2Error> {
    if !std::env::var("DISPLAY").is_ok_and(|s| s.starts_with(':')) {
        return Err(gap());
    }
    let tool = executable("xrandr").ok_or_else(gap)?;
    let out = crate::cmd::run_cmd_capture(
        tool.to_str().ok_or_else(gap)?,
        &["--current"],
        crate::cmd::PROBE_TIMEOUT,
    )
    .map_err(|_| gap())?;
    if !out.success {
        return Err(gap());
    }
    let mut rows = Vec::<DisplayMonitorRecord>::new();
    let mut active = false;
    let mut saw_output = false;
    for line in out.stdout_string().lines() {
        if line.starts_with(char::is_whitespace) {
            if active
                && let Some(hz) = line
                    .split_whitespace()
                    .find_map(|v| v.split_once('*')?.0.parse::<f32>().ok())
                && let Some(last) = rows.last_mut()
            {
                last.refresh_hz = hz.round() as _;
            }
            continue;
        }
        active = false;
        let mut fields = line.split_whitespace();
        let Some(name) = fields.next() else { continue };
        let state = fields.next();
        saw_output |= matches!(state, Some("connected" | "disconnected"));
        if state != Some("connected") {
            continue;
        }
        let primary = fields.clone().next() == Some("primary");
        let Some(geom) = fields.find(|v| v.contains('x') && v.contains('+')) else {
            continue;
        };
        let mut values = geom.split(['x', '+']).filter_map(|s| s.parse().ok());
        if let (Some(width), Some(height), Some(x), Some(y)) =
            (values.next(), values.next(), values.next(), values.next())
        {
            active = true;
            rows.push(DisplayMonitorRecord {
                id: name.into(),
                native_id: name.into(),
                name: name.into(),
                width,
                height,
                x: x as i32,
                y: y as i32,
                primary,
                scale: 1.,
                refresh_hz: 0,
            });
        }
    }
    // A running X screen can have no connected outputs. Keep that successful
    // enumeration distinct from failed probes and unrecognized output.
    if !saw_output {
        return Err(gap());
    }
    Ok(rows)
}

// Without an active output, require a window manager's desktop property.
// DISPLAY alone can also point at a login greeter. This reads no pixels.
fn has_x11_desktop() -> bool {
    crate::cmd::run_cmd_capture_bounded(
        "xprop",
        &["-root", "_NET_CURRENT_DESKTOP"],
        crate::cmd::PROBE_TIMEOUT,
        1024,
    )
    .is_ok_and(|out| {
        out.success
            && out
                .stdout_string()
                .trim()
                .strip_prefix("_NET_CURRENT_DESKTOP(CARDINAL) = ")
                .is_some_and(|index| index.parse::<u32>().is_ok())
    })
}

pub(crate) fn capture(
    key: Option<&str>,
    opts: DisplayCaptureOptions,
) -> Result<RawDisplayImage, S2Error> {
    let mut args = Vec::<String>::new();
    let (tool, id) = match backend() {
        Some("freebsd/grim") => {
            if let Some(k) = key {
                args.extend(["-o".into(), k.into()]);
            }
            args.extend(["-t".into(), "ppm".into(), "-".into()]);
            ("grim", key.unwrap_or("desktop").to_owned())
        }
        Some(_) => {
            let rows = monitors()?;
            let mon = match key {
                Some(id) => rows.iter().find(|m| m.id == id),
                None => rows.iter().find(|m| m.primary).or_else(|| rows.first()),
            };
            let display = std::env::var("DISPLAY").map_err(|_| gap())?;
            args.extend(["-nostdin", "-v", "error", "-f", "x11grab"].map(str::to_owned));
            let id = if let Some(mon) = mon {
                args.extend([
                    "-video_size".into(),
                    format!("{}x{}", mon.width, mon.height),
                ]);
                args.extend(["-i".into(), format!("{display}+{},{}", mon.x, mon.y)]);
                mon.id.clone()
            } else if key.is_none() && has_x11_desktop() {
                // X11grab reads the X screen at its native size. Never widen a
                // request for a specific output to the entire desktop.
                args.extend(["-i".into(), display]);
                "desktop".into()
            } else {
                return Err(gap());
            };
            args.extend(
                [
                    "-frames:v",
                    "1",
                    "-f",
                    "image2pipe",
                    "-vcodec",
                    "ppm",
                    "pipe:1",
                ]
                .map(str::to_owned),
            );
            ("ffmpeg", id)
        }
        None => return Err(gap()),
    };
    let path = executable(tool).ok_or_else(gap)?;
    let refs: Vec<_> = args.iter().map(String::as_str).collect();
    let out = crate::cmd::run_cmd_capture_bounded(
        path.to_str().ok_or_else(gap)?,
        &refs,
        crate::cmd::CMD_TIMEOUT,
        128 * 1024 * 1024,
    )
    .map_err(|_| gap())?;
    if !out.success {
        return Err(gap());
    }
    let mut img = s2_media::pipeline::decode_ppm_p6_bytes(&id, &out.stdout)?;
    img.monitor_id = id;
    if let Some(w) = opts.width {
        (img.width, img.height, img.rgb) =
            s2_media::display::resize_rgb_aspect(&img.rgb, img.width, img.height, w);
    }
    if opts.mode == s2_spec::DisplayColorMode::Gray {
        let gray = s2_media::display::rgb_to_gray(&img.rgb);
        for (pixel, g) in img.rgb.as_chunks_mut::<3>().0.iter_mut().zip(gray) {
            pixel.fill(g)
        }
    }
    Ok(img)
}
