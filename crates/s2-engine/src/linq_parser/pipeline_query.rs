//! HTTP source expressions and flat query options for multi-track pipelines.

use super::*;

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
