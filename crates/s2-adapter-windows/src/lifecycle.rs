//! Bounded execution for shutdown and scheduler commands.

use std::time::Duration;

pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub(crate) const SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(3);

pub(crate) fn run_bounded_command(program: &str, args: &[&str], timeout: Duration) -> bool {
    crate::packages::run_bounded_output(program.as_ref(), args, timeout)
        .is_some_and(|out| out.success && !out.timed_out)
}
