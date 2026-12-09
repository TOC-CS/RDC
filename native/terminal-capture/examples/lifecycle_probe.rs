//! Fixed merged-output lifecycle probe for synthetic benchmarking.
#![forbid(unsafe_code)]
#[cfg(unix)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use rdc_terminal_capture::lifecycle::{run_owned, OutcomeKind, RunOptions};
    use std::{
        io::{self, Write},
        process::Command,
        sync::{atomic::AtomicBool, mpsc},
    };
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() != 2 {
        return Err("synthetic fixture path required".into());
    }
    let mut child = Command::new(&args[1]);
    child.arg("merged");
    let (tx, rx) = mpsc::sync_channel(1);
    drop(tx);
    let mut output = Vec::new();
    let outcome = run_owned(
        child,
        RunOptions::default(),
        rx,
        &AtomicBool::new(false),
        &mut output,
        |_| false,
    )
    .map_err(|_| "pre-dispatch fixture failure")?;
    if outcome.kind != OutcomeKind::Completed
        || outcome.unresolved_child.is_some()
        || !outcome.capture.eof
        || outcome.capture.truncated
        || output != b"STDOUT\nSTDERR\n"
    {
        return Err("fixture lifecycle not verified".into());
    }
    io::stdout().lock().write_all(&output)?;
    Ok(())
}
#[cfg(not(unix))]
fn main() {
    std::process::exit(2);
}
