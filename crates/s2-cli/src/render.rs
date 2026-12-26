use s2_engine::{
    AskResponse, BatchMode, FleetHostFailure, FleetHostResponse, HelpGuide, PipelineSource,
    S2Error, S2Response, WatchSpec, namespace_collection_schema, schema_for_domain,
};
use s2_spec::{
    AnomalyFinding, AnomalySeverity, AudioDirection, CanonicalDomain, CardHealth, ConsoleDiffEvent,
    CoverageState, DoctorReport, DomainDescriptor, ExplainReport, FleetAggregation,
    FleetOrderScope, FleetPeerOutcome, FleetPeerStatus, HostDiff, HostSnapshot, MachineCard,
    MutationReceipt, NamespaceDescriptor, NamespaceReadReport, NamespaceReceipt, NamespaceValue,
    ReceiptOutcome, S2StreamEvent, SetupCategory, SetupItemStatus, SetupReport, SubstrateOverview,
    ThisRollup, WorkloadRecommendationReport,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

/// Renders any [`S2Response`] into a clean, token-dense plain-text view (zero ANSI escapes).
pub fn render_response(resp: &S2Response) -> String {
    match resp {
        S2Response::Help(guide) => render_help(guide),
        S2Response::DescribeOverview(ov) => render_describe_overview(ov),
        S2Response::DescribeDomain(desc) => render_describe_domain(desc),
        S2Response::DescribeNamespace(desc) => render_describe_namespace(desc),
        S2Response::Ask(ask) => render_ask(ask),
        S2Response::HostRollup(rollup) => render_host_rollup(rollup),
        S2Response::Card(card) => render_card(card),
        S2Response::Doctor(report) => render_doctor(report),
        S2Response::Setup(report) => render_setup(report),
        S2Response::Explain(report) => render_explain(report),
        S2Response::Snapshot { snapshot, saved_to } => {
            render_snapshot(snapshot, saved_to.as_deref())
        }
        S2Response::Diff(diff) => render_diff(diff),
        S2Response::FleetResult {
            target,
            scope,
            queried_hosts,
            skipped_hosts,
            failures,
            results,
            peer_outcomes,
            aggregation,
        } => render_fleet_result(
            target,
            *scope,
            queried_hosts,
            skipped_hosts,
            failures,
            results,
            peer_outcomes,
            aggregation.as_ref(),
        ),
        S2Response::WorkloadRecommendation(report) => render_workload_recommendation(report),
        S2Response::QueryResult {
            domain,
            archetype,
            count,
            total_unfiltered,
            rows,
            details,
            applied_wire_query,
            evidence,
        } => {
            let mut result=render_query_result(
            domain,
            archetype,
            *count,
            *total_unfiltered,
            rows,
            *details || applied_wire_query.aggregate.is_some() || applied_wire_query.group_by.is_some(),
            applied_wire_query.select.as_deref(),
        );
            if let Some(e)=evidence {
                result.push_str(&format!("\nevidence  {} · {} confidence · {} · {} ms UTC",e.basis,e.confidence,e.source,e.observed_at_ms));
                if let Some(g)=&e.gap {
                    result.push_str(&format!("\ngap  {} · {}",g.code,g.explanation));
                    if let Some(next)=&g.remediation {result.push_str(&format!("\noptional  {next}"));}
                }
                if let Some(last)=&e.last_known {result.push_str(&format!("\nprevious  {} · {} · {} ms UTC",last.state,last.source,last.observed_at_ms));}
            }
            result
        },
        S2Response::QueryPage {
            domain, archetype, total_unfiltered, rows, details,
            next_cursor, has_more, applied_wire_query,
        } => {
            let mut out = render_query_result(
                domain, archetype, rows.len(), *total_unfiltered, rows, *details,
                applied_wire_query.select.as_deref(),
            );
            let _ = write!(out, "\nhas_more: {has_more}");
            if let Some(cursor) = next_cursor {
                let _ = write!(out, "\nnext_cursor: {cursor}");
            }
            out
        }
        S2Response::ScalarCount { domain, count } => format!("COUNT ({domain}): {count}"),
        S2Response::ScalarExists { domain, exists } => format!("EXISTS ({domain}): {exists}"),
        S2Response::Mutation(receipt) => render_mutation(receipt),
        S2Response::NamespaceRead(report) => render_namespace_read(report),
        S2Response::NamespaceReceipt(receipt) => render_namespace_receipt(receipt),
        S2Response::Batch { mode, results } => render_batch(*mode, results),
        S2Response::WatchRequired(spec) => render_watch_summary(spec),
    }
}

/// Serializes any [`S2Response`] to deterministic pretty or compact JSON.
pub fn render_json(resp: &S2Response, compact: bool) -> String {
    if compact {
        serde_json::to_string(resp).unwrap_or_else(|e| json!({"error": e.to_string()}).to_string())
    } else {
        serde_json::to_string_pretty(resp)
            .unwrap_or_else(|e| json!({"error": e.to_string()}).to_string())
    }
}

/// Serializes a single [`S2StreamEvent`] as 1-line NDJSON.
pub fn render_stream_event_ndjson(event: &S2StreamEvent) -> String {
    serde_json::to_string(event).unwrap_or_else(|e| json!({"error": e.to_string()}).to_string())
}

/// Serializes a single [`ConsoleDiffEvent`] as 1-line NDJSON.
pub fn render_console_diff_ndjson(diff: &ConsoleDiffEvent) -> String {
    serde_json::to_string(diff).unwrap_or_else(|e| json!({"error": e.to_string()}).to_string())
}

/// Formats a [`ConsoleDiffEvent`] into crisp, readable diff lines for CLI watch stdout.
pub fn render_console_diff_human(diff: &ConsoleDiffEvent) -> String {
    let mut out = String::new();
    let mode = if diff.full { "full" } else { "diff" };
    let _ = writeln!(
        out,
        "[seq={}] CONSOLE: {} ({}x{}, cursor={},{}, {mode}, {} line{})",
        diff.seq,
        diff.id,
        diff.cols,
        diff.rows,
        diff.cursor_x,
        diff.cursor_y,
        diff.changed_lines.len(),
        if diff.changed_lines.len() == 1 { "" } else { "s" }
    );
    for change in &diff.changed_lines {
        let display_line = if !change.ansi.is_empty() {
            change.ansi.as_str()
        } else {
            change.text.as_str()
        };
        let _ = writeln!(out, "  {:02} | {display_line}", change.row);
    }
    trim_trailing_newline(out)
}

/// Formats an [`S2Error`] for stderr output (either plain text or structured JSON).
pub fn render_error(err: &S2Error, as_json: bool, compact: bool) -> String {
    if as_json {
        let payload = match err {
            S2Error::Parse { message, hint } => json!({
                "error": message,
                "kind": "parse",
                "hint": hint,
            }),
            S2Error::Query {
                domain,
                message,
                hint,
            } => json!({
                "error": format!("query error on `{domain}`: {message}"),
                "kind": "query",
                "domain": domain,
                "hint": hint,
            }),
            S2Error::UnknownDomain { requested } => json!({
                "error": format!("unknown domain `{requested}`"),
                "kind": "unknown_domain",
                "requested": requested,
                "hint": "Run `s2 describe` to list all domains and aliases.",
            }),
            S2Error::NotFound { domain, id } => json!({
                "error": format!("entity `{id}` not found in domain `{domain}`"),
                "kind": "not_found",
                "domain": domain,
                "id": id,
                "hint": format!("List entities with `s2 {domain}` or inspect schema with `s2 describe {domain}`."),
            }),
            S2Error::CapabilityUnavailable {
                namespace,
                host,
                reason,
                siblings,
            } => json!({
                "error": format!("capability `{namespace}` is unavailable on `{host}`: {reason}"),
                "kind": "capability_unavailable",
                "namespace": namespace,
                "host": host,
                "reason": reason,
                "siblings": siblings,
                "hint": if siblings.is_empty() {
                    "Run `s2 capabilities` to list active host capabilities.".to_owned()
                } else {
                    format!(
                        "Available siblings: {}. Inspect one with `s2 describe {}` or run `s2 capabilities`.",
                        siblings.join(", "),
                        siblings[0]
                    )
                },
            }),
            S2Error::PolicyDenied(denial) => json!({
                "error": denial.message,
                "kind": "policy_denied",
                "namespace": denial.namespace,
                "verb": denial.verb,
                "required_ring": denial.required_ring,
                "caller_ring": denial.caller_ring,
                "hint": denial.hint,
            }),
            S2Error::Adapter(msg) => json!({
                "error": msg,
                "kind": "adapter",
            }),
        };
        if compact {
            payload.to_string()
        } else {
            serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string())
        }
    } else {
        match err {
            S2Error::Parse { message, hint } => format!("error: {message}\nhint : {hint}"),
            S2Error::Query {
                domain,
                message,
                hint,
            } => format!("error: query on `{domain}`: {message}\nhint : {hint}"),
            S2Error::UnknownDomain { requested } => format!(
                "error: unknown domain `{requested}`\nhint : run `s2 describe` to see available domains and aliases"
            ),
            S2Error::NotFound { domain, id } => format!(
                "error: entity `{id}` not found in domain `{domain}`\nhint : run `s2 {domain}` to list available entities"
            ),
            S2Error::CapabilityUnavailable {
                namespace,
                host,
                reason,
                siblings,
            } => {
                if siblings.is_empty() {
                    format!(
                        "error: capability `{namespace}` unavailable on `{host}`: {reason}\n\
                         hint : run `s2 capabilities` to list active host capabilities or `s2 describe` for domains"
                    )
                } else {
                    let first = &siblings[0];
                    format!(
                        "error: capability `{namespace}` unavailable on `{host}`: {reason}\n\
                         available siblings: {}\n\
                         hint : inspect a sibling with `s2 describe {first}` or run `s2 capabilities`",
                        siblings.join(", ")
                    )
                }
            }
            S2Error::PolicyDenied(denial) => format!(
                "error: policy denied `{}` on `{}`: {} (required: {}, caller: {})\nhint : {}",
                denial.verb,
                denial.namespace,
                denial.message,
                denial.required_ring,
                denial.caller_ring,
                denial.hint
            ),
            S2Error::Adapter(msg) => format!("error: {msg}"),
        }
    }
}

/// Formats a CLI-level argument or server startup error for stderr.
pub fn render_cli_error(message: &str, hint: Option<&str>, as_json: bool, compact: bool) -> String {
    if as_json {
        let payload = match hint {
            Some(h) => json!({ "error": message, "kind": "cli", "hint": h }),
            None => json!({ "error": message, "kind": "cli" }),
        };
        if compact {
            payload.to_string()
        } else {
            serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string())
        }
    } else {
        match hint {
            Some(h) => format!("error: {message}\nhint : {h}"),
            None => format!("error: {message}"),
        }
    }
}

// ============================================================================
// Discovery & Orientation Renderers
// ============================================================================

fn render_help(guide: &HelpGuide) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{} -- {}", guide.name, guide.summary);
    out.push('\n');

    let _ = writeln!(out, "DISCOVERY (cold, zero hardware I/O):");
    let _ = writeln!(out, "  s2 this                        1-turn host triage card (OS, CPU, RAM, VRAM, anomalies)");
    let _ = writeln!(out, "  s2 card                        Pull-out hardware & capability spec tag (mDNS card)");
    let _ = writeln!(out, "  s2 doctor                      Cross-domain policy & bottleneck anomaly audit");
    let _ = writeln!(out, "  s2 describe                    List all domains, archetypes, capabilities & verbs");
    let _ = writeln!(out, "  s2 describe <domain>           Typed fields, enum variants, verbs & examples");
    let _ = writeln!(out, "  s2 ask \"<intent>\"              Resolve natural-language goal to CLI & Web commands");
    out.push('\n');

    let _ = writeln!(out, "QUERY GRAMMAR:");
    let _ = writeln!(
        out,
        "  s2 [this|lan/<host>] <domain> [key] [having <subcol>] [where <field> <op> <val> [and|or ...]]"
    );
    let _ = writeln!(
        out,
        "          [orderby <f> [asc|desc]] [skip <n>] [take <n>] [select <f1,f2>] [count|exists] [details] [as <fmt>]"
    );
    let _ = writeln!(out, "  domains   : {}", guide.domains.join(", "));
    let _ = writeln!(
        out,
        "  relations : having exports (devices) | having dependencies (services) | having pools (memory)"
    );
    let _ = writeln!(
        out,
        "  operators : eq/=  ne  gt  ge  lt  le  in  contains  startswith  endswith  ieq  isnull  isnotnull  and  or  not"
    );
    out.push('\n');

    let _ = writeln!(out, "BATCHING, MUTATIONS, FLEET, DRIFT & WATCH:");
    let _ = writeln!(
        out,
        "  batch     : then (sequential / mutate-then-watch) | also (concurrent scatter-gather)"
    );
    let _ = writeln!(
        out,
        "  mutate    : s2 service <id> start|stop|restart|enable|disable [--dry-run]"
    );
    let _ = writeln!(
        out,
        "  fleet     : s2 lan cards | s2 lan/all doctor | s2 lan/<host> <cmd>"
    );
    let _ = writeln!(
        out,
        "  drift     : s2 snapshot [path] | s2 diff <path>"
    );
    let _ = writeln!(
        out,
        "  watch     : s2 watch <domain> [key] [where ...] [take <n>] [within <dur>] [every <dur>] [--changes-only|--no-initial]"
    );
    let _ = writeln!(
        out,
        "  pipelines : s2 watch <src1> [+ <src2> ...] [take <n>] [within <dur>] as wav|aac|mp3|mp4|mjpeg [--out <file>]"
    );
    out.push('\n');

    let _ = writeln!(out, "WEB SERVER & OUTPUT FLAGS:");
    let _ = writeln!(
        out,
        "  web       : s2 serve [--bind 0.0.0.0:7722] [--read-only] [--no-mdns]"
    );
    let _ = writeln!(
        out,
        "  mcp       : s2 mcp  (2-tool stdio JSON-RPC 2.0 server: s2_discover, s2_exec)"
    );
    let _ = writeln!(
        out,
        "  flags     : --json (deterministic JSON / NDJSON), --compact (single-line JSON), --in <path>, --out <path>, --raw"
    );
    let _ = writeln!(
        out,
        "  formats   : as json | ndjson | cbor | cbor-seq | protobuf | proto | multipart/x-mixed-replace (mjpeg) | image/jpeg | image/png | wav | aac | mp3 | mp4"
    );

    if !guide.examples.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "EXAMPLES:");
        for ex in &guide.examples {
            let _ = writeln!(out, "  {ex}");
        }
        if !guide.examples.iter().any(|e| e.contains(" also ")) {
            let _ = writeln!(out, "  s2 memory also storage");
        }
        if !guide.examples.iter().any(|e| e.contains(" as wav")) {
            let _ = writeln!(out, "  s2 watch audio as wav --out clip.wav");
        }
        if !guide.examples.iter().any(|e| e.contains(" as mp4")) {
            let _ = writeln!(out, "  s2 watch screen.capture + audio as mp4 --out clip.mp4");
        }
    }

    trim_trailing_newline(out)
}

