use super::*;

fn watch_entity_name(spec: &WatchSpec) -> &str {
    if spec.console.is_some() {
        "system.console"
    } else if spec.display.is_some() {
        "display.capture"
    } else if spec.spectrum.is_some() {
        "audio.playback.spectrum"
    } else if let Some(ref ns) = spec.namespace {
        ns.canonical.as_str()
    } else {
        spec.domain.name()
    }
}

enum StreamSink<'a, W: Write> {
    Stdout(&'a mut W),
    File(BufWriter<std::fs::File>),
}

impl<W: Write> StreamSink<'_, W> {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        match self {
            Self::Stdout(w) => w.write_all(bytes),
            Self::File(f) => f.write_all(bytes),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Stdout(w) => w.flush(),
            Self::File(f) => f.flush(),
        }
    }
}

pub(super) async fn stream_watch<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    spec: WatchSpec,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
    stdout_is_tty: bool,
) -> ExitCode {
    if let Some(pipeline_output) = spec.pipeline.as_ref().map(|p| p.output) {
        let has_passes = spec.pipeline.as_ref().is_some_and(|p| !p.passes.is_empty());
        if !has_passes && pipeline_output == S2OutputFormat::Wire(WireFormat::MultipartMixedReplace) {
            return stream_watch_multipart(engine, spec, opts, stdout, stderr).await;
        }
        if has_passes || pipeline_output.is_media_stream() {
            let fallback_take = spec.take;
            let fallback_within = spec.within;
            let mut pipeline = spec.pipeline.expect("checked is_some");
            if pipeline.take.is_none() {
                pipeline.take = fallback_take;
            }
            if pipeline.within.is_none() {
                pipeline.within = fallback_within;
            }
            return stream_watch_media_pipeline(
                engine,
                pipeline,
                opts,
                stdout,
                stderr,
                stdout_is_tty,
            )
            .await;
        }
    }

    if spec.console.is_some() {
        return stream_watch_console(engine, spec, opts, stdout, stderr).await;
    }

    match spec.output_format {
        Some(S2OutputFormat::Wire(WireFormat::MultipartMixedReplace)) => {
            stream_watch_multipart(engine, spec, opts, stdout, stderr).await
        }
        Some(S2OutputFormat::Wire(WireFormat::CborSeq | WireFormat::Cbor)) => {
            stream_watch_binary(engine, spec, WireFormat::CborSeq, opts, stdout, stderr).await
        }
        Some(S2OutputFormat::Wire(WireFormat::Protobuf)) => {
            stream_watch_binary(engine, spec, WireFormat::Protobuf, opts, stdout, stderr).await
        }
        Some(S2OutputFormat::Wire(WireFormat::ProtoSchema)) => {
            emit_proto_schema(engine.as_ref(), watch_entity_name(&spec), opts, stdout, stderr)
        }
        None
        | Some(S2OutputFormat::Wire(WireFormat::Sse | WireFormat::Ndjson | WireFormat::Json))
        | Some(
            S2OutputFormat::TextPlain
                | S2OutputFormat::TextAnsi
                | S2OutputFormat::ImagePng
                | S2OutputFormat::ImageJpeg
                | S2OutputFormat::AudioWav
                | S2OutputFormat::AudioAac
                | S2OutputFormat::AudioMp3
                | S2OutputFormat::VideoMp4,
        ) => {
            stream_watch_ndjson(engine, spec, opts, stdout, stderr).await
        }
    }
}

async fn wait_ctrl_c() {
    if tokio::signal::ctrl_c().await.is_err() {
        std::future::pending::<()>().await;
    }
}

