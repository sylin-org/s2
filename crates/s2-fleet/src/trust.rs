use s2_engine::{S2Command, parse_command_str, parse_fleet_scope_prefix, tokenize_command_str};

/// Returns `true` when `cmd` performs a live remote state mutation (not `--dry-run`).
///
/// Mutating commands include:
/// - `service <id> start|stop|restart|enable|disable` (without `--dry-run`)
/// - `set ...` (without `--dry-run`)
/// - `run ...` (without `--dry-run`)
/// - `snapshot <path>` (writes a file on the remote host)
/// - Any `then` / `also` batch or nested `fleet/...` command containing a live mutating clause.
///
/// Read-only queries (`this`, `doctor`, `card`, `memory`, `storage`, `devices`, `services`,
/// `processes`, `sockets`, `metrics`, `setup`, `get ...`, `describe`, `help`, `ask`, and any
/// command with `--dry-run`) return `false`.
pub fn is_mutating_remote_cmd(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return false;
    }

    if let Ok(parsed) = parse_command_str(trimmed) {
        return command_is_mutating(&parsed);
    }

    // Fallback token scan for commands that do not parse locally (e.g., remote-only namespaces).
    let tokens = tokenize_command_str(trimmed).unwrap_or_else(|_| {
        trimmed
            .split_ascii_whitespace()
            .map(ToOwned::to_owned)
            .collect()
    });
    clauses_contain_live_mutation(&tokens)
}

fn command_is_mutating(cmd: &S2Command) -> bool {
    match cmd {
        S2Command::NamespaceSet { dry_run, .. } | S2Command::NamespaceRun { dry_run, .. } => {
            !dry_run
        }
        S2Command::Snapshot { path } => path.is_some(),
        S2Command::Batch { clauses, .. } => clauses.iter().any(command_is_mutating),
        S2Command::FleetExec { inner_cmd, .. } => {
            let (_, stripped) = parse_fleet_scope_prefix(inner_cmd);
            is_mutating_remote_cmd(stripped)
        }
        S2Command::Help
        | S2Command::DescribeOverview
        | S2Command::DescribeDomain(_)
        | S2Command::DescribeNamespace(_)
        | S2Command::Ask(_)
        | S2Command::HostRollup
        | S2Command::Card
        | S2Command::Doctor
        | S2Command::Setup { .. }
        | S2Command::Explain(_)
        | S2Command::Diff { .. }
        | S2Command::NamespaceGet { .. }
        | S2Command::Watch(_)
        | S2Command::WorkloadRecommend { .. }
        | S2Command::Query(_) => false,
    }
}

fn clauses_contain_live_mutation(tokens: &[String]) -> bool {
    let mut start = 0_usize;
    for (idx, tok) in tokens.iter().enumerate() {
        if tok.eq_ignore_ascii_case("then") || tok.eq_ignore_ascii_case("also") {
            if single_clause_is_mutating(&tokens[start..idx]) {
                return true;
            }
            start = idx + 1;
        }
    }
    single_clause_is_mutating(&tokens[start..])
}

fn single_clause_is_mutating(clause: &[String]) -> bool {
    if clause.is_empty() {
        return false;
    }

    let mut slice = clause;
    if slice[0].eq_ignore_ascii_case("this") {
        slice = &slice[1..];
        if slice.is_empty() {
            return false;
        }
    }
    if slice[0].to_ascii_lowercase().starts_with("fleet/") {
        slice = &slice[1..];
        if slice.is_empty() {
            return false;
        }
        if matches!(
            slice[0].to_ascii_lowercase().as_str(),
            "global" | "scope=global" | "per_host" | "scope=per_host"
        ) {
            slice = &slice[1..];
            if slice.is_empty() {
                return false;
            }
        }
    }

    if slice
        .iter()
        .any(|t| t.eq_ignore_ascii_case("--dry-run") || t.eq_ignore_ascii_case("--dryrun"))
    {
        return false;
    }

    let head = slice[0].to_ascii_lowercase();
    match head.as_str() {
        "set" | "run" => true,
        "service" => slice.iter().skip(1).any(|tok| {
            matches!(
                tok.to_ascii_lowercase().as_str(),
                "start" | "stop" | "restart" | "enable" | "disable"
            )
        }),
        "snapshot" => slice.len() > 1,
        _ => false,
    }
}
