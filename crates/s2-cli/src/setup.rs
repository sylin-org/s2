#![forbid(unsafe_code)]

use crate::render;
use s2_engine::{S2Engine, S2Response};
use s2_spec::{SetupCategory, SetupCheckItem, SetupItemStatus, SetupReport};
use std::io::{self, BufRead, IsTerminal, Write};
use std::process::{Command, ExitCode, Stdio};

const CATEGORY_HINT: &str = "Valid categories: network (network_fleet), privileges, media (media_desktop), daemon. Example: `s2 setup network`";
const USAGE_HINT: &str = "Use s2 setup [category] plan to preview or s2 setup [category] do to execute. For the optional helper use s2 setup media plan media-codecs or s2 setup media do media-codecs.";

const SETUP_HELP_TEXT: &str = "Usage: s2 setup [category] [plan|do] [--json] [--compact]
       s2 setup media <plan|do> media-codecs

Inspect host firewall, privileges, media and daemon readiness.
Without a mode, an interactive terminal offers to apply needed items.
  plan                  Inspect only, without prompting or executing commands
  do                    Apply needed automatic changes without a setup prompt
  media-codecs          Select only the optional encoder
  --json                Emit structured output without prompts
  --compact             Print JSON on one line
  -h, --help            Show this help message

Categories:
  network               Network & Fleet Discovery (aliases: network_fleet, fleet, firewall, lan)
  privileges            Privileges & Deep Visibility (aliases: privilege, priv, sudo, elevation)
  media                 Media & Desktop Enhancements (aliases: media_desktop, desktop, display, audio)
  daemon                Daemon & Autostart (aliases: autostart, service, persistence)";

/// Parsed flags and category filter for `s2 setup`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetupOptions {
    pub media_codecs: bool,
    pub mode: Option<s2_spec::ActionMode>,
    pub category: Option<SetupCategory>,
}

/// Top-level parsed action for `s2 setup`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupAction {
    Help,
    Run(SetupOptions),
}

/// Result of executing a single native OS command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutcome {
    pub success: bool,
    pub exit_code: Option<i32>,
}

/// Returns the crisp CLI usage string for `s2 setup --help`.
pub fn setup_help_text() -> &'static str {
    SETUP_HELP_TEXT
}

/// Outer shell flags have already been extracted.
pub fn parse_setup_args(args: &[String]) -> Result<SetupAction, (String, Option<String>)> {
    use s2_spec::ActionMode::{Do, Plan};
    if args.iter().any(|s| matches!(s.as_str(), "-h" | "--help")) {
        return Ok(SetupAction::Help);
    }
    if let Some(flag) = args.iter().find(|s| s.starts_with('-')) {
        return Err((
            format!("Unsupported setup option {flag}"),
            Some(USAGE_HINT.into()),
        ));
    }
    let (category, tail) = match args.split_first() {
        Some((name, rest)) if !matches!(name.as_str(), "plan" | "do") => {
            (Some(parse_category_or_err(name)?), rest)
        }
        _ => (None, args),
    };
    let invalid = || {
        (
            "Expected a setup category followed by plan or do".into(),
            Some(USAGE_HINT.into()),
        )
    };
    let (mode, media_codecs) = match tail {
        [] => (None, false),
        [mode, rest @ ..] => {
            let mode = match mode.as_str() {
                "plan" => Plan,
                "do" => Do,
                _ => return Err(invalid()),
            };
            let helper = match rest {
                [] => false,
                [id] if id == "media-codecs" && category == Some(SetupCategory::media_desktop) => {
                    true
                }
                _ => return Err(invalid()),
            };
            (Some(mode), helper)
        }
    };
    Ok(SetupAction::Run(SetupOptions {
        category,
        mode,
        media_codecs,
    }))
}

fn parse_category_or_err(raw: &str) -> Result<SetupCategory, (String, Option<String>)> {
    SetupCategory::parse_str(raw).ok_or_else(|| {
        (
            format!("unknown setup category `{raw}`"),
            Some(CATEGORY_HINT.into()),
        )
    })
}

/// Returns `true` only when `item` is explicitly auto-applicable, provides concrete native
/// commands, and is in a mutable status (`action_needed` or `optional`).
///
/// `satisfied` and `manual_declarative` items are NEVER selected as auto-applicable.
pub fn is_auto_applicable_item(item: &SetupCheckItem) -> bool {
    item.auto_applicable
        && !item.native_commands.is_empty()
        && matches!(
            item.status,
            SetupItemStatus::action_needed | SetupItemStatus::optional
        )
}

