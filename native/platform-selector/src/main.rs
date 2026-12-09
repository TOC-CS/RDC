#![forbid(unsafe_code)]

use serde_json::Value;
use std::io::{self, Read};

fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == "--fixture-lifecycle-transition" {
        let mut input = Vec::new();
        io::stdin()
            .take(524289)
            .read_to_end(&mut input)
            .map_err(|_| "fixture input read failed".to_owned())?;
        if input.len() > 524288 {
            return Err("fixture input too large".to_owned());
        }
        let request: Value =
            serde_json::from_slice(&input).map_err(|_| "invalid fixture input".to_owned())?;
        let object = request.as_object().ok_or("invalid fixture envelope")?;
        if object.len() != 2 || !object.contains_key("state") || !object.contains_key("request") {
            return Err("invalid fixture envelope".to_owned());
        }
        let result = rdc_platform_selector::shared_lifecycle::transition(
            &request["state"],
            &request["request"],
        )?;
        println!(
            "{}",
            serde_json::to_string(&result).map_err(|_| "fixture output error".to_owned())?
        );
        return Ok(());
    }
    if args.len() == 1 && args[0] == "--download-advice" {
        let mut input = Vec::new();
        io::stdin()
            .take(4097)
            .read_to_end(&mut input)
            .map_err(|_| "advice input read failed".to_owned())?;
        if input.len() > 4096 {
            return Err("advice input too large".to_owned());
        }
        let request: Value =
            serde_json::from_slice(&input).map_err(|_| "invalid advice JSON".to_owned())?;
        let result = rdc_platform_selector::download_advice::advise(&request)?;
        println!(
            "{}",
            serde_json::to_string(&result).map_err(|_| "advice output error".to_owned())?
        );
        return Ok(());
    }
    if !args.is_empty() {
        if args.len() == 5 && args[0] == "--review-native-macos" {
            let pin = args[2].to_str().ok_or("invalid native digest")?;
            let arch = args[3].to_str().ok_or("invalid native architecture")?;
            let ceiling = args[4].to_str().ok_or("invalid deployment ceiling")?;
            let parts: Vec<u32> = ceiling
                .split('.')
                .map(str::parse::<u32>)
                .collect::<Result<_, _>>()
                .map_err(|_| "invalid deployment ceiling")?;
            let version: [u32; 3] = parts
                .try_into()
                .map_err(|_| "expected three deployment components")?;
            let output = rdc_platform_selector::native_macos_review::review_file(
                std::path::Path::new(&args[1]),
                pin,
                arch,
                version,
            )?;
            println!(
                "{}",
                serde_json::to_string(&output).map_err(|_| "output error")?
            );
            return Ok(());
        }
        if args.len() == 5 && args[0] == "--review-macos" {
            let pin = args[2]
                .to_str()
                .ok_or_else(|| "invalid catalog digest".to_owned())?;
            let host =
                rdc_platform_selector::host_probe::observe_macos(std::path::Path::new(&args[4]))?;
            let manifest: Value = serde_json::from_str(include_str!("../planned-targets.json"))
                .map_err(|_| "invalid built-in planning manifest".to_owned())?;
            let review = rdc_platform_selector::artifact_review::review_local_catalog(
                &host,
                &manifest,
                std::path::Path::new(&args[1]),
                pin,
                std::path::Path::new(&args[3]),
            )?;
            let output = serde_json::json!({"host": host, "review": review});
            println!(
                "{}",
                serde_json::to_string(&output).map_err(|_| "output error".to_owned())?
            );
            return Ok(());
        }
        if args.len() != 2 || args[0] != "--plan-macos" {
            return Err(
                "usage: rdc-platform-selector [--download-advice | --review-native-macos BINARY PIN ARCH MAX_DEPLOYMENT | --plan-macos EXISTING_DIRECTORY | --review-macos CATALOG PIN PACKAGES_ROOT EXISTING_DIRECTORY]".to_owned(),
            );
        }
        let host =
            rdc_platform_selector::host_probe::observe_macos(std::path::Path::new(&args[1]))?;
        let manifest: Value = serde_json::from_str(include_str!("../planned-targets.json"))
            .map_err(|_| "invalid built-in planning manifest".to_owned())?;
        let selection = rdc_platform_selector::plan(&host, &manifest)?;
        let output = serde_json::json!({"host":host,"selection":selection});
        println!(
            "{}",
            serde_json::to_string(&output).map_err(|_| "output error".to_owned())?
        );
        return Ok(());
    }
    let mut input = Vec::new();
    io::stdin()
        .take(524289)
        .read_to_end(&mut input)
        .map_err(|_| "input read failed".to_owned())?;
    if input.len() > 524288 {
        return Err("input too large".to_owned());
    }
    let request: Value =
        serde_json::from_slice(&input).map_err(|_| "invalid JSON input".to_owned())?;
    let object = request.as_object().ok_or("invalid request")?;
    if object.len() != 2 || !object.contains_key("host") || !object.contains_key("manifest") {
        return Err("expected host and manifest".to_owned());
    }
    let result = rdc_platform_selector::plan(&request["host"], &request["manifest"])?;
    println!(
        "{}",
        serde_json::to_string(&result).map_err(|_| "output error")?
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("rdc-platform-selector: {error}");
        std::process::exit(2);
    }
}
