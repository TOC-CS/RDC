//! Metadata, loopback readiness and locally approved one-shot export.
#[path = "../local_peer_check.rs"]
mod check;
use rdc_connect_core::{
    device_profile::{ConnectionMode, DeviceProfile, PROFILE_SCHEMA},
    PROTOCOL,
};

fn run() -> Result<(), &'static str> {
    let a: Vec<_> = std::env::args_os()
        .skip(1)
        .map(|v| v.into_string().map_err(|_| "encoding"))
        .collect::<Result<_, _>>()?;
    if a.len() == 5 && a[0] == "profile" {
        // A nonzero placeholder validates metadata shape only. Never persist it or grant access.
        let id = [1; 32];
        let p = DeviceProfile {
            schema_version: PROFILE_SCHEMA,
            transport_peer: id,
            target: id,
            mode: ConnectionMode::NativePeer,
            os_family: a[1].clone(),
            os_version: a[2].clone(),
            architecture: a[3].clone(),
            device_family: a[4].clone(),
            adapter_id: None,
            capabilities: vec![],
        };
        p.validate(id).map_err(|_| "metadata")?;
        println!(
            "{{\"protocol\":{},\"profile_schema\":{},\"metadata_valid\":true}}",
            PROTOCOL, PROFILE_SCHEMA
        );
        return Ok(());
    }
    #[cfg(unix)]
    if a.len() == 9 && a[8] == "loopback" && matches!(a[0].as_str(), "listen" | "dial") {
        return check::unix::run(&a, false);
    }
    #[cfg(unix)]
    match a.first().map(String::as_str) {
        Some("hub-recover") => return check::unix::recover_group(&a[1..]),
        Some("export-init") if a.len() == 3 => return check::unix::initialize(&a[1], &a[2]),
        Some("export") => return check::unix::run(&a[1..], true),
        _ => {}
    }
    Err("unsupported native request")
}
fn main() {
    if let Err(reason) = run() {
        eprintln!("{reason}");
        std::process::exit(2)
    }
}
