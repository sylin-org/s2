use super::*;
use crate::WireFormat;
#[path = "media_pass.rs"]
mod media_pass;

fn parse_audio_pipeline_source_token(tok: &str) -> Option<(Option<String>, AudioDirection)> {
    if let Ok(path) = NamespacePath::parse(tok)
        && let Some(n) = Catalog::resolve(&path)
    {
        match n.path {
            "system.audio.playback.samples" => {
                return Some((path.item_key, AudioDirection::Playback));
            }
            "system.audio.recording.samples" => {
                return Some((path.item_key, AudioDirection::Recording));
            }
            _ => {}
        }
    }
    None
}
fn parse_screen_pipeline_source_token(tok: &str) -> Option<Option<String>> {
    if is_file_image_token(tok) {
        return None;
    }
    let ns = NamespacePath::parse(tok).ok()?;
    let (mon, _) = ns.display_capture_target()?;
    Some(mon.map(str::to_owned))
}

fn is_media_source_token(tok: &str) -> bool {
    is_file_image_token(tok)
        || parse_audio_pipeline_source_token(tok).is_some()
        || parse_screen_pipeline_source_token(tok).is_some()
}

fn scan_explicit_as_format(tokens: &[String]) -> Option<S2OutputFormat> {
    let mut i = 0usize;
    while i < tokens.len() {
        let low = tokens[i].to_ascii_lowercase();
        if matches!(low.as_str(), "as" | "--as" | "format") {
            if let Some(val) = tokens.get(i + 1) {
                return S2OutputFormat::parse(val).ok();
            }
            return None;
        }
        if let Some(val) = tokens[i]
            .strip_prefix("as=")
            .or_else(|| tokens[i].strip_prefix("--as="))
            .or_else(|| tokens[i].strip_prefix("format="))
        {
            return S2OutputFormat::parse(val).ok();
        }
        i += 1;
    }
    None
}

fn has_pipeline_combinator(tokens: &[String]) -> bool {
    let mut depth = 0usize;
    let mut in_where = false;
    for (i, tok) in tokens.iter().enumerate() {
        if tok == "(" {
            depth += 1;
            continue;
        }
        if tok == ")" {
            depth = depth.saturating_sub(1);
            continue;
        }
        if depth > 0 {
            continue;
        }
        let low = tok.to_ascii_lowercase();
        if low == "where" {
            in_where = true;
            continue;
        }
        if tok == "+" {
            return true;
        }
        if low == "and" && !in_where && tokens.get(i + 1).is_some_and(|n| is_media_source_token(n))
        {
            return true;
        }
        if is_query_clause_keyword(tok) {
            in_where = false;
        }
    }
    false
}

fn has_pipeline_encode_clause(tokens: &[String]) -> bool {
    tokens.iter().any(|t| {
        let low = t.to_ascii_lowercase();
        matches!(low.as_str(), "hw" | "--hw" | "bitrate" | "--bitrate")
            || low.starts_with("hw=")
            || low.starts_with("--hw=")
            || low.starts_with("bitrate=")
            || low.starts_with("--bitrate=")
    })
}

pub(super) fn should_parse_as_media_pipeline(tail: &[String]) -> bool {
    let Some(first) = tail.first() else {
        return false;
    };
    if is_file_image_token(first) || has_pipeline_combinator(tail) {
        return true;
    }
    let explicit_fmt = scan_explicit_as_format(tail);
    if explicit_fmt.is_some_and(S2OutputFormat::is_media_stream) {
        return true;
    }
    if parse_screen_pipeline_source_token(first).is_some() && (has_pipeline_encode_clause(tail)
        || tail.iter().any(|t| matches!(t.to_ascii_lowercase().as_str(), "gate" | "preroll" | "duck"))) {
        return true;
    }
    parse_audio_pipeline_source_token(first).is_some()
}

fn parse_gain_value(raw: &str) -> Result<f32, S2Error> {
    let v: f32 = raw.trim().parse().map_err(|_| S2Error::Parse {
        message: format!("invalid audio `gain` value `{raw}`"),
        hint:
            "Specify a non-negative linear gain multiplier between 0.0 and 4.0 (e.g. `gain=0.7`)."
                .into(),
    })?;
    if !v.is_finite() || !(0.0..=4.0).contains(&v) {
        return Err(S2Error::Parse {
            message: format!("audio `gain` value `{raw}` out of range"),
            hint: "Specify a gain multiplier between 0.0 and 4.0 (e.g. `gain=0.7`, `gain=1.0`)."
                .into(),
        });
    }
    Ok(v)
}