/// Returns all eligible auto-applicable items (`action_needed` and `optional`) for interactive pick.
pub fn eligible_auto_items(report: &SetupReport) -> Vec<&SetupCheckItem> {
    report
        .items
        .iter()
        .filter(|item| is_auto_applicable_item(item))
        .collect()
}

/// Returns eligible auto-applicable items with `action_needed` status (for `do` and `[a]ll needed`).
pub fn eligible_needed_items(report: &SetupReport) -> Vec<&SetupCheckItem> {
    report
        .items
        .iter()
        .filter(|item| {
            is_auto_applicable_item(item) && item.status == SetupItemStatus::action_needed
        })
        .collect()
}

/// Returns declarative/manual config items that must never be silently modified.
pub fn manual_declarative_items(report: &SetupReport) -> Vec<&SetupCheckItem> {
    report
        .items
        .iter()
        .filter(|item| item.status == SetupItemStatus::manual_declarative)
        .collect()
}

/// Runs the `s2 setup` CLI workflow using live standard I/O and OS shell command execution.
pub fn run_setup(
    engine: &S2Engine,
    setup_opts: &SetupOptions,
    as_json: bool,
    compact: bool,
) -> ExitCode {
    let stdin = io::stdin();
    let stdin_is_tty = stdin.is_terminal();
    let mut reader = stdin.lock();
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    run_setup_with_io(
        engine,
        setup_opts,
        as_json,
        compact,
        stdin_is_tty,
        &mut reader,
        &mut stdout,
        &mut stderr,
        &mut |line| execute_native_command(line, as_json, setup_opts.mode.is_none()),
    )
}

