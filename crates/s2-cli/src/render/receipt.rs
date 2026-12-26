use super::*;

fn receipt_header(resource: &str, verb: impl std::fmt::Display, dry_run: bool) -> String {
    let mode = if dry_run { "DRY-RUN" } else { "LIVE" };
    format!("RECEIPT: {resource} {verb} [{mode}]\n")
}

pub(super) fn render_mutation(r: &MutationReceipt) -> String {
    let target = format!("service[{}]", r.entity_id);
    let mut out = receipt_header(&target, &r.verb, r.dry_run);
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
    let watch_cmd = format!("s2 watch {target}");
    let next_line = if r.dry_run {
        format_next(&["drop --dry-run to apply", &watch_cmd])
    } else {
        let service_cmd = format!("s2 {target}");
        format_next(&[&service_cmd, &watch_cmd, "s2 doctor"])
    };
    out.push_str(&next_line);
    out
}

pub(super) fn render_batch(mode: BatchMode, results: &[S2Response]) -> String {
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

pub(super) fn render_namespace_receipt(receipt: &NamespaceReceipt) -> String {
    let mut out = receipt_header(&receipt.namespace, &receipt.verb, receipt.dry_run);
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
            Some(cmd) => format_next(&[cmd, &desc_cmd, "s2 capability.inventory"]),
            None => format_next(&[&desc_cmd, "s2 capability.inventory"]),
        }
    };
    let mut out = trim_trailing_newline(out);
    out.push_str("\n\n");
    out.push_str(&next_line);
    out
}