fn parse_hw_accel_value(raw: &str) -> Result<HardwareAccel, S2Error> {
    HardwareAccel::parse_str(raw).map_err(|message| S2Error::Parse {
        message,
        hint: "Supported `hw` values: auto | on | off (e.g. `hw=auto`, `hw=on`, `hw=off`).".into(),
    })
}

fn parse_bitrate_kbps_value(raw: &str) -> Result<u32, S2Error> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return Err(S2Error::Parse {
            message: "empty `bitrate` value".into(),
            hint: "Specify kbps or Mbps (e.g. `bitrate=4000`, `bitrate=2500k`, `bitrate=2.5M`)."
                .into(),
        });
    }
    let (num_str, mult): (&str, f64) = if let Some(v) = s.strip_suffix("mbps") {
        (v, 1000.0)
    } else if let Some(v) = s.strip_suffix('m') {
        (v, 1000.0)
    } else if let Some(v) = s.strip_suffix("kbps") {
        (v, 1.0)
    } else if let Some(v) = s.strip_suffix('k') {
        (v, 1.0)
    } else {
        (s.as_str(), 1.0)
    };
    let amount: f64 = num_str.trim().parse().map_err(|_| S2Error::Parse {
        message: format!("invalid `bitrate` value `{raw}`"),
        hint: "Specify kbps or Mbps (e.g. `bitrate=4000`, `bitrate=1500k`, `bitrate=2.5M`).".into(),
    })?;
    if !amount.is_finite() || amount <= 0.0 {
        return Err(S2Error::Parse {
            message: format!("`bitrate` value `{raw}` must be strictly positive"),
            hint: "Specify a positive bitrate between 64k and 100M (e.g. `bitrate=4M`).".into(),
        });
    }
    let kbps = (amount * mult).round();
    if !kbps.is_finite() {
        return Err(S2Error::Parse {
            message: format!("`bitrate` value `{raw}` is out of range"),
            hint: "Specify a positive bitrate between 64k and 100M (e.g. `bitrate=4M`).".into(),
        });
    }
    Ok((kbps.clamp(64.0, 100_000.0)) as u32)
}

fn parse_on_off_value(clause: &str, raw: &str) -> Result<bool, S2Error> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "yes" => Ok(true),
        "off" | "false" | "0" | "no" => Ok(false),
        _ => Err(S2Error::Parse {
            message: format!("invalid `{clause}` value `{raw}`"),
            hint: format!("Supported values for `{clause}`: on | off (e.g. `{clause}=off`)."),
        }),
    }
}

fn parse_bool_value(clause: &str, raw: &str) -> Result<bool, S2Error> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(S2Error::Parse {
            message: format!("invalid `{clause}` value `{raw}`"),
            hint: format!("Supported values for `{clause}`: true | false (e.g. `{clause}=true`)."),
        }),
    }
}

fn parse_take_value(raw: &str) -> Result<usize, S2Error> {
    raw.trim().parse::<usize>().map_err(|_| S2Error::Parse {
        message: format!("invalid `take` value `{raw}`"),
        hint: "Specify a non-negative integer limit (e.g. `take 10`).".into(),
    })
}

