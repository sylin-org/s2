use super::*;

pub(super) async fn execute_history<W: Write, E: Write>(
    engine: &Arc<S2Engine>,
    tail: &[String],
    opts: &CliOptions,
    stdout: &mut W,
    stderr: &mut E,
    stdout_is_tty: bool,
) -> ExitCode {
    let result = match tail {
        [record, domain] if record.eq_ignore_ascii_case("record") => engine
            .record_history_domain(domain)
            .map(|response| (response, None)),
        _ => engine.execute_history_tokens(tail),
    };
    match result {
        Ok((response, format)) => {
            exec::emit_response(
                engine,
                response,
                format,
                opts,
                stdout,
                stderr,
                stdout_is_tty,
            )
            .await
        }
        Err(err) => {
            let formatted = render::render_error(&err, opts.json, opts.compact);
            let _ = writeln!(stderr, "{formatted}");
            ExitCode::FAILURE
        }
    }
}
