use super::*;

pub(super) fn infer_mime_from_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("bmp") => "image/bmp",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        Some("tiff" | "tif") => "image/tiff",
        Some("html" | "htm") => "text/html",
        Some("json") => "application/json",
        Some("txt" | "md") => "text/plain",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    }
}

fn is_auto_blob_file_extension(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        ext.as_deref(),
        Some(
            "png"
                | "jpg"
                | "jpeg"
                | "bmp"
                | "gif"
                | "webp"
                | "svg"
                | "pdf"
                | "ico"
                | "tiff"
                | "tif"
        )
    )
}

fn looks_like_mime(s: &str) -> bool {
    let base = s.split(';').next().unwrap_or(s).trim();
    let Some((ty, sub)) = base.split_once('/') else {
        return false;
    };
    if ty.is_empty() || sub.is_empty() || sub.contains('/') {
        return false;
    }
    ty.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && sub
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.'))
}

fn path_to_file_uri(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("file://") {
        return trimmed.to_owned();
    }
    let resolved =
        std::fs::canonicalize(trimmed).unwrap_or_else(|_| Path::new(trimmed).to_path_buf());
    let mut normalized = resolved.to_string_lossy().replace('\\', "/");
    if let Some(unc) = normalized.strip_prefix("//?/UNC/") {
        return format!("file://{unc}");
    }
    if let Some(stripped) = normalized.strip_prefix("//?/") {
        normalized = stripped.to_owned();
    }
    if normalized.starts_with('/') {
        format!("file://{normalized}")
    } else {
        format!("file:///{normalized}")
    }
}

fn parse_clipboard_set_tokens(tokens: &[String]) -> Option<(NamespacePath, Vec<String>, bool)> {
    let mut slice = tokens;
    if let Some(first) = slice.first()
        && first.eq_ignore_ascii_case("this")
    {
        slice = &slice[1..];
    }
    if slice.len() < 2 || !slice[0].eq_ignore_ascii_case("set") {
        return None;
    }
    if slice
        .iter()
        .any(|t| t.eq_ignore_ascii_case("then") || t.eq_ignore_ascii_case("also"))
    {
        return None;
    }
    let path = NamespacePath::parse(&slice[1]).ok()?;
    if path.canonical != "system.clipboard.content" {
        return None;
    }
    let mut dry_run = false;
    let mut args = Vec::new();
    for tok in &slice[2..] {
        if tok.eq_ignore_ascii_case("--dry-run") || tok.eq_ignore_ascii_case("--dryrun") {
            dry_run = true;
        } else {
            args.push(tok.clone());
        }
    }
    Some((path, args, dry_run))
}

fn read_input_bytes(source: &str) -> io::Result<Vec<u8>> {
    if source == "-" {
        let mut buf = Vec::new();
        io::stdin().read_to_end(&mut buf)?;
        Ok(buf)
    } else {
        std::fs::read(source)
    }
}

