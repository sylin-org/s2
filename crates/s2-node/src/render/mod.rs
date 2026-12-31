mod tables;
use tables::{
    choose_table_columns, clean_single_line, collect_flat_map, flatten_object_ordered,
    format_blast_radius_preview, format_card_value, format_gib, format_mib, format_next,
    format_receipt_outcome, format_scalar_value, format_signed_mib, format_table_cell,
    format_uptime, is_numeric_column, render_table, trim_trailing_newline, truncate_cell, yes_no,
};
mod card;
mod doctor;
mod explain;
mod fleet;
mod inventory;
mod receipt;
mod summary;

use card::{render_card, render_host_rollup};
use doctor::render_doctor;
use explain::render_explain;
use fleet::{render_diff, render_fleet_result, render_snapshot, render_workload_recommendation};
pub use fleet::{render_peer, render_summary};
pub use inventory::render_binary_wire_summary;
use inventory::{query_result_next_line, render_namespace_read, render_query_result};
use receipt::{render_batch, render_mutation, render_namespace_receipt};
pub use summary::render_setup;
use summary::{
    render_ask, render_describe_domain, render_describe_namespace, render_describe_overview,
    render_help, render_watch_summary,
};

use s2_engine::{
    AskResponse, BatchMode, FleetHostFailure, FleetHostResponse, HelpGuide, PipelineSource,
    S2Error, S2Response, WatchSpec, namespace_collection_schema, schema_for_domain,
};
use s2_spec::{
    AnomalyFinding, AnomalySeverity, AudioDirection, CardHealth, ConsoleDiffEvent, CoverageState,
    DoctorReport, DomainDescriptor, ExplainReport, FleetAggregation, FleetOrderScope,
    FleetPeerOutcome, FleetPeerStatus, HostDiff, HostRollup, HostSnapshot, MachineCard,
    MutationReceipt, NamespaceDescriptor, NamespaceReadReport, NamespaceReceipt, NamespaceValue,
    ReceiptOutcome, ResourcePath, S2StreamEvent, SetupCategory, SetupItemStatus, SetupReport,
    SubstrateOverview, WorkloadRecommendationReport,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

/// Renders any [`S2Response`] into a clean, token-dense plain-text view (zero ANSI escapes).
pub fn render_response(resp: &S2Response) -> String {
    render_for(resp, Subject::Local)
}

#[derive(Clone, Copy)]
enum Subject<'a> {
    Local,
    Member(&'a str),
}

impl<'a> Subject<'a> {
    fn label(self, local: &'a str) -> &'a str {
        match self {
            Self::Local => local,
            Self::Member(name) => name,
        }
    }

    /// Resolve a suggestion against its subject before presenting it. Do not
    /// concatenate arbitrary text into a fleet command or nest a fleet scope.
    fn command(self, hint: &str) -> Option<String> {
        let Self::Member(id) = self else {
            return Some(hint.to_owned());
        };
        if id.is_empty()
            || id.eq_ignore_ascii_case("all")
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        {
            return None;
        }
        let body = hint.trim().strip_prefix("s2 ")?.trim();
        let body = if body == "this" {
            ""
        } else {
            body.strip_prefix("this ").unwrap_or(body)
        };
        if body.contains(['\n', '\r']) {
            return None;
        }
        let text = format!("fleet/{id} {body}");
        let parsed = s2_engine::parse_command_str(text.trim_end()).ok()?;
        if !matches!(&parsed, s2_engine::S2Command::FleetExec {target_host, ..} if target_host == id)
        {
            return None;
        }
        parsed.plan().ok()?;
        Some(format!("s2 {}", text.trim_end()))
    }

    fn next(self, items: &[&str]) -> String {
        let items = items
            .iter()
            .filter_map(|cmd| self.command(cmd))
            .collect::<Vec<_>>();
        if items.is_empty() {
            String::new()
        } else {
            format!("next: {}", items.join("  |  "))
        }
    }

    fn of(peer: &'a FleetHostResponse) -> Self {
        if peer.local_read {
            Self::Local
        } else {
            Self::Member(&peer.host)
        }
    }
}

fn render_for(resp: &S2Response, subject: Subject<'_>) -> String {
    match resp {
        S2Response::Help(guide) => render_help(guide),
        S2Response::DescribeOverview(ov) => render_describe_overview(ov, subject),
        S2Response::DescribeDomain(desc) => render_describe_domain(desc, subject),
        S2Response::DescribeNamespace(desc) => render_describe_namespace(desc, subject),
        S2Response::Ask(ask) => render_ask(ask, subject),
        S2Response::HostRollup(rollup) => render_host_rollup(rollup, subject),
        S2Response::Card(card) => render_card(card, subject),
        S2Response::Doctor(report) => render_doctor(report, subject),
        S2Response::Setup(report) => render_setup(report),
        S2Response::Explain(report) => render_explain(report, subject),
        S2Response::Snapshot { snapshot, saved_to } => {
            render_snapshot(snapshot, saved_to.as_deref(), subject)
        }
        S2Response::Diff(diff) => render_diff(diff, subject),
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
            total_unfiltered,
            rows,
            details,
            applied_wire_query,
            ..
        }
        | S2Response::QueryPage {
            domain,
            archetype,
            total_unfiltered,
            rows,
            details,
            applied_wire_query,
            ..
        } => {
            let count = match resp {
                S2Response::QueryResult { count, .. } => *count,
                _ => rows.len(),
            };
            let mut result = render_query_result(
                domain,
                archetype,
                count,
                *total_unfiltered,
                rows,
                *details
                    || applied_wire_query.aggregate.is_some()
                    || applied_wire_query.group_by.is_some(),
                applied_wire_query.select.as_deref(),
            );
            if let S2Response::QueryResult {
                evidence: Some(e), ..
            } = resp
            {
                result.push_str(&format!(
                    "\nevidence  {} · {} confidence · {} · {} ms UTC",
                    e.basis, e.confidence, e.source, e.observed_at_ms
                ));
                if let Some(g) = &e.gap {
                    result.push_str(&format!("\ngap  {} · {}", g.code, g.explanation));
                    if let Some(next) = &g.remediation {
                        result.push_str(&format!("\noptional  {next}"));
                    }
                }
                if let Some(last) = &e.last_known {
                    result.push_str(&format!(
                        "\nprevious  {} · {} · {} ms UTC",
                        last.state, last.source, last.observed_at_ms
                    ));
                }
                result.push('\n');
            } else if let S2Response::QueryPage {
                has_more,
                next_cursor,
                ..
            } = resp
            {
                let _ = write!(result, "\nhas_more: {has_more}");
                if let Some(cursor) = next_cursor {
                    let _ = write!(result, "\nnext_cursor: {cursor}");
                }
                result.push('\n');
            }
            result.push_str(&query_result_next_line(domain, rows, subject));
            result
        }
        S2Response::ScalarCount { domain, count } => format!("COUNT ({domain}): {count}"),
        S2Response::ScalarExists { domain, exists } => format!("EXISTS ({domain}): {exists}"),
        S2Response::Mutation(receipt) => render_mutation(receipt, subject),
        S2Response::NamespaceRead(report) => render_namespace_read(report, subject),
        S2Response::SelectionActionReceipt(r) => receipt::render_selection(r, subject),
        S2Response::NamespaceReceipt(receipt) => render_namespace_receipt(receipt, subject),
        S2Response::Batch { mode, results } => render_batch(*mode, results, subject),
        S2Response::ClauseFailure { index, error } => format!("Step {} failed: {error}", index + 1),
        S2Response::WatchRequired(spec) => render_watch_summary(spec),
    }
}

/// Serializes any [`S2Response`] to deterministic pretty or compact JSON.
pub fn render_json(resp: &S2Response, compact: bool) -> String {
    resp.json_text(!compact)
        .unwrap_or_else(|e| json!({"error": e.to_string()}).to_string())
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
        if diff.changed_lines.len() == 1 {
            ""
        } else {
            "s"
        }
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
                "hint": "Run `s2 describe` to list all resources and monikers.",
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
                    "Run `s2 capability.inventory` to list active host capabilities.".to_owned()
                } else {
                    format!(
                        "Available siblings: {}. Inspect one with `s2 describe {}` or run `s2 capability.inventory`.",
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
            S2Error::Adapter(msg)
            | S2Error::Peer { message: msg, .. }
            | S2Error::AudioInterrupted(msg) => json!({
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
                "error: unknown domain `{requested}`\nhint : run `s2 describe` to see available resources and monikers"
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
                         hint : run `s2 capability.inventory` to list active host capabilities or `s2 describe` for domains"
                    )
                } else {
                    let first = &siblings[0];
                    format!(
                        "error: capability `{namespace}` unavailable on `{host}`: {reason}\n\
                         available siblings: {}\n\
                         hint : inspect a sibling with `s2 describe {first}` or run `s2 capability.inventory`",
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
            S2Error::Adapter(msg)
            | S2Error::Peer { message: msg, .. }
            | S2Error::AudioInterrupted(msg) => format!("error: {msg}"),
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

#[cfg(test)]
mod tests;
