//! Namespace paths, reads, mutations and their typed query clauses.

use super::*;

pub(super) fn parse_namespace_path(raw: &str) -> Result<NamespacePath, S2Error> {
    NamespacePath::parse(raw).map_err(|message| S2Error::Parse {
        message,
        hint: Catalog::suggest_removed(raw)
            .map(|h| format!("Did you mean '{h}'?"))
            .unwrap_or_else(|| "Use `s2 describe` to list resources.".into()),
    })
}

pub(super) fn parse_namespace_get(tail: &[String]) -> Result<S2Command, S2Error> {
    let Some(raw_ns) = tail.first() else {
        return Err(S2Error::Parse {
            message: "`get` requires a capability namespace path".into(),
            hint:
                "Try `s2 get audio.playback.volume`, `s2 get clock`, or `s2 capability.inventory`."
                    .into(),
        });
    };
    let path = parse_namespace_path(raw_ns)?;
    parse_namespace_get_tail(path, &tail[1..])
}

pub(super) fn parse_namespace_get_tail(
    path: NamespacePath,
    tail: &[String],
) -> Result<S2Command, S2Error> {
    let node = Catalog::resolve(&path).expect("validated target");
    if path.item_key.is_none() {
        let id = ResourcePath::resolve(node.path).unwrap();
        if node.shape == Shape::Inventory {
            return parse_domain_query(id, tail).map(S2Command::Query);
        }
        if node.shape == Shape::Root
            && let Some(list) = Catalog::lookup(&format!("{}.inventory", node.path))
            && let Some(schema) = list.schema
        {
            for pair in tail
                .windows(2)
                .filter(|p| p[0].eq_ignore_ascii_case("where"))
            {
                let field = pair[1]
                    .split(['=', '<', '>', '!'])
                    .next()
                    .unwrap_or_default();
                if schema().columns.iter().any(|c| c.path == [field])
                    && !node
                        .schema
                        .is_some_and(|f| f().columns.iter().any(|c| c.path == [field]))
                {
                    return Err(S2Error::Parse {
                        message: format!("unknown field '{field}' on {}", node.path),
                        hint: format!(
                            "did you mean '{} {}'?",
                            list.path.trim_start_matches("system."),
                            join_shell_tokens(tail)
                        ),
                    });
                }
            }
        }
    }
    // Display capture/preview reads delegate options & `as <format>` through `s2_codec()`.
    if let Some((_, is_preview)) = resolve_display_watch_target(&path) {
        let mut opts = if is_preview {
            DisplayCaptureOptions::preview()
        } else {
            DisplayCaptureOptions::default()
        };

        // Support optional positional shorthand (`get display.capture 320 gray`) before codec decode.
        let mut folded = Vec::with_capacity(tail.len());
        let mut set_width = false;
        let mut set_mode = false;
        let mut idx = 0usize;
        while idx < tail.len() {
            let tok = &tail[idx];
            let low = tok.to_ascii_lowercase();
            if matches!(
                low.as_str(),
                "as" | "--as"
                    | "format"
                    | "width"
                    | "--width"
                    | "mode"
                    | "--mode"
                    | "compression"
                    | "--compression"
            ) {
                folded.push(tok.clone());
                if let Some(val) = tail.get(idx + 1) {
                    if matches!(low.as_str(), "width" | "--width") {
                        set_width = true;
                    } else if matches!(low.as_str(), "mode" | "--mode") {
                        set_mode = true;
                    }
                    folded.push(val.clone());
                    idx += 2;
                } else {
                    idx += 1;
                }
            } else if low.starts_with("width=") || low.starts_with("--width=") {
                set_width = true;
                folded.push(tok.clone());
                idx += 1;
            } else if low.starts_with("mode=") || low.starts_with("--mode=") {
                set_mode = true;
                folded.push(tok.clone());
                idx += 1;
            } else if !is_preview && !set_width && tok.chars().all(|c| c.is_ascii_digit()) {
                folded.push(format!("width={tok}"));
                set_width = true;
                idx += 1;
            } else if !set_mode && DisplayColorMode::parse_str(tok).is_ok() {
                let canonical = DisplayColorMode::parse_str(tok).unwrap().as_str();
                folded.push(format!("mode={canonical}"));
                set_mode = true;
                idx += 1;
            } else {
                folded.push(tok.clone());
                idx += 1;
            }
        }

        let decoded = decode_with_s2_codec(node.path, DisplayPreviewFrame::schema(), &folded)?;
        if let Some(raw_w) = decoded.clauses.value("width") {
            opts.width = Some(parse_display_width_value(raw_w)?);
        }
        if let Some(raw_m) = decoded.clauses.value("mode") {
            opts.mode = parse_display_mode_value(raw_m)?;
        }
        if let Some(raw_c) = decoded.clauses.value("compression") {
            opts.compression = parse_display_compression_value(raw_c)?;
        }
        let output_format = parse_as_clause(&decoded)?;
        reject_disallowed_clauses(&decoded, &["details", "width", "mode", "compression", "as"])?;

        return Ok(S2Command::NamespaceGet {
            path,
            mime_hint: None,
            query: None,
            details: decoded.clauses.has_flag("details"),
            capture_opts: Some(opts),
            output_format,
        });
    }

    if tail.is_empty() || (tail == ["--details"] && node.shape == Shape::Root) {
        return Ok(S2Command::NamespaceGet {
            path,
            mime_hint: None,
            query: None,
            details: !tail.is_empty(),
            capture_opts: None,
            output_format: None,
        });
    }

    if (path.item_key.is_none() || node.shape == Shape::Table)
        && let Some(schema) = node.schema
    {
        let (query, details, output_format) =
            parse_schema_query_clauses(node.path, schema(), tail)?;
        return Ok(S2Command::NamespaceGet {
            path,
            mime_hint: None,
            query: Some(query),
            details,
            capture_opts: None,
            output_format,
        });
    }
    let mut details = false;
    let mut mime_hint: Option<String> = None;
    let mut output_format: Option<S2OutputFormat> = None;
    let mut idx = 0usize;

    while idx < tail.len() {
        let tok = &tail[idx];
        let low = tok.to_ascii_lowercase();
        if matches!(low.as_str(), "details" | "--details") {
            details = true;
            idx += 1;
        } else if matches!(low.as_str(), "as" | "--as" | "format") {
            idx += 1;
            let val = tail.get(idx).ok_or_else(|| S2Error::Parse {
                message: format!("`{tok}` requires an output format or MIME type"),
                hint: "Example: `s2 get clipboard.content as image/png` or `as json`.".into(),
            })?;
            let fmt = S2OutputFormat::parse(val)?;
            output_format = Some(fmt);
            if mime_hint.is_none()
                && matches!(
                    fmt,
                    S2OutputFormat::ImagePng
                        | S2OutputFormat::ImageJpeg
                        | S2OutputFormat::TextPlain
                        | S2OutputFormat::TextAnsi
                )
            {
                mime_hint = Some(fmt.as_mime().to_owned());
            }
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("as=")
            .or_else(|| tok.strip_prefix("--as="))
            .or_else(|| tok.strip_prefix("format="))
        {
            let fmt = S2OutputFormat::parse(val)?;
            output_format = Some(fmt);
            if mime_hint.is_none()
                && matches!(
                    fmt,
                    S2OutputFormat::ImagePng
                        | S2OutputFormat::ImageJpeg
                        | S2OutputFormat::TextPlain
                        | S2OutputFormat::TextAnsi
                )
            {
                mime_hint = Some(fmt.as_mime().to_owned());
            }
            idx += 1;
        } else if low == "--mime" {
            idx += 1;
            let val = tail.get(idx).ok_or_else(|| S2Error::Parse {
                message: "`--mime` requires a media type value".into(),
                hint: "Example: `s2 get clipboard.content --mime image/png`.".into(),
            })?;
            mime_hint = Some(val.clone());
            idx += 1;
        } else if let Some(val) = tok
            .strip_prefix("--mime=")
            .or_else(|| tok.strip_prefix("mime="))
        {
            if val.trim().is_empty() {
                return Err(S2Error::Parse {
                    message: "empty MIME hint value".into(),
                    hint: "Example: `s2 get clipboard.content image/png`.".into(),
                });
            }
            mime_hint = Some(val.trim().to_owned());
            idx += 1;
        } else if matches!(path.canonical.as_str(), "system.clipboard.content")
            && mime_hint.is_none()
            && !tok.starts_with('-')
        {
            mime_hint = Some(tok.clone());
            idx += 1;
        } else {
            return Err(S2Error::Parse {
                message: format!("unexpected token `{tok}` for `get {}`", path.canonical),
                hint: format!("Inspect usage with `s2 describe {}`.", path.canonical),
            });
        }
    }

    if mime_hint.is_some() && path.canonical == "system.clipboard" {
        return Err(S2Error::Parse {
            message: "Clipboard status has no MIME payload".into(),
            hint: "Use `s2 get clipboard.content` with the requested MIME type.".into(),
        });
    }
    Ok(S2Command::NamespaceGet {
        path,
        mime_hint,
        query: None,
        details,
        capture_opts: None,
        output_format,
    })
}

pub(super) fn parse_namespace_set(tail: &[String]) -> Result<S2Command, S2Error> {
    let Some(raw_ns) = tail.first() else {
        return Err(S2Error::Parse {
            message: "`set` requires a capability namespace path and value".into(),
            hint: "Example: `s2 set audio.playback.volume 0.5` or `s2 set appearance.theme dark`."
                .into(),
        });
    };
    let path = parse_namespace_path(raw_ns)?;
    let mut dry_run = false;
    let mut args = Vec::new();
    for tok in &tail[1..] {
        if is_dry_run_flag(tok) {
            dry_run = true;
        } else {
            args.push(tok.clone());
        }
    }
    if args.is_empty() {
        return Err(S2Error::Parse {
            message: format!(
                "`set {}` requires at least one value argument",
                path.canonical
            ),
            hint: format!("Inspect parameters with `s2 describe {}`.", path.canonical),
        });
    }
    dry_run = commit_preview(&path, s2_spec::PolicyVerb::Write, &args, dry_run)?;
    Ok(S2Command::NamespaceSet {
        path,
        args,
        dry_run,
    })
}

pub(super) fn parse_namespace_run(tail: &[String]) -> Result<S2Command, S2Error> {
    let Some(raw_ns) = tail.first() else {
        return Err(S2Error::Parse {
            message: "`run` requires an executable capability action path".into(),
            hint: "Example: `s2 run clock.sync ntp.service.org --dry-run` or `s2 run clipboard.clear`.".into(),
        });
    };
    let path = parse_namespace_path(raw_ns)?;
    let mut dry_run = false;
    let mut args = Vec::new();
    for tok in &tail[1..] {
        if is_dry_run_flag(tok) {
            dry_run = true;
        } else {
            args.push(tok.clone());
        }
    }
    dry_run = commit_preview(&path, s2_spec::PolicyVerb::Run, &args, dry_run)?;
    Ok(S2Command::NamespaceRun {
        path,
        args,
        dry_run,
    })
}

fn commit_preview(
    path: &NamespacePath,
    verb: s2_spec::PolicyVerb,
    args: &[String],
    dry: bool,
) -> Result<bool, S2Error> {
    if !Catalog::resolve(path).is_some_and(|n| n.requires_apply(verb, args)) {
        return Ok(dry);
    }
    let apply = args.iter().any(|s| s == "--apply");
    if dry && apply {
        return Err(S2Error::Parse {
            message: "Choose either preview or --apply".into(),
            hint: format!("s2 describe {}", path.canonical),
        });
    }
    Ok(!apply)
}

fn parse_schema_query_clauses(
    entity: &str,
    schema: &'static Schema,
    tokens: &[String],
) -> Result<(WireQuery, bool, Option<S2OutputFormat>), S2Error> {
    let decoded = decode_with_s2_codec(entity, schema, tokens)?;
    reject_disallowed_clauses(&decoded, &["details", "as"])?;
    let output_format = parse_as_clause(&decoded)?;
    Ok((
        decoded.query.clone(),
        decoded.clauses.has_flag("details"),
        output_format,
    ))
}