/// Testable core for `s2 setup` with injected I/O streams, TTY flag, and command runner.
#[allow(clippy::too_many_arguments)]
pub fn run_setup_with_io<R, WOut, WErr, F>(
    engine: &S2Engine,
    setup_opts: &SetupOptions,
    as_json: bool,
    compact: bool,
    stdin_is_tty: bool,
    reader: &mut R,
    stdout: &mut WOut,
    stderr: &mut WErr,
    exec_cmd: &mut F,
) -> ExitCode
where
    R: BufRead,
    WOut: Write,
    WErr: Write,
    F: FnMut(&str) -> io::Result<CommandOutcome>,
{
    let live = setup_opts.mode == Some(s2_spec::ActionMode::Do);
    let mut report = match engine.setup_check(setup_opts.category) {
        Ok(r) => r,
        Err(err) => {
            let formatted = render::render_error(&err, as_json, compact);
            let _ = writeln!(stderr, "{formatted}");
            return ExitCode::FAILURE;
        }
    };

    if matches!(
        setup_opts.category,
        None | Some(s2_spec::SetupCategory::media_desktop)
    ) && engine
        .check_policy(
            "system.package.suggestion.inventory",
            s2_spec::PolicyVerb::Read,
            s2_spec::TrustRing::Local,
            false,
        )
        .is_ok()
    {
        report.suggested_package_count = engine.adapter().package_suggestions().ok().map(|rows| {
            if setup_opts.category.is_some() {
                rows.iter().filter(|row| row.category == "media").count()
            } else {
                rows.len()
            }
        });
    }

    if setup_opts.media_codecs {
        // Declarative profiles expose a manual configuration preview. A live
        // request still has to pass the suggestion installer eligibility gate.
        if !live
            && report
                .items
                .iter()
                .any(|i| i.id == "media.ffmpeg" && i.config_snippet.is_some() && !i.auto_applicable)
        {
            let line = if as_json {
                render::render_json(&S2Response::Setup(report), compact)
            } else {
                render::render_setup(&report)
            };
            let _ = writeln!(stdout, "{line}");
            return ExitCode::SUCCESS;
        }
        if report
            .items
            .iter()
            .any(|i| i.id == "media.ffmpeg" && i.status == SetupItemStatus::satisfied)
        {
            if !as_json {
                let _ = writeln!(
                    stdout,
                    "FFmpeg is already available. Check s2 capabilities for device and session requirements."
                );
                return ExitCode::SUCCESS;
            }
        } else {
            let action = if live {
                "package.suggestion do install media-codecs"
            } else {
                "package.suggestion plan install media-codecs"
            };
            return match engine.execute_str(action) {
                Ok(response) => {
                    let line = if as_json {
                        render::render_json(&response, compact)
                    } else {
                        render::render_response(&response)
                    };
                    let _ = writeln!(stdout, "{line}");
                    if response.action_failed() {
                        ExitCode::FAILURE
                    } else {
                        if !as_json && !live {
                            let _ = writeln!(
                                stdout,
                                "Review package size and dependencies with your manager. Approve with s2 setup media do media-codecs."
                            );
                        }
                        ExitCode::SUCCESS
                    }
                }
                Err(error) => {
                    let _ = writeln!(stderr, "{}", render::render_error(&error, as_json, compact));
                    ExitCode::FAILURE
                }
            };
        }
    }
    if as_json {
        let mut failed = false;
        if live && !setup_opts.media_codecs {
            let (attempted, command_failed) =
                apply_items(&eligible_needed_items(&report), &mut io::sink(), exec_cmd);
            if !attempted.is_empty() {
                report = match engine.setup_check(setup_opts.category) {
                    Ok(post) => post,
                    Err(e) => {
                        let _ = writeln!(stderr, "{}", render::render_error(&e, true, compact));
                        return ExitCode::FAILURE;
                    }
                };
                failed = command_failed
                    || attempted.iter().any(|id| {
                        !report
                            .items
                            .iter()
                            .any(|item| item.id == *id && item.status == SetupItemStatus::satisfied)
                    });
            }
        }
        let _ = writeln!(
            stdout,
            "{}",
            render::render_json(&S2Response::Setup(report), compact)
        );
        return if failed {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        };
    }

    let rendered = render::render_setup(&report);
    let _ = writeln!(stdout, "{rendered}");

    if report
        .items
        .iter()
        .any(|i| i.id == "media.ffmpeg" && i.status == SetupItemStatus::optional)
    {
        let _ = writeln!(
            stdout,
            "Preview optional codecs with s2 setup media plan media-codecs. Device and session requirements still apply."
        );
    }
    if setup_opts.mode == Some(s2_spec::ActionMode::Plan) {
        return ExitCode::SUCCESS;
    }

    let all_eligible = eligible_auto_items(&report);
    let needed_eligible = eligible_needed_items(&report);
    let manual_items = manual_declarative_items(&report);

    if live {
        if needed_eligible.is_empty() {
            let _ = writeln!(stdout, "\nNo auto-applicable action_needed items to apply.");
            emit_manual_declarative_reminder(&manual_items, stdout);
            return ExitCode::SUCCESS;
        }

        let (applied, mut had_failure) = apply_items(&needed_eligible, stdout, exec_cmd);
        if !applied.is_empty() {
            had_failure |=
                !emit_post_check_summary(engine, setup_opts.category, &applied, stdout, stderr);
        } else {
            emit_manual_declarative_reminder(&manual_items, stdout);
        }
        return if had_failure {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        };
    }

    if !stdin_is_tty || needed_eligible.is_empty() {
        emit_manual_declarative_reminder(&manual_items, stdout);
        return ExitCode::SUCCESS;
    }

    let _ = writeln!(stdout);
    let _ = writeln!(
        stdout,
        "To configure these items, S² can run the exact native commands listed above."
    );
    let _ = writeln!(
        stdout,
        "Items marked [requires sudo/doas/uac] will ask for privilege elevation."
    );
    let _ = write!(
        stdout,
        "Apply auto-applicable items? [a]ll needed / [i]nteractive pick / [N]o (commands only): "
    );
    let _ = stdout.flush();

    let choice = read_trimmed_lower(reader);

    let (applied, mut had_failure) = match choice.as_str() {
        "a" | "all" => {
            if needed_eligible.is_empty() {
                let _ = writeln!(
                    stdout,
                    "No auto-applicable action_needed items found (use [i]nteractive pick for optional items)."
                );
                (Vec::new(), false)
            } else {
                apply_items(&needed_eligible, stdout, exec_cmd)
            }
        }
        "i" | "interactive" => interactive_pick(&all_eligible, reader, stdout, exec_cmd),
        _ => {
            let _ = writeln!(
                stdout,
                "No changes made. You can run any command above manually at any time."
            );
            emit_manual_declarative_reminder(&manual_items, stdout);
            return ExitCode::SUCCESS;
        }
    };

    if !applied.is_empty() {
        had_failure |=
            !emit_post_check_summary(engine, setup_opts.category, &applied, stdout, stderr);
    } else {
        let _ = writeln!(
            stdout,
            "No changes made. You can run any command above manually at any time."
        );
        emit_manual_declarative_reminder(&manual_items, stdout);
    }

    if had_failure {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn read_trimmed_lower<R: BufRead>(reader: &mut R) -> String {
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) | Err(_) => String::new(),
        Ok(_) => line.trim().to_ascii_lowercase(),
    }
}