fn render_describe_overview(ov: &SubstrateOverview) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "S2 SUBSTRATE OVERVIEW");
    let _ = writeln!(out, "  target       : {}", ov.target);
    let _ = writeln!(out, "  adapter      : {} ({})", ov.adapter, ov.os_family);
    let _ = writeln!(out, "  caller       : {} ({})", ov.caller_user, ov.elevation);
    let _ = writeln!(
        out,
        "  capabilities : {}",
        if ov.capabilities.is_empty() {
            "-".to_owned()
        } else {
            ov.capabilities.join(", ")
        }
    );
    out.push('\n');

    let headers = ["DOMAIN", "ARCHETYPE", "FIELDS", "WATCH", "VERBS", "SUMMARY"];
    let right_align = [false, false, true, false, false, false];
    let table_rows: Vec<Vec<String>> = ov
        .domains
        .iter()
        .map(|d| {
            let verbs = if d.verbs.is_empty() {
                "-".to_owned()
            } else {
                d.verbs.join(",")
            };
            vec![
                d.domain.clone(),
                d.archetype.clone(),
                d.queryable_fields.to_string(),
                if d.supports_watch { "yes" } else { "-" }.to_owned(),
                verbs,
                truncate_cell(&d.summary, 76),
            ]
        })
        .collect();

    out.push_str(&render_table(&headers, &table_rows, &right_align));
    out.push('\n');
    out.push('\n');
    let _ = writeln!(out, "grammar: {}", ov.grammar_hint);
    out.push_str(&format_next(&[
        "s2 doctor",
        "s2 this",
        "s2 describe <domain>",
        "s2 ask \"<goal>\"",
    ]));

    out
}

fn render_describe_domain(desc: &DomainDescriptor) -> String {
    let mut out = String::new();
    let aliases = if desc.aliases.is_empty() {
        String::new()
    } else {
        format!(" (aliases: {})", desc.aliases.join(", "))
    };
    let _ = writeln!(out, "DOMAIN: {}{aliases}", desc.domain);
    let _ = writeln!(out, "  archetype    : {}", desc.archetype);
    let _ = writeln!(out, "  summary      : {}", desc.summary);
    let _ = writeln!(
        out,
        "  adapter      : {} | elevation: {}",
        desc.adapter, desc.elevation_state
    );
    let _ = writeln!(
        out,
        "  capabilities : {}",
        if desc.active_capabilities.is_empty() {
            "-".to_owned()
        } else {
            desc.active_capabilities.join(", ")
        }
    );
    let _ = writeln!(
        out,
        "  features     : point_lookup={} | watch={}",
        yes_no(desc.supports_point_lookup),
        yes_no(desc.supports_watch)
    );

    if !desc.fields.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "FIELDS ({}):", desc.fields.len());
        let headers = ["FIELD", "TYPE", "TAGS", "VARIANTS / DESCRIPTION"];
        let right_align = [false, false, false, false];
        let rows: Vec<Vec<String>> = desc
            .fields
            .iter()
            .map(|f| {
                let mut tags = Vec::new();
                if f.is_key {
                    tags.push("[key]");
                }
                if f.synthetic {
                    tags.push("[synthetic]");
                }
                let tag_str = if tags.is_empty() {
                    "-".to_owned()
                } else {
                    tags.join(" ")
                };
                let desc_col = if f.variants.is_empty() {
                    clean_single_line(&f.description)
                } else {
                    format!(
                        "{} -- {}",
                        f.variants.join("|"),
                        clean_single_line(&f.description)
                    )
                };
                vec![f.name.clone(), f.ty.clone(), tag_str, desc_col]
            })
            .collect();
        out.push_str(&render_table(&headers, &rows, &right_align));
        out.push('\n');
    }

    if !desc.sub_collections.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "SUB-COLLECTIONS (having):");
        for sub in &desc.sub_collections {
            let field_names: Vec<&str> = sub.fields.iter().map(|f| f.name.as_str()).collect();
            let _ = writeln!(out, "  {} -- {}", sub.name, sub.description);
            let _ = writeln!(out, "    usage : {}", sub.usage);
            if !field_names.is_empty() {
                let _ = writeln!(out, "    fields: {}", field_names.join(", "));
            }
        }
    }

    if !desc.verbs.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "VERBS:");
        for v in &desc.verbs {
            let dry = if v.supports_dry_run { " [--dry-run]" } else { "" };
            let _ = writeln!(out, "  {}{dry} -- {}", v.verb, v.description);
            let _ = writeln!(out, "    converge: {}", v.convergence_watch);
        }
    }

    if !desc.examples.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "EXAMPLES:");
        for ex in &desc.examples {
            let _ = writeln!(out, "  - {}", ex.intent);
            let _ = writeln!(out, "    cli: {}", ex.cli);
            let _ = writeln!(out, "    web: {}", ex.web);
        }
    }

    let next_line = match desc.domain.as_str() {
        "lan" => format_next(&["s2 lan cards", "s2 lan/all doctor", "s2 watch lan"]),
        "doctor" => format_next(&["s2 doctor", "s2 this", "s2 snapshot"]),
        "this" | "card" => {
            let self_cmd = format!("s2 {}", desc.domain);
            format_next(&[&self_cmd, "s2 doctor", "s2 snapshot"])
        }
        domain => {
            let self_cmd = format!("s2 {domain}");
            let watch_cmd = format!("s2 watch {domain}");
            format_next(&[&self_cmd, &watch_cmd, "s2 doctor"])
        }
    };
    let mut out = trim_trailing_newline(out);
    out.push_str("\n\n");
    out.push_str(&next_line);
    out
}

fn render_ask(ask: &AskResponse) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "ASK CATALOG: \"{}\" (target: {})", ask.query, ask.target);
    let _ = writeln!(
        out,
        "  Command directions only — run one of the commands below for live host data."
    );

    if ask.matches.is_empty() {
        let _ = writeln!(out, "  (no matches)");
    } else {
        for m in &ask.matches {
            out.push('\n');
            let perm_label = if m.auth_status.eq_ignore_ascii_case("ok") {
                "ready"
            } else {
                m.auth_status.as_str()
            };
            let _ = writeln!(
                out,
                "#{} [{:.2}] {} (permissions: {})",
                m.rank, m.score, m.domain, perm_label
            );
            let _ = writeln!(out, "  what   : {}", m.intent);
            let _ = writeln!(out, "  run    : {}", m.cli);
            let _ = writeln!(out, "  web    : {}", m.web);
            let _ = writeln!(out, "  schema : {}", m.schema_cmd);
        }
    }

    out.push('\n');
    if !ask.tip.is_empty() {
        let _ = writeln!(out, "tip: {}", ask.tip);
    }
    let next_line = match ask.matches.first() {
        Some(first) => {
            let desc_cmd = format!("s2 describe {}", first.domain);
            format_next(&["run a command above", "s2 doctor", &desc_cmd])
        }
        None => format_next(&["run a command above", "s2 doctor", "s2 describe"]),
    };
    out.push_str(&next_line);

    out
}

// ============================================================================
// Host Rollup (`s2 this`) & Doctor Audit Renderers
// ============================================================================

fn render_host_rollup(r: &ThisRollup) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "HOST TRIAGE: {} ({})", r.hostname, r.target);
    let os_label = if r
        .os_version
        .to_ascii_lowercase()
        .contains(&r.os_family.to_ascii_lowercase())
    {
        r.os_version.clone()
    } else {
        format!("{} {}", r.os_version, r.os_family)
    };
    let _ = writeln!(
        out,
        "  os           : {} (build {}, {})",
        os_label, r.kernel_build, r.arch
    );
    let _ = writeln!(
        out,
        "  cpu          : {} ({}c/{}t) | load: {:.1}%",
        r.cpu_brand,
        r.physical_cores,
        r.logical_cpus,
        r.cpu_usage_ratio * 100.0
    );
    let _ = writeln!(out, "  uptime       : {}", format_uptime(r.uptime_secs));
    let _ = writeln!(
        out,
        "  caller       : {} ({:?})",
        r.caller_user, r.elevation
    );

    let dram_used_mb = r.dram_total_mb.saturating_sub(r.dram_available_mb);
    let _ = writeln!(
        out,
        "  dram         : {} / {} ({:.1}% used, {} free)",
        format_mib(dram_used_mb),
        format_mib(r.dram_total_mb),
        r.dram_usage_ratio * 100.0,
        format_mib(r.dram_available_mb),
    );

    if r.gpu_count > 0 || r.vram_total_mb > 0 {
        let gpu_label = match (&r.gpu_primary, r.gpu_count) {
            (Some(name), n) if n > 1 => format!("{name} (+{} more)", n - 1),
            (Some(name), _) => name.clone(),
            (None, n) if n > 0 => format!("{n} GPU(s)"),
            (None, _) => "GPU".to_owned(),
        };
        if r.vram_total_mb > 0 {
            let vram_used_mb = r.vram_total_mb.saturating_sub(r.vram_available_mb);
            let vram_pct = (vram_used_mb as f64 / r.vram_total_mb as f64) * 100.0;
            let _ = writeln!(
                out,
                "  gpu / vram   : {} | {} / {} ({:.1}% used, {} free)",
                gpu_label,
                format_mib(vram_used_mb),
                format_mib(r.vram_total_mb),
                vram_pct,
                format_mib(r.vram_available_mb),
            );
        } else {
            let _ = writeln!(out, "  gpu / vram   : {} | 0 MiB dedicated VRAM", gpu_label);
        }
    } else {
        let _ = writeln!(out, "  gpu / vram   : none detected");
    }

    let storage_used_gib = (r.storage_total_gb - r.storage_available_gb).max(0.0);
    let storage_pct = if r.storage_total_gb > 0.0 {
        (storage_used_gib / r.storage_total_gb) * 100.0
    } else {
        0.0
    };
    let _ = writeln!(
        out,
        "  storage      : {} volume(s) | {} / {} ({:.1}% used, {} free)",
        r.storage_volumes,
        format_gib(storage_used_gib),
        format_gib(r.storage_total_gb),
        storage_pct,
        format_gib(r.storage_available_gb),
    );

    let _ = writeln!(
        out,
        "  services     : {}/{} up",
        r.services_up, r.services_total
    );
    let _ = writeln!(out, "  processes    : {} active", r.processes_total);
    let _ = writeln!(
        out,
        "  sockets      : {} listening ({} wildcard)",
        r.listening_sockets, r.wildcard_sockets
    );
    let _ = writeln!(
        out,
        "  capabilities : {}",
        if r.capabilities.is_empty() {
            "-".to_owned()
        } else {
            r.capabilities.join(", ")
        }
    );

    match r.health {
        CardHealth::Ok => {
            let _ = writeln!(out, "  health       : OK (0 anomalies)");
        }
        CardHealth::Indeterminate => {
            let _ = writeln!(
                out,
                "  health       : INDETERMINATE (coverage={}, {} gap{})",
                r.coverage.state.as_str(),
                r.coverage.degraded_domains,
                if r.coverage.degraded_domains == 1 { "" } else { "s" }
            );
            for gap in r.coverage.gaps() {
                let reason = gap.reason.as_deref().unwrap_or("observation unavailable");
                let _ = writeln!(
                    out,
                    "    [GAP] [{}] {} ({}) — {}",
                    gap.state.as_str(),
                    gap.domain,
                    gap.source,
                    reason
                );
            }
        }
        CardHealth::Attention => {
            let noun = if r.anomaly_count == 1 {
                "anomaly"
            } else {
                "anomalies"
            };
            if r.coverage.is_complete() {
                let _ = writeln!(
                    out,
                    "  health       : ATTENTION ({} {noun})",
                    r.anomaly_count
                );
            } else {
                let _ = writeln!(
                    out,
                    "  health       : ATTENTION ({} {noun}; coverage={}, {} gap{})",
                    r.anomaly_count,
                    r.coverage.state.as_str(),
                    r.coverage.degraded_domains,
                    if r.coverage.degraded_domains == 1 { "" } else { "s" }
                );
            }
            for f in &r.top_anomalies {
                write_anomaly_line(&mut out, f, "    ");
            }
            if r.anomaly_count > r.top_anomalies.len() {
                let _ = writeln!(
                    out,
                    "    ... {} more",
                    r.anomaly_count - r.top_anomalies.len()
                );
            }
            for gap in r.coverage.gaps() {
                let reason = gap.reason.as_deref().unwrap_or("observation unavailable");
                let _ = writeln!(
                    out,
                    "    [GAP] [{}] {} ({}) — {}",
                    gap.state.as_str(),
                    gap.domain,
                    gap.source,
                    reason
                );
            }
        }
    }

    out.push('\n');
    out.push_str(&format_next(&[
        "s2 doctor",
        "s2 card",
        "s2 snapshot",
        "s2 watch services",
    ]));
    out
}

pub fn render_setup(report: &SetupReport) -> String {
    let mut out = String::new();
    let elev_str = if report.caller_elevated {
        "elevated"
    } else {
        "standard"
    };
    let _ = writeln!(out, "S² HOST SETUP & READINESS: {}", report.host);
    let _ = writeln!(
        out,
        "  os / init    : {} ({}, init: {})",
        report.distro, report.os_family, report.init_system
    );
    let _ = writeln!(
        out,
        "  adapter      : {} | caller: {} ({})",
        report.adapter_id, report.caller, elev_str
    );
    let fleet_state = if report.ready_for_fleet {
        "ready"
    } else {
        "firewall/network action needed"
    };
    let _ = writeln!(
        out,
        "  status       : core=ready | fleet={fleet_state} | needed={} config={} optional={} ok={}",
        report.action_needed_count,
        report.manual_declarative_count,
        report.optional_count,
        report.satisfied_count
    );

    if let Some(n) = report.suggested_package_count.filter(|n| *n > 0) {
        let _ = writeln!(out, "  suggested      {n} optional packages · s2 package.suggestion.inventory");
    }

    if report.items.is_empty() {
        out.push_str("\n  No setup items reported by this host adapter.\n");
    } else {
        for &cat in SetupCategory::ALL {
            let group: Vec<_> = report.items.iter().filter(|i| i.category == cat).collect();
            if group.is_empty() {
                continue;
            }
            let _ = writeln!(out, "\n[{}]", cat.label());
            for item in group {
                let elev_tag = if item.requires_elevation {
                    if item.elevation_tool.is_empty() {
                        " [elevated]"
                    } else {
                        // Use format below to avoid lifetime mismatch
                        " [elev]"
                    }
                } else {
                    ""
                };
                if elev_tag == " [elev]" {
                    let _ = writeln!(
                        out,
                        "  [{}] {} [requires {}]  ({})",
                        item.status.badge(),
                        item.title,
                        item.elevation_tool,
                        item.id
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "  [{}] {}{}  ({})",
                        item.status.badge(),
                        item.title,
                        elev_tag,
                        item.id
                    );
                }
                let _ = writeln!(out, "    observed     : {}", item.detected_detail);
                if item.status != SetupItemStatus::satisfied {
                    let _ = writeln!(out, "    without this : {}", item.impact_without);
                    let _ = writeln!(out, "    unlocks      : {}", item.unlocks);
                    if let Some(ref snippet) = item.config_snippet {
                        out.push_str("    config       :\n");
                        for line in snippet.lines() {
                            let _ = writeln!(out, "      {line}");
                        }
                    }
                    if !item.native_commands.is_empty() {
                        out.push_str("    commands     :\n");
                        for cmd in &item.native_commands {
                            let _ = writeln!(out, "      $ {cmd}");
                        }
                    }
                }
            }
        }
    }

    out.push('\n');
    out.push_str(&format_next(&[
        "s2 setup --check",
        "s2 setup --apply",
        "s2 setup --json",
        "s2 doctor",
    ]));
    out
}