fn patch_wav_file_header(dest: &str) -> io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dest)?;
    let total_len = file.metadata()?.len();
    if total_len < 44 {
        return Ok(());
    }
    if total_len <= 64 * 1024 * 1024 {
        let mut buf = Vec::with_capacity(total_len as usize);
        file.read_to_end(&mut buf)?;
        s2_engine::fmp4::patch_wav_header_sizes(&mut buf);
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&buf[..44])?;
    } else {
        let riff_size = u32::try_from(total_len - 8).unwrap_or(u32::MAX);
        let data_size = u32::try_from(total_len - 44).unwrap_or(u32::MAX);
        file.seek(SeekFrom::Start(4))?;
        file.write_all(&riff_size.to_le_bytes())?;
        file.seek(SeekFrom::Start(40))?;
        file.write_all(&data_size.to_le_bytes())?;
    }
    file.flush()?;
    Ok(())
}

async fn stream_watch_media_pipeline<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    pipeline: PipelineSpec,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
    stdout_is_tty: bool,
) -> ExitCode {
    let output = pipeline.output;
    let mime = output.as_mime();

    // TTY binary safety guard: refuse cleanly BEFORE starting encoders or spewing raw bytes.
    if opts.out_path.is_none() && !opts.raw && stdout_is_tty {
        let ext = media_output_extension(output);
        let example = match output {
            S2OutputFormat::AudioWav => "s2 watch playback.samples as wav --out clip.wav",
            S2OutputFormat::AudioAac => "s2 watch playback.samples as aac --out clipboard.aac",
            S2OutputFormat::AudioMp3 => "s2 watch playback.samples as mp3 --out clipboard.mp3",
            S2OutputFormat::VideoMp4 => "s2 watch display.capture as mp4 --out clip.mp4",
            _ => "s2 watch playback.samples as wav --out clip.wav",
        };
        let msg = format!(
            "binary media stream ({mime}) requires --out <file> or --raw (or pipe stdout)"
        );
        let hint = format!(
            "Record to a file with `--out clipboard.{ext}` (e.g. `{example}`) or pass `--raw` / pipe stdout."
        );
        let formatted = render::render_cli_error(&msg, Some(&hint), opts.json, opts.compact);
        let _ = writeln!(stderr, "{formatted}");
        return ExitCode::FAILURE;
    }

    let take = pipeline.take;
    let within = pipeline.within;

    let mut sub = match engine.subscribe_media_pipeline(pipeline) {
        Ok(sub) => sub,
        Err(err) => {
            let formatted = render::render_error(&err, opts.json, opts.compact);
            let _ = writeln!(stderr, "{formatted}");
            return ExitCode::FAILURE;
        }
    };

    let sub_mime = sub.mime;
    let encoder = sub.encoder.clone();

    let mut file_sink: Option<BufWriter<std::fs::File>> = None;
    if let Some(ref dest) = opts.out_path {
        match std::fs::File::create(dest) {
            Ok(f) => file_sink = Some(BufWriter::new(f)),
            Err(err) => {
                let formatted = render::render_cli_error(
                    &format!("failed to create output file `{dest}`: {err}"),
                    Some("Verify the destination directory exists and is writable."),
                    opts.json,
                    opts.compact,
                );
                let _ = writeln!(stderr, "{formatted}");
                return ExitCode::FAILURE;
            }
        }
    }

    let mut chunks: usize = 0;
    let mut total_bytes: usize = 0;
    let mut broken_pipe = false;

    {
        let mut sink = match file_sink.take() {
            Some(f) => StreamSink::File(f),
            None => StreamSink::Stdout(stdout),
        };

        if !sub.init_segment.is_empty() {
            let write_res = sink
                .write_all(&sub.init_segment)
                .and_then(|()| sink.flush());
            if let Err(err) = write_res {
                if err.kind() == ErrorKind::BrokenPipe {
                    return ExitCode::SUCCESS;
                }
                let formatted = render::render_cli_error(
                    &format!("failed to write media stream header: {err}"),
                    None,
                    opts.json,
                    opts.compact,
                );
                let _ = writeln!(stderr, "{formatted}");
                return ExitCode::FAILURE;
            }
            total_bytes += sub.init_segment.len();
        }

        let deadline = within.map(|d| tokio::time::Instant::now() + d);
        let ctrl_c = wait_ctrl_c();
        tokio::pin!(ctrl_c);
        let deadline_sleep = async {
            match deadline {
                Some(dl) => tokio::time::sleep_until(dl).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::pin!(deadline_sleep);

        while take.is_none_or(|max| chunks < max) {
            let recv_res = tokio::select! {
                biased;
                _ = &mut ctrl_c => break,
                _ = &mut deadline_sleep => break,
                res = sub.rx.recv() => res,
            };

            match recv_res {
                Ok(item) => match item.as_ref() {
                    Ok(chunk) => {
                        if !chunk.bytes.is_empty() {
                            let write_res =
                                sink.write_all(&chunk.bytes).and_then(|()| sink.flush());
                            if let Err(err) = write_res {
                                if err.kind() == ErrorKind::BrokenPipe {
                                    broken_pipe = true;
                                    break;
                                }
                                let formatted = render::render_cli_error(
                                    &format!("failed to write media stream chunk: {err}"),
                                    None,
                                    opts.json,
                                    opts.compact,
                                );
                                let _ = writeln!(stderr, "{formatted}");
                                return ExitCode::FAILURE;
                            }
                            total_bytes += chunk.bytes.len();
                            chunks += 1;
                        }
                    }
                    Err(err) => {
                        let formatted = render::render_error(err, opts.json, opts.compact);
                        let _ = writeln!(stderr, "{formatted}");
                        return ExitCode::FAILURE;
                    }
                },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => sub.report_lag(n),
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }

        if !broken_pipe
            && let Err(err) = sink.flush()
        {
            if err.kind() == ErrorKind::BrokenPipe {
                broken_pipe = true;
            } else {
                let formatted = render::render_cli_error(
                    &format!("failed to flush media stream output: {err}"),
                    None,
                    opts.json,
                    opts.compact,
                );
                let _ = writeln!(stderr, "{formatted}");
                return ExitCode::FAILURE;
            }
        }
    }

    // Release subscription immediately so background encoders stop cleanly.
    drop(sub);

    if let Some(ref dest) = opts.out_path {
        if output == S2OutputFormat::AudioWav
            && let Err(err) = patch_wav_file_header(dest)
        {
            let formatted = render::render_cli_error(
                &format!("failed to patch WAV header sizes in `{dest}`: {err}"),
                None,
                opts.json,
                opts.compact,
            );
            let _ = writeln!(stderr, "{formatted}");
            return ExitCode::FAILURE;
        }

        let receipt = if opts.json {
            json!({
                "kind": "media_stream_written",
                "mime": sub_mime,
                "encoder": encoder,
                "chunks": chunks,
                "bytes": total_bytes,
                "path": dest,
            })
            .to_string()
        } else {
            format!("wrote {total_bytes} B ({chunks} chunks, {sub_mime}, {encoder}) -> {dest}")
        };
        let _ = write_and_flush(stdout, &receipt);
    }

    let _ = broken_pipe;
    ExitCode::SUCCESS
}

async fn stream_watch_multipart<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    spec: WatchSpec,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    let mut stream = engine.subscribe_display_raw(spec);
    let mut file_sink: Option<BufWriter<std::fs::File>> = None;
    if let Some(ref dest) = opts.out_path {
        match std::fs::File::create(dest) {
            Ok(f) => file_sink = Some(BufWriter::new(f)),
            Err(err) => {
                let formatted = render::render_cli_error(
                    &format!("failed to create output file `{dest}`: {err}"),
                    Some("Verify the destination directory exists and is writable."),
                    opts.json,
                    opts.compact,
                );
                let _ = writeln!(stderr, "{formatted}");
                return ExitCode::FAILURE;
            }
        }
    }

    let mut frames: usize = 0;
    let mut total_bytes: usize = 0;
    {
        let mut sink = match file_sink.take() {
            Some(f) => StreamSink::File(f),
            None => StreamSink::Stdout(stdout),
        };

        while let Some(item) = stream.next().await {
            match item {
                Ok(packet) => {
                    let header = format!(
                        "--s2-frame\r\n\
                         Content-Type: {}\r\n\
                         Content-Length: {}\r\n\
                         X-S2-Encoder: {}\r\n\
                         X-S2-Motion: {:.4}\r\n\
                         X-S2-Dominant-Color: {}\r\n\
                         \r\n",
                        packet.frame.mime,
                        packet.raw_bytes.len(),
                        packet.frame.encoder,
                        packet.frame.motion,
                        packet.frame.dominant_color,
                    );
                    let write_res = sink
                        .write_all(header.as_bytes())
                        .and_then(|()| sink.write_all(&packet.raw_bytes))
                        .and_then(|()| sink.write_all(b"\r\n"))
                        .and_then(|()| sink.flush());
                    if let Err(err) = write_res {
                        if err.kind() == ErrorKind::BrokenPipe {
                            return ExitCode::SUCCESS;
                        }
                        let formatted = render::render_cli_error(
                            &format!("failed to write multipart frame: {err}"),
                            None,
                            opts.json,
                            opts.compact,
                        );
                        let _ = writeln!(stderr, "{formatted}");
                        return ExitCode::FAILURE;
                    }
                    frames += 1;
                    total_bytes += header.len() + packet.raw_bytes.len() + 2;
                }
                Err(err) => {
                    let formatted = render::render_error(&err, opts.json, opts.compact);
                    let _ = writeln!(stderr, "{formatted}");
                    return ExitCode::FAILURE;
                }
            }
        }
    }

    if let Some(ref dest) = opts.out_path {
        let mime = WireFormat::MultipartMixedReplace.as_mime();
        let receipt = if opts.json {
            json!({
                "kind": "stream_written",
                "mime": mime,
                "frames": frames,
                "bytes": total_bytes,
                "path": dest,
            })
            .to_string()
        } else {
            format!("wrote {total_bytes} B ({frames} frames, {mime}) -> {dest}")
        };
        let _ = write_and_flush(stdout, &receipt);
    }

    ExitCode::SUCCESS
}

async fn stream_watch_binary<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    spec: WatchSpec,
    wire_fmt: WireFormat,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    let entity = watch_entity_name(&spec).to_owned();
    let mut stream = engine.watch(spec);
    let mut file_sink: Option<BufWriter<std::fs::File>> = None;
    if let Some(ref dest) = opts.out_path {
        match std::fs::File::create(dest) {
            Ok(f) => file_sink = Some(BufWriter::new(f)),
            Err(err) => {
                let formatted = render::render_cli_error(
                    &format!("failed to create output file `{dest}`: {err}"),
                    Some("Verify the destination directory exists and is writable."),
                    opts.json,
                    opts.compact,
                );
                let _ = writeln!(stderr, "{formatted}");
                return ExitCode::FAILURE;
            }
        }
    }

    let mut frames: usize = 0;
    let mut total_bytes: usize = 0;
    {
        let mut sink = match file_sink.take() {
            Some(f) => StreamSink::File(f),
            None => StreamSink::Stdout(stdout),
        };

        while let Some(item) = stream.next().await {
            match item {
                Ok(event) => {
                    let encoded = match wire_fmt {
                        WireFormat::Protobuf => {
                            let batch = match engine.encode_rows_for(
                                &entity,
                                std::slice::from_ref(&event.row),
                                WireFormat::Protobuf,
                            ) {
                                Ok(bytes) => bytes,
                                Err(err) => {
                                    let formatted =
                                        render::render_error(&err, opts.json, opts.compact);
                                    let _ = writeln!(stderr, "{formatted}");
                                    return ExitCode::FAILURE;
                                }
                            };
                            // `encode_rows_for(..., Protobuf)` writes `0x0A <varint(len)> <msg>`.
                            // Stripping the single-row batch tag `0x0A` yields a standard
                            // varint length-delimited Protobuf streaming frame.
                            if batch.first() == Some(&0x0A) {
                                batch[1..].to_vec()
                            } else {
                                batch
                            }
                        }
                        _ => {
                            let ev_val = match serde_json::to_value(&event) {
                                Ok(v) => v,
                                Err(err) => {
                                    let formatted = render::render_cli_error(
                                        &format!("failed to serialize stream event: {err}"),
                                        None,
                                        opts.json,
                                        opts.compact,
                                    );
                                    let _ = writeln!(stderr, "{formatted}");
                                    return ExitCode::FAILURE;
                                }
                            };
                            match engine.encode_rows_for(
                                &entity,
                                std::slice::from_ref(&ev_val),
                                WireFormat::CborSeq,
                            ) {
                                Ok(bytes) => bytes,
                                Err(err) => {
                                    let formatted =
                                        render::render_error(&err, opts.json, opts.compact);
                                    let _ = writeln!(stderr, "{formatted}");
                                    return ExitCode::FAILURE;
                                }
                            }
                        }
                    };

                    let write_res = sink.write_all(&encoded).and_then(|()| sink.flush());
                    if let Err(err) = write_res {
                        if err.kind() == ErrorKind::BrokenPipe {
                            return ExitCode::SUCCESS;
                        }
                        let formatted = render::render_cli_error(
                            &format!("failed to write binary stream frame: {err}"),
                            None,
                            opts.json,
                            opts.compact,
                        );
                        let _ = writeln!(stderr, "{formatted}");
                        return ExitCode::FAILURE;
                    }
                    frames += 1;
                    total_bytes += encoded.len();
                }
                Err(err) => {
                    let formatted = render::render_error(&err, opts.json, opts.compact);
                    let _ = writeln!(stderr, "{formatted}");
                    return ExitCode::FAILURE;
                }
            }
        }
    }

    if let Some(ref dest) = opts.out_path {
        let mime = wire_fmt.as_mime();
        let receipt = if opts.json {
            json!({
                "kind": "stream_written",
                "entity": entity,
                "mime": mime,
                "frames": frames,
                "bytes": total_bytes,
                "path": dest,
            })
            .to_string()
        } else {
            format!("wrote {total_bytes} B ({frames} frames, {mime}) -> {dest}")
        };
        let _ = write_and_flush(stdout, &receipt);
    }

    ExitCode::SUCCESS
}

async fn stream_watch_console<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    spec: WatchSpec,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    let as_ndjson = opts.json
        || matches!(
            spec.output_format,
            Some(S2OutputFormat::Wire(WireFormat::Ndjson | WireFormat::Json))
        );
    let mut stream = engine.watch_console(spec);
    while let Some(item) = stream.next().await {
        match item {
            Ok(diff) => {
                let out = if as_ndjson {
                    render::render_console_diff_ndjson(&diff)
                } else {
                    render::render_console_diff_human(&diff)
                };
                if !write_and_flush(stdout, &out) {
                    return ExitCode::SUCCESS;
                }
            }
            Err(err) => {
                let formatted = render::render_error(&err, opts.json, opts.compact);
                let _ = writeln!(stderr, "{formatted}");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

async fn stream_watch_ndjson<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    spec: WatchSpec,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    let mut stream = engine.watch(spec);
    while let Some(item) = stream.next().await {
        match item {
            Ok(event) => {
                let line = render::render_stream_event_ndjson(&event);
                if !write_and_flush(stdout, &line) {
                    // Downstream pipe closed (e.g. `| head -n 1`); exit cleanly.
                    return ExitCode::SUCCESS;
                }
            }
            Err(err) => {
                let formatted = render::render_error(&err, opts.json, opts.compact);
                let _ = writeln!(stderr, "{formatted}");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

/// Writes `line` followed by a newline and flushes immediately.
/// Returns `false` if the sink closed with `BrokenPipe`.
pub(super) fn write_and_flush<W: Write>(out: &mut W, line: &str) -> bool {
    if let Err(err) = writeln!(out, "{line}") {
        return err.kind() != ErrorKind::BrokenPipe;
    }
    if let Err(err) = out.flush() {
        return err.kind() != ErrorKind::BrokenPipe;
    }
    true
}
