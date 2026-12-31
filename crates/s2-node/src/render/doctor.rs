use super::*;

pub(super) fn render_doctor(report: &DoctorReport, subject: Subject<'_>) -> String {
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
        let _ = writeln!(
            out,
            "  No policy violations or synthetic anomalies detected."
        );
    } else if !report.findings.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "FINDINGS ({}):", report.findings.len());
        for f in &report.findings {
            write_anomaly_line(&mut out, f, "  ", subject);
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
        Some(inspect_cmd) => subject.next(&[
            inspect_cmd,
            "s2 snapshot",
            "s2 watch system.service.inventory",
        ]),
        None => subject.next(&[
            "s2 this",
            "s2 card",
            "s2 snapshot",
            "s2 watch system.service.inventory",
        ]),
    };
    out.push('\n');
    out.push_str(&next_line);
    out
}

pub(super) fn write_anomaly_line(
    out: &mut String,
    f: &AnomalyFinding,
    indent: &str,
    subject: Subject<'_>,
) {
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
    if let Some(cmd) = subject.command(&f.inspect_cmd) {
        let _ = writeln!(out, "{indent}  inspect: {cmd}");
    }
}