/// Attempts smart MIME-agnostic blob input handling for `set system.clipboard`.
///
/// Returns `Some(Ok(resp))` or `Some(Err((msg, hint)))` when intercepted, or `None` to fall back
/// to normal `engine.execute_tokens(tokens)`.
fn try_execute_clipboard_set(
    engine: &S2Engine,
    tokens: &[String],
    opts: &CliOptions,
) -> Option<Result<S2Response, (String, Option<String>)>> {
    let (path, args, dry_run) = parse_clipboard_set_tokens(tokens)?;

    // Case 1: `--in <path>` or `args[0] == "-"` (stdin).
    if let Some(ref in_path) = opts.in_path {
        let bytes = match read_input_bytes(in_path) {
            Ok(b) => b,
            Err(err) => {
                return Some(Err((
                    format!("failed to read input `{in_path}`: {err}"),
                    Some(
                        "Verify the file exists and is readable, or pass `--in -` for stdin."
                            .into(),
                    ),
                )));
            }
        };
        let mime = args
            .first()
            .filter(|a| looks_like_mime(a))
            .cloned()
            .unwrap_or_else(|| infer_mime_from_path(in_path).to_owned());
        return Some(
            engine
                .execute_namespace_set_blob(&path, &[], &mime, &bytes, dry_run)
                .map_err(|e| (render::render_error(&e, opts.json, opts.compact), None)),
        );
    }

    if args.first().map(String::as_str) == Some("-") {
        let bytes = match read_input_bytes("-") {
            Ok(b) => b,
            Err(err) => {
                return Some(Err((
                    format!("failed to read stdin: {err}"),
                    Some("Pipe input via stdin, e.g. `cat img.png | s2 set clipboard.content - image/png`.".into()),
                )));
            }
        };
        let mime = args
            .get(1)
            .filter(|a| looks_like_mime(a))
            .cloned()
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        return Some(
            engine
                .execute_namespace_set_blob(&path, &[], &mime, &bytes, dry_run)
                .map_err(|e| (render::render_error(&e, opts.json, opts.compact), None)),
        );
    }

    // Case 2: No `--in`, and args is `[file_or_text]` or `[file_or_text, explicit_mime]`.
    if args.len() == 1 || args.len() == 2 {
        let first = &args[0];
        let explicit_mime = args.get(1).map(String::as_str);

        if explicit_mime.is_some_and(|m| m.eq_ignore_ascii_case("text/plain")) {
            return None;
        }

        if explicit_mime.is_some_and(|m| m.eq_ignore_ascii_case("text/uri-list")) {
            let uri = path_to_file_uri(first);
            return Some(
                engine
                    .execute_namespace_set_blob(
                        &path,
                        &[],
                        "text/uri-list",
                        uri.as_bytes(),
                        dry_run,
                    )
                    .map_err(|e| (render::render_error(&e, opts.json, opts.compact), None)),
            );
        }

        let is_file = Path::new(first).is_file();
        let should_read_file = is_file
            && match explicit_mime {
                None => is_auto_blob_file_extension(first),
                Some(_) => true,
            };

        if should_read_file {
            let bytes = match std::fs::read(first) {
                Ok(b) => b,
                Err(err) => {
                    return Some(Err((
                        format!("failed to read file `{first}`: {err}"),
                        Some("Verify the file exists and is readable.".into()),
                    )));
                }
            };
            let mime = explicit_mime
                .map(str::to_owned)
                .unwrap_or_else(|| infer_mime_from_path(first).to_owned());
            return Some(
                engine
                    .execute_namespace_set_blob(&path, &[], &mime, &bytes, dry_run)
                    .map_err(|e| (render::render_error(&e, opts.json, opts.compact), None)),
            );
        }
    }

    None
}

fn try_parse_describe_proto(tokens: &[String]) -> Option<String> {
    let mut slice = tokens;
    if let Some(first) = slice.first()
        && first.eq_ignore_ascii_case("this")
    {
        slice = &slice[1..];
    }
    if slice.len() < 3
        || !(slice[0].eq_ignore_ascii_case("describe") || slice[0].eq_ignore_ascii_case("schema"))
    {
        return None;
    }

    let target = &slice[1];
    let raw_fmt: &str = if slice.len() == 4
        && (slice[2].eq_ignore_ascii_case("as")
            || slice[2].eq_ignore_ascii_case("--as")
            || slice[2].eq_ignore_ascii_case("format"))
    {
        &slice[3]
    } else if slice.len() == 3 {
        let tok = slice[2].as_str();
        let (prefix, val) = tok.split_once('=')?;
        if prefix.eq_ignore_ascii_case("as")
            || prefix.eq_ignore_ascii_case("--as")
            || prefix.eq_ignore_ascii_case("format")
        {
            val
        } else {
            return None;
        }
    } else {
        return None;
    };

    if S2OutputFormat::parse(raw_fmt).ok() != Some(S2OutputFormat::Wire(WireFormat::ProtoSchema)) {
        return None;
    }

    let entity = if let Some(domain) = ResourcePath::resolve(target) {
        domain.name().to_owned()
    } else if let Ok(path) = NamespacePath::parse(target) {
        path.canonical
    } else {
        target.clone()
    };
    Some(entity)
}

