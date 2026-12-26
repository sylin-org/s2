use super::*;

/// Expand shell-only syntax before decoding. The cached plan contains no caller grants.
pub(super) fn decode_with_s2_codec(
    entity: &str,
    schema: &'static Schema,
    tokens: &[String],
) -> Result<Arc<DecodedQuery>, S2Error> {
    let prepared = prepare_s2_query_string(entity, schema, tokens);
    s2_codec()
        .scoped("s2-shell", crate::codec::current_policy_epoch())
        .decode_for(entity, &prepared)
        .map_err(codec_err_to_s2)
}

fn prepare_s2_query_string(entity: &str, schema: &'static Schema, tokens: &[String]) -> String {
    let mut out: Vec<String> = Vec::with_capacity(tokens.len() + 8);
    let mut idx = 0usize;

    while idx < tokens.len() {
        let tok = &tokens[idx];
        let low = tok.to_ascii_lowercase();

        if low == "where" {
            idx += 1;
            let end = scan_clause_end(tokens, idx);
            out.push("where".into());
            out.extend(normalize_where_slice(entity, schema, &tokens[idx..end]));
            idx = end;
            continue;
        }

        // A bare child predicate ends at the next outer clause.
        if low == "having"
            && let Some(child) = tokens.get(idx + 1)
        {
            let (name, schema) = subcollection_schema(child);
            out.extend([tok.clone(), name.unwrap_or(child).to_string()]);
            idx += 2;
            let (start, end, next) = match tokens.get(idx).map(String::as_str) {
                Some("(") => {
                    let end = find_matching_close_paren(tokens, idx);
                    (idx + 1, end, end + 1)
                }
                Some(t) if t.eq_ignore_ascii_case("where") => {
                    let end = scan_clause_end(tokens, idx + 1);
                    (idx, end, end)
                }
                _ => continue,
            };
            let inner = &tokens[start..end];
            let nested = match name.zip(schema) {
                Some((name, schema)) => prepare_s2_query_string(name, schema, inner),
                None => inner.join(" "),
            };
            out.push(format!("({nested})"));
            idx = next;
            continue;
        }

        if matches!(low.as_str(), "orderby" | "order_by" | "sortby" | "sort_by") {
            out.push(tok.clone());
            idx += 1;
            // In first sort position count names a measure, never a terminal.
            if tokens
                .get(idx)
                .is_some_and(|t| t.eq_ignore_ascii_case("count"))
            {
                out.push(r#""count""#.into());
                idx += 1;
            }
            while idx < tokens.len() && !is_query_clause_keyword(&tokens[idx]) {
                let field = &tokens[idx];
                out.push(match field.to_ascii_lowercase().as_str() {
                    "ascending" => "asc".into(),
                    "descending" => "desc".into(),
                    _ => field.clone(),
                });
                idx += 1;
            }
            continue;
        }

        // Do not interpret a selected column such as width as a host option.
        if matches!(low.as_str(), "select" | "fields" | "group_by" | "groupby") {
            let end = scan_clause_end(tokens, idx + 1);
            out.extend_from_slice(&tokens[idx..end]);
            idx = end;
            continue;
        }

        let (key, inline) = tok
            .split_once('=')
            .map_or((tok.as_str(), None), |(k, v)| (k, Some(v)));
        if let Some(key) = normalize_kv_clause_name(&key.to_ascii_lowercase())
            && let Some(value) = inline.or_else(|| tokens.get(idx + 1).map(String::as_str))
        {
            let value = normalize_kv_clause_value(key, value);
            out.push(format!("{key}={}", format_codec_token(&value)));
            idx += if inline.is_some() { 1 } else { 2 };
            continue;
        }

        out.push(format_codec_token(tok));
        idx += 1;
    }

    out.join(" ")
}

pub(super) fn subcollection_schema(sub: &str) -> (Option<&'static str>, Option<&'static Schema>) {
    let target = match sub {
        "exports" => "system.device/k.exports",
        "dependencies" => "system.service/k.dependencies",
        "process.inventory" => "system.process.inventory",
        "socket.inventory" => "system.network.socket.inventory",
        _ => return (None, None),
    };
    (Some(target), namespace_collection_schema(target))
}

fn normalize_kv_clause_name(low: &str) -> Option<&'static str> {
    const KEYS: &[&str] = &[
        "width",
        "mode",
        "compression",
        "bins",
        "layout",
        "channels",
        "gain",
        "hw",
        "bitrate",
        "audio",
        "video",
        "loop",
    ];
    let key = low.strip_prefix("--").unwrap_or(low);
    KEYS.iter().copied().find(|k| *k == key)
}