fn render_card(card: &MachineCard) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "MACHINE CARD: {} ({})", card.id, card.mode.as_str());
    if card.port > 0 && !card.address.trim().is_empty() {
        let _ = writeln!(out, "  endpoint     : {}:{}", card.address, card.port);
    }
    let _ = writeln!(out, "  trust        : {}", card.trust.as_str());
    let https = card.https_url.trim();
    if !https.is_empty() {
        let _ = writeln!(out, "  https_url    : {https}");
    }
    let _ = writeln!(
        out,
        "  os / arch    : {} | {} ({}, init: {})",
        card.os, card.distro, card.arch, card.init
    );
    let _ = writeln!(
        out,
        "  cpu          : {} ({}c/{}t)",
        card.cpu_brand, card.cpu_cores, card.cpu_threads
    );

    let gpu_trimmed = card.gpu.trim();
    let has_gpu = !gpu_trimmed.is_empty() && !gpu_trimmed.eq_ignore_ascii_case("none");
    if card.vram_mb > 0 {
        if has_gpu {
            let _ = writeln!(
                out,
                "  memory       : {} MiB DRAM | {} MiB VRAM ({gpu_trimmed})",
                card.dram_mb, card.vram_mb
            );
        } else {
            let _ = writeln!(
                out,
                "  memory       : {} MiB DRAM | {} MiB VRAM",
                card.dram_mb, card.vram_mb
            );
        }
    } else if has_gpu {
        let _ = writeln!(
            out,
            "  memory       : {} MiB DRAM | 0 MiB VRAM ({gpu_trimmed})",
            card.dram_mb
        );
    } else {
        let _ = writeln!(
            out,
            "  memory       : {} MiB DRAM | no dedicated GPU VRAM",
            card.dram_mb
        );
    }

    let buses_trimmed = card.storage_buses.join(",");
    if buses_trimmed.is_empty() {
        let _ = writeln!(out, "  storage      : {} GB", card.storage_gb);
    } else {
        let _ = writeln!(
            out,
            "  storage      : {} GB ({buses_trimmed})",
            card.storage_gb
        );
    }

    let noun = if card.anomalies == 1 {
        "anomaly"
    } else {
        "anomalies"
    };
    let _ = writeln!(
        out,
        "  health       : {} ({} {noun}, coverage: {})",
        card.health.as_str(),
        card.anomalies,
        card.coverage.as_str()
    );

    let caps = &card.caps;
    let _ = writeln!(
        out,
        "  capabilities : {}",
        if caps.is_empty() {
            "-".to_owned()
        } else {
            caps.join(", ")
        }
    );

    out.push('\n');
    out.push_str(&format_next(&[
        "s2 doctor",
        "s2 lan cards",
        "s2 snapshot",
        "s2 watch services",
    ]));
    out
}

fn render_snapshot(snapshot: &HostSnapshot, saved_to: Option<&str>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "HOST SNAPSHOT: {}", snapshot.hostname);
    if let Some(path) = saved_to {
        let _ = writeln!(out, "  saved_to  : {path}");
    }
    let _ = writeln!(out, "  timestamp : {} ms", snapshot.timestamp_ms);
    let _ = writeln!(
        out,
        "  memory    : {} MiB DRAM used | {} MiB VRAM used",
        snapshot.dram_used_mb, snapshot.vram_used_mb
    );
    let _ = writeln!(
        out,
        "  counts    : {} sockets | {} services | {} processes | {} anomalies",
        snapshot.sockets.len(),
        snapshot.services.len(),
        snapshot.process_names.len(),
        snapshot.anomaly_keys.len()
    );
    out.push('\n');
    let next_line = match saved_to {
        Some(path) => {
            let diff_cmd = format!("s2 diff {path}");
            format_next(&[&diff_cmd, "s2 doctor", "s2 watch services"])
        }
        None => format_next(&["s2 doctor", "s2 watch services"]),
    };
    out.push_str(&next_line);
    out
}

fn render_diff(diff: &HostDiff) -> String {
    let mut out = String::new();
    let status_tag = if diff.clean {
        "CLEAN"
    } else {
        "DRIFT DETECTED"
    };
    let _ = writeln!(out, "HOST DIFF: {} [{status_tag}]", diff.baseline_hostname);
    let _ = writeln!(
        out,
        "  memory    : DRAM {} | VRAM {}",
        format_signed_mib(diff.dram_delta_mb),
        format_signed_mib(diff.vram_delta_mb)
    );

    if diff.clean {
        let _ = writeln!(out, "  status    : no structural drift detected since baseline");
    } else {
        if !diff.sockets_added.is_empty() || !diff.sockets_removed.is_empty() {
            out.push('\n');
            let _ = writeln!(
                out,
                "SOCKETS (+{} / -{}):",
                diff.sockets_added.len(),
                diff.sockets_removed.len()
            );
            for s in &diff.sockets_added {
                let _ = writeln!(out, "  + {s}");
            }
            for s in &diff.sockets_removed {
                let _ = writeln!(out, "  - {s}");
            }
        }

        if !diff.services_changed.is_empty() {
            out.push('\n');
            let _ = writeln!(out, "SERVICES CHANGED ({}):", diff.services_changed.len());
            for svc in &diff.services_changed {
                let _ = writeln!(out, "  ~ {}: {} -> {}", svc.id, svc.before, svc.after);
            }
        }

        if !diff.processes_added.is_empty() || !diff.processes_removed.is_empty() {
            out.push('\n');
            let _ = writeln!(
                out,
                "PROCESSES (+{} / -{}):",
                diff.processes_added.len(),
                diff.processes_removed.len()
            );
            for p in &diff.processes_added {
                let _ = writeln!(out, "  + {p}");
            }
            for p in &diff.processes_removed {
                let _ = writeln!(out, "  - {p}");
            }
        }

        if !diff.anomalies_added.is_empty() || !diff.anomalies_removed.is_empty() {
            out.push('\n');
            let _ = writeln!(
                out,
                "ANOMALIES (+{} / -{}):",
                diff.anomalies_added.len(),
                diff.anomalies_removed.len()
            );
            for a in &diff.anomalies_added {
                let _ = writeln!(out, "  + {a}");
            }
            for a in &diff.anomalies_removed {
                let _ = writeln!(out, "  - {a}");
            }
        }
    }

    out.push('\n');
    out.push_str(&format_next(&[
        "s2 doctor",
        "s2 snapshot",
        "s2 watch services",
    ]));
    out
}

#[allow(clippy::too_many_arguments)]
fn render_fleet_result(
    target: &str,
    scope: FleetOrderScope,
    queried_hosts: &[String],
    skipped_hosts: &[String],
    failures: &[FleetHostFailure],
    results: &[FleetHostResponse],
    peer_outcomes: &[FleetPeerOutcome],
    aggregation: Option<&FleetAggregation>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "FLEET RESULT: lan/{target} (queried: {}, skipped: {}, failures: {})",
        queried_hosts.len(),
        skipped_hosts.len(),
        failures.len()
    );
    if scope != FleetOrderScope::PerHost {
        let _ = writeln!(out, "  scope   : {}", scope.as_str());
    }

    if !skipped_hosts.is_empty() {
        let _ = writeln!(
            out,
            "  skipped : {} (pruned by capability card)",
            skipped_hosts.join(", ")
        );
        for outcome in peer_outcomes
            .iter()
            .filter(|o| o.status == FleetPeerStatus::SkippedByCapability)
        {
            if let Some(ref reason) = outcome.skip_reason {
                let _ = writeln!(out, "    - {}: {reason}", outcome.host);
            }
        }
    }

    if let Some(agg) = aggregation {
        out.push('\n');
        let _ = writeln!(
            out,
            "GLOBAL AGGREGATION (scope={}, returned: {}, total: {}):",
            agg.scope.as_str(),
            agg.returned_rows,
            agg.total_rows
        );
        if let Some(count) = agg.count {
            let _ = writeln!(out, "  count  : {count}");
        }
        if let Some(exists) = agg.exists {
            let _ = writeln!(out, "  exists : {exists}");
        }
        if !agg.rows.is_empty() {
            let domain_hint = results
                .iter()
                .find_map(|r| match &r.response {
                    S2Response::QueryResult { domain, .. } => Some(domain.as_str()),
                    _ => None,
                })
                .unwrap_or("fleet");
            out.push_str(&render_query_result(
                domain_hint,
                "Global Fleet Aggregation",
                agg.returned_rows,
                agg.total_rows,
                &agg.rows,
                false,
                None,
            ));
            out.push('\n');
        }
    }

    if results.is_empty() && failures.is_empty() {
        let _ = writeln!(out, "  (no peers responded)");
        return trim_trailing_newline(out);
    }

    for item in results {
        let _ = writeln!(out, "--- {} ---", item.host);
        out.push_str(&render_response(&item.response));
        out.push('\n');
    }

    if !failures.is_empty() {
        let _ = writeln!(out, "FAILURES ({}):", failures.len());
        for f in failures {
            let _ = writeln!(out, "  - {}: {} [{}]", f.host, f.error, f.kind.as_str());
        }
    }

    trim_trailing_newline(out)
}

fn render_workload_recommendation(report: &WorkloadRecommendationReport) -> String {
    let mut out = String::new();
    let mode_label = if report.read_only {
        "read-only"
    } else {
        "read-write"
    };
    let _ = writeln!(
        out,
        "WORKLOAD RECOMMENDATION ({}, target={}, {mode_label})",
        report.spec.profile.as_str(),
        report.target,
    );

    match &report.recommended_host {
        Some(host) => {
            let _ = writeln!(out, "RECOMMENDED: {host}");
        }
        None => {
            let _ = writeln!(out, "RECOMMENDED: NONE (no eligible candidate)");
        }
    }

    let mut reqs = Vec::new();
    if let Some(vram) = report.spec.min_vram_mb {
        reqs.push(format!("vram={}", format_mib(vram)));
    }
    if let Some(ram) = report.spec.min_ram_mb {
        reqs.push(format!("ram={}", format_mib(ram)));
    }
    if let Some(cores) = report.spec.min_cpu_cores {
        reqs.push(format!("cores={cores}"));
    }
    if let Some(disk) = report.spec.min_disk_mb {
        reqs.push(format!("disk={}", format_mib(disk)));
    }
    if let Some(seconds) = report.spec.duration_secs {
        reqs.push(format!("duration={seconds}s"));
    }
    reqs.push(format!("max_age={}s", report.spec.max_evidence_age_secs));
    reqs.push(format!("verified={}", report.spec.require_verified));
    reqs.push(format!("split={}", report.spec.allow_multi_gpu_split));
    let _ = writeln!(out, "  requirements : {}", reqs.join(" | "));

    let _ = writeln!(
        out,
        "  coverage     : {} ({}/{} complete) | observed_at_ms={}",
        report.fleet_coverage.state.as_str(),
        report.fleet_coverage.completed_domains,
        report.fleet_coverage.sources.len(),
        report.observed_at_ms,
    );

    if report.candidates.is_empty() {
        out.push_str("\n  (no candidate hosts evaluated)\n");
        return trim_trailing_newline(out);
    }

    out.push('\n');
    let headers = [
        "HOST",
        "DECISION",
        "RANK",
        "POWER",
        "THERMAL",
        "BATTERY",
        "BEST GPU",
        "DRAM",
        "REASONS",
        "EXPLANATION",
    ];
    let right_align = [false, false, true, false, false, false, false, false, false, false];
    let rows: Vec<Vec<String>> = report
        .candidates
        .iter()
        .map(|c| {
            let rank = c.rank.map_or_else(|| "-".to_owned(), |r| format!("#{r}"));
            let best_gpu = match &c.best_gpu_adapter {
                Some(adapter) => match (c.best_gpu_available_mb, c.best_gpu_total_mb) {
                    (Some(avail), Some(total)) => {
                        format!("{adapter} ({}/{} free)", format_mib(avail), format_mib(total))
                    }
                    (None, Some(total)) => format!("{adapter} ({} unmeasured)", format_mib(total)),
                    _ => adapter.clone(),
                },
                None => "-".to_owned(),
            };
            let dram = match (c.dram_available_mb, c.dram_total_mb) {
                (Some(avail), Some(total)) => {
                    format!("{}/{}", format_mib(avail), format_mib(total))
                }
                (None, Some(total)) => format_mib(total),
                _ => "-".to_owned(),
            };
            let reasons = if c.reason_codes.is_empty() {
                "-".to_owned()
            } else {
                c.reason_codes
                    .iter()
                    .map(|r| r.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            vec![
                c.host.clone(),
                c.decision.as_str().to_owned(),
                rank,
                c.power.as_ref().map_or("-", |p| p.workload.as_str()).to_owned(),
                c.thermal.as_ref().map_or_else(|| "-".into(), |t| {
                    format!("{} {:.1}°C {}", t.component, t.temperature_c, t.state)
                }),
                c.power.as_ref().map_or_else(|| "-".into(), |p| match p.battery_present {
                    Some(false) => "none".into(),
                    Some(true) => format!("{} {}", p.battery_percent.map_or_else(|| "?".into(), |v| format!("{v:.1}%")), p.battery_state.as_deref().unwrap_or("")),
                    None => "-".into(),
                }),
                best_gpu,
                dram,
                reasons,
                clean_single_line(&c.explanation),
            ]
        })
        .collect();

    out.push_str(&render_table(&headers, &rows, &right_align));

    let warnings: Vec<(&str, &str)> = report
        .candidates
        .iter()
        .flat_map(|c| {
            c.unrelated_warnings
                .iter()
                .map(move |w| (c.host.as_str(), w.as_str()))
        })
        .collect();
    if !warnings.is_empty() {
        out.push_str("\n\nWARNINGS:\n");
        for (host, warning) in warnings {
            let _ = writeln!(out, "  [{host}] {warning}");
        }
    }

    trim_trailing_newline(out)
}

fn render_doctor(report: &DoctorReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "DOCTOR AUDIT: {}", report.hostname);
    let status = match report.health {
        CardHealth::Ok => "OK (0 anomalies)".to_owned(),
        CardHealth::Indeterminate => format!(
            "INDETERMINATE (coverage={}, {} gap{})",
            report.coverage.state.as_str(),
            report.coverage.degraded_domains,
            if report.coverage.degraded_domains == 1 {
                ""
            } else {
                "s"
            }
        ),
        CardHealth::Attention => {
            let noun = if report.anomaly_count == 1 {
                "anomaly"
            } else {
                "anomalies"
            };
            if report.coverage.is_complete() {
                format!("ATTENTION ({} {noun})", report.anomaly_count)
            } else {
                format!(
                    "ATTENTION ({} {noun}; coverage={}, {} gap{})",
                    report.anomaly_count,
                    report.coverage.state.as_str(),
                    report.coverage.degraded_domains,
                    if report.coverage.degraded_domains == 1 {
                        ""
                    } else {
                        "s"
                    }
                )
            }
        }
    };
    let _ = writeln!(out, "  health   : {status}");
    let _ = writeln!(
        out,
        "  coverage : {} ({}/{} domains complete, observed_at_ms={})",
        report.coverage.state.as_str(),
        report.coverage.completed_domains,
        report.coverage.sources.len(),
        report.coverage.observed_at_ms
    );
    let _ = writeln!(
        out,
        "  checked  : {} entities across completed domains",
        report.total_checks_evaluated
    );

    if report.findings.is_empty() && report.coverage.is_complete() {
        out.push('\n');
        let _ = writeln!(out, "  No policy violations or synthetic anomalies detected.");
    } else if !report.findings.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "FINDINGS ({}):", report.findings.len());
        for f in &report.findings {
            write_anomaly_line(&mut out, f, "  ");
        }
    }

    let gaps: Vec<_> = report.coverage.gaps().collect();
    if !gaps.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "COVERAGE GAPS ({}):", gaps.len());
        for gap in gaps {
            let reason = gap.reason.as_deref().unwrap_or("observation unavailable");
            let _ = writeln!(
                out,
                "  [{}] {} (source={}, observed_at_ms={}): {}",
                gap.state.as_str().to_ascii_uppercase(),
                gap.domain,
                gap.source,
                gap.observed_at_ms,
                reason
            );
        }
    }

    let next_line = match report
        .findings
        .first()
        .map(|f| f.inspect_cmd.trim())
        .filter(|cmd| !cmd.is_empty())
    {
        Some(inspect_cmd) => format_next(&[inspect_cmd, "s2 snapshot", "s2 watch services"]),
        None => format_next(&["s2 this", "s2 card", "s2 snapshot", "s2 watch services"]),
    };
    out.push('\n');
    out.push_str(&next_line);
    out
}

