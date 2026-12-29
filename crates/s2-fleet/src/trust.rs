use s2_engine::{S2Command, parse_command_str};
use s2_spec::{UpdateScope, parse_update_run_args};

/// Only known, validated read and preview commands may use a read-only route.
/// Unrecognized syntax cannot prove its effects, even with a preview-like token.
pub fn is_mutating_remote_cmd(cmd: &str) -> bool {
    classify(cmd).mutating
}

pub(crate) struct RemoteCommand {
    pub mutating: bool,
    pub security_preview: bool,
}

pub(crate) fn classify(cmd: &str) -> RemoteCommand {
    let Ok(command) = parse_command_str(cmd) else {
        return RemoteCommand {
            mutating: true,
            security_preview: false,
        };
    };
    let mutating = command.plan().map_or(true, |p| p.mutates());
    let security_preview = !mutating
        && matches!(command,
        S2Command::ActionInvoke{mode:s2_engine::ActionMode::Plan,steps,..}
        if steps.iter().any(|s| s.action_path.canonical=="system.update.install" &&
        matches!(parse_update_run_args(&s.args),Ok((UpdateScope::Security,_)))));
    RemoteCommand {
        mutating,
        security_preview,
    }
}