fn parse_single_pipeline_track(tokens: &[String]) -> Result<PipelineSource, S2Error> {
    let Some(head) = tokens.first() else {
        return Err(S2Error::Parse {
            message: "empty track in media pipeline".into(),
            hint: "Provide a source before and after `+` / `and` (e.g. `display.capture + playback.samples as mp4`).".into(),
        });
    };
    let rest = &tokens[1..];

    if let Some(file_kind) = classify_file_source(head) {
        match file_kind {
            FileSourceKind::Image => {
                let mut width: Option<u32> = None;
                let mut mode = DisplayColorMode::Rgb;
                let mut idx = 0usize;
                while idx < rest.len() {
                    let tok = &rest[idx];
                    let low = tok.to_ascii_lowercase();
                    if matches!(low.as_str(), "width" | "--width") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires a pixel width value"),
                            hint: "Example: `width=1280`.".into(),
                        })?;
                        width = Some(parse_display_width_value(val)?);
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("width=")
                        .or_else(|| tok.strip_prefix("--width="))
                    {
                        width = Some(parse_display_width_value(val)?);
                        idx += 1;
                    } else if matches!(low.as_str(), "mode" | "--mode") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires a color mode (`rgb` or `gray`)"),
                            hint: "Example: `mode=gray`.".into(),
                        })?;
                        mode = parse_display_mode_value(val)?;
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("mode=")
                        .or_else(|| tok.strip_prefix("--mode="))
                    {
                        mode = parse_display_mode_value(val)?;
                        idx += 1;
                    } else {
                        return Err(S2Error::Parse {
                            message: format!("unexpected token `{tok}` on image file track `{head}`"),
                            hint: "Supported image file track options: `width=<32..=3840>`, `mode=rgb|gray`."
                                .into(),
                        });
                    }
                }
                return Ok(PipelineSource::FileImage {
                    path: head.clone(),
                    width,
                    mode,
                });
            }
            FileSourceKind::VideoMedia | FileSourceKind::AudioMedia => {
                let signals = match file_kind {
                    FileSourceKind::VideoMedia => SignalSet::AV,
                    FileSourceKind::AudioMedia => SignalSet::AUDIO,
                    FileSourceKind::Image => unreachable!(),
                };
                let mut width: Option<u32> = None;
                let mut mode = DisplayColorMode::Rgb;
                let mut video_enabled = signals.has_visual();
                let mut audio_enabled = signals.has_audio();
                let mut gain = default_pipeline_audio_gain();
                let mut channels: Option<AudioChannelLayout> = None;
                let mut loop_media = false;
                let mut idx = 0usize;

                while idx < rest.len() {
                    let tok = &rest[idx];
                    let low = tok.to_ascii_lowercase();
                    if matches!(low.as_str(), "width" | "--width") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires a pixel width value"),
                            hint: "Example: `width=1280`.".into(),
                        })?;
                        width = Some(parse_display_width_value(val)?);
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("width=")
                        .or_else(|| tok.strip_prefix("--width="))
                    {
                        width = Some(parse_display_width_value(val)?);
                        idx += 1;
                    } else if matches!(low.as_str(), "mode" | "--mode") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires a color mode (`rgb` or `gray`)"),
                            hint: "Example: `mode=gray`.".into(),
                        })?;
                        mode = parse_display_mode_value(val)?;
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("mode=")
                        .or_else(|| tok.strip_prefix("--mode="))
                    {
                        mode = parse_display_mode_value(val)?;
                        idx += 1;
                    } else if matches!(low.as_str(), "audio" | "--audio") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires `on` or `off`"),
                            hint: "Example: `audio=off`.".into(),
                        })?;
                        audio_enabled = parse_on_off_value("audio", val)?;
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("audio=")
                        .or_else(|| tok.strip_prefix("--audio="))
                    {
                        audio_enabled = parse_on_off_value("audio", val)?;
                        idx += 1;
                    } else if matches!(low.as_str(), "video" | "--video") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires `on` or `off`"),
                            hint: "Example: `video=off`.".into(),
                        })?;
                        video_enabled = parse_on_off_value("video", val)?;
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("video=")
                        .or_else(|| tok.strip_prefix("--video="))
                    {
                        video_enabled = parse_on_off_value("video", val)?;
                        idx += 1;
                    } else if matches!(low.as_str(), "gain" | "--gain") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires a numeric gain value"),
                            hint: "Example: `gain=0.8`.".into(),
                        })?;
                        gain = parse_gain_value(val)?;
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("gain=")
                        .or_else(|| tok.strip_prefix("--gain="))
                    {
                        gain = parse_gain_value(val)?;
                        idx += 1;
                    } else if matches!(
                        low.as_str(),
                        "channels" | "--channels" | "layout" | "--layout"
                    ) {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires an audio channel layout"),
                            hint: "Example: `channels=stereo` or `channels=mono`.".into(),
                        })?;
                        channels = Some(parse_spectrum_layout_value(val)?);
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("channels=")
                        .or_else(|| tok.strip_prefix("--channels="))
                        .or_else(|| tok.strip_prefix("layout="))
                        .or_else(|| tok.strip_prefix("--layout="))
                    {
                        channels = Some(parse_spectrum_layout_value(val)?);
                        idx += 1;
                    } else if matches!(low.as_str(), "loop" | "--loop") {
                        idx += 1;
                        let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                            message: format!("`{tok}` requires `true` or `false`"),
                            hint: "Example: `loop=true`.".into(),
                        })?;
                        loop_media = parse_bool_value("loop", val)?;
                        idx += 1;
                    } else if let Some(val) = tok
                        .strip_prefix("loop=")
                        .or_else(|| tok.strip_prefix("--loop="))
                    {
                        loop_media = parse_bool_value("loop", val)?;
                        idx += 1;
                    } else {
                        return Err(S2Error::Parse {
                            message: format!("unexpected token `{tok}` on media file track `{head}`"),
                            hint: "Supported media file track options: `width=`, `mode=rgb|gray`, `audio=on|off`, `video=on|off`, `gain=`, `channels=`, `loop=true|false`."
                                .into(),
                        });
                    }
                }

                return Ok(PipelineSource::FileMedia {
                    path: head.clone(),
                    width,
                    mode,
                    video_enabled,
                    audio_enabled,
                    gain,
                    channels,
                    loop_media,
                    signals,
                });
            }
        }
    }

    if let Some((device_key, direction)) = parse_audio_pipeline_source_token(head) {
        let mut gain = default_pipeline_audio_gain();
        let mut channels: Option<AudioChannelLayout> = None;
        let mut idx = 0usize;
        while idx < rest.len() {
            let tok = &rest[idx];
            let low = tok.to_ascii_lowercase();
            if matches!(low.as_str(), "gain" | "--gain") {
                idx += 1;
                let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires a numeric gain value"),
                    hint: "Example: `gain=0.7`.".into(),
                })?;
                gain = parse_gain_value(val)?;
                idx += 1;
            } else if let Some(val) = tok
                .strip_prefix("gain=")
                .or_else(|| tok.strip_prefix("--gain="))
            {
                gain = parse_gain_value(val)?;
                idx += 1;
            } else if matches!(
                low.as_str(),
                "channels" | "--channels" | "layout" | "--layout"
            ) {
                idx += 1;
                let val = rest.get(idx).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires an audio channel layout"),
                    hint: "Example: `channels=stereo` or `channels=mono`.".into(),
                })?;
                channels = Some(parse_spectrum_layout_value(val)?);
                idx += 1;
            } else if let Some(val) = tok
                .strip_prefix("channels=")
                .or_else(|| tok.strip_prefix("--channels="))
                .or_else(|| tok.strip_prefix("layout="))
                .or_else(|| tok.strip_prefix("--layout="))
            {
                channels = Some(parse_spectrum_layout_value(val)?);
                idx += 1;
            } else {
                return Err(S2Error::Parse {
                    message: format!("unexpected token `{tok}` on audio track `{head}`"),
                    hint: "Supported audio track options: `gain=<0.0..=4.0>`, `channels=mono|stereo|quad|5.1|7.1|native`."
                        .into(),
                });
            }
        }
        return Ok(PipelineSource::Audio {
            device_key,
            direction,
            gain,
            channels,
        });
    }

    if let Some(monitor_key) = parse_screen_pipeline_source_token(head) {
        let mut width: Option<u32> = None;
        let mut mode = DisplayColorMode::Rgb;
        let mut interval = default_pipeline_video_interval();
        let mut motion_filter: Option<WireQuery> = None;

        if !rest.is_empty() {
            let decoded = decode_with_s2_codec(
                "system.display.capture",
                DisplayPreviewFrame::schema(),
                rest,
            )?;
            reject_disallowed_clauses(&decoded, &["width", "mode", "compression", "every"])?;
            if let Some(raw_w) = decoded.clauses.value("width") {
                width = Some(parse_display_width_value(raw_w)?);
            }
            if let Some(raw_m) = decoded.clauses.value("mode") {
                mode = parse_display_mode_value(raw_m)?;
            }
            if let Some(raw_e) = decoded.clauses.value("every") {
                interval = parse_duration(raw_e)?;
            }
            if decoded.query.filter.is_some() {
                motion_filter = Some(decoded.query.clone());
            }
        }

        return Ok(PipelineSource::ScreenCapture {
            monitor_key,
            width,
            mode,
            interval,
            motion_filter,
        });
    }

    Err(S2Error::Parse {
        message: format!("unknown media pipeline source `{head}`"),
        hint: "Valid pipeline sources: `display.capture[/<id>]`, `audio[/playback|mic|recording][/<id>]`, or a local image/media file path (`'.\\pic.jpg'`, `'.\\clipboard.mkv'`, `'.\\song.wav'`).".into(),
    })
}