fn write_anomaly_line(out: &mut String, f: &AnomalyFinding, indent: &str) {
    let sev = match f.severity {
        AnomalySeverity::advisory => "ADVISORY",
        AnomalySeverity::warning => "WARNING",
        AnomalySeverity::critical => "CRITICAL",
    };
    let _ = writeln!(
        out,
        "{indent}[{sev}] [{}] {}/{}",
        f.code, f.domain, f.entity_id
    );
    let _ = writeln!(out, "{indent}  summary: {}", f.summary);
    let _ = writeln!(out, "{indent}  inspect: {}", f.inspect_cmd);
}

// ============================================================================
// QueryResult, Scalars, Mutations & Batch Renderers
// ============================================================================

fn render_query_result(
    domain: &str,
    archetype: &str,
    count: usize,
    total_unfiltered: usize,
    rows: &[Value],
    details: bool,
    explicit_select: Option<&[String]>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{} ({archetype})", domain.to_ascii_uppercase());

    if rows.is_empty() {
        let _ = writeln!(out, "  (no matching rows)");
    } else if rows.len() == 1 && rows[0].is_object() {
        // Single-row vertical key-value card: show EVERY field untruncated!
        let flat = flatten_object_ordered(&rows[0], domain, explicit_select);
        let key_width = flat
            .iter()
            .map(|(k, _)| k.chars().count())
            .max()
            .unwrap_or(0);
        for (k, v) in flat {
            let formatted = format_card_value(&k, &v);
            let _ = writeln!(out, "  {k:<key_width$} : {formatted}");
        }
    } else {
        // Multi-row aligned table view.
        let flattened_rows: Vec<HashMap<String, Value>> = rows
            .iter()
            .map(|row| {
                let mut map = HashMap::new();
                collect_flat_map(row, None, &mut map);
                map
            })
            .collect();

        let columns = choose_table_columns(domain, &flattened_rows, details, explicit_select);
        if columns.is_empty() {
            for r in rows {
                let _ = writeln!(out, "  {}", format_scalar_value(r));
            }
        } else {
            let headers: Vec<&str> = columns.iter().map(String::as_str).collect();
            let right_align: Vec<bool> = columns
                .iter()
                .map(|col| is_numeric_column(col, &flattened_rows))
                .collect();

            let truncate_long = !details && explicit_select.is_none();
            let table_rows: Vec<Vec<String>> = flattened_rows
                .iter()
                .map(|row_map| {
                    columns
                        .iter()
                        .map(|col| {
                            let val = row_map.get(col).unwrap_or(&Value::Null);
                            format_table_cell(col, val, truncate_long)
                        })
                        .collect()
                })
                .collect();

            out.push_str(&render_table(&headers, &table_rows, &right_align));
            out.push('\n');
        }
    }

    let _ = writeln!(out, "rows: {count} (of {total_unfiltered} total)");
    out.push_str(&query_result_next_line(domain, rows));
    out
}

fn query_result_next_line(domain: &str, rows: &[Value]) -> String {
    if domain == "lan" {
        let first_id = rows
            .first()
            .and_then(|row| row.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty());
        if let Some(id) = first_id {
            let peer_doctor = format!("s2 lan/{id} doctor");
            format_next(&[&peer_doctor, "s2 lan/all doctor", "s2 watch lan"])
        } else {
            format_next(&["s2 lan/all doctor", "s2 watch lan"])
        }
    } else if domain == "capabilities" {
        format_next(&["s2 describe <namespace>", "s2 describe", "s2 this"])
    } else if domain.starts_with("system.") {
        let desc_cmd = format!("s2 describe {domain}");
        format_next(&[&desc_cmd, "s2 capabilities"])
    } else {
        let desc_cmd = format!("s2 describe {domain}");
        let watch_cmd = format!("s2 watch {domain}");
        format_next(&[&desc_cmd, &watch_cmd, "s2 doctor"])
    }
}

fn render_explain(report: &ExplainReport) -> String {
    let mut out = String::new();
    let axis_label = if report.koi_connected {
        "mesh + host"
    } else {
        "host only"
    };
    let _ = writeln!(out, "EXPLAIN: {} [{axis_label}]", report.target);
    let _ = writeln!(out, "  verdict : {}", report.verdict);

    let horizontal: Vec<_> = report
        .steps
        .iter()
        .filter(|s| s.axis.eq_ignore_ascii_case("horizontal"))
        .collect();
    let vertical: Vec<_> = report
        .steps
        .iter()
        .filter(|s| s.axis.eq_ignore_ascii_case("vertical"))
        .collect();
    let other: Vec<_> = report
        .steps
        .iter()
        .filter(|s| {
            !s.axis.eq_ignore_ascii_case("horizontal") && !s.axis.eq_ignore_ascii_case("vertical")
        })
        .collect();

    if !horizontal.is_empty() {
        out.push_str("\n[NETWORK & ROUTING]\n");
        for step in horizontal {
            let status_tag = format!("[{}]", step.status);
            let _ = writeln!(out, "  {status_tag:<10} {:<18} {}", step.layer, step.detail);
        }
    }

    if !vertical.is_empty() {
        out.push_str("\n[HOST & SUBSTRATE]\n");
        for step in vertical {
            let status_tag = format!("[{}]", step.status);
            let _ = writeln!(out, "  {status_tag:<10} {:<18} {}", step.layer, step.detail);
        }
    }

    if !other.is_empty() {
        out.push_str("\n[OTHER]\n");
        for step in other {
            let status_tag = format!("[{}/{}]", step.axis, step.status);
            let _ = writeln!(out, "  {status_tag:<16} {:<18} {}", step.layer, step.detail);
        }
    }

    let first_inspect = report
        .inspect_cmds
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let next_line = match first_inspect {
        Some(cmd) if cmd.eq_ignore_ascii_case("s2 doctor") => format_next(&["s2 doctor"]),
        Some(cmd) => format_next(&[cmd, "s2 doctor"]),
        None => format_next(&["s2 doctor"]),
    };
    out.push('\n');
    out.push_str(&next_line);
    out
}

fn render_mutation(r: &MutationReceipt) -> String {
    let mut out = String::new();
    let mode_tag = if r.dry_run { "DRY-RUN" } else { "LIVE" };
    let _ = writeln!(
        out,
        "MUTATION RECEIPT: {}/{} {} [{mode_tag}]",
        r.domain, r.entity_id, r.verb
    );
    let _ = writeln!(
        out,
        "  outcome       : {} (converged: {})",
        format_receipt_outcome(r.outcome),
        r.converged
    );
    let _ = writeln!(
        out,
        "  transition    : {} -> {} (expected: {})",
        r.pre_status, r.post_status, r.expected_status
    );
    let _ = writeln!(
        out,
        "  backend       : {} | elevation_required: {} | elapsed: {}ms",
        r.backend, r.elevation_required, r.elapsed_ms
    );
    if r.blast_radius_count > 0 {
        let noun = if r.verb.eq_ignore_ascii_case("disable") {
            if r.blast_radius_count == 1 {
                "autostart dependent service"
            } else {
                "autostart dependent services"
            }
        } else if r.blast_radius_count == 1 {
            "running dependent service"
        } else {
            "running dependent services"
        };
        let preview = format_blast_radius_preview(r.blast_radius_count, &r.blast_radius, 10);
        if preview.is_empty() {
            let _ = writeln!(out, "  blast_radius  : {} {noun}", r.blast_radius_count);
        } else {
            let _ = writeln!(
                out,
                "  blast_radius  : {} {noun} [{preview}]",
                r.blast_radius_count
            );
        }
    }
    if let Some(impact) = &r.impact {
        if impact.coverage != CoverageState::Available {
            let reason = impact
                .coverage_reason
                .as_deref()
                .unwrap_or("dependency lookup unavailable");
            let _ = writeln!(
                out,
                "  impact        : UNKNOWN (coverage={}: {reason})",
                impact.coverage.as_str()
            );
        } else {
            let mut immediate_parts = Vec::new();
            if !impact.immediate_confirmed.is_empty() {
                let preview = format_blast_radius_preview(
                    impact.immediate_confirmed.len(),
                    &impact.immediate_confirmed,
                    10,
                );
                immediate_parts.push(format!(
                    "{} confirmed [{preview}]",
                    impact.immediate_confirmed.len()
                ));
            }
            if !impact.immediate_potential.is_empty() {
                let preview = format_blast_radius_preview(
                    impact.immediate_potential.len(),
                    &impact.immediate_potential,
                    10,
                );
                immediate_parts.push(format!(
                    "{} potential [{preview}]",
                    impact.immediate_potential.len()
                ));
            }
            if !immediate_parts.is_empty() {
                let _ = writeln!(out, "  impact (now)  : {}", immediate_parts.join(" | "));
            }

            let mut next_boot_parts = Vec::new();
            if !impact.next_boot_confirmed.is_empty() {
                let preview = format_blast_radius_preview(
                    impact.next_boot_confirmed.len(),
                    &impact.next_boot_confirmed,
                    10,
                );
                next_boot_parts.push(format!(
                    "{} confirmed [{preview}]",
                    impact.next_boot_confirmed.len()
                ));
            }
            if !impact.next_boot_potential.is_empty() {
                let preview = format_blast_radius_preview(
                    impact.next_boot_potential.len(),
                    &impact.next_boot_potential,
                    10,
                );
                next_boot_parts.push(format!(
                    "{} potential [{preview}]",
                    impact.next_boot_potential.len()
                ));
            }
            if !next_boot_parts.is_empty() {
                let _ = writeln!(out, "  impact (boot) : {}", next_boot_parts.join(" | "));
            }
        }
    }
    if !r.horizontal_routes.is_empty() {
        let _ = writeln!(
            out,
            "  horizontal_routes : {}",
            r.horizontal_routes.join(", ")
        );
    }
    let _ = writeln!(out, "  message       : {}", r.message);
    if !r.native_action.is_empty() {
        let _ = writeln!(out, "  native_action : {}", r.native_action);
    }
    if !r.inspect_native.is_empty() {
        let _ = writeln!(out, "  inspect       : {}", r.inspect_native);
    }
    out.push('\n');
    let watch_cmd = format!("s2 watch services {}", r.entity_id);
    let next_line = if r.dry_run {
        format_next(&["drop --dry-run to apply", &watch_cmd])
    } else {
        let service_cmd = format!("s2 service {}", r.entity_id);
        format_next(&[&service_cmd, &watch_cmd, "s2 doctor"])
    };
    out.push_str(&next_line);
    out
}

fn render_batch(mode: BatchMode, results: &[S2Response]) -> String {
    let mode_label = match mode {
        BatchMode::Sequential => "sequential",
        BatchMode::Concurrent => "concurrent",
    };
    let mut out = String::new();
    let total = results.len();
    let _ = writeln!(out, "BATCH ({mode_label}, {total} steps)");
    for (idx, step) in results.iter().enumerate() {
        let _ = writeln!(out, "--- step {}/{total} ---", idx + 1);
        out.push_str(&render_response(step));
        out.push('\n');
    }
    trim_trailing_newline(out)
}

fn format_pipeline_source(src: &PipelineSource) -> String {
    match src {
        PipelineSource::ScreenCapture { monitor_key, .. } => match monitor_key {
            Some(k) => format!("screen.capture/{k}"),
            None => "screen.capture".to_owned(),
        },
        PipelineSource::FileImage { path, .. } | PipelineSource::FileMedia { path, .. } => {
            path.clone()
        }
        PipelineSource::Audio {
            device_key,
            direction,
            ..
        } => match (direction, device_key) {
            (AudioDirection::Recording, Some(k)) => format!("audio/mic/{k}"),
            (AudioDirection::Recording, None) => "audio/mic".to_owned(),
            (AudioDirection::Playback, Some(k)) => format!("audio/{k}"),
            (AudioDirection::Playback, None) => "audio".to_owned(),
        },
    }
}

fn render_watch_summary(spec: &WatchSpec) -> String {
    if let Some(ref pipeline) = spec.pipeline {
        let target = pipeline
            .sources
            .iter()
            .map(format_pipeline_source)
            .collect::<Vec<_>>()
            .join(" + ");
        let mut parts = vec![format!("as: {}", pipeline.output.as_mime())];
        if let Some(take) = pipeline.take.or(spec.take) {
            parts.push(format!("take: {take}"));
        }
        if let Some(within) = pipeline.within.or(spec.within) {
            parts.push(format!("within: {}ms", within.as_millis()));
        }
        return format!("WATCH PIPELINE: {target} ({})", parts.join(", "));
    }

    let mut parts = vec![format!("interval: {}ms", spec.interval.as_millis())];
    if let Some(take) = spec.take {
        parts.push(format!("take: {take}"));
    }
    if let Some(within) = spec.within {
        parts.push(format!("within: {}ms", within.as_millis()));
    }
    if spec.no_initial {
        parts.push("no_initial: true".to_owned());
    }
    if let Some(fmt) = spec.output_format {
        parts.push(format!("as: {}", fmt.as_mime()));
    }
    let target = if let Some(ref console) = spec.console {
        console.policy_namespace()
    } else {
        match &spec.point_key {
            Some(k) => format!("{}/{k}", spec.domain.name()),
            None => spec.domain.name().to_owned(),
        }
    };
    format!("WATCH: {target} ({})", parts.join(", "))
}

// ============================================================================
// Column Selection, Flattening & Table Alignment Helpers
// ============================================================================

fn default_columns_for_domain(domain: &str) -> Option<&'static [&'static str]> {
    match domain {
        "system.conditions" => Some(&["id", "state", "severity", "confidence", "evidence"]),
        "lan" => Some(&[
            "id",
            "trust",
            "os",
            "arch",
            "cpu_cores",
            "dram_mb",
            "vram_mb",
            "storage_gb",
            "health",
            "anomalies",
            "address",
            "port",
            "mode",
        ]),
        "memory" => Some(&[
            "id",
            "medium",
            "adapter",
            "used_mb",
            "available_mb",
            "total_mb",
            "usage_ratio",
            "pressure",
        ]),
        "storage" => Some(&[
            "id",
            "mount",
            "label",
            "filesystem",
            "bus",
            "available_mb",
            "total_mb",
            "usage_ratio",
            "pressure",
            "vss_capable",
        ]),
        "devices" => Some(&[
            "id",
            "class",
            "name",
            "binding",
            "port.connector",
            "link_detail",
            "bus.bottlenecked",
            "parent_id",
            "export_target",
            "driver_service",
        ]),
        "services" => Some(&[
            "id",
            "status",
            "category",
            "pid",
            "working_set_mb",
            "exposure",
            "dependents_running",
            "description",
        ]),
        "processes" => Some(&[
            "id",
            "name",
            "working_set_mb",
            "private_mb",
            "threads",
            "memory_share",
            "parent_pid",
        ]),
        "sockets" => Some(&[
            "protocol",
            "local_addr",
            "port",
            "state",
            "exposure",
            "pid",
            "process_name",
        ]),
        "metrics" => Some(&[
            "id",
            "subsystem",
            "utilization_ratio",
            "pressure",
            "current_value",
            "capacity_value",
            "unit",
            "detail",
        ]),
        "capabilities" => Some(&[
            "namespace",
            "monikers",
            "kind",
            "access",
            "status",
            "exposure",
            "value_type",
            "backend",
            "summary",
        ]),
        "system.audio.devices"
        | "system.audio.devices.playback"
        | "system.audio.devices.recording" => Some(&[
            "id",
            "name",
            "direction",
            "is_default",
            "connected",
            "volume",
            "muted",
        ]),
        "system.clipboard.mime" => Some(&["mime", "kind", "bytes"]),
        "system.console.vts" => Some(&[
            "id",
            "index",
            "active",
            "cols",
            "rows",
            "unicode",
            "readable",
            "device_path",
        ]),
        _ => None,
    }
}

fn schema_column_order(domain: &str) -> Vec<String> {
    CanonicalDomain::parse(domain)
        .and_then(schema_for_domain)
        .or_else(|| namespace_collection_schema(domain))
        .map(|s| s.columns.iter().map(|c| c.path.join(".")).collect())
        .unwrap_or_default()
}

