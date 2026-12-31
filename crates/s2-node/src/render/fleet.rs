use super::*;

pub(super) fn render_snapshot(
    snapshot: &HostSnapshot,
    saved_to: Option<&str>,
    subject: Subject<'_>,
) -> String {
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
            subject.next(&[&diff_cmd, "s2 doctor", "s2 watch system.service.inventory"])
        }
        None => subject.next(&["s2 doctor", "s2 watch system.service.inventory"]),
    };
    out.push_str(&next_line);
    out
}

pub(super) fn render_diff(diff: &HostDiff, subject: Subject<'_>) -> String {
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
        let _ = writeln!(
            out,
            "  status    : no structural drift detected since baseline"
        );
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
    out.push_str(&subject.next(&[
        "s2 doctor",
        "s2 snapshot",
        "s2 watch system.service.inventory",
    ]));
    out
}

pub fn render_peer(item: &FleetHostResponse) -> String {
    format!(
        "--- {} ---\n{}",
        item.host,
        render_for(&item.response, Subject::of(item))
    )
}

pub fn render_summary(target: &str, summary: &s2_engine::FleetSummary) -> String {
    render_fleet_result(
        target,
        FleetOrderScope::PerHost,
        &summary.queried_hosts,
        &summary.skipped_hosts,
        &summary.failures,
        &[],
        &summary.peer_outcomes,
        None,
    )
}

// Borrow the response fields directly to avoid copying peer results for rendering.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_fleet_result(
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
        "FLEET RESULT: fleet/{target} (queried: {}, skipped: {}, failures: {})",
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
            out.push_str(&query_result_next_line(
                domain_hint,
                &agg.rows,
                Subject::Member(target),
            ));
            out.push('\n');
        }
    }

    if queried_hosts.is_empty() && failures.is_empty() {
        let _ = writeln!(out, "  (no peers responded)");
        return trim_trailing_newline(out);
    }

    for item in results {
        let _ = writeln!(out, "{}", render_peer(item));
    }

    if !failures.is_empty() {
        let _ = writeln!(out, "FAILURES ({}):", failures.len());
        for f in failures {
            let _ = writeln!(out, "  - {}: {} [{}]", f.host, f.error, f.kind.as_str());
        }
    }

    trim_trailing_newline(out)
}

pub(super) fn render_workload_recommendation(report: &WorkloadRecommendationReport) -> String {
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
    let right_align = [
        false, false, true, false, false, false, false, false, false, false,
    ];
    let rows: Vec<Vec<String>> = report
        .candidates
        .iter()
        .map(|c| {
            let rank = c.rank.map_or_else(|| "-".to_owned(), |r| format!("#{r}"));
            let best_gpu = match &c.best_gpu_adapter {
                Some(adapter) => match (c.best_gpu_available_mb, c.best_gpu_total_mb) {
                    (Some(avail), Some(total)) => {
                        format!(
                            "{adapter} ({}/{} free)",
                            format_mib(avail),
                            format_mib(total)
                        )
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
                c.power
                    .as_ref()
                    .map_or("-", |p| p.workload.as_str())
                    .to_owned(),
                c.thermal.as_ref().map_or_else(
                    || "-".into(),
                    |t| format!("{} {:.1}°C {}", t.component, t.temperature_c, t.state),
                ),
                c.power.as_ref().map_or_else(
                    || "-".into(),
                    |p| match p.battery_present {
                        Some(false) => "none".into(),
                        Some(true) => format!(
                            "{} {}",
                            p.battery_percent
                                .map_or_else(|| "?".into(), |v| format!("{v:.1}%")),
                            p.battery_state.as_deref().unwrap_or("")
                        ),
                        None => "-".into(),
                    },
                ),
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