fn format_elevation_badge(item: &SetupCheckItem) -> String {
    if !item.requires_elevation {
        String::new()
    } else if item.elevation_tool.is_empty() {
        " [elevated]".to_owned()
    } else {
        format!(" [requires {}]", item.elevation_tool)
    }
}

fn interactive_pick<R, W, F>(
    items: &[&SetupCheckItem],
    reader: &mut R,
    stdout: &mut W,
    exec_cmd: &mut F,
) -> (Vec<String>, bool)
where
    R: BufRead,
    W: Write,
    F: FnMut(&str) -> io::Result<CommandOutcome>,
{
    let mut applied = Vec::new();
    let mut had_failure = false;

    for item in items {
        let elev = format_elevation_badge(item);
        let _ = writeln!(stdout);
        let _ = writeln!(
            stdout,
            "[{}] {}{}  ({})",
            item.status.badge(),
            item.title,
            elev,
            item.id
        );
        for cmd in &item.native_commands {
            let _ = writeln!(stdout, "  $ {cmd}");
        }
        let _ = write!(stdout, "Apply '{}'? [y/N]: ", item.title);
        let _ = stdout.flush();

        let answer = read_trimmed_lower(reader);
        if matches!(answer.as_str(), "y" | "yes") {
            let ok = apply_single_item(item, stdout, exec_cmd);
            applied.push(item.id.clone());
            if !ok {
                had_failure = true;
            }
        } else {
            let _ = writeln!(stdout, "Skipped '{}'.", item.title);
        }
    }

    (applied, had_failure)
}

fn apply_items<W, F>(
    items: &[&SetupCheckItem],
    stdout: &mut W,
    exec_cmd: &mut F,
) -> (Vec<String>, bool)
where
    W: Write,
    F: FnMut(&str) -> io::Result<CommandOutcome>,
{
    let mut applied = Vec::new();
    let mut had_failure = false;

    for item in items {
        if !is_auto_applicable_item(item) {
            continue;
        }
        let ok = apply_single_item(item, stdout, exec_cmd);
        applied.push(item.id.clone());
        if !ok {
            had_failure = true;
        }
    }

    (applied, had_failure)
}

fn apply_single_item<W, F>(item: &SetupCheckItem, stdout: &mut W, exec_cmd: &mut F) -> bool
where
    W: Write,
    F: FnMut(&str) -> io::Result<CommandOutcome>,
{
    let elev = format_elevation_badge(item);
    let _ = writeln!(stdout, "\nApplying: {}{} ({})", item.title, elev, item.id);
    for cmd_line in &item.native_commands {
        let _ = writeln!(stdout, "  $ {cmd_line}");
        let _ = stdout.flush();
        match exec_cmd(cmd_line) {
            Ok(outcome) if outcome.success => {
                let code = outcome.exit_code.unwrap_or(0);
                let _ = writeln!(stdout, "  -> ok (exit {code})");
            }
            Ok(outcome) => {
                let code_desc = outcome.exit_code.map_or_else(
                    || "terminated by signal".to_owned(),
                    |c| format!("exit {c}"),
                );
                let _ = writeln!(stdout, "  -> failed ({code_desc})");
                return false;
            }
            Err(err) => {
                let _ = writeln!(stdout, "  -> failed to launch command: {err}");
                return false;
            }
        }
    }
    true
}

