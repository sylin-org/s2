#![forbid(unsafe_code)]

use crate::render;
use s2_engine::{S2Engine, S2Response};
use s2_spec::{SetupCategory, SetupCheckItem, SetupItemStatus, SetupReport};
use std::io::{self, BufRead, IsTerminal, Write};
use std::process::{Command, ExitCode, Stdio};

const CATEGORY_HINT: &str = "Valid categories: network (network_fleet), privileges, media (media_desktop), daemon. Example: `s2 setup network`";
const USAGE_HINT: &str = "Usage: `s2 setup [category] [--check | --dry-run] [--enable media-codecs] [--apply] [--yes] [--category <cat>] [--json] [--compact] [--help]`";

const SETUP_HELP_TEXT: &str = "\
Usage: s2 setup [category] [--check | --dry-run] [--enable media-codecs] [--apply] [--yes] [--category <cat>] [--json] [--compact] [--help]

Inspect host firewall, privilege, media/desktop, and daemon readiness.
Read-only by default; never edits declarative system configuration files silently.

Options:
  --check, --dry-run    Inspect and print setup report only (never prompt or execute)
  --enable media-codecs Preview the optional encoder install. Add --apply --yes to install only this helper.
  --apply               Apply auto-applicable items (prompts unless --yes is also given)
  --yes, -y             With --apply, execute auto-applicable action_needed items non-interactively
  --category <cat>      Filter to a single category (same as passing positional [category])
  --json                Emit SetupReport as JSON (non-interactive)
  --compact             Emit single-line compact JSON (with --json)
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
    pub check_only: bool,
    pub apply: bool,
    pub yes: bool,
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

/// Parses arguments following `s2 setup`.
///
/// Global flags (`--json`, `--compact`) are extracted earlier by `parse_cli_args`,
/// leaving setup-specific flags and optional positional category here.
pub fn parse_setup_args(args: &[String]) -> Result<SetupAction, (String, Option<String>)> {
    let mut opts = SetupOptions::default();

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-h" || arg == "--help" {
            return Ok(SetupAction::Help);
        } else if arg == "--check" || arg == "--dry-run" {
            opts.check_only = true;
            i += 1;
        } else if arg == "--enable" {
            if opts.media_codecs || args.get(i + 1).map(String::as_str) != Some("media-codecs") {
                return Err((
                    "Select the optional helper with --enable media-codecs.".into(),
                    Some(USAGE_HINT.into()),
                ));
            }
            opts.media_codecs = true;
            i += 2;
        } else if arg == "--apply" {
            opts.apply = true;
            i += 1;
        } else if arg == "--yes" || arg == "-y" {
            opts.yes = true;
            i += 1;
        } else if arg == "--category" {
            let Some(val) = args.get(i + 1) else {
                return Err((
                    "missing value for `--category`".into(),
                    Some(CATEGORY_HINT.into()),
                ));
            };
            if val.trim().is_empty() {
                return Err((
                    "empty value for `--category`".into(),
                    Some(CATEGORY_HINT.into()),
                ));
            }
            let cat = parse_category_or_err(val)?;
            set_category_once(&mut opts.category, cat, val)?;
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--category=") {
            if val.trim().is_empty() {
                return Err((
                    "empty value for `--category=`".into(),
                    Some(CATEGORY_HINT.into()),
                ));
            }
            let cat = parse_category_or_err(val)?;
            set_category_once(&mut opts.category, cat, val)?;
            i += 1;
        } else if arg.starts_with('-') {
            return Err((
                format!("unexpected flag `{arg}` for `s2 setup`"),
                Some(USAGE_HINT.into()),
            ));
        } else {
            let cat = parse_category_or_err(arg)?;
            set_category_once(&mut opts.category, cat, arg)?;
            i += 1;
        }
    }

    if opts.check_only && opts.apply {
        return Err((
            "Choose either a preview or --apply.".into(),
            Some(USAGE_HINT.into()),
        ));
    }
    if opts.media_codecs {
        if opts
            .category
            .is_some_and(|cat| cat != SetupCategory::media_desktop)
            || opts.apply && !opts.yes
        {
            return Err((
                "Preview with s2 setup media --enable media-codecs. To approve add --apply --yes."
                    .into(),
                None,
            ));
        }
        opts.category = Some(SetupCategory::media_desktop);
    }
    Ok(SetupAction::Run(opts))
}