fn normalize_kv_clause_value(clause: &str, raw: &str) -> String {
    match clause {
        "mode" => DisplayColorMode::parse_str(raw)
            .map(|m| m.as_str().to_owned())
            .unwrap_or_else(|_| raw.to_owned()),
        "compression" => DisplayCompression::parse_str(raw)
            .map(|c| c.as_str().to_owned())
            .unwrap_or_else(|_| raw.to_owned()),
        "layout" | "channels" => AudioChannelLayout::parse_str(raw)
            .map(|l| l.as_str().to_owned())
            .unwrap_or_else(|_| raw.to_owned()),
        #[cfg(feature = "media")]
        "hw" => HardwareAccel::parse_str(raw)
            .map(|h| h.as_str().to_owned())
            .unwrap_or_else(|_| raw.to_owned()),
        _ => raw.to_owned(),
    }
}

fn scan_clause_end(tokens: &[String], start: usize) -> usize {
    let mut end = start;
    let mut depth = 0usize;
    while end < tokens.len() {
        let tok = &tokens[end];
        if tok == "(" {
            depth += 1;
        } else if tok == ")" {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && is_query_clause_keyword(tok) {
            break;
        }
        end += 1;
    }
    end
}

fn find_matching_close_paren(tokens: &[String], open_idx: usize) -> usize {
    let mut depth = 0usize;
    for (i, tok) in tokens.iter().enumerate().skip(open_idx) {
        if tok == "(" {
            depth += 1;
        } else if tok == ")" {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        }
    }
    tokens.len()
}

fn normalize_where_slice(entity: &str, schema: &'static Schema, slice: &[String]) -> Vec<String> {
    // Expand quoted grouped expressions & split glued leading/trailing parens.
    let mut flat: Vec<String> = Vec::with_capacity(slice.len());
    for raw in slice {
        if (raw.starts_with('(') || raw.ends_with(')'))
            && raw.contains(char::is_whitespace)
            && !raw.contains('\\')
            && let Ok(sub) = tokenize_command_str(raw)
        {
            flat.extend(sub);
            continue;
        }
        let mut s = raw.as_str();
        while let Some(rest) = s.strip_prefix('(')
            && !rest.is_empty()
        {
            flat.push("(".into());
            s = rest;
        }
        let mut trailing_closes = 0usize;
        while s.ends_with(')') && s.len() > 1 {
            let opens = s.chars().filter(|&c| c == '(').count();
            let closes = s.chars().filter(|&c| c == ')').count();
            if closes > opens {
                s = &s[..s.len() - 1];
                trailing_closes += 1;
            } else {
                break;
            }
        }
        flat.push(s.to_owned());
        for _ in 0..trailing_closes {
            flat.push(")".into());
        }
    }

    // Rewrite only in operator position. A literal such as "has" stays a literal.
    let mut out = Vec::with_capacity(flat.len());
    let mut field = true;
    let mut operator = false;
    for (i, tok) in flat.iter().enumerate() {
        let low = tok.to_ascii_lowercase();
        let next = flat.get(i + 1).map(|s| s.to_ascii_lowercase());
        let token = match low.as_str() {
            "&&" => "and",
            "||" => "or",
            "!" => "not",
            "-eq" | "-ne" | "-gt" | "-ge" | "-lt" | "-le" if operator => &low[1..],
            "is" if operator && !matches!(next.as_deref(), Some("null" | "not")) => "=",
            "has" if operator => "contains",
            "isnot" if operator => "!=",
            "isnull" if operator => "is_null",
            "isnotnull" if operator => "is_not_null",
            "startswith" | "istartswith" if operator => "starts_with",
            "endswith" | "iendswith" if operator => "ends_with",
            _ => tok,
        };
        let boundary = matches!(low.as_str(), "and" | "or" | "not" | "(" | "&&" | "||" | "!");
        let bare = field
            && !boundary
            && matches!(
                next.as_deref(),
                None | Some("and" | "or" | "&&" | "||" | ")")
            );
        if bare
            && !tok.contains(['=', '<', '>', '~'])
            && let Ok((_, col)) = resolve_schema_column(schema, entity, tok)
            && col.ty == ColType::Bool
        {
            out.push(format!("{tok}=true"));
        } else if field
            && (needs_quotes(token) || token.contains([',', '(', ')']))
            && let Some(pos) = token.find(['=', '<', '>', '~'])
        {
            // The shell strips quotes from inline values containing spaces.
            let pos = pos + 1 + usize::from(token[pos + 1..].starts_with(['=', '>']));
            out.push(format!("{}{}", &token[..pos], quote_literal(&token[pos..])));
        } else {
            out.push(format_codec_token(token));
        }
        operator = field && !boundary;
        field = boundary;
    }
    out
}

fn needs_quotes(tok: &str) -> bool {
    tok.is_empty()
        || tok
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '\''))
}

