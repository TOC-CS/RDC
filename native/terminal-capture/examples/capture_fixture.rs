//! Synthetic fixture only: native process startup and bounded capture.
//! This is not a durable RDC job supervisor.
#![forbid(unsafe_code)]
use rdc_terminal_capture::capture;
use std::io::{self, Write};
use std::process::{Command, Stdio};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() != 3 {
        return Err("fixture path and output cap required".into());
    }
    let limit: u64 = args[2].to_str().ok_or("invalid cap")?.parse()?;
    if limit > 4 * 1024 * 1024 {
        return Err("fixture cap exceeds test bound".into());
    }
    let mut child = Command::new("/bin/cat")
        .arg(&args[1])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut output = Vec::new();
    let report = capture(
        &mut child.stdout.take().ok_or("missing pipe")?,
        &mut output,
        limit,
    );
    let status = child.wait()?;
    if !status.success()
        || !report.eof
        || report.read_failed
        || report.write_failed
        || report.counter_overflow
    {
        return Err("fixture capture did not complete".into());
    }
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "{} {} {}",
        report.observed_bytes,
        report.retained_bytes,
        u8::from(report.truncated)
    )?;
    out.write_all(&output)?;
    out.flush()?;
    Ok(())
}