fn emit_post_check_summary<WOut, WErr>(
    engine: &S2Engine,
    category: Option<SetupCategory>,
    applied: &[String],
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> bool
where
    WOut: Write,
    WErr: Write,
{
    match engine.setup_check(category) {
        Ok(post) => {
            let _ = writeln!(stdout);
            let _ = writeln!(
                stdout,
                "Post-check summary: ready_for_fleet={} | action_needed={} | satisfied={}",
                post.ready_for_fleet, post.action_needed_count, post.satisfied_count
            );
            let remaining_manual = manual_declarative_items(&post);
            emit_manual_declarative_reminder(&remaining_manual, stdout);
            let mut verified = true;
            for id in applied {
                if !post
                    .items
                    .iter()
                    .any(|i| i.id == *id && i.status == SetupItemStatus::satisfied)
                {
                    let _ = writeln!(stderr, "Setup could not verify {id}. Review s2 setup plan.");
                    verified = false;
                }
            }
            verified
        }
        Err(err) => {
            let _ = writeln!(stderr, "post-check setup probe failed: {err}");
            false
        }
    }
}

fn emit_manual_declarative_reminder<W: Write>(items: &[&SetupCheckItem], stdout: &mut W) {
    if items.is_empty() {
        return;
    }
    let _ = writeln!(stdout);
    let _ = writeln!(
        stdout,
        "Note: {} declarative/manual configuration item(s) remain (S² never edits system config files silently):",
        items.len()
    );
    for item in items {
        let _ = writeln!(stdout, "  - [CONFIG] {} ({})", item.title, item.id);
    }
    let _ = writeln!(
        stdout,
        "Apply the exact config snippets shown above manually, then re-run `s2 setup plan`."
    );
}

fn execute_native_command(
    cmd_line: &str,
    json: bool,
    interactive: bool,
) -> io::Result<CommandOutcome> {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", cmd_line]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.args(["-c", cmd_line]);
        c
    };

    // Keep command output separate from structured reports.
    let status = cmd
        .stdin(if interactive {
            Stdio::inherit()
        } else {
            Stdio::null()
        })
        .stdout(if json {
            Stdio::null()
        } else {
            Stdio::inherit()
        })
        .stderr(Stdio::inherit())
        .status()?;

    Ok(CommandOutcome {
        success: status.success(),
        exit_code: status.code(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CliAction, parse_cli_args};
    use s2_engine::{
        ComputeAdapter, DesktopAdapter, DeviceAdapter, FixtureAdapter, HostAdapter, HostFacts,
        MetaAdapter, NetworkAdapter, PackagesAdapter, PowerAdapter, RuntimeAdapter, S2Error,
        StorageAdapter,
    };
    use s2_spec::{
        AdapterInfo, DeviceExport, DeviceRecord, MemoryPool, MetricSample, ProcessRecord,
        ServiceRecord, SocketBinding, StorageVolume,
    };
    use std::io::Cursor;
    use std::sync::{Arc, Mutex};

    fn args(slice: &[&str]) -> Vec<String> {
        slice.iter().map(|s| (*s).to_owned()).collect()
    }

    fn make_item(
        id: &str,
        category: SetupCategory,
        status: SetupItemStatus,
        auto_applicable: bool,
        commands: &[&str],
    ) -> SetupCheckItem {
        SetupCheckItem {
            id: id.into(),
            category,
            title: format!("Item {id}"),
            status,
            requires_elevation: true,
            elevation_tool: "sudo".into(),
            impact_without: "Core inspection works.".into(),
            unlocks: "Enhanced capability.".into(),
            detected_detail: "Observed detail.".into(),
            native_commands: commands.iter().map(|c| (*c).to_owned()).collect(),
            config_snippet: if status == SetupItemStatus::manual_declarative {
                Some("networking.firewall.allowedTCPPorts = [ 7722 ];".into())
            } else {
                None
            },
            auto_applicable,
        }
    }

    struct MockSetupAdapter {
        items: Arc<Mutex<Vec<SetupCheckItem>>>,
    }

    impl HostAdapter for MockSetupAdapter {
        fn info(&self) -> AdapterInfo {
            FixtureAdapter.info()
        }

        fn host_facts(&self) -> Result<HostFacts, S2Error> {
            FixtureAdapter.host_facts()
        }

        fn setup_check(&self) -> Result<SetupReport, S2Error> {
            let items = self.items.lock().unwrap().clone();
            Ok(SetupReport::from_items(
                "mock-host".into(),
                "linux".into(),
                "TestOS 1.0".into(),
                "systemd".into(),
                "mock/setup".into(),
                "tester".into(),
                false,
                items,
            ))
        }
    }

    impl ComputeAdapter for MockSetupAdapter {
        fn memory_pools(&self) -> Result<Vec<MemoryPool>, S2Error> {
            FixtureAdapter.memory_pools()
        }
    }

    impl StorageAdapter for MockSetupAdapter {
        fn storage_volumes(&self) -> Result<Vec<StorageVolume>, S2Error> {
            FixtureAdapter.storage_volumes()
        }
    }

    impl DeviceAdapter for MockSetupAdapter {
        fn devices(&self) -> Result<(Vec<DeviceRecord>, Vec<DeviceExport>), S2Error> {
            FixtureAdapter.devices()
        }
    }

    impl RuntimeAdapter for MockSetupAdapter {
        fn services(&self, point_key: Option<&str>) -> Result<Vec<ServiceRecord>, S2Error> {
            FixtureAdapter.services(point_key)
        }

        fn processes(&self) -> Result<Vec<ProcessRecord>, S2Error> {
            FixtureAdapter.processes()
        }

        fn service_operation(
            &self,
            svc: &s2_spec::ServiceRecord,
            verb: s2_spec::ServiceVerb,
        ) -> Result<s2_engine::adapter::ServiceOperation, S2Error> {
            FixtureAdapter.service_operation(svc, verb)
        }
    }

    impl NetworkAdapter for MockSetupAdapter {
        fn sockets(&self) -> Result<Vec<SocketBinding>, S2Error> {
            FixtureAdapter.sockets()
        }
    }

    impl PowerAdapter for MockSetupAdapter {}

    impl PackagesAdapter for MockSetupAdapter {}

    impl DesktopAdapter for MockSetupAdapter {}

    impl MetaAdapter for MockSetupAdapter {
        fn metrics(&self) -> Result<Vec<MetricSample>, S2Error> {
            FixtureAdapter.metrics()
        }
    }

    impl s2_engine::MediaAdapter for MockSetupAdapter {
        fn media_host(&self) -> String {
            self.info().adapter_id
        }
    }

    #[test]
    fn parse_setup_cli_args_all_forms() {
        for (input, category, mode, media_codecs) in [
            ("setup", None, None, false),
            ("setup plan", None, Some(s2_spec::ActionMode::Plan), false),
            (
                "setup privileges plan",
                Some(SetupCategory::privileges),
                Some(s2_spec::ActionMode::Plan),
                false,
            ),
            (
                "setup media plan media-codecs",
                Some(SetupCategory::media_desktop),
                Some(s2_spec::ActionMode::Plan),
                true,
            ),
            (
                "setup media do media-codecs",
                Some(SetupCategory::media_desktop),
                Some(s2_spec::ActionMode::Do),
                true,
            ),
            (
                "setup do --json --compact",
                None,
                Some(s2_spec::ActionMode::Do),
                false,
            ),
        ] {
            let (opts, action) =
                parse_cli_args(&args(&input.split_whitespace().collect::<Vec<_>>())).unwrap();
            assert_eq!(opts.json, input.contains("--json"));
            assert_eq!(opts.compact, opts.json);
            assert_eq!(
                action,
                CliAction::Setup(SetupOptions {
                    category,
                    mode,
                    media_codecs
                })
            );
        }
        for flag in [
            "--check",
            "--dry-run",
            "--apply",
            "--yes",
            "-y",
            "--category",
            "--category=media",
            "--enable",
        ] {
            let err = parse_cli_args(&args(&["setup", flag])).unwrap_err();
            assert!(err.1.unwrap().contains("plan"));
        }
        for cmd in [
            "setup do plan",
            "setup media media-codecs",
            "setup plan media-codecs",
            "setup daemon do media-codecs",
            "setup do anything",
            "setup nope",
        ] {
            assert!(parse_cli_args(&args(&cmd.split_whitespace().collect::<Vec<_>>())).is_err());
        }
        for help in ["-h", "--help"] {
            assert_eq!(
                parse_cli_args(&args(&["setup", help])).unwrap().1,
                CliAction::SetupHelp
            );
        }
    }

    #[test]
    fn eligible_item_filtering_never_selects_manual_declarative_or_satisfied() {
        let report = SetupReport::from_items(
            "host".into(),
            "linux".into(),
            "NixOS".into(),
            "systemd".into(),
            "linux/test".into(),
            "user".into(),
            false,
            vec![
                // Eligible action_needed
                make_item(
                    "firewall.ufw",
                    SetupCategory::network_fleet,
                    SetupItemStatus::action_needed,
                    true,
                    &["sudo ufw allow 7722/tcp"],
                ),
                // Eligible optional
                make_item(
                    "media.ffmpeg",
                    SetupCategory::media_desktop,
                    SetupItemStatus::optional,
                    true,
                    &["sudo apt install -y ffmpeg"],
                ),
                // Manual declarative with auto_applicable=false
                make_item(
                    "firewall.nixos",
                    SetupCategory::network_fleet,
                    SetupItemStatus::manual_declarative,
                    false,
                    &["sudo nixos-rebuild switch"],
                ),
                // Defensive check: even if an adapter erroneously sets auto_applicable=true on manual_declarative!
                make_item(
                    "firewall.pf",
                    SetupCategory::network_fleet,
                    SetupItemStatus::manual_declarative,
                    true,
                    &["doas pfctl -f /etc/pf.conf"],
                ),
                // Satisfied item (even with auto_applicable=true & commands)
                make_item(
                    "daemon.running",
                    SetupCategory::daemon,
                    SetupItemStatus::satisfied,
                    true,
                    &["systemctl start s2"],
                ),
                // action_needed with empty commands
                make_item(
                    "priv.empty",
                    SetupCategory::privileges,
                    SetupItemStatus::action_needed,
                    true,
                    &[],
                ),
                // action_needed with auto_applicable=false
                make_item(
                    "priv.manual",
                    SetupCategory::privileges,
                    SetupItemStatus::action_needed,
                    false,
                    &["sudo visudo"],
                ),
            ],
        );

        let all_ids: Vec<&str> = eligible_auto_items(&report)
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(all_ids, vec!["firewall.ufw", "media.ffmpeg"]);

        let needed_ids: Vec<&str> = eligible_needed_items(&report)
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(needed_ids, vec!["firewall.ufw"]);

        let manual_ids: Vec<&str> = manual_declarative_items(&report)
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(manual_ids, vec!["firewall.nixos", "firewall.pf"]);
    }

    #[test]
    fn non_interactive_do_runs_only_action_needed_and_reminds_manual() {
        let items = Arc::new(Mutex::new(vec![
            make_item(
                "firewall.ufw",
                SetupCategory::network_fleet,
                SetupItemStatus::action_needed,
                true,
                &["sudo ufw allow 7722/tcp"],
            ),
            make_item(
                "firewall.nixos",
                SetupCategory::network_fleet,
                SetupItemStatus::manual_declarative,
                true, // defensively marked true to verify it is NEVER executed
                &["sudo nixos-rebuild switch"],
            ),
            make_item(
                "media.ffmpeg",
                SetupCategory::media_desktop,
                SetupItemStatus::optional,
                true,
                &["sudo apt install -y ffmpeg"],
            ),
        ]));
        let engine = S2Engine::isolated(Arc::new(MockSetupAdapter {
            items: Arc::clone(&items),
        }));

        let mut executed = Vec::new();
        let mut stdin = Cursor::new(Vec::<u8>::new());
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();

        let code = run_setup_with_io(
            &engine,
            &SetupOptions {
                media_codecs: false,
                mode: Some(s2_spec::ActionMode::Do),
                category: None,
            },
            false,
            false,
            false,
            &mut stdin,
            &mut stdout,
            &mut stderr,
            &mut |cmd| {
                executed.push(cmd.to_owned());
                // Simulate item becoming satisfied after execution
                items.lock().unwrap()[0].status = SetupItemStatus::satisfied;
                Ok(CommandOutcome {
                    success: true,
                    exit_code: Some(0),
                })
            },
        );

        assert_eq!(code, ExitCode::SUCCESS);
        assert!(stderr.is_empty());
        assert_eq!(executed, vec!["sudo ufw allow 7722/tcp"]);

        let out_str = String::from_utf8(stdout).unwrap();
        assert!(
            out_str.contains(
                "Post-check summary: ready_for_fleet=false | action_needed=0 | satisfied=1"
            )
        );
        assert!(out_str.contains("firewall.nixos"));
        assert!(out_str.contains("never edits system config files silently"));
    }

    #[test]
    fn setup_plan_never_prompts_and_json_do_requires_verified_success() {
        for mode in [s2_spec::ActionMode::Plan, s2_spec::ActionMode::Do] {
            let live = mode == s2_spec::ActionMode::Do;
            let items = Arc::new(Mutex::new(vec![
                make_item(
                    "needed",
                    SetupCategory::network_fleet,
                    SetupItemStatus::action_needed,
                    true,
                    &["configure"],
                ),
                make_item(
                    "optional",
                    SetupCategory::media_desktop,
                    SetupItemStatus::optional,
                    true,
                    &["optional"],
                ),
            ]));
            let engine = S2Engine::isolated(Arc::new(MockSetupAdapter { items }));
            let mut input = Cursor::new(b"a\n");
            let mut output = Vec::new();
            let mut executed = Vec::new();
            let code = run_setup_with_io(
                &engine,
                &SetupOptions {
                    mode: Some(mode),
                    ..Default::default()
                },
                live,
                live,
                true,
                &mut input,
                &mut output,
                &mut Vec::new(),
                &mut |cmd| {
                    executed.push(cmd.to_owned());
                    // A successful command without a satisfied post-check is a failure.
                    Ok(CommandOutcome {
                        success: true,
                        exit_code: Some(0),
                    })
                },
            );
            assert_eq!(input.position(), 0);
            if live {
                assert_eq!(executed, ["configure"]);
                assert_eq!(code, ExitCode::FAILURE);
                serde_json::from_slice::<serde_json::Value>(&output).unwrap();
            } else {
                assert!(executed.is_empty());
                assert_eq!(code, ExitCode::SUCCESS);
            }
        }
    }

    #[test]
    fn json_plan_and_non_tty_inspection_never_prompt_or_execute() {
        let items = Arc::new(Mutex::new(vec![make_item(
            "firewall.ufw",
            SetupCategory::network_fleet,
            SetupItemStatus::action_needed,
            true,
            &["sudo ufw allow 7722/tcp"],
        )]));
        let engine = S2Engine::isolated(Arc::new(MockSetupAdapter { items }));

        // An explicit plan is read-only even on a TTY.
        let mut executed = Vec::new();
        let mut stdin = Cursor::new(b"a\n".to_vec());
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_setup_with_io(
            &engine,
            &SetupOptions {
                mode: Some(s2_spec::ActionMode::Plan),
                ..SetupOptions::default()
            },
            true,
            true,
            true,
            &mut stdin,
            &mut stdout,
            &mut stderr,
            &mut |cmd| {
                executed.push(cmd.to_owned());
                Ok(CommandOutcome {
                    success: true,
                    exit_code: Some(0),
                })
            },
        );
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(executed.is_empty());
        assert!(stderr.is_empty());
        assert!(serde_json::from_slice::<serde_json::Value>(&stdout).is_ok());

        // 2. Non-TTY plain `s2 setup` prints report and exits 0 without prompting/hanging
        let mut stdin = Cursor::new(b"a\n".to_vec());
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_setup_with_io(
            &engine,
            &SetupOptions::default(),
            false,
            false,
            false,
            &mut stdin,
            &mut stdout,
            &mut stderr,
            &mut |cmd| {
                executed.push(cmd.to_owned());
                Ok(CommandOutcome {
                    success: true,
                    exit_code: Some(0),
                })
            },
        );
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(executed.is_empty());
        let text = String::from_utf8(stdout).unwrap();
        assert!(text.contains("S² HOST SETUP & READINESS: mock-host"));
        assert!(!text.contains("Apply auto-applicable items?"));
    }

    #[test]
    fn interactive_tty_pick_and_decline_flows() {
        let items = Arc::new(Mutex::new(vec![
            make_item(
                "firewall.ufw",
                SetupCategory::network_fleet,
                SetupItemStatus::action_needed,
                true,
                &["sudo ufw allow 7722/tcp"],
            ),
            make_item(
                "media.ffmpeg",
                SetupCategory::media_desktop,
                SetupItemStatus::optional,
                true,
                &["sudo apt install -y ffmpeg"],
            ),
        ]));
        let engine = S2Engine::isolated(Arc::new(MockSetupAdapter {
            items: Arc::clone(&items),
        }));

        // Default decline (empty Enter)
        let mut executed = Vec::new();
        let mut stdin = Cursor::new(b"\n".to_vec());
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_setup_with_io(
            &engine,
            &SetupOptions::default(),
            false,
            false,
            true,
            &mut stdin,
            &mut stdout,
            &mut stderr,
            &mut |cmd| {
                executed.push(cmd.to_owned());
                Ok(CommandOutcome {
                    success: true,
                    exit_code: Some(0),
                })
            },
        );
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(executed.is_empty());
        let out_str = String::from_utf8(stdout).unwrap();
        assert!(out_str.contains("No changes made."));

        // Interactive pick `[i]`: skip first, accept second
        let mut executed = Vec::new();
        let mut stdin = Cursor::new(b"i\nn\ny\n".to_vec());
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_setup_with_io(
            &engine,
            &SetupOptions::default(),
            false,
            false,
            true,
            &mut stdin,
            &mut stdout,
            &mut stderr,
            &mut |cmd| {
                executed.push(cmd.to_owned());
                items.lock().unwrap()[1].status = SetupItemStatus::satisfied;
                Ok(CommandOutcome {
                    success: true,
                    exit_code: Some(0),
                })
            },
        );
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(executed, vec!["sudo apt install -y ffmpeg"]);
        let out_str = String::from_utf8(stdout).unwrap();
        assert!(out_str.contains("Skipped 'Item firewall.ufw'."));
        assert!(out_str.contains("Post-check summary:"));
    }
}