fn quote_literal(tok: &str) -> String {
    let escaped = tok.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn format_codec_token(tok: &str) -> String {
    if needs_quotes(tok) || (tok.len() > 1 && tok.contains(['(', ')'])) {
        quote_literal(tok)
    } else {
        tok.to_owned()
    }
}

pub(super) fn is_query_clause_keyword(tok: &str) -> bool {
    let low = tok.to_ascii_lowercase();
    if let Some((lhs, _)) = low.split_once('=')
        && normalize_kv_clause_name(lhs).is_some()
    {
        return true;
    }
    matches!(
        low.as_str(),
        "where"
            | "groupby"
            | "group_by"
            | "aggregate"
            | "per_group"
            | "page"
            | "cursor"
            | "having"
            | "without"
            | "orderby"
            | "order_by"
            | "sortby"
            | "sort_by"
            | "distinct"
            | "skip"
            | "offset"
            | "take"
            | "limit"
            | "top"
            | "select"
            | "fields"
            | "count"
            | "exists"
            | "details"
            | "--details"
            | "as"
            | "--as"
            | "format"
            | "within"
            | "--within"
            | "timeout"
            | "for"
            | "every"
            | "--every"
            | "interval"
            | "--no-initial"
            | "no-initial"
            | "no_initial"
            | "--changes-only"
            | "changes-only"
            | "changes_only"
    ) || (low.starts_with("--") && normalize_kv_clause_name(&low).is_some())
}

pub(super) fn is_watch_clause_keyword(tok: &str) -> bool {
    matches!(
        tok.to_ascii_lowercase().as_str(),
        "where"
            | "select"
            | "fields"
            | "take"
            | "limit"
            | "top"
            | "within"
            | "--within"
            | "timeout"
            | "for"
            | "every"
            | "--every"
            | "interval"
            | "as"
            | "--as"
            | "format"
            | "--no-initial"
            | "no-initial"
            | "no_initial"
            | "--changes-only"
            | "changes-only"
            | "changes_only"
    )
}

// ============================================================================
// Schema Column Resolution (Aliases + Unambiguous Leaf Suffixes)
// ============================================================================

/// Resolves a user field name against `schema`:
/// 1. `pid` -> `id` on `processes`; `target` -> `target_id` & `service` -> `service_id` on `services.dependencies`
/// 2. Exact case-insensitive dot-path match (e.g. `port.connector`)
/// 3. Unambiguous leaf suffix match (e.g. `connector` -> `port.connector`, `bottlenecked` -> `bus.bottlenecked`)
pub fn resolve_schema_column(
    schema: &'static Schema,
    domain: &str,
    raw_field: &str,
) -> Result<(String, &'static ColumnDef), S2Error> {
    let trimmed = raw_field.trim();
    if trimmed.is_empty() {
        return Err(S2Error::Query {
            domain: domain.to_owned(),
            message: "empty field name".into(),
            hint: format!("Valid fields for `{domain}`: {}", valid_fields_hint(schema)),
        });
    }

    let entity = domain;
    let candidate = crate::codec::COLUMN_ALIASES
        .iter()
        .find(|(name, alias, _)| entity == *name && alias.eq_ignore_ascii_case(trimmed))
        .map_or(trimmed, |&(_, _, field)| field);

    // 1. Exact path match
    for col in &schema.columns {
        let full = col.path.join(".");
        if full.eq_ignore_ascii_case(candidate) {
            return Ok((full, col));
        }
    }

    // 2. Unambiguous leaf suffix match
    let mut leaf_matches: Vec<(String, &'static ColumnDef)> = Vec::new();
    for col in &schema.columns {
        if col
            .path
            .last()
            .is_some_and(|leaf| leaf.eq_ignore_ascii_case(candidate))
        {
            leaf_matches.push((col.path.join("."), col));
        }
    }

    match leaf_matches.len() {
        1 => Ok(leaf_matches.pop().unwrap()),
        n if n > 1 => {
            let options = leaf_matches
                .iter()
                .map(|(p, _)| p.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Err(S2Error::Query {
                domain: domain.to_owned(),
                message: format!("ambiguous field `{trimmed}`"),
                hint: format!("Use a full path: {options}"),
            })
        }
        _ => Err(S2Error::Query {
            domain: domain.to_owned(),
            message: format!("unknown field `{trimmed}`"),
            hint: format!("Valid fields for `{domain}`: {}", valid_fields_hint(schema)),
        }),
    }
}
