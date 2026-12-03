//! Binary entry point for `wpmulti`.

use std::io::Write;

fn main() -> std::process::ExitCode {
    // Build the runtime explicitly (rather than `#[tokio::main]`) so the
    // worker-thread stack size is under our control: the `#[tokio::main]`
    // attribute does not accept `thread_stack_size`, and the Windows worker
    // default (1 MB) is too small for the deep `activate`/`probe` path, which
    // overflows it and aborts the daemon with a `0xC0000409` stack-canary
    // fault. See `DAEMON_WORKER_THREAD_STACK_SIZE` for the rationale.
    let worker_threads = std::thread::available_parallelism().map_or(2, |n| n.get().max(2));
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .thread_name("wpmulti-worker")
        .thread_stack_size(wpmulti::cli::DAEMON_WORKER_THREAD_STACK_SIZE)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(
                std::io::stderr().lock(),
                "Error: failed to build tokio runtime: {e}"
            );
            return std::process::ExitCode::FAILURE;
        }
    };

    match rt.block_on(wpmulti::cli::run_cli()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            // Print the error via `Display`, not `Debug`: returning an error
            // from `main` would render it as `Custom { kind: Other, ... }`,
            // hiding the actual message behind Rust internals.
            let _ = writeln!(std::io::stderr().lock(), "Error: {err}");
            std::process::ExitCode::FAILURE
        }
    }
}