pub(super) fn parse_media_pipeline_tokens(tokens: &[String]) -> Result<WatchSpec, S2Error> {
    let mut track_groups: Vec<Vec<String>> = Vec::new();
    let mut current_track: Vec<String> = Vec::new();
    let mut output: Option<S2OutputFormat> = None;
    let mut take: Option<usize> = None;
    let mut within: Option<Duration> = None;
    let mut hw = HardwareAccel::Auto;
    let mut bitrate_kbps: Option<u32> = None;
    let mut pipeline_every: Option<Duration> = None;

    let mut depth = 0usize;
    let mut in_where = false;
    let mut passes = Vec::new();
    let mut mode = None;
    let mut seen_as = false;
    let mut i = 0usize;

    while i < tokens.len() {
        let tok = &tokens[i];
        if tok == "(" {
            depth += 1;
            current_track.push(tok.clone());
            i += 1;
            continue;
        }
        if tok == ")" {
            depth = depth.saturating_sub(1);
            current_track.push(tok.clone());
            i += 1;
            continue;
        }

        if depth == 0 {
            let low = tok.to_ascii_lowercase();
            if matches!(low.as_str(), "duck" | "gate" | "preroll") {
                if current_track.is_empty() || passes.len() >= 8 {
                    return Err(media_pass::error("expected a source followed by up to eight passes"));
                }
                passes.push(media_pass::parse(tokens, &mut i)?);
                continue;
            }
            if matches!(low.as_str(), "mix" | "override") {
                if mode.is_some() || !passes.is_empty() {
                    return Err(media_pass::error("choose mix or override once before other passes"));
                }
                mode = Some(low);
                i += 1;
                continue;
            }
            if !passes.is_empty() && (tok == "+" || low == "and") {
                return Err(media_pass::error("place all source tracks before the passes"));
            }
            if tok == "+" {
                if current_track.is_empty() {
                    return Err(S2Error::Parse {
                        message: "empty track before `+` in media pipeline".into(),
                        hint: "Example: `watch display.capture + playback.samples as mp4`.".into(),
                    });
                }
                track_groups.push(std::mem::take(&mut current_track));
                in_where = false;
                i += 1;
                continue;
            }
            if low == "and"
                && !in_where
                && tokens.get(i + 1).is_some_and(|n| is_media_source_token(n))
            {
                if current_track.is_empty() {
                    return Err(S2Error::Parse {
                        message: "empty track before `and` in media pipeline".into(),
                        hint: "Example: `watch display.capture and playback.samples as mp4`."
                            .into(),
                    });
                }
                track_groups.push(std::mem::take(&mut current_track));
                i += 1;
                continue;
            }

            if matches!(low.as_str(), "as" | "--as" | "format") {
                i += 1;
                let val = tokens.get(i).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires an output format"),
                    hint: "Example: `as wav`, `as aac`, `as mp3`, `as mp4`, `as mjpeg`.".into(),
                })?;
                output = Some(S2OutputFormat::parse(val)?);
                seen_as = true;
                in_where = false;
                i += 1;
                continue;
            }
            if let Some(val) = tok
                .strip_prefix("as=")
                .or_else(|| tok.strip_prefix("--as="))
                .or_else(|| tok.strip_prefix("format="))
            {
                output = Some(S2OutputFormat::parse(val)?);
                seen_as = true;
                in_where = false;
                i += 1;
                continue;
            }

            if matches!(low.as_str(), "hw" | "--hw") {
                i += 1;
                let val = tokens.get(i).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires `auto`, `on`, or `off`"),
                    hint: "Example: `hw=on` or `hw=off`.".into(),
                })?;
                hw = parse_hw_accel_value(val)?;
                in_where = false;
                i += 1;
                continue;
            }
            if let Some(val) = tok
                .strip_prefix("hw=")
                .or_else(|| tok.strip_prefix("--hw="))
            {
                hw = parse_hw_accel_value(val)?;
                in_where = false;
                i += 1;
                continue;
            }

            if matches!(low.as_str(), "bitrate" | "--bitrate") {
                i += 1;
                let val = tokens.get(i).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires a bitrate value"),
                    hint: "Example: `bitrate=4M` or `bitrate=2500k`.".into(),
                })?;
                bitrate_kbps = Some(parse_bitrate_kbps_value(val)?);
                in_where = false;
                i += 1;
                continue;
            }
            if let Some(val) = tok
                .strip_prefix("bitrate=")
                .or_else(|| tok.strip_prefix("--bitrate="))
            {
                bitrate_kbps = Some(parse_bitrate_kbps_value(val)?);
                in_where = false;
                i += 1;
                continue;
            }

            if matches!(low.as_str(), "take" | "limit" | "top") {
                i += 1;
                let val = tokens.get(i).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires an integer limit"),
                    hint: "Example: `take 10`.".into(),
                })?;
                take = Some(parse_take_value(val)?);
                in_where = false;
                i += 1;
                continue;
            }
            if let Some(val) = tok
                .strip_prefix("take=")
                .or_else(|| tok.strip_prefix("limit="))
            {
                take = Some(parse_take_value(val)?);
                in_where = false;
                i += 1;
                continue;
            }

            if matches!(low.as_str(), "within" | "--within" | "timeout" | "for") {
                i += 1;
                let val = tokens.get(i).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires a duration value"),
                    hint: "Example: `within 10s`.".into(),
                })?;
                within = Some(parse_duration(val)?);
                in_where = false;
                i += 1;
                continue;
            }
            if let Some(val) = tok
                .strip_prefix("within=")
                .or_else(|| tok.strip_prefix("--within="))
                .or_else(|| tok.strip_prefix("timeout="))
            {
                within = Some(parse_duration(val)?);
                in_where = false;
                i += 1;
                continue;
            }

            // Allow `every <dur>` anywhere (on screen track, after `+ audio/playback`, or after `as <format>`).
            let current_is_screen = current_track
                .first()
                .is_some_and(|h| parse_screen_pipeline_source_token(h).is_some());
            if (seen_as || !current_is_screen)
                && matches!(low.as_str(), "every" | "--every" | "interval")
            {
                i += 1;
                let val = tokens.get(i).ok_or_else(|| S2Error::Parse {
                    message: format!("`{tok}` requires a duration or frequency value"),
                    hint: "Example: `every 30hz` or `every 500ms`.".into(),
                })?;
                pipeline_every = Some(parse_duration(val)?);
                in_where = false;
                i += 1;
                continue;
            }
            if (seen_as || !current_is_screen)
                && let Some(val) = tok
                    .strip_prefix("every=")
                    .or_else(|| tok.strip_prefix("--every="))
                    .or_else(|| tok.strip_prefix("interval="))
            {
                pipeline_every = Some(parse_duration(val)?);
                in_where = false;
                i += 1;
                continue;
            }

            if low == "where" {
                in_where = true;
            } else if is_query_clause_keyword(tok) {
                in_where = false;
            }
        }

        current_track.push(tok.clone());
        i += 1;
    }

    if current_track.is_empty() {
        return Err(S2Error::Parse {
            message: "empty track after `+` / `and` in media pipeline".into(),
            hint: "Provide a source after `+` or `and` (e.g. `watch display.capture + playback.samples as mp4`)."
                .into(),
        });
    }
    track_groups.push(current_track);

    let mut sources = Vec::with_capacity(track_groups.len());
    for group in &track_groups {
        sources.push(parse_single_pipeline_track(group)?);
    }

    media_pass::tracks(&mut sources, mode.as_deref())?;
    if let Some(every_dur) = pipeline_every {
        for src in &mut sources {
            if let PipelineSource::ScreenCapture { interval, .. } = src {
                *interval = every_dur;
            }
        }
    }

    let resolved_output = output.unwrap_or_else(|| {
        if sources.len() == 1 && matches!(sources[0], PipelineSource::FileImage { .. }) {
            S2OutputFormat::Wire(WireFormat::MultipartMixedReplace)
        } else if sources.iter().all(|s| !s.signal_set().has_visual()) {
            S2OutputFormat::AudioWav
        } else {
            S2OutputFormat::VideoMp4
        }
    });

    let pipeline = PipelineSpec {
        passes,
        sources,
        output: resolved_output,
        take,
        within,
        hw,
        bitrate_kbps,
    };
    pipeline.validate()?;
    Ok(WatchSpec::for_pipeline(pipeline))
}