fn wire_extension(fmt: WireFormat) -> &'static str {
    match fmt {
        WireFormat::Protobuf => "pb",
        WireFormat::Cbor => "cbor",
        WireFormat::CborSeq => "cborseq",
        WireFormat::Ndjson => "ndjson",
        WireFormat::Json => "json",
        WireFormat::ProtoSchema => "proto",
        WireFormat::Sse => "sse",
        WireFormat::MultipartMixedReplace => "mjpeg",
    }
}

pub(super) fn media_output_extension(fmt: S2OutputFormat) -> &'static str {
    match fmt {
        S2OutputFormat::TextPlain => "txt",
        S2OutputFormat::TextAnsi => "ans",
        S2OutputFormat::AudioWav => "wav",
        S2OutputFormat::AudioAac => "aac",
        S2OutputFormat::AudioMp3 => "mp3",
        S2OutputFormat::VideoMp4 => "mp4",
        S2OutputFormat::ImagePng => "png",
        S2OutputFormat::ImageJpeg => "jpg",
        S2OutputFormat::Wire(w) => wire_extension(w),
    }
}

pub(super) async fn execute_and_emit_with_tty<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    tokens: &[String],
    opts: CliOptions,
    stdout: &mut W,
    stderr: &mut E,
    stdout_is_tty: bool,
) -> ExitCode {
    if let Some(intercepted) = try_execute_clipboard_set(engine.as_ref(), tokens, &opts) {
        return match intercepted {
            Ok(resp) => {
                emit_response(engine, resp, None, &opts, stdout, stderr, stdout_is_tty).await
            }
            Err((msg, Some(hint))) => {
                let formatted =
                    render::render_cli_error(&msg, Some(&hint), opts.json, opts.compact);
                let _ = writeln!(stderr, "{formatted}");
                ExitCode::FAILURE
            }
            Err((already_rendered, None)) => {
                let _ = writeln!(stderr, "{already_rendered}");
                ExitCode::FAILURE
            }
        };
    }

    if let Some(entity) = try_parse_describe_proto(tokens) {
        return emit_proto_schema(engine.as_ref(), &entity, &opts, stdout, stderr);
    }

    #[cfg(feature = "history")]
    if let [head, tail @ ..] = tokens
        && head.eq_ignore_ascii_case("history")
    {
        return history_cli::execute_history(engine, tail, &opts, stdout, stderr, stdout_is_tty)
            .await;
    }

    let parsed = match parse_tokens(tokens) {
        Ok(cmd) => cmd,
        Err(err) => {
            let formatted = render::render_error(&err, opts.json, opts.compact);
            let _ = writeln!(stderr, "{formatted}");
            return ExitCode::FAILURE;
        }
    };

    let requested_format = match &parsed {
        S2Command::Query(dq) => {
            if dq.output_format == Some(S2OutputFormat::Wire(WireFormat::ProtoSchema)) {
                return emit_proto_schema(engine.as_ref(), dq.domain.name(), &opts, stdout, stderr);
            }
            dq.output_format
        }
        S2Command::NamespaceGet {
            path,
            output_format,
            ..
        } => {
            if *output_format == Some(S2OutputFormat::Wire(WireFormat::ProtoSchema)) {
                return emit_proto_schema(engine.as_ref(), &path.canonical, &opts, stdout, stderr);
            }
            *output_format
        }
        _ => None,
    };

    let response = match engine.execute_command(parsed).and_then(resolve_runtime) {
        Ok(resp) => resp,
        Err(err) => {
            let formatted = render::render_error(&err, opts.json, opts.compact);
            let _ = writeln!(stderr, "{formatted}");
            return ExitCode::FAILURE;
        }
    };

    emit_response(
        engine,
        response,
        requested_format,
        &opts,
        stdout,
        stderr,
        stdout_is_tty,
    )
    .await
}