fn parse_category_or_err(raw: &str) -> Result<SetupCategory, (String, Option<String>)> {
    SetupCategory::parse_str(raw).ok_or_else(|| {
        (
            format!("unknown setup category `{raw}`"),
            Some(CATEGORY_HINT.into()),
        )
    })
}

fn set_category_once(
    slot: &mut Option<SetupCategory>,
    cat: SetupCategory,
    raw: &str,
) -> Result<(), (String, Option<String>)> {
    if slot.is_some() {
        return Err((
            format!("duplicate setup category `{raw}`"),
            Some(
                "Specify at most one category (either positional `s2 setup network` or `--category network`)."
                    .into(),
            ),
        ));
    }
    *slot = Some(cat);
    Ok(())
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

/// Returns eligible auto-applicable items with `action_needed` status (for `--apply --yes` and `[a]ll needed`).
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
        &mut execute_native_command,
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
            let action = if setup_opts.apply {
                "run package.suggestion.install media-codecs"
            } else {
                "run package.suggestion.install media-codecs --dry-run"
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
                        if !as_json && !setup_opts.apply {
                            let _ = writeln!(
                                stdout,
                                "Review package size and dependencies with your manager. Approve with s2 setup media --enable media-codecs --apply --yes."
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
        if setup_opts.apply && !setup_opts.media_codecs {
            let _ = writeln!(
                stderr,
                "{}",
                render::render_cli_error(
                    "Generic --apply requires human output.",
                    Some("Preview with --json or select --enable media-codecs --apply --yes."),
                    true,
                    compact
                )
            );
            return ExitCode::FAILURE;
        }
        let rendered = render::render_json(&S2Response::Setup(report), compact);
        let _ = writeln!(stdout, "{rendered}");
        return ExitCode::SUCCESS;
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
            "Preview optional codecs with s2 setup media --enable media-codecs. Device and session requirements still apply."
        );
    }
    if setup_opts.check_only {
        return ExitCode::SUCCESS;
    }

    let all_eligible = eligible_auto_items(&report);
    let needed_eligible = eligible_needed_items(&report);
    let manual_items = manual_declarative_items(&report);

    // Non-interactive explicit consent: `--apply --yes`
    if setup_opts.apply && setup_opts.yes {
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

    // Non-TTY without `--apply --yes`: never hang waiting for stdin.
    if !stdin_is_tty {
        if setup_opts.apply && !all_eligible.is_empty() {
            let _ = writeln!(
                stdout,
                "\nNon-interactive stdin detected; no commands executed. Re-run with `--apply --yes` to apply action_needed items non-interactively."
            );
        }
        emit_manual_declarative_reminder(&manual_items, stdout);
        return ExitCode::SUCCESS;
    }

    // Interactive TTY path:
    // Enter prompt if `--apply` has any eligible item, OR plain `s2 setup` has eligible `action_needed` items.
    let should_prompt =
        (setup_opts.apply && !all_eligible.is_empty()) || !needed_eligible.is_empty();

    if !should_prompt {
        if setup_opts.apply {
            let _ = writeln!(stdout, "\nNo auto-applicable items to apply.");
        }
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
                "No changes made. You can run any command above manually at any clock."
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
            "No changes made. You can run any command above manually at any clock."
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
                    let _ = writeln!(
                        stderr,
                        "Setup could not verify {id}. Review s2 setup --check."
                    );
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
        "Apply the exact config snippets shown above manually, then re-run `s2 setup --check`."
    );
}

fn execute_native_command(cmd_line: &str) -> io::Result<CommandOutcome> {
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

    // Inherit stdin/stdout/stderr so sudo/doas/PowerShell/UAC interact directly with the user's TTY.
    let status = cmd
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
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
        AdapterInfo, DeviceExport, DeviceRecord, MemoryPool, MetricSample, MutationReceipt,
        ProcessRecord, ServiceRecord, ServiceVerb, SocketBinding, StorageVolume,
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

        fn service_verb(
            &self,
            id: &str,
            verb: ServiceVerb,
            dry_run: bool,
        ) -> Result<MutationReceipt, S2Error> {
            FixtureAdapter.service_verb(id, verb, dry_run)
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
        // Plain `s2 setup`
        let (opts, action) = parse_cli_args(&args(&["setup"])).unwrap();
        assert!(!opts.json);
        assert_eq!(action, CliAction::Setup(SetupOptions::default()));

        // `s2 setup --check` and `--dry-run`
        let (_, action) = parse_cli_args(&args(&["setup", "--check"])).unwrap();
        assert_eq!(
            action,
            CliAction::Setup(SetupOptions {
                media_codecs: false,
                check_only: true,
                apply: false,
                yes: false,
                category: None,
            })
        );
        let (_, action) = parse_cli_args(&args(&["setup", "--dry-run"])).unwrap();
        assert_eq!(
            action,
            CliAction::Setup(SetupOptions {
                media_codecs: false,
                check_only: true,
                apply: false,
                yes: false,
                category: None,
            })
        );

        // Positional category: `s2 setup network`, `privileges`, `media`, `daemon`
        for (raw, expected) in [
            ("network", SetupCategory::network_fleet),
            ("privileges", SetupCategory::privileges),
            ("media", SetupCategory::media_desktop),
            ("daemon", SetupCategory::daemon),
        ] {
            let (_, action) = parse_cli_args(&args(&["setup", raw])).unwrap();
            assert_eq!(
                action,
                CliAction::Setup(SetupOptions {
                    category: Some(expected),
                    ..SetupOptions::default()
                })
            );
        }

        // `--category <cat>` and `--category=<cat>`
        let (_, action) = parse_cli_args(&args(&["setup", "--category", "priv"])).unwrap();
        assert_eq!(
            action,
            CliAction::Setup(SetupOptions {
                category: Some(SetupCategory::privileges),
                ..SetupOptions::default()
            })
        );
        let (_, action) = parse_cli_args(&args(&["setup", "--category=media"])).unwrap();
        assert_eq!(
            action,
            CliAction::Setup(SetupOptions {
                category: Some(SetupCategory::media_desktop),
                ..SetupOptions::default()
            })
        );

        // `s2 setup --apply --yes --json --compact`
        let (opts, action) =
            parse_cli_args(&args(&["setup", "--apply", "--yes", "--json", "--compact"])).unwrap();
        assert!(opts.json);
        assert!(opts.compact);
        assert_eq!(
            action,
            CliAction::Setup(SetupOptions {
                media_codecs: false,
                check_only: false,
                apply: true,
                yes: true,
                category: None,
            })
        );

        // `s2 setup --help` / `-h`
        let (_, action) = parse_cli_args(&args(&["setup", "--help"])).unwrap();
        assert_eq!(action, CliAction::SetupHelp);
        let (_, action) = parse_cli_args(&args(&["setup", "-h"])).unwrap();
        assert_eq!(action, CliAction::SetupHelp);

        // Invalid category & unknown flag errors
        let err = parse_cli_args(&args(&["setup", "bogus"])).unwrap_err();
        assert!(err.0.contains("unknown setup category"));
        assert!(err.1.as_deref().unwrap_or("").contains("network"));

        let err = parse_cli_args(&args(&["setup", "--category", "nope"])).unwrap_err();
        assert!(err.0.contains("unknown setup category"));

        let err = parse_cli_args(&args(&["setup", "--category"])).unwrap_err();
        assert!(err.0.contains("missing value for `--category`"));

        let err = parse_cli_args(&args(&["setup", "network", "--category", "media"])).unwrap_err();
        assert!(err.0.contains("duplicate setup category"));

        let err = parse_cli_args(&args(&["setup", "--unknown-flag"])).unwrap_err();
        assert!(err.0.contains("unexpected flag"));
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
    fn non_interactive_apply_yes_runs_only_action_needed_and_reminds_manual() {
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
                check_only: false,
                apply: true,
                yes: true,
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
    fn json_and_non_tty_never_prompt_or_execute() {
        let items = Arc::new(Mutex::new(vec![make_item(
            "firewall.ufw",
            SetupCategory::network_fleet,
            SetupItemStatus::action_needed,
            true,
            &["sudo ufw allow 7722/tcp"],
        )]));
        let engine = S2Engine::isolated(Arc::new(MockSetupAdapter { items }));

        // Generic JSON apply must not report success without a change.
        let mut executed = Vec::new();
        let mut stdin = Cursor::new(b"a\n".to_vec());
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_setup_with_io(
            &engine,
            &SetupOptions {
                apply: true,
                yes: true,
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
        assert_eq!(code, ExitCode::FAILURE);
        assert!(executed.is_empty());
        assert!(stdout.is_empty());
        assert!(serde_json::from_slice::<serde_json::Value>(&stderr).is_ok());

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