/// Parses a Web/HTTP media pipeline expression consisting of a source expression
/// (e.g. `"display.capture + playback.samples"`, `"recording.samples"`, `".\\cover.jpg + audio"`)
/// and optional query/format tail (e.g. `"width=1280 every 30hz gain=0.7 as mp4"`).
pub fn parse_pipeline_query_str(src_expr: &str, query_str: &str) -> Result<WatchSpec, S2Error> {
    let src_tokens = tokenize_command_str(src_expr)?;
    let query_tokens = tokenize_command_str(query_str)?;
    if src_tokens.is_empty() {
        return Err(S2Error::Parse {
            message: "empty media pipeline source expression".into(),
            hint: "Provide a media source such as `audio`, `display.capture + audio`, or `file://./pic.jpg`."
                .into(),
        });
    }

    // First try direct concatenation (works when options belong to the last track or single track).
    let mut combined = src_tokens.clone();
    combined.extend(query_tokens.iter().cloned());
    if let Ok(spec) = parse_media_pipeline_tokens(&combined) {
        return Ok(spec);
    }

    // Fallback for multi-track Web query params where image/audio options are passed flat in `query_str`
    // (e.g. `src_expr = "display.capture + audio"`, `query_str = "width=1280 every 30hz gain=0.7 as mp4"`).
    let mut base_spec = parse_media_pipeline_tokens(&src_tokens)?;
    let Some(ref mut pipeline) = base_spec.pipeline else {
        return Ok(base_spec);
    };

    let mut idx = 0usize;
    while idx < query_tokens.len() {
        let tok = &query_tokens[idx];
        let low = tok.to_ascii_lowercase();
        if matches!(low.as_str(), "as" | "--as" | "format") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires an output format"),
                hint: "Example: `as wav`, `as aac`, `as mp3`, `as mp4`, `as mjpeg`.".into(),
            })?;
            pipeline.output = S2OutputFormat::parse(val)?;
            base_spec.output_format = Some(pipeline.output);
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("as=")
            .or_else(|| tok.strip_prefix("--as="))
            .or_else(|| tok.strip_prefix("format="))
        {
            pipeline.output = S2OutputFormat::parse(val)?;
            base_spec.output_format = Some(pipeline.output);
            idx += 1;
        } else if matches!(low.as_str(), "hw" | "--hw") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires `auto`, `on`, or `off`"),
                hint: "Example: `hw=on`.".into(),
            })?;
            pipeline.hw = parse_hw_accel_value(val)?;
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("hw=")
            .or_else(|| tok.strip_prefix("--hw="))
        {
            pipeline.hw = parse_hw_accel_value(val)?;
            idx += 1;
        } else if matches!(low.as_str(), "bitrate" | "--bitrate") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a bitrate value"),
                hint: "Example: `bitrate=4M`.".into(),
            })?;
            pipeline.bitrate_kbps = Some(parse_bitrate_kbps_value(val)?);
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("bitrate=")
            .or_else(|| tok.strip_prefix("--bitrate="))
        {
            pipeline.bitrate_kbps = Some(parse_bitrate_kbps_value(val)?);
            idx += 1;
        } else if matches!(low.as_str(), "width" | "--width") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a pixel width value"),
                hint: "Example: `width=1280`.".into(),
            })?;
            let w = parse_display_width_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::ScreenCapture { width, .. }
                    | PipelineSource::FileImage { width, .. }
                    | PipelineSource::FileMedia { width, .. } => {
                        if width.is_none() {
                            *width = Some(w);
                        }
                    }
                    PipelineSource::Audio { .. } => {}
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("width=")
            .or_else(|| tok.strip_prefix("--width="))
        {
            let w = parse_display_width_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::ScreenCapture { width, .. }
                    | PipelineSource::FileImage { width, .. }
                    | PipelineSource::FileMedia { width, .. } => {
                        if width.is_none() {
                            *width = Some(w);
                        }
                    }
                    PipelineSource::Audio { .. } => {}
                }
            }
            idx += 1;
        } else if matches!(low.as_str(), "mode" | "--mode") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a color mode"),
                hint: "Example: `mode=gray`.".into(),
            })?;
            let m = parse_display_mode_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::ScreenCapture { mode, .. }
                    | PipelineSource::FileImage { mode, .. }
                    | PipelineSource::FileMedia { mode, .. } => *mode = m,
                    PipelineSource::Audio { .. } => {}
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("mode=")
            .or_else(|| tok.strip_prefix("--mode="))
        {
            let m = parse_display_mode_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::ScreenCapture { mode, .. }
                    | PipelineSource::FileImage { mode, .. }
                    | PipelineSource::FileMedia { mode, .. } => *mode = m,
                    PipelineSource::Audio { .. } => {}
                }
            }
            idx += 1;
        } else if matches!(low.as_str(), "every" | "--every" | "interval") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a duration or frequency"),
                hint: "Example: `every 30hz`.".into(),
            })?;
            let d = parse_duration(val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::ScreenCapture { interval, .. } = src {
                    *interval = d;
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("every=")
            .or_else(|| tok.strip_prefix("--every="))
            .or_else(|| tok.strip_prefix("interval="))
        {
            let d = parse_duration(val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::ScreenCapture { interval, .. } = src {
                    *interval = d;
                }
            }
            idx += 1;
        } else if matches!(low.as_str(), "gain" | "--gain") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a numeric gain"),
                hint: "Example: `gain=0.7`.".into(),
            })?;
            let g = parse_gain_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::Audio { gain, .. } | PipelineSource::FileMedia { gain, .. } => {
                        *gain = g
                    }
                    _ => {}
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("gain=")
            .or_else(|| tok.strip_prefix("--gain="))
        {
            let g = parse_gain_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::Audio { gain, .. } | PipelineSource::FileMedia { gain, .. } => {
                        *gain = g
                    }
                    _ => {}
                }
            }
            idx += 1;
        } else if matches!(
            low.as_str(),
            "channels" | "--channels" | "layout" | "--layout"
        ) {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires an audio channel layout"),
                hint: "Example: `channels=stereo`.".into(),
            })?;
            let layout = parse_spectrum_layout_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::Audio { channels, .. }
                    | PipelineSource::FileMedia { channels, .. } => *channels = Some(layout),
                    _ => {}
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("channels=")
            .or_else(|| tok.strip_prefix("--channels="))
            .or_else(|| tok.strip_prefix("layout="))
            .or_else(|| tok.strip_prefix("--layout="))
        {
            let layout = parse_spectrum_layout_value(val)?;
            for src in &mut pipeline.sources {
                match src {
                    PipelineSource::Audio { channels, .. }
                    | PipelineSource::FileMedia { channels, .. } => *channels = Some(layout),
                    _ => {}
                }
            }
            idx += 1;
        } else if matches!(low.as_str(), "audio" | "--audio") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires `on` or `off`"),
                hint: "Example: `audio=off`.".into(),
            })?;
            let enabled = parse_on_off_value("audio", val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::FileMedia { audio_enabled, .. } = src {
                    *audio_enabled = enabled;
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("audio=")
            .or_else(|| tok.strip_prefix("--audio="))
        {
            let enabled = parse_on_off_value("audio", val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::FileMedia { audio_enabled, .. } = src {
                    *audio_enabled = enabled;
                }
            }
            idx += 1;
        } else if matches!(low.as_str(), "video" | "--video") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires `on` or `off`"),
                hint: "Example: `video=off`.".into(),
            })?;
            let enabled = parse_on_off_value("video", val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::FileMedia { video_enabled, .. } = src {
                    *video_enabled = enabled;
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("video=")
            .or_else(|| tok.strip_prefix("--video="))
        {
            let enabled = parse_on_off_value("video", val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::FileMedia { video_enabled, .. } = src {
                    *video_enabled = enabled;
                }
            }
            idx += 1;
        } else if matches!(low.as_str(), "loop" | "--loop") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires `true` or `false`"),
                hint: "Example: `loop=true`.".into(),
            })?;
            let enabled = parse_bool_value("loop", val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::FileMedia { loop_media, .. } = src {
                    *loop_media = enabled;
                }
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("loop=")
            .or_else(|| tok.strip_prefix("--loop="))
        {
            let enabled = parse_bool_value("loop", val)?;
            for src in &mut pipeline.sources {
                if let PipelineSource::FileMedia { loop_media, .. } = src {
                    *loop_media = enabled;
                }
            }
            idx += 1;
        } else if matches!(low.as_str(), "take" | "limit" | "top") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires an integer limit"),
                hint: "Example: `take 10`.".into(),
            })?;
            let t = parse_take_value(val)?;
            pipeline.take = Some(t);
            base_spec.take = Some(t);
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("take=")
            .or_else(|| tok.strip_prefix("limit="))
        {
            let t = parse_take_value(val)?;
            pipeline.take = Some(t);
            base_spec.take = Some(t);
            idx += 1;
        } else if matches!(low.as_str(), "within" | "--within" | "timeout" | "for") {
            idx += 1;
            let val = query_tokens.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires a duration"),
                hint: "Example: `within 10s`.".into(),
            })?;
            let w = parse_duration(val)?;
            pipeline.within = Some(w);
            base_spec.within = Some(w);
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("within=")
            .or_else(|| tok.strip_prefix("--within="))
            .or_else(|| tok.strip_prefix("timeout="))
        {
            let w = parse_duration(val)?;
            pipeline.within = Some(w);
            base_spec.within = Some(w);
            idx += 1;
        } else {
            return Err(S2Error::Parse {
                message: format!("unexpected token `{tok}` in media pipeline query"),
                hint: "Supported pipeline options: `width`, `mode`, `every`, `gain`, `channels`, `audio`, `video`, `loop`, `hw`, `bitrate`, `take`, `within`, `as <format>`.".into(),
            });
        }
    }

    pipeline.validate()?;
    Ok(base_spec)
}