fn render_describe_namespace(desc: &NamespaceDescriptor) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "CAPABILITY: {} ({}, {}, sensitivity={}, backend={})",
        desc.namespace,
        desc.kind.as_str(),
        desc.access.as_str(),
        desc.sensitivity.as_str(),
        desc.backend
    );
    if !desc.monikers.is_empty() {
        let _ = writeln!(out, "  monikers  : {}", desc.monikers);
    }
    let _ = writeln!(out, "  status    : {}", desc.availability.status.as_str());
    if let Some(e)=&desc.availability.evidence {
        let _=writeln!(out,"  evidence  : {} · {} confidence · {}", e.basis,e.confidence,e.source);
        if let Some(g)=&e.gap{
            let _=writeln!(out,"  gap       : {} · {}",g.code,g.explanation);
            if let Some(next)=&g.remediation {let _=writeln!(out,"  optional  : {next}");}
        }
        if let Some(last)=&e.last_known {let _=writeln!(out,"  previous  : {} · {} · {} ms UTC",last.state,last.source,last.observed_at_ms);}
    }
    if !desc.exposure.is_empty() {
        let _ = writeln!(out, "  exposure  : {}", desc.exposure);
    }
    if let Some(ref item_id) = desc.availability.setup_item_id {
        let _ = writeln!(out, "  setup     : {item_id}");
    }
    if let Some(ref reason) = desc.availability.unavailable_reason {
        let _ = writeln!(out, "  reason    : {reason}");
    }
    let _ = writeln!(out, "  type      : {}", desc.value_type);
    let _ = writeln!(out, "  elevation : {}", yes_no(desc.elevation_required));
    let _ = writeln!(out, "  summary   : {}", desc.summary);
    let _ = writeln!(out, "  example   : {}", desc.example);

    if !desc.params.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "PARAMETERS ({}):", desc.params.len());
        let headers = ["POS", "NAME", "TYPE", "REQ", "DESCRIPTION"];
        let right_align = [true, false, false, false, false];
        let rows: Vec<Vec<String>> = desc
            .params
            .iter()
            .map(|p| {
                let req = match (p.required, p.default.as_deref()) {
                    (true, _) => "required".to_owned(),
                    (false, Some(d)) => format!("optional (default={d})"),
                    (false, None) => "optional".to_owned(),
                };
                vec![
                    p.position.to_string(),
                    p.name.clone(),
                    p.value_type.label(),
                    req,
                    clean_single_line(&p.description),
                ]
            })
            .collect();
        out.push_str(&render_table(&headers, &rows, &right_align));
        out.push('\n');
    }

    if !desc.item_properties.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "ITEM PROPERTIES (/<key>.<member>):");
        let headers = ["MEMBER", "TYPE", "ACCESS", "DESCRIPTION"];
        let right_align = [false, false, false, false];
        let rows: Vec<Vec<String>> = desc
            .item_properties
            .iter()
            .map(|ip| {
                vec![
                    format!(".{}", ip.name),
                    ip.value_type.label(),
                    ip.access.as_str().to_owned(),
                    clean_single_line(&ip.description),
                ]
            })
            .collect();
        out.push_str(&render_table(&headers, &rows, &right_align));
        out.push('\n');
    }

    let mut out = trim_trailing_newline(out);
    out.push_str("\n\n");
    let example = desc.example.trim();
    let next_line = if !example.is_empty() {
        format_next(&[example, "s2 capabilities", "s2 describe"])
    } else {
        let get_cmd = format!("s2 get {}", desc.namespace);
        format_next(&[&get_cmd, "s2 capabilities", "s2 describe"])
    };
    out.push_str(&next_line);
    out
}

fn is_text_blob_mime(mime: &str) -> bool {
    let base = mime
        .split(';')
        .next()
        .unwrap_or(mime)
        .trim()
        .to_ascii_lowercase();
    base.starts_with("text/")
        || base == "application/json"
        || base.ends_with("+json")
        || base.ends_with("+xml")
}

/// Renders a safe human-readable summary when binary wire output (`protobuf`, `cbor`, `cbor-seq`)
/// is requested on an interactive terminal without `--out` or `--raw`.
pub fn render_binary_wire_summary(
    entity: &str,
    mime: &str,
    rows: usize,
    bytes: usize,
    ext: &str,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "BINARY WIRE OUTPUT: {entity} ({mime})");
    let _ = writeln!(out, "  rows  : {rows}");
    let _ = writeln!(
        out,
        "  bytes : {} ({bytes} B)",
        format_byte_size(bytes as u64)
    );
    let _ = writeln!(
        out,
        "  note  : binary payload suppressed on interactive terminal — pass --out <file> or --raw (or pipe stdout)"
    );
    out.push('\n');
    let file_hint = format!(
        "s2 {entity} ... --out {}.{ext}",
        entity.replace('.', "_")
    );
    let raw_hint = format!("s2 {entity} ... --raw");
    out.push_str(&format_next(&[&file_hint, &raw_hint]));
    out
}

fn extract_blob_encoder(preview: &str) -> Option<&str> {
    let open = preview.rfind('(')?;
    let close = preview[open..].rfind(')')? + open;
    let inner = &preview[open + 1..close];
    let last = inner.rsplit(',').next()?.trim();
    if !last.is_empty() && last.contains('/') && !last.contains(char::is_whitespace) {
        Some(last)
    } else {
        None
    }
}

fn suggested_blob_filename(namespace: &str, mime: &str) -> String {
    let base = namespace
        .rsplit('.')
        .next()
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('/', "-"))
        .unwrap_or_else(|| "output".into());
    let ext = match mime
        .split(';')
        .next()
        .unwrap_or(mime)
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/bmp" => "bmp",
        "application/pdf" => "pdf",
        _ => "bin",
    };
    format!("{base}.{ext}")
}

