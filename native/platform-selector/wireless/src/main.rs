#![forbid(unsafe_code)]
mod verify;
use std::io::{self, BufRead, Read, Write};
use verify::{Expected, Observation};

fn run() -> Result<(), &'static str> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [device, package, version, build] = args.as_slice() else {
        return Err("expected device, package, version and build");
    };
    let target = Expected {
        device,
        package,
        version,
        build,
    };
    let mut input = io::stdin().lock();
    let count = verify::verify(
        &target,
        || {
            println!("observe");
            io::stdout().flush().map_err(|_| "output")?;
            let mut line = String::new();
            input
                .by_ref()
                .take(2049)
                .read_line(&mut line)
                .map_err(|_| "input")?;
            if line.len() > 2048 || !line.ends_with('\n') {
                return Err("bad observation");
            }
            let fields: Vec<_> = line.trim_end_matches(['\r', '\n']).split('\t').collect();
            match fields.as_slice() {
                ["offline"] => Ok(None),
                [d, p, v, b, "connected"] => Ok(Some(Observation {
                    device: d.to_string(),
                    package: p.to_string(),
                    version: v.to_string(),
                    build: b.to_string(),
                    connected: true,
                })),
                _ => Err("invalid response"),
            }
        },
        std::thread::sleep,
    )?;
    println!("verified {count}");
    Ok(())
}
fn main() {
    if let Err(reason) = run() {
        eprintln!("{reason}");
        std::process::exit(1)
    }
}
