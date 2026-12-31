use super::*;

pub(super) fn render_explain(report: &ExplainReport, subject: Subject<'_>) -> String {
    let mut out = String::new();
    let axis_label = if report.koi_connected {
        "mesh + host"
    } else {
        "host only"
    };
    let _ = writeln!(out, "EXPLAIN: {} [{axis_label}]", report.target);
    let mut previous = "";
    for step in &report.steps {
        if !report.koi_connected && step.axis == "horizontal" {
            continue;
        }
        if previous != step.axis {
            previous = &step.axis;
            out.push_str(if previous == "horizontal" {
                "\nNetwork and routing\n"
            } else {
                match subject {
                    Subject::Local => "\nThis machine\n",
                    Subject::Member(_) => "\nRemote machine\n",
                }
            });
        }
        let _ = writeln!(out, "  [{}] {}  {}", step.status, step.layer, step.detail);
    }
    let _ = writeln!(out, "\nDiagnosis\n  {}", report.verdict);

    let first_inspect = report
        .inspect_cmds
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let next_line = match first_inspect {
        Some(cmd) if cmd.eq_ignore_ascii_case("s2 doctor") => subject.next(&["s2 doctor"]),
        Some(cmd) => subject.next(&[cmd, "s2 doctor"]),
        None => subject.next(&["s2 doctor"]),
    };
    out.push('\n');
    out.push_str(&next_line);
    out
}
