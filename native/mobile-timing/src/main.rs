//! Accept one comma-separated event sequence per contact. No coordinates or device IDs.
use rdc_mobile_timing::{releases, Event};
use std::process::ExitCode;

fn parse(token: &str) -> Option<Event> {
    match token {
        "d" => Some(Event::Down),
        "u" => Some(Event::Up),
        s if s.starts_with('m') => s[1..].parse().ok().map(Event::Move),
        s => s.strip_prefix('p')?.parse().ok().map(Event::Pause),
    }
}

fn main() -> ExitCode {
    let tracks: Option<Vec<Vec<_>>> = std::env::args()
        .skip(1)
        .take(3)
        .map(|s| s.split(',').take(65).map(parse).collect())
        .collect();
    let times = tracks.and_then(|t| releases(&t.iter().map(Vec::as_slice).collect::<Vec<_>>()));
    match times {
        Some(v) => {
            println!("{v:?}");
            ExitCode::SUCCESS
        }
        None => {
            eprintln!("Invalid bounded touch schedule");
            ExitCode::FAILURE
        }
    }
}