fn contains_watch(resp: &S2Response) -> bool {
    match resp {
        S2Response::WatchRequired(_) => true,
        S2Response::Batch { results, .. } => results.iter().any(contains_watch),
        _ => false,
    }
}

pub(super) fn emit_proto_schema<W: Write, E: Write>(
    engine: &S2Engine,
    entity: &str,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    let schema = match engine.proto_schema(entity) {
        Ok(s) => s,
        Err(err) => {
            let formatted = render::render_error(&err, opts.json, opts.compact);
            let _ = writeln!(stderr, "{formatted}");
            return ExitCode::FAILURE;
        }
    };

    let mime = WireFormat::ProtoSchema.as_mime();
    if let Some(ref dest) = opts.out_path {
        return write_wire_file_receipt(
            dest,
            schema.as_bytes(),
            entity,
            mime,
            None,
            opts,
            stdout,
            stderr,
        );
    }

    write_raw_bytes(stdout, schema.as_bytes(), opts, stderr)
}

fn write_raw_bytes<W: Write, E: Write>(
    stdout: &mut W,
    payload: &[u8],
    opts: &CliOptions,
    stderr: &mut E,
) -> ExitCode {
    if let Err(err) = stdout.write_all(payload) {
        if err.kind() != ErrorKind::BrokenPipe {
            let formatted = render::render_cli_error(
                &format!("failed to write output to stdout: {err}"),
                None,
                opts.json,
                opts.compact,
            );
            let _ = writeln!(stderr, "{formatted}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }
    if let Err(err) = stdout.flush()
        && err.kind() != ErrorKind::BrokenPipe
    {
        let formatted = render::render_cli_error(
            &format!("failed to flush stdout: {err}"),
            None,
            opts.json,
            opts.compact,
        );
        let _ = writeln!(stderr, "{formatted}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

// The receipt uses the original payload metadata and independently captured output streams.
#[allow(clippy::too_many_arguments)]
fn write_wire_file_receipt<W: Write, E: Write>(
    dest: &str,
    payload: &[u8],
    entity: &str,
    mime: &str,
    rows: Option<usize>,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
) -> ExitCode {
    if let Err(err) = std::fs::write(dest, payload) {
        let formatted = render::render_cli_error(
            &format!("failed to write output to `{dest}`: {err}"),
            Some("Verify the destination directory exists and is writable."),
            opts.json,
            opts.compact,
        );
        let _ = writeln!(stderr, "{formatted}");
        return ExitCode::FAILURE;
    }

    let receipt = if opts.json {
        let mut obj = json!({
            "kind": "wire_written",
            "entity": entity,
            "mime": mime,
            "bytes": payload.len(),
            "path": dest,
        });
        if let Some(count) = rows
            && let Some(map) = obj.as_object_mut()
        {
            map.insert("rows".into(), json!(count));
        }
        obj.to_string()
    } else {
        format!("wrote {} B ({mime}) -> {dest}", payload.len())
    };
    let _ = write_and_flush(stdout, &receipt);
    ExitCode::SUCCESS
}

// The encoder needs typed rows and the original envelope for paged results.
#[allow(clippy::too_many_arguments)]
fn emit_query_wire_format<W: Write, E: Write>(
    engine: &S2Engine,
    response: &S2Response,
    domain: &str,
    rows: &[serde_json::Value],
    wire_fmt: WireFormat,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
    stdout_is_tty: bool,
) -> ExitCode {
    match wire_fmt {
        WireFormat::ProtoSchema => emit_proto_schema(engine, domain, opts, stdout, stderr),
        WireFormat::Json => {
            let rendered = render::render_json(response, opts.compact);
            if let Some(ref dest) = opts.out_path {
                let mut bytes = rendered.into_bytes();
                bytes.push(b'\n');
                return write_wire_file_receipt(
                    dest,
                    &bytes,
                    domain,
                    wire_fmt.as_mime(),
                    Some(rows.len()),
                    opts,
                    stdout,
                    stderr,
                );
            }
            let _ = write_and_flush(stdout, &rendered);
            ExitCode::SUCCESS
        }
        WireFormat::Ndjson | WireFormat::Sse => {
            let payload = match engine.encode_rows_for(domain, rows, wire_fmt) {
                Ok(bytes) => bytes,
                Err(err) => {
                    let formatted = render::render_error(&err, opts.json, opts.compact);
                    let _ = writeln!(stderr, "{formatted}");
                    return ExitCode::FAILURE;
                }
            };
            if let Some(ref dest) = opts.out_path {
                return write_wire_file_receipt(
                    dest,
                    &payload,
                    domain,
                    wire_fmt.as_mime(),
                    Some(rows.len()),
                    opts,
                    stdout,
                    stderr,
                );
            }
            write_raw_bytes(stdout, &payload, opts, stderr)
        }
        WireFormat::Cbor | WireFormat::CborSeq | WireFormat::Protobuf => {
            let payload = match engine.encode_rows_for(domain, rows, wire_fmt) {
                Ok(bytes) => bytes,
                Err(err) => {
                    let formatted = render::render_error(&err, opts.json, opts.compact);
                    let _ = writeln!(stderr, "{formatted}");
                    return ExitCode::FAILURE;
                }
            };
            let mime = wire_fmt.as_mime();
            if let Some(ref dest) = opts.out_path {
                return write_wire_file_receipt(
                    dest,
                    &payload,
                    domain,
                    mime,
                    Some(rows.len()),
                    opts,
                    stdout,
                    stderr,
                );
            }
            if opts.raw || !stdout_is_tty {
                return write_raw_bytes(stdout, &payload, opts, stderr);
            }

            let summary = if opts.json {
                json!({
                    "kind": "binary_wire_summary",
                    "entity": domain,
                    "mime": mime,
                    "rows": rows.len(),
                    "bytes": payload.len(),
                    "hint": format!(
                        "Pass --out {}.{} or --raw (or pipe stdout) to emit raw binary bytes.",
                        domain.replace('.', "_"),
                        wire_extension(wire_fmt)
                    ),
                })
                .to_string()
            } else {
                render::render_binary_wire_summary(
                    domain,
                    mime,
                    rows.len(),
                    payload.len(),
                    wire_extension(wire_fmt),
                )
            };
            let _ = write_and_flush(stdout, &summary);
            ExitCode::SUCCESS
        }
        WireFormat::MultipartMixedReplace => {
            let err = engine.encode_rows_for(domain, rows, wire_fmt).unwrap_err();
            let formatted = render::render_error(&err, opts.json, opts.compact);
            let _ = writeln!(stderr, "{formatted}");
            ExitCode::FAILURE
        }
    }
}

// Only after local policy authorized the read. Fetch a fixed read-only namespace,
// never forward a command, credentials, mutation or caller-controlled path.
fn resolve_runtime(response: S2Response) -> Result<S2Response, s2_engine::S2Error> {
    match response {
        S2Response::Batch { mode, results } => Ok(S2Response::Batch {
            mode,
            results: results
                .into_iter()
                .map(resolve_runtime)
                .collect::<Result<_, _>>()?,
        }),
        S2Response::NamespaceRead(ref r)
            if matches!(
                r.namespace.as_str(),
                "system.substrate" | "system.substrate.uptime"
            ) =>
        {
            let unavailable = || {
                s2_engine::S2Error::Adapter("Cannot confirm S² runtime on loopback port 7722. Check the managed service or query get substrate on its configured listener.".into())
            };
            let path = if r.namespace == "system.substrate" {
                "/api/v1/s2?c=get%20substrate"
            } else {
                "/api/v1/s2?c=get%20substrate.uptime"
            };
            let reply = s2_fleet::http_client::http_get_json::<S2Response>(
                "127.0.0.1",
                7722,
                path,
                std::time::Duration::from_secs(1),
                std::time::Duration::from_secs(3),
            )
            .map_err(|_| unavailable())?;
            match reply {
                S2Response::NamespaceRead(ref runtime) if runtime.namespace == r.namespace => {
                    Ok(reply)
                }
                _ => Err(unavailable()),
            }
        }
        other => Ok(other),
    }
}

pub(super) async fn emit_response<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    response: S2Response,
    requested_format: Option<S2OutputFormat>,
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
    stdout_is_tty: bool,
) -> ExitCode {
    match response {
        S2Response::WatchRequired(spec) => {
            stream_watch(engine, spec, opts, stdout, stderr, stdout_is_tty).await
        }
        S2Response::Batch { mode, results } if results.iter().any(contains_watch) => {
            let _ = mode;
            for step in results {
                match step {
                    S2Response::WatchRequired(spec) => {
                        let code =
                            stream_watch(engine, spec, opts, stdout, stderr, stdout_is_tty).await;
                        if code != ExitCode::SUCCESS {
                            return code;
                        }
                    }
                    other => {
                        let line = if opts.json {
                            // Keep stream NDJSON-compatible when mixing receipts with watch events.
                            render::render_json(&other, true)
                        } else {
                            render::render_response(&other)
                        };
                        let written = write_and_flush(stdout, &line);
                        if other.action_failed() {
                            return ExitCode::FAILURE;
                        }
                        if !written {
                            return ExitCode::SUCCESS;
                        }
                    }
                }
            }
            ExitCode::SUCCESS
        }
        S2Response::QueryResult {
            ref domain,
            ref rows,
            ..
        } if requested_format
            .and_then(S2OutputFormat::as_wire_format)
            .is_some() =>
        {
            let wire_fmt = requested_format
                .and_then(S2OutputFormat::as_wire_format)
                .expect("checked is_some");
            emit_query_wire_format(
                engine.as_ref(),
                &response,
                domain,
                rows,
                wire_fmt,
                opts,
                stdout,
                stderr,
                stdout_is_tty,
            )
        }
        S2Response::NamespaceRead(ref report)
            if (opts.out_path.is_some() || opts.raw)
                && matches!(report.value, NamespaceValue::Blob { .. }) =>
        {
            if let NamespaceValue::Blob {
                ref mime,
                ref text,
                ref raw_bytes,
                ..
            } = report.value
            {
                let payload: &[u8] = if !raw_bytes.is_empty() {
                    raw_bytes.as_slice()
                } else if let Some(t) = text.as_deref() {
                    t.as_bytes()
                } else {
                    &[]
                };

                if let Some(ref dest) = opts.out_path {
                    if let Err(err) = std::fs::write(dest, payload) {
                        let formatted = render::render_cli_error(
                            &format!("failed to write blob to `{dest}`: {err}"),
                            Some("Verify the destination directory exists and is writable."),
                            opts.json,
                            opts.compact,
                        );
                        let _ = writeln!(stderr, "{formatted}");
                        return ExitCode::FAILURE;
                    }
                    let receipt = if opts.json {
                        json!({
                            "kind": "blob_written",
                            "namespace": report.namespace,
                            "mime": mime,
                            "bytes": payload.len(),
                            "path": dest,
                        })
                        .to_string()
                    } else {
                        format!("wrote {} B ({mime}) -> {dest}", payload.len())
                    };
                    let _ = write_and_flush(stdout, &receipt);
                    return ExitCode::SUCCESS;
                }

                if opts.raw {
                    return write_raw_bytes(stdout, payload, opts, stderr);
                }
            }
            ExitCode::SUCCESS
        }
        other => {
            let rendered =
                if opts.json || requested_format == Some(S2OutputFormat::Wire(WireFormat::Json)) {
                    render::render_json(&other, opts.compact)
                } else {
                    render::render_response(&other)
                };
            let _ = write_and_flush(stdout, &rendered);
            if other.action_failed() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
    }
}