fn format_byte_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    if bytes >= 1_073_741_824 {
        format!("{:.2} GiB", bytes as f64 / GIB)
    } else if bytes >= 1_048_576 {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn render_namespace_read(report: &NamespaceReadReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} ({}, {}, backend={})",
        report.namespace,
        report.kind.as_str(),
        report.access.as_str(),
        report.backend
    );

    let desc_cmd = format!("s2 describe {}", report.namespace);
    let next_line = match &report.value {
        NamespaceValue::Integer { value } => {
            let _ = writeln!(out, "  value : {value}");
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::Float { value } => {
            let _ = writeln!(out, "  value : {value}");
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::Bool { value } => {
            let _ = writeln!(out, "  value : {value}");
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::String { value } => {
            let _ = writeln!(out, "  value : {value}");
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::Color { value } => {
            let _ = writeln!(out, "  color : {value}");
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::Path { value, fit } => {
            let _ = writeln!(out, "  path  : {value}");
            if let Some(f) = fit {
                let _ = writeln!(out, "  fit   : {f}");
            }
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::DateTime { value } => {
            let _ = writeln!(out, "  time  : {value}");
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::MimeList { entries } => {
            if entries.is_empty() {
                let _ = writeln!(out, "  (empty)");
            } else {
                let headers = ["MIME", "KIND", "BYTES"];
                let right_align = [false, false, true];
                let rows: Vec<Vec<String>> = entries
                    .iter()
                    .map(|e| vec![e.mime.clone(), e.kind.clone(), e.bytes.to_string()])
                    .collect();
                out.push_str(&render_table(&headers, &rows, &right_align));
                out.push('\n');
            }
            format_next(&["s2 get clipboard <mime>", "s2 get clipboard.content --out <file>"])
        }
        NamespaceValue::Blob {
            mime,
            bytes,
            text,
            preview,
            ..
        } => {
            if is_text_blob_mime(mime)
                && let Some(content) = text.as_deref()
            {
                let _ = writeln!(out, "  mime    : {mime}");
                let _ = writeln!(out, "  bytes   : {} ({bytes} B)", format_byte_size(*bytes));
                if content.contains('\n') {
                    let _ = writeln!(out, "  value   :");
                    for line in content.lines() {
                        let _ = writeln!(out, "    {line}");
                    }
                } else {
                    let _ = writeln!(out, "  value   : {content}");
                }
                if report.namespace.starts_with("system.clipboard") {
                    format_next(&["s2 get clipboard.formats", "s2 get clipboard.content --raw"])
                } else {
                    format_next(&[&desc_cmd, "s2 capabilities"])
                }
            } else {
                let _ = writeln!(
                    out,
                    "  mime    : {mime} ({}) — use --out <file> or --raw",
                    format_byte_size(*bytes)
                );
                let _ = writeln!(out, "  bytes   : {bytes}");
                if let Some(encoder) = extract_blob_encoder(preview) {
                    let _ = writeln!(out, "  encoder : {encoder}");
                }
                let _ = writeln!(out, "  preview : {preview}");
                if report.namespace.starts_with("system.clipboard") {
                    format_next(&["s2 get clipboard.content --out <file>", "s2 get clipboard.formats"])
                } else {
                    let file_name = suggested_blob_filename(&report.namespace, mime);
                    let out_cmd = format!("s2 get {} --out {file_name}", report.namespace);
                    let raw_cmd = format!("s2 get {} --raw", report.namespace);
                    format_next(&[&out_cmd, &raw_cmd, &desc_cmd])
                }
            }
        }
        NamespaceValue::Subtree { entries } => {
            if entries.is_empty() {
                let _ = writeln!(out, "  (empty)");
            } else {
                let key_width = entries
                    .keys()
                    .map(|k| k.chars().count())
                    .max()
                    .unwrap_or(0)
                    .max(8);
                for (k, v) in entries {
                    let _ = writeln!(out, "  {k:<key_width$} : {}", format_scalar_value(v));
                }
            }
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
        NamespaceValue::ConsoleScreen(screen) => {
            let enc = if screen.unicode { "unicode" } else { "ascii" };
            let col_mode = if screen.has_color { "color" } else { "mono" };
            let header = format!(
                "CONSOLE: {} ({}x{}, cursor={},{}, {enc}, {col_mode})",
                screen.id, screen.cols, screen.rows, screen.cursor_x, screen.cursor_y
            );
            let border = "─".repeat(header.chars().count().max(48));
            let _ = writeln!(out, "{border}");
            let _ = writeln!(out, "{header}");
            let _ = writeln!(out, "{border}");
            let rows: &[String] = if screen.has_color && !screen.ansi_lines.is_empty() {
                &screen.ansi_lines
            } else {
                &screen.lines
            };
            for line in rows {
                let _ = writeln!(out, "{line}");
            }
            let _ = writeln!(out, "{border}");
            let watch_cmd = if screen.active {
                "s2 watch console".to_owned()
            } else {
                format!("s2 watch console/{}", screen.id)
            };
            format_next(&[
                &watch_cmd,
                "s2 console.vts",
                "s2 console as image/png --out console.png",
            ])
        }
        NamespaceValue::Null => {
            let _ = writeln!(out, "  value : null");
            format_next(&[&desc_cmd, "s2 capabilities"])
        }
    };

    let mut out = trim_trailing_newline(out);
    out.push_str("\n\n");
    out.push_str(&next_line);
    out
}

fn render_namespace_receipt(receipt: &NamespaceReceipt) -> String {
    let mut out = String::new();
    let mode_tag = if receipt.dry_run { "DRY-RUN" } else { "LIVE" };
    let _ = writeln!(
        out,
        "NAMESPACE RECEIPT: {} {} [{mode_tag}]",
        receipt.namespace, receipt.verb
    );
    let _ = writeln!(
        out,
        "  outcome   : {} (backend={}, elevation_required={}, elapsed={}ms)",
        receipt.outcome, receipt.backend, receipt.elevation_required, receipt.elapsed_ms
    );
    let _ = writeln!(out, "  message   : {}", receipt.message);
    if let Some(ref prev) = receipt.previous {
        let _ = writeln!(out, "  previous  : {}", format_scalar_value(prev));
    }
    if let Some(ref curr) = receipt.current {
        let _ = writeln!(out, "  current   : {}", format_scalar_value(curr));
    }
    if let Some(ref act) = receipt.native_action {
        let _ = writeln!(out, "  native    : {act}");
    }
    if let Some(ref cmd) = receipt.inspect_cmd {
        let _ = writeln!(out, "  inspect   : {cmd}");
    }

    let desc_cmd = format!("s2 describe {}", receipt.namespace);
    let inspect = receipt
        .inspect_cmd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let next_line = if receipt.dry_run {
        match inspect {
            Some(cmd) => format_next(&["drop --dry-run to apply", cmd, &desc_cmd]),
            None => format_next(&["drop --dry-run to apply", &desc_cmd]),
        }
    } else {
        match inspect {
            Some(cmd) => format_next(&[cmd, &desc_cmd, "s2 capabilities"]),
            None => format_next(&[&desc_cmd, "s2 capabilities"]),
        }
    };
    let mut out = trim_trailing_newline(out);
    out.push_str("\n\n");
    out.push_str(&next_line);
    out
}

fn choose_table_columns(
    domain: &str,
    rows: &[HashMap<String, Value>],
    details: bool,
    explicit_select: Option<&[String]>,
) -> Vec<String> {
    // 1. Caller explicitly passed `select f1,f2,...`: honor exact order.
    if let Some(sel) = explicit_select
        && !sel.is_empty()
    {
        return sel.to_vec();
    }

    // Collect every key actually present across rows.
    let mut present: HashSet<String> = HashSet::new();
    for row in rows {
        for k in row.keys() {
            present.insert(k.clone());
        }
    }

    // 2. Default concise summary columns when `!details`.
    if !details
        && let Some(defaults) = default_columns_for_domain(domain)
    {
        let matched: Vec<String> = defaults
            .iter()
            .filter(|col| present.contains(**col))
            .map(|col| (*col).to_owned())
            .collect();
        if !matched.is_empty() {
            return matched;
        }
    }

    // 3. Full columns (`details`, unknown domain, or aggregate/group rows): schema order + sorted extras.
    let mut cols = Vec::new();
    let mut seen = HashSet::new();
    for col in schema_column_order(domain) {
        if present.contains(&col) && seen.insert(col.clone()) {
            cols.push(col);
        }
    }
    let mut extras: Vec<String> = present
        .into_iter()
        .filter(|k| !seen.contains(k))
        .collect();
    extras.sort();
    cols.extend(extras);
    cols
}

fn flatten_object_ordered(
    row: &Value,
    domain: &str,
    explicit_select: Option<&[String]>,
) -> Vec<(String, Value)> {
    let mut map = HashMap::new();
    collect_flat_map(row, None, &mut map);

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    if let Some(sel) = explicit_select
        && !sel.is_empty()
    {
        for col in sel {
            if let Some(v) = map.get(col)
                && seen.insert(col.clone())
            {
                out.push((col.clone(), v.clone()));
            }
        }
    }

    for col in schema_column_order(domain) {
        if let Some(v) = map.get(&col)
            && seen.insert(col.clone())
        {
            out.push((col, v.clone()));
        }
    }

    let mut extras: Vec<String> = map
        .keys()
        .filter(|k| !seen.contains(*k))
        .cloned()
        .collect();
    extras.sort();
    for k in extras {
        if let Some(v) = map.get(&k) {
            out.push((k, v.clone()));
        }
    }

    out
}

fn collect_flat_map(val: &Value, prefix: Option<&str>, out: &mut HashMap<String, Value>) {
    match val {
        Value::Object(map) => {
            if map.is_empty() {
                if let Some(p) = prefix {
                    out.insert(p.to_owned(), Value::Object(serde_json::Map::new()));
                }
                return;
            }
            for (k, v) in map {
                let next_key = match prefix {
                    Some(p) => format!("{p}.{k}"),
                    None => k.clone(),
                };
                if v.is_object() {
                    collect_flat_map(v, Some(&next_key), out);
                } else {
                    out.insert(next_key, v.clone());
                }
            }
        }
        other => {
            if let Some(p) = prefix {
                out.insert(p.to_owned(), other.clone());
            }
        }
    }
}

fn is_ratio_column(col: &str) -> bool {
    matches!(
        col,
        "usage_ratio" | "memory_share" | "utilization_ratio"
    )
}

fn is_numeric_column(col: &str, rows: &[HashMap<String, Value>]) -> bool {
    if is_ratio_column(col) {
        return true;
    }
    let mut saw_non_null = false;
    for r in rows {
        if let Some(v) = r.get(col) {
            match v {
                Value::Null => {}
                Value::Number(_) => saw_non_null = true,
                _ => return false,
            }
        }
    }
    saw_non_null
}

fn format_card_value(col: &str, val: &Value) -> String {
    if is_ratio_column(col)
        && let Some(f) = val.as_f64()
    {
        return format!("{:.1}% ({:.4})", f * 100.0, f);
    }
    match val {
        Value::Null => "-".to_owned(),
        Value::String(s) if s.trim().is_empty() => "-".to_owned(),
        Value::String(s) => clean_single_line(s),
        other => format_scalar_value(other),
    }
}

fn format_table_cell(col: &str, val: &Value, truncate_long: bool) -> String {
    if is_ratio_column(col)
        && let Some(f) = val.as_f64()
    {
        return format!("{:.1}%", f * 100.0);
    }
    let raw = match val {
        Value::Null => "-".to_owned(),
        Value::String(s) if s.trim().is_empty() => "-".to_owned(),
        Value::String(s) => clean_single_line(s),
        other => format_scalar_value(other),
    };
    if !truncate_long {
        return raw;
    }
    let max_len = match col {
        "description" => Some(56),
        "name" | "detail" => Some(44),
        "adapter" | "display_name" => Some(36),
        "binary_path" | "exe_path" | "native_instance_id" => Some(48),
        _ => None,
    };
    match max_len {
        Some(limit) => truncate_cell(&raw, limit),
        None => raw,
    }
}

fn format_scalar_value(val: &Value) -> String {
    match val {
        Value::Null => "-".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(f) = n.as_f64() {
                format!("{f:.2}")
            } else {
                n.to_string()
            }
        }
        Value::String(s) => clean_single_line(s),
        Value::Array(arr) => {
            let items: Vec<String> = arr.iter().map(format_scalar_value).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Object(_) => val.to_string(),
    }
}

fn render_table(headers: &[&str], rows: &[Vec<String>], right_align: &[bool]) -> String {
    let col_count = headers.len();
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate().take(col_count) {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }

    let mut out = String::new();
    // Header line
    write_table_line(&mut out, headers, &widths, right_align);
    out.push('\n');
    // Separator line
    let seps: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
    let sep_refs: Vec<&str> = seps.iter().map(String::as_str).collect();
    write_table_line(&mut out, &sep_refs, &widths, &vec![false; col_count]);

    for row in rows {
        out.push('\n');
        let cell_refs: Vec<&str> = (0..col_count)
            .map(|i| row.get(i).map(String::as_str).unwrap_or("-"))
            .collect();
        write_table_line(&mut out, &cell_refs, &widths, right_align);
    }

    out
}

fn write_table_line(out: &mut String, cells: &[&str], widths: &[usize], right_align: &[bool]) {
    let last_idx = cells.len().saturating_sub(1);
    for (i, (&cell, &width)) in cells.iter().zip(widths.iter()).enumerate() {
        if i > 0 {
            out.push_str("  ");
        }
        let align_right = right_align.get(i).copied().unwrap_or(false);
        let len = cell.chars().count();
        let pad = width.saturating_sub(len);
        if align_right {
            for _ in 0..pad {
                out.push(' ');
            }
            out.push_str(cell);
        } else {
            out.push_str(cell);
            // Avoid trailing whitespace on the last column.
            if i < last_idx {
                for _ in 0..pad {
                    out.push(' ');
                }
            }
        }
    }
}

// ============================================================================
// Formatting Utilities
// ============================================================================

fn format_next(items: &[&str]) -> String {
    format!("next: {}", items.join("  |  "))
}

fn format_blast_radius_preview(total_count: usize, services: &[String], max_items: usize) -> String {
    if services.is_empty() || max_items == 0 {
        return String::new();
    }
    let shown: Vec<&str> = services
        .iter()
        .take(max_items)
        .map(String::as_str)
        .collect();
    let remaining = total_count.max(services.len()).saturating_sub(shown.len());
    if remaining > 0 {
        format!("{}, ... (+{remaining} more)", shown.join(", "))
    } else {
        shown.join(", ")
    }
}

fn format_receipt_outcome(outcome: ReceiptOutcome) -> &'static str {
    match outcome {
        ReceiptOutcome::planned_dry_run => "planned_dry_run",
        ReceiptOutcome::converged => "converged",
        ReceiptOutcome::already_satisfied => "already_satisfied",
        ReceiptOutcome::elevation_required => "elevation_required",
        ReceiptOutcome::timeout_unconverged => "timeout_unconverged",
        ReceiptOutcome::unsupported_backend => "unsupported_backend",
        ReceiptOutcome::failed => "failed",
    }
}

fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let rem = secs % 60;

    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m {rem}s")
    } else if mins > 0 {
        format!("{mins}m {rem}s")
    } else {
        format!("{rem}s")
    }
}

fn format_signed_mib(delta: i64) -> String {
    if delta > 0 {
        format!("+{delta} MiB")
    } else {
        format!("{delta} MiB")
    }
}

fn format_mib(mb: u64) -> String {
    if mb >= 1_048_576 {
        format!("{:.2} TiB", (mb as f64) / 1_048_576.0)
    } else if mb >= 1024 {
        format!("{:.1} GiB", (mb as f64) / 1024.0)
    } else {
        format!("{mb} MiB")
    }
}

fn format_gib(gib: f64) -> String {
    if gib >= 1024.0 {
        format!("{:.2} TiB", gib / 1024.0)
    } else {
        format!("{gib:.1} GiB")
    }
}

fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

fn clean_single_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_cell(s: &str, max_chars: usize) -> String {
    let clean = clean_single_line(s);
    let count = clean.chars().count();
    if count <= max_chars {
        return clean;
    }
    if max_chars <= 3 {
        return clean.chars().take(max_chars).collect();
    }
    let mut truncated: String = clean.chars().take(max_chars - 3).collect();
    truncated.push_str("...");
    truncated
}

fn trim_trailing_newline(mut s: String) -> String {
    while s.ends_with('\n') {
        s.pop();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use s2_engine::{FixtureAdapter, S2Engine};
    use std::sync::Arc;

    fn fixture_engine() -> Arc<S2Engine> {
        Arc::new(S2Engine::new(Arc::new(FixtureAdapter)))
    }

    #[test]
    fn renders_all_cold_discovery_responses_without_ansi() {
        let engine = fixture_engine();

        for cmd in ["help", "describe", "describe devices", "describe services", r#"ask "gpu vram""#] {
            let resp = engine.execute_str(cmd).expect(cmd);
            let text = render_response(&resp);
            assert!(!text.is_empty(), "empty render for `{cmd}`");
            assert!(
                !text.contains('\x1b'),
                "ANSI escape found in render for `{cmd}`"
            );
        }

        let help = render_response(&engine.execute_str("help").unwrap());
        assert!(help.contains("s2 card"));
        assert!(help.contains("s2 doctor"));
        assert!(help.contains("s2 lan cards"));
        assert!(help.contains("s2 lan/all doctor"));
        assert!(help.contains("s2 snapshot [path]"));
        assert!(help.contains("s2 diff <path>"));
        assert!(help.contains("s2 serve [--bind 0.0.0.0:7722] [--read-only] [--no-mdns]"));
        assert!(help.contains("--json"));
        assert!(help.contains("--changes-only|--no-initial"));
        assert!(help.contains("start|stop|restart|enable|disable"));
        assert!(help.contains("having exports"));
        assert!(help.contains("having dependencies"));
        assert!(help.contains("s2 memory also storage"));

        let ov = render_response(&engine.execute_str("describe").unwrap());
        assert!(ov.contains("DOMAIN"));
        assert!(ov.contains("ARCHETYPE"));
        assert!(ov.contains("services"));

        let dev = render_response(&engine.execute_str("describe devices").unwrap());
        assert!(dev.contains("[synthetic]"));
        assert!(dev.contains("port.connector"));
        assert!(dev.contains("SUB-COLLECTIONS (having):"));

        let ask = render_response(&engine.execute_str(r#"ask "gpu vram""#).unwrap());
        assert!(ask.contains("#1 ["));
        assert!(ask.contains("run    :"));
        assert!(ask.contains("web    :"));
    }

    #[test]
    fn renders_host_rollup_and_doctor_cards() {
        let engine = fixture_engine();

        let rollup = render_response(&engine.execute_str("this").unwrap());
        assert!(rollup.contains("HOST TRIAGE: node-zero"));
        assert!(rollup.contains("dram"));
        assert!(rollup.contains("gpu / vram"));
        assert!(rollup.contains("GiB") || rollup.contains("TiB"));
        assert!(rollup.contains("services"));
        assert!(rollup.contains("sockets"));
        assert!(rollup.contains("ATTENTION"));
        assert!(!rollup.contains('\x1b'));

        let doctor = render_response(&engine.execute_str("this doctor").unwrap());
        assert!(doctor.contains("DOCTOR AUDIT: node-zero"));
        assert!(doctor.contains("DEVICE_LINK_FULL_SPEED"));
        assert!(doctor.contains("SERVICE_NOT_CRASHED"));
        assert!(doctor.contains("SENSITIVE_PORT_EXPOSURE"));
        assert!(doctor.contains("inspect:"));
    }

    #[test]
    fn renders_aggregate_columns_and_page_cursor() {
        let engine = S2Engine::new(std::sync::Arc::new(s2_engine::FixtureAdapter));
        let groups = engine.execute_str(r#"services group_by status aggregate '{"service_total":{"op":"count"}}'"#).unwrap();
        assert!(render_response(&groups).to_lowercase().contains("service_total"));
        let page = engine.execute_str("services orderby id take 1 page").unwrap();
        let rendered = render_response(&page);
        let S2Response::QueryPage {next_cursor: Some(cursor), ..} = page else {panic!("expected another page")};
        assert!(rendered.contains(&cursor));
    }

    #[test]
    fn renders_query_table_and_single_row_vertical_card() {
        let engine = fixture_engine();

        // Multi-row services query uses concise default summary columns.
        let multi = render_response(&engine.execute_str("this services").unwrap());
        assert!(multi.contains("SERVICES"));
        assert!(multi.contains("working_set_mb"));
        assert!(multi.contains("exposure"));
        assert!(multi.contains("dependents_running"));
        assert!(multi.contains("description"));
        assert!(multi.contains("rows: 4 (of 4 total)"));
        // Default summary hides verbose binary_path column.
        assert!(!multi.contains("binary_path"));

        // `details` includes all columns.
        let detailed = render_response(&engine.execute_str("this services details").unwrap());
        assert!(detailed.contains("binary_path"));
        assert!(detailed.contains("exit_code_meaning"));
        assert!(detailed.contains("recovery_action"));

        // Single-row point lookup renders as a vertical key-value card with every field untruncated.
        let one = render_response(&engine.execute_str("this service Spooler").unwrap());
        assert!(one.contains("id                 : Spooler"));
        assert!(one.contains("description        :"));
        assert!(one.contains("exit_code_meaning  : ERROR_PROCESS_ABORTED"));
        assert!(one.contains("trigger_started    :"));
        assert!(one.contains("recovery_action    : restart"));
        assert!(one.contains("depends_on_count   : 1"));
        assert!(one.contains("listening_ports    : 0"));
        assert!(one.contains("binary_path        :"));
        assert!(one.contains("account            : LocalSystem"));
        assert!(one.contains("rows: 1 (of 1 total)"));

        // Single-row device point lookup shows full enriched hardware/driver metadata untruncated.
        let dev_one = render_response(&engine.execute_str("this device gpu-0").unwrap());
        assert!(dev_one.contains("link_detail        : PCIe Gen4 x16"));
        assert!(dev_one.contains("problem_reason     : OK"));
        assert!(dev_one.contains("driver_version     : 32.0.15.6636"));
        assert!(dev_one.contains("driver_date        : 2025-12-03"));
        assert!(dev_one.contains("export_target      : memory/vram-gpu-0"));
        assert!(dev_one.contains("native_instance_id : PCI\\VEN_10DE&DEV_2684"));
        assert!(dev_one.contains("rows: 1 (of 1 total)"));
    }

    #[test]
    fn renders_scalars_mutations_batches_and_json_errors() {
        let engine = fixture_engine();

        let count_text =
            render_response(&engine.execute_str("this services where status=up count").unwrap());
        assert_eq!(count_text, "COUNT (services): 3");

        let exists_text = render_response(
            &engine
                .execute_str("this devices where bus.bottlenecked exists")
                .unwrap(),
        );
        assert_eq!(exists_text, "EXISTS (devices): true");

        let mut_text = render_response(
            &engine
                .execute_str("this service Spooler restart --dry-run")
                .unwrap(),
        );
        assert!(mut_text.contains("MUTATION RECEIPT: services/Spooler restart [DRY-RUN]"));
        assert!(mut_text.contains("planned_dry_run"));
        assert!(!mut_text.contains("blast_radius  :"));
        assert!(mut_text.contains("native_action : sc.exe stop Spooler && sc.exe start Spooler"));
        assert!(mut_text.contains("inspect       : sc.exe qc Spooler"));

        // Stopping RpcSs reports running dependent blast radius warning line.
        let blast_text = render_response(
            &engine
                .execute_str("this service RpcSs stop --dry-run")
                .unwrap(),
        );
        assert!(blast_text.contains("MUTATION RECEIPT: services/RpcSs stop [DRY-RUN]"));
        assert!(blast_text.contains("blast_radius  : 1 running dependent service [Dhcp]"));

        let batch_text = render_response(&engine.execute_str("this memory also storage").unwrap());
        assert!(batch_text.contains("BATCH (concurrent, 2 steps)"));
        assert!(batch_text.contains("--- step 1/2 ---"));
        assert!(batch_text.contains("--- step 2/2 ---"));

        // JSON error serialization
        let err = engine.execute_str("this bogusdomain").unwrap_err();
        let json_err = render_error(&err, true, true);
        let parsed: Value = serde_json::from_str(&json_err).unwrap();
        assert!(parsed["error"].as_str().unwrap().contains("bogusdomain"));
        assert_eq!(parsed["kind"], "unknown_domain");
    }

    #[test]
    fn table_headers_use_exact_field_names_for_agent_copy_paste() {
        let engine = fixture_engine();
        let devs = render_response(&engine.execute_str("this devices").unwrap());
        assert!(devs.contains("port.connector"));
        assert!(devs.contains("link_detail"));
        assert!(devs.contains("bus.bottlenecked"));
        assert!(devs.contains("parent_id"));
        assert!(devs.contains("export_target"));
        assert!(devs.contains("driver_service"));
        assert!(devs.contains("PCIe Gen4 x16"));
        assert!(devs.contains("USB 2.0 (480 / 10000 Mbps)"));
        assert!(devs.contains("1000 / 2500 Mbps"));
        assert!(devs.contains("disk-ctrl-0"));
        assert!(devs.contains("storage/c"));
    }

    #[test]
    fn mutation_receipt_truncates_large_blast_radius_to_ten_with_remainder() {
        let services: Vec<String> = (1..=81).map(|i| format!("Svc{i:02}")).collect();
        let receipt = MutationReceipt {
            domain: "services".into(),
            entity_id: "RpcSs".into(),
            verb: "stop".into(),
            dry_run: true,
            outcome: ReceiptOutcome::planned_dry_run,
            converged: false,
            backend: "win32/scm".into(),
            elevation_required: true,
            pre_status: "up".into(),
            post_status: "up".into(),
            expected_status: "down".into(),
            elapsed_ms: 0,
            blast_radius_count: 81,
            blast_radius: services,
            impact: None,
            horizontal_routes: Vec::new(),
            message: "Dry-run plan".into(),
            native_action: "sc.exe stop RpcSs".into(),
            inspect_native: "sc.exe qc RpcSs".into(),
        };
        let rendered = render_response(&S2Response::Mutation(receipt));
        assert!(rendered.contains(
            "blast_radius  : 81 running dependent services [Svc01, Svc02, Svc03, Svc04, Svc05, Svc06, Svc07, Svc08, Svc09, Svc10, ... (+71 more)]"
        ));
    }

    #[test]
    fn mutation_receipt_renders_unavailable_and_structured_service_impact_plans() {
        use s2_spec::{ServiceImpactPlan, ServiceVerb};

        let unavailable = MutationReceipt {
            domain: "services".into(),
            entity_id: "RpcSs".into(),
            verb: "stop".into(),
            dry_run: true,
            outcome: ReceiptOutcome::planned_dry_run,
            converged: false,
            backend: "windows/win32-scm".into(),
            elevation_required: true,
            pre_status: "up".into(),
            post_status: "up".into(),
            expected_status: "down".into(),
            elapsed_ms: 0,
            blast_radius_count: 0,
            blast_radius: Vec::new(),
            impact: Some(ServiceImpactPlan::unavailable(
                "RpcSs",
                ServiceVerb::stop,
                "SCM ERROR_ACCESS_DENIED",
            )),
            horizontal_routes: Vec::new(),
            message: "Dry-run plan; impact unknown (coverage=unavailable: SCM ERROR_ACCESS_DENIED)"
                .into(),
            native_action: "sc.exe stop RpcSs".into(),
            inspect_native: "sc.exe qc RpcSs".into(),
        };
        let unavail_text = render_response(&S2Response::Mutation(unavailable));
        assert!(unavail_text.contains(
            "  impact        : UNKNOWN (coverage=unavailable: SCM ERROR_ACCESS_DENIED)"
        ));
        assert!(!unavail_text.contains("0 dependents"));

        let structured = MutationReceipt {
            domain: "services".into(),
            entity_id: "db".into(),
            verb: "disable".into(),
            dry_run: true,
            outcome: ReceiptOutcome::planned_dry_run,
            converged: false,
            backend: "linux/systemd".into(),
            elevation_required: true,
            pre_status: "auto".into(),
            post_status: "auto".into(),
            expected_status: "disabled".into(),
            elapsed_ms: 0,
            blast_radius_count: 2,
            blast_radius: vec!["api".into(), "dormant".into()],
            impact: Some(ServiceImpactPlan {
                target_id: "db".into(),
                verb: ServiceVerb::disable,
                coverage: CoverageState::Available,
                coverage_reason: None,
                immediate_confirmed: Vec::new(),
                immediate_potential: Vec::new(),
                next_boot_confirmed: vec!["api".into(), "dormant".into()],
                next_boot_potential: vec!["metrics".into()],
            }),
            horizontal_routes: Vec::new(),
            message: "Dry-run plan".into(),
            native_action: "systemctl disable db".into(),
            inspect_native: "systemctl status db".into(),
        };
        let structured_text = render_response(&S2Response::Mutation(structured));
        assert!(structured_text.contains("blast_radius  : 2 autostart dependent services [api, dormant]"));
        assert!(structured_text.contains("impact (boot) : 2 confirmed [api, dormant] | 1 potential [metrics]"));
        assert!(!structured_text.contains("impact (now)"));
    }

    #[test]
    fn renders_machine_card_and_lan_summary_table() {
        use s2_engine::FixtureFleetProvider;

        let engine = Arc::new(S2Engine::with_fleet(
            Arc::new(FixtureAdapter),
            Arc::new(FixtureFleetProvider),
        ));

        let card_resp = engine.execute_str("this card").expect("this card");
        let card_text = render_response(&card_resp);
        assert!(card_text.contains("MACHINE CARD: node-zero (local)"));
        assert!(card_text.contains("trust        : local"));
        assert!(!card_text.contains("https_url    :"));
        assert!(card_text.contains("os / arch    : windows |"));
        assert!(card_text.contains("cpu          :"));
        assert!(card_text.contains("memory       :"));
        assert!(card_text.contains("MiB DRAM |"));
        assert!(card_text.contains("MiB VRAM"));
        assert!(card_text.contains("storage      :"));
        assert!(card_text.contains("health       : attention"));
        assert!(card_text.contains("capabilities :"));
        assert!(!card_text.contains('\x1b'));

        let lan_resp = engine.execute_str("lan cards").expect("lan cards");
        let lan_text = render_response(&lan_resp);
        assert!(lan_text.starts_with("LAN ("), "unexpected lan header:\n{lan_text}");
        for col in [
            "id",
            "trust",
            "os",
            "arch",
            "cpu_cores",
            "dram_mb",
            "vram_mb",
            "storage_gb",
            "health",
            "anomalies",
            "address",
            "port",
            "mode",
        ] {
            assert!(lan_text.contains(col), "missing lan column `{col}`:\n{lan_text}");
        }
        assert!(lan_text.contains("rows: "), "expected row footer:\n{lan_text}");
    }

    #[test]
    fn renders_verified_card_https_url_and_grouped_explain_trace() {
        use s2_spec::{CardHealth, CardMode, CardTrust, ExplainStep};

        let verified_card = MachineCard {
            id: "stone-ember".into(),
            address: "192.168.1.42".into(),
            port: 7722,
            os: "linux".into(),
            distro: "Ubuntu 24.04".into(),
            arch: "x86_64".into(),
            init: "systemd".into(),
            mode: CardMode::Ro,
            cpu_brand: "AMD Ryzen 7".into(),
            cpu_cores: 8,
            cpu_threads: 16,
            dram_mb: 32768,
            gpu: "RTX 4070".into(),
            vram_mb: 12288,
            storage_gb: 1000,
            storage_buses: vec!["nvme".into()],
            caps: vec!["gpu".into(), "nvme".into()],
            health: CardHealth::Ok,
            anomalies: 0,
            coverage: s2_spec::CoverageState::Available,
            trust: CardTrust::Verified,
            https_url: "https://s2.stone-ember.internal".into(),
        };
        let card_text = render_response(&S2Response::Card(verified_card));
        assert!(card_text.contains("trust        : verified"));
        assert!(card_text.contains("https_url    : https://s2.stone-ember.internal"));
        assert!(!card_text.contains('\x1b'));

        let report = ExplainReport {
            target: "s2".into(),
            koi_connected: true,
            verdict: "Healthy end-to-end: Koi HTTPS route backed by listening socket".into(),
            steps: vec![
                ExplainStep {
                    axis: "horizontal".into(),
                    layer: "koi.dns".into(),
                    status: "ok".into(),
                    detail: "s2.node-zero.internal -> 192.168.1.10".into(),
                },
                ExplainStep {
                    axis: "vertical".into(),
                    layer: "s2.sockets".into(),
                    status: "ok".into(),
                    detail: "tcp 127.0.0.1:7722 listening (pid 412)".into(),
                },
            ],
            inspect_cmds: vec![
                "s2 sockets where port=7722".into(),
                "s2 process 412".into(),
            ],
        };
        let explain_text = render_response(&S2Response::Explain(report));
        assert!(explain_text.contains("EXPLAIN: s2 [mesh + host]"));
        assert!(explain_text.contains("[NETWORK & ROUTING]"));
        assert!(explain_text.contains("[HOST & SUBSTRATE]"));
        assert!(explain_text.contains("koi.dns"));
        assert!(explain_text.contains("s2.sockets"));
        assert!(!explain_text.ends_with('\n'));
        assert!(!explain_text.contains('\x1b'));
        assert_eq!(
            explain_text.lines().last(),
            Some("next: s2 sockets where port=7722  |  s2 doctor")
        );
    }

    #[test]
    fn renders_snapshot_diff_and_fleet_result() {
        use s2_spec::ServiceDelta;
        use std::collections::BTreeMap;

        let snap = HostSnapshot {
            timestamp_ms: 1_700_000_000_000,
            hostname: "node-zero".into(),
            dram_used_mb: 12_288,
            vram_used_mb: 4_096,
            sockets: vec!["tcp 127.0.0.1:7722 (s2)".into()],
            services: BTreeMap::from([
                ("EventLog".into(), "up".into()),
                ("Spooler".into(), "down".into()),
            ]),
            process_names: BTreeMap::from([(100, "init".into()), (200, "s2".into())]),
            anomaly_keys: vec!["services:SERVICE_NOT_CRASHED:Spooler".into()],
        };
        let snap_text = render_response(&S2Response::Snapshot {
            snapshot: snap.clone(),
            saved_to: Some("baseline.json".into()),
        });
        assert!(snap_text.contains("HOST SNAPSHOT: node-zero"));
        assert!(snap_text.contains("saved_to  : baseline.json"));
        assert!(snap_text.contains("12288 MiB DRAM used | 4096 MiB VRAM used"));
        assert!(snap_text.contains("1 sockets | 2 services | 2 processes | 1 anomalies"));

        let clean_diff = HostDiff::between(&snap, &snap);
        let clean_text = render_response(&S2Response::Diff(clean_diff));
        assert!(clean_text.contains("HOST DIFF: node-zero [CLEAN]"));
        assert!(clean_text.contains("DRAM 0 MiB | VRAM 0 MiB"));
        assert!(clean_text.contains("no structural drift"));

        let drift = HostDiff {
            baseline_hostname: "node-zero".into(),
            baseline_timestamp_ms: 1_000,
            current_timestamp_ms: 2_000,
            dram_delta_mb: 512,
            vram_delta_mb: -256,
            sockets_added: vec!["tcp 0.0.0.0:8080 (nginx)".into()],
            sockets_removed: vec!["tcp 127.0.0.1:7722 (s2)".into()],
            services_changed: vec![ServiceDelta {
                id: "Spooler".into(),
                before: "down".into(),
                after: "up".into(),
            }],
            processes_added: vec!["nginx (pid 300)".into()],
            processes_removed: vec!["s2 (pid 200)".into()],
            anomalies_added: vec!["sockets:SENSITIVE_PORT_EXPOSURE:tcp-0.0.0.0:5432".into()],
            anomalies_removed: vec!["services:SERVICE_NOT_CRASHED:Spooler".into()],
            clean: false,
        };
        let drift_text = render_response(&S2Response::Diff(drift));
        assert!(drift_text.contains("HOST DIFF: node-zero [DRIFT DETECTED]"));
        assert!(drift_text.contains("DRAM +512 MiB | VRAM -256 MiB"));
        assert!(drift_text.contains("+ tcp 0.0.0.0:8080 (nginx)"));
        assert!(drift_text.contains("- tcp 127.0.0.1:7722 (s2)"));
        assert!(drift_text.contains("~ Spooler: down -> up"));
        assert!(drift_text.contains("+ nginx (pid 300)"));
        assert!(drift_text.contains("- s2 (pid 200)"));
        assert!(drift_text.contains("+ sockets:SENSITIVE_PORT_EXPOSURE:tcp-0.0.0.0:5432"));
        assert!(drift_text.contains("- services:SERVICE_NOT_CRASHED:Spooler"));

        let fleet_resp = S2Response::FleetResult {
            target: "all".into(),
            scope: FleetOrderScope::PerHost,
            queried_hosts: vec!["gpu-rig-01".into(), "dead-box".into()],
            skipped_hosts: vec!["pi-zero".into()],
            failures: vec![FleetHostFailure {
                host: "dead-box".into(),
                kind: s2_spec::FleetFailureKind::Unreachable,
                error: "connection refused".into(),
            }],
            results: vec![FleetHostResponse {
                host: "gpu-rig-01".into(),
                response: S2Response::ScalarCount {
                    domain: "memory".into(),
                    count: 2,
                },
            }],
            peer_outcomes: Vec::new(),
            aggregation: None,
        };
        let fleet_text = render_response(&fleet_resp);
        assert!(fleet_text.contains("FLEET RESULT: lan/all (queried: 2, skipped: 1, failures: 1)"));
        assert!(fleet_text.contains("skipped : pi-zero (pruned by capability card)"));
        assert!(fleet_text.contains("--- gpu-rig-01 ---"));
        assert!(fleet_text.contains("COUNT (memory): 2"));
        assert!(fleet_text.contains("FAILURES (1):"));
        assert!(fleet_text.contains("- dead-box: connection refused"));
        assert!(!fleet_text.contains('\x1b'));
    }

    #[test]
    fn render_ask_clearly_marks_cold_catalog_and_avoids_ambiguous_ok() {
        let engine = S2Engine::new(Arc::new(FixtureAdapter));
        let ask = engine.ask("audit os issues");
        let first_domain = ask.matches[0].domain.clone();
        let text = render_response(&S2Response::Ask(ask));
        assert!(text.contains("ASK CATALOG: \"audit os issues\""));
        assert!(
            text.contains("Command directions only — run one of the commands below for live host data.")
        );
        assert!(text.contains("  run    : s2 doctor"));
        assert!(text.contains("(permissions: ready)"));
        assert!(!text.contains("auth: ok"));
        assert_eq!(
            text.lines().last(),
            Some(
                format!(
                    "next: run a command above  |  s2 doctor  |  s2 describe {first_domain}"
                )
                .as_str()
            )
        );
        assert!(!text.contains('\x1b'));
    }

    #[test]
    fn renders_uniform_next_affordance_across_all_primary_renderers() {
        use s2_engine::FixtureFleetProvider;
        use s2_spec::ServiceDelta;
        use std::collections::BTreeMap;

        let engine = Arc::new(S2Engine::with_fleet(
            Arc::new(FixtureAdapter),
            Arc::new(FixtureFleetProvider),
        ));

        let assert_footer = |label: &str, text: &str, expected_last_line: &str| {
            assert!(!text.contains('\x1b'), "ANSI escape found in {label}");
            assert!(!text.ends_with('\n'), "trailing newline found in {label}");
            assert_eq!(
                text.lines().last(),
                Some(expected_last_line),
                "unexpected next footer for {label}:\n{text}"
            );
        };

        // 1. ask (matches and no matches)
        let ask_match = engine.ask("gpu vram");
        let ask_first = ask_match.matches[0].domain.clone();
        assert_footer(
            "ask (matches)",
            &render_response(&S2Response::Ask(ask_match)),
            &format!("next: run a command above  |  s2 doctor  |  s2 describe {ask_first}"),
        );
        let ask_empty = AskResponse {
            query: "zzz_unmatched_query".into(),
            target: "this".into(),
            cold_inert: true,
            matches: Vec::new(),
            tip: String::new(),
        };
        assert_footer(
            "ask (no matches)",
            &render_response(&S2Response::Ask(ask_empty)),
            "next: run a command above  |  s2 doctor  |  s2 describe",
        );

        // 2. describe overview
        let ov = render_response(&engine.execute_str("describe").unwrap());
        assert_footer(
            "describe overview",
            &ov,
            "next: s2 doctor  |  s2 this  |  s2 describe <domain>  |  s2 ask \"<goal>\"",
        );

        // 3. describe domain variants: lan, this, card, doctor, devices
        assert_footer(
            "describe lan",
            &render_response(&engine.execute_str("describe lan").unwrap()),
            "next: s2 lan cards  |  s2 lan/all doctor  |  s2 watch lan",
        );
        assert_footer(
            "describe this",
            &render_response(&engine.execute_str("describe this").unwrap()),
            "next: s2 this  |  s2 doctor  |  s2 snapshot",
        );
        assert_footer(
            "describe card",
            &render_response(&engine.execute_str("describe spec").unwrap()),
            "next: s2 card  |  s2 doctor  |  s2 snapshot",
        );
        assert_footer(
            "describe doctor",
            &render_response(&engine.execute_str("describe audit").unwrap()),
            "next: s2 doctor  |  s2 this  |  s2 snapshot",
        );
        assert_footer(
            "describe devices",
            &render_response(&engine.execute_str("describe devices").unwrap()),
            "next: s2 devices  |  s2 watch devices  |  s2 doctor",
        );

        // 4. host rollup (`s2 this`)
        let this_text = render_response(&engine.execute_str("this").unwrap());
        assert!(this_text.contains("s2 doctor"));
        assert_footer(
            "this",
            &this_text,
            "next: s2 doctor  |  s2 card  |  s2 snapshot  |  s2 watch services",
        );

        // 5. card (`s2 card`)
        let card_text = render_response(&engine.execute_str("this card").unwrap());
        assert_footer(
            "card",
            &card_text,
            "next: s2 doctor  |  s2 lan cards  |  s2 snapshot  |  s2 watch services",
        );

        // 6. doctor (with findings and healthy/no findings)
        let doctor_resp = engine.execute_str("this doctor").unwrap();
        let first_inspect = match &doctor_resp {
            S2Response::Doctor(report) => report.findings[0].inspect_cmd.clone(),
            other => panic!("expected Doctor response, got {other:?}"),
        };
        assert_footer(
            "doctor (findings)",
            &render_response(&doctor_resp),
            &format!("next: {first_inspect}  |  s2 snapshot  |  s2 watch services"),
        );
        let healthy_doctor = DoctorReport {
            hostname: "node-zero".into(),
            health: CardHealth::Ok,
            coverage: s2_spec::ObservationCoverage::from_sources(vec![
                s2_spec::SourceObservation::available(
                    "memory",
                    "test/adapter",
                    12,
                    1_700_000_000_000,
                    None,
                ),
            ]),
            anomaly_count: 0,
            total_checks_evaluated: 12,
            findings: Vec::new(),
        };
        assert_footer(
            "doctor (healthy)",
            &render_response(&S2Response::Doctor(healthy_doctor)),
            "next: s2 this  |  s2 card  |  s2 snapshot  |  s2 watch services",
        );

        // 7. query results: devices (multi-row, single-row, empty) and lan (with peer id and empty)
        assert_footer(
            "devices (multi)",
            &render_response(&engine.execute_str("this devices").unwrap()),
            "next: s2 describe devices  |  s2 watch devices  |  s2 doctor",
        );
        assert_footer(
            "devices (single)",
            &render_response(&engine.execute_str("this device gpu-0").unwrap()),
            "next: s2 describe devices  |  s2 watch devices  |  s2 doctor",
        );
        assert_footer(
            "devices (empty)",
            &render_response(&engine.execute_str("this devices where id = nope").unwrap()),
            "next: s2 describe devices  |  s2 watch devices  |  s2 doctor",
        );

        let lan_resp = engine.execute_str("lan cards").unwrap();
        let first_lan_id = match &lan_resp {
            S2Response::QueryResult { rows, .. } => {
                rows[0]["id"].as_str().unwrap().to_owned()
            }
            other => panic!("expected QueryResult for lan cards, got {other:?}"),
        };
        assert_footer(
            "lan (non-empty)",
            &render_response(&lan_resp),
            &format!("next: s2 lan/{first_lan_id} doctor  |  s2 lan/all doctor  |  s2 watch lan"),
        );
        assert_footer(
            "lan (empty)",
            &render_response(&engine.execute_str("lan cards where id = nonexistent").unwrap()),
            "next: s2 lan/all doctor  |  s2 watch lan",
        );

        // 8. snapshot (with and without saved_to)
        let snap = HostSnapshot {
            timestamp_ms: 1_700_000_000_000,
            hostname: "node-zero".into(),
            dram_used_mb: 12_288,
            vram_used_mb: 4_096,
            sockets: vec![],
            services: BTreeMap::new(),
            process_names: BTreeMap::new(),
            anomaly_keys: vec![],
        };
        assert_footer(
            "snapshot (saved_to Some)",
            &render_response(&S2Response::Snapshot {
                snapshot: snap.clone(),
                saved_to: Some("baseline.json".into()),
            }),
            "next: s2 diff baseline.json  |  s2 doctor  |  s2 watch services",
        );
        assert_footer(
            "snapshot (saved_to None)",
            &render_response(&S2Response::Snapshot {
                snapshot: snap.clone(),
                saved_to: None,
            }),
            "next: s2 doctor  |  s2 watch services",
        );

        // 9. diff (clean and drifted)
        let clean_diff = HostDiff::between(&snap, &snap);
        assert_footer(
            "diff (clean)",
            &render_response(&S2Response::Diff(clean_diff)),
            "next: s2 doctor  |  s2 snapshot  |  s2 watch services",
        );
        let drifted_diff = HostDiff {
            baseline_hostname: "node-zero".into(),
            baseline_timestamp_ms: 1_000,
            current_timestamp_ms: 2_000,
            dram_delta_mb: 128,
            vram_delta_mb: 0,
            sockets_added: vec![],
            sockets_removed: vec![],
            services_changed: vec![ServiceDelta {
                id: "Spooler".into(),
                before: "down".into(),
                after: "up".into(),
            }],
            processes_added: vec![],
            processes_removed: vec![],
            anomalies_added: vec![],
            anomalies_removed: vec![],
            clean: false,
        };
        assert_footer(
            "diff (drifted)",
            &render_response(&S2Response::Diff(drifted_diff)),
            "next: s2 doctor  |  s2 snapshot  |  s2 watch services",
        );

        // 10. mutation (dry_run true and false)
        let dry_mut = render_response(
            &engine
                .execute_str("this service Spooler restart --dry-run")
                .unwrap(),
        );
        assert_footer(
            "mutation (dry_run)",
            &dry_mut,
            "next: drop --dry-run to apply  |  s2 watch services Spooler",
        );
        let live_receipt = MutationReceipt {
            domain: "services".into(),
            entity_id: "Spooler".into(),
            verb: "restart".into(),
            dry_run: false,
            outcome: ReceiptOutcome::converged,
            converged: true,
            backend: "win32/scm".into(),
            elevation_required: true,
            pre_status: "down".into(),
            post_status: "up".into(),
            expected_status: "up".into(),
            elapsed_ms: 42,
            blast_radius_count: 0,
            blast_radius: vec![],
            impact: None,
            horizontal_routes: Vec::new(),
            message: "Restarted Spooler".into(),
            native_action: "sc.exe start Spooler".into(),
            inspect_native: "sc.exe qc Spooler".into(),
        };
        assert_footer(
            "mutation (live)",
            &render_response(&S2Response::Mutation(live_receipt)),
            "next: s2 service Spooler  |  s2 watch services Spooler  |  s2 doctor",
        );
    }

    #[test]
    fn renders_namespace_blobs_subtrees_receipts_descriptors_and_unavailable_errors() {
        let engine = fixture_engine();

        // 1. Text blob (`s2 get clipboard`)
        let text_clip = render_response(&engine.execute_str("get clipboard.content").unwrap());
        assert!(text_clip.contains("system.clipboard"));
        assert!(text_clip.contains("text/plain;charset=utf-8"));
        assert!(text_clip.contains("S2 Semantic Substrate clipboard fixture"));
        assert!(!text_clip.contains('\x1b'));
        assert!(!text_clip.ends_with('\n'));
        assert_eq!(
            text_clip.lines().last(),
            Some("next: s2 get clipboard.formats  |  s2 get clipboard.content --raw")
        );

        // 2. Binary blob (`s2 get clipboard image/png`)
        let bin_clip = render_response(&engine.execute_str("get clipboard.content image/png").unwrap());
        assert!(bin_clip.contains("image/png (4.0 KiB) — use --out <file> or --raw"));
        assert!(bin_clip.contains("bytes   : 4096"));
        assert!(bin_clip.contains("preview : <image/png, 4096 bytes>"));
        assert!(!bin_clip.contains('\x1b'));
        assert_eq!(
            bin_clip.lines().last(),
            Some("next: s2 get clipboard.content --out <file>  |  s2 get clipboard.formats")
        );

        // 3. Subtree (`s2 get audio`)
        let subtree = render_response(&engine.execute_str("get audio").unwrap());
        assert!(subtree.contains("system.audio (subtree"));
        assert!(!subtree.contains('\x1b'));
        assert_eq!(
            subtree.lines().last(),
            Some("next: s2 describe system.audio  |  s2 capabilities")
        );

        // 4. Namespace receipt (`s2 set audio.volume 0.5 --dry-run`)
        let receipt = render_response(&engine.execute_str("set audio.volume 0.5 --dry-run").unwrap());
        assert!(receipt.contains("NAMESPACE RECEIPT: system.audio.volume set [DRY-RUN]"));
        assert!(receipt.contains("planned_dry_run"));
        assert!(!receipt.contains('\x1b'));
        assert_eq!(
            receipt.lines().last(),
            Some("next: drop --dry-run to apply  |  s2 get system.audio.volume  |  s2 describe system.audio.volume")
        );

        // 5. Describe namespace (`s2 describe audio.devices.playback`)
        let desc = render_response(&engine.execute_str("describe audio.devices.playback").unwrap());
        assert!(desc.contains("CAPABILITY: system.audio.devices.playback"));
        assert!(desc.contains("ITEM PROPERTIES (/<key>.<member>):"));
        assert!(desc.contains(".volume"));
        assert!(!desc.contains('\x1b'));
        assert!(desc.lines().last().unwrap().starts_with("next: "));

        // 6. CapabilityUnavailable error prints error + available siblings + actionable hint
        let unavail = S2Error::CapabilityUnavailable {
            namespace: "system.audio.eq".into(),
            host: "node-zero".into(),
            reason: "equalizer control is not exposed by this host".into(),
            siblings: vec![
                "system.audio.volume".into(),
                "system.audio.muted".into(),
            ],
        };
        let rendered_err = render_error(&unavail, false, false);
        assert!(rendered_err.contains("error: capability `system.audio.eq` unavailable on `node-zero`"));
        assert!(rendered_err.contains("available siblings: system.audio.volume, system.audio.muted"));
        assert!(rendered_err.contains("hint : inspect a sibling with `s2 describe system.audio.volume` or run `s2 capabilities`"));
        assert!(!rendered_err.contains('\x1b'));
    }

    #[test]
    fn renders_display_blob_encoder_and_binary_wire_summary() {
        use s2_spec::{NamespaceAccess, NamespaceKind, NamespaceSensitivity};

        let jpeg_report = NamespaceReadReport {
            namespace: "system.display.preview".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Secret,
            backend: "win32/gdi".into(),
            value: NamespaceValue::Blob {
                mime: "image/jpeg".into(),
                bytes: 2048,
                text: None,
                preview: "image/jpeg 320x180 (rgb, 2048 B, win32/wic-jpeg)".into(),
                raw_bytes: vec![0xFF, 0xD8, 0xFF, 0xD9],
            },
        };
        let rendered = render_response(&S2Response::NamespaceRead(jpeg_report));
        assert!(rendered.contains("mime    : image/jpeg (2.0 KiB)"));
        assert!(rendered.contains("encoder : win32/wic-jpeg"));
        assert!(!rendered.contains('\x1b'));
        assert!(!rendered.ends_with('\n'));
        assert_eq!(
            rendered.lines().last(),
            Some("next: s2 get system.display.preview --out preview.jpg  |  s2 get system.display.preview --raw  |  s2 describe system.display.preview")
        );

        let cap_report = NamespaceReadReport {
            namespace: "system.display.capture/mon-2".into(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Secret,
            backend: "win32/gdi".into(),
            value: NamespaceValue::Blob {
                mime: "image/png".into(),
                bytes: 4096,
                text: None,
                preview: "image/png 640x360 (rgb, 4096 B, windows/wic-png)".into(),
                raw_bytes: vec![0x89, b'P', b'N', b'G'],
            },
        };
        let cap_rendered = render_response(&S2Response::NamespaceRead(cap_report));
        assert!(cap_rendered.contains("--out capture-mon-2.png"));

        let summary = render_binary_wire_summary("processes", "application/x-protobuf", 5, 412, "pb");
        assert!(summary.contains("BINARY WIRE OUTPUT: processes (application/x-protobuf)"));
        assert!(summary.contains("rows  : 5"));
        assert!(summary.contains("bytes : 412 B (412 B)"));
        assert!(!summary.contains('\x1b'));
        assert!(!summary.ends_with('\n'));
        assert_eq!(
            summary.lines().last(),
            Some("next: s2 processes ... --out processes.pb  |  s2 processes ... --raw")
        );
    }

    #[test]
    fn renders_help_and_watch_summary_for_media_pipelines() {
        let engine = fixture_engine();

        let help = render_response(&engine.execute_str("help").unwrap());
        assert!(help.contains("as wav"), "help missing `as wav`:\n{help}");
        assert!(help.contains("as mp4"), "help missing `as mp4`:\n{help}");
        assert!(help.contains("[+ <src2> ...]"), "help missing multi-track `+`:\n{help}");
        assert!(help.contains("screen.capture + audio as mp4"), "help:\n{help}");

        let wav_resp = engine.execute_str("watch audio take 2 within 1s as wav").unwrap();
        let wav_summary = render_response(&wav_resp);
        assert_eq!(
            wav_summary,
            "WATCH PIPELINE: audio (as: audio/wav, take: 2, within: 1000ms)"
        );

        let av_resp = engine
            .execute_str("watch screen.capture + audio within 5s as mp4")
            .unwrap();
        let av_summary = render_response(&av_resp);
        assert_eq!(
            av_summary,
            "WATCH PIPELINE: screen.capture + audio (as: video/mp4, within: 5000ms)"
        );
    }

    #[test]
    fn s2_04_renders_fleet_failure_kind_skip_reason_and_global_aggregation() {
        let resp = S2Response::FleetResult {
            target: "all".into(),
            scope: FleetOrderScope::Global,
            queried_hosts: vec!["gpu-rig-01".into(), "timeout-box".into()],
            skipped_hosts: vec!["cpu-only".into()],
            failures: vec![FleetHostFailure {
                host: "timeout-box".into(),
                kind: s2_spec::FleetFailureKind::Timeout,
                error: "read timed out".into(),
            }],
            results: vec![FleetHostResponse {
                host: "gpu-rig-01".into(),
                response: S2Response::ScalarCount {
                    domain: "memory".into(),
                    count: 2,
                },
            }],
            peer_outcomes: vec![
                FleetPeerOutcome {
                    host: "gpu-rig-01".into(),
                    status: FleetPeerStatus::Queried,
                    skip_reason: None,
                    failure_kind: None,
                    error: None,
                    row_count: Some(2),
                },
                FleetPeerOutcome {
                    host: "cpu-only".into(),
                    status: FleetPeerStatus::SkippedByCapability,
                    skip_reason: Some("confirmed no dedicated VRAM".into()),
                    failure_kind: None,
                    error: None,
                    row_count: None,
                },
                FleetPeerOutcome {
                    host: "timeout-box".into(),
                    status: FleetPeerStatus::Failed,
                    skip_reason: None,
                    failure_kind: Some(s2_spec::FleetFailureKind::Timeout),
                    error: Some("read timed out".into()),
                    row_count: None,
                },
            ],
            aggregation: Some(FleetAggregation {
                scope: FleetOrderScope::Global,
                total_rows: 2,
                returned_rows: 2,
                count: Some(2),
                exists: None,
                rows: Vec::new(),
            }),
        };

        let text = render_response(&resp);
        assert!(text.contains("scope   : global"), "text:\n{text}");
        assert!(text.contains("- cpu-only: confirmed no dedicated VRAM"), "text:\n{text}");
        assert!(text.contains("GLOBAL AGGREGATION (scope=global"), "text:\n{text}");
        assert!(text.contains("count  : 2"), "text:\n{text}");
        assert!(text.contains("- timeout-box: read timed out [timeout]"), "text:\n{text}");
    }
}
