//! Select a fresh direct-adapter route using the same directory for every action.
//! Hashes here name local adapter observations only. Native providers independently
//! enforce pairing, capability, package authority and target identity.
#![forbid(unsafe_code)]
use rdc_connect_core::{
    device_profile::{ConnectionMode, DeviceProfile, PROFILE_SCHEMA},
    universal_route::*,
};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read},
    time::{Duration, Instant},
};
fn digest(s: &str) -> [u8; 32] {
    Sha256::digest(s.as_bytes()).into()
}
fn transport(s: &str) -> Option<Transport> {
    match s {
        "network" => Some(Transport::Ip),
        "bluetooth" => Some(Transport::Bluetooth),
        "gateway" => Some(Transport::ExistingGateway),
        "usb" => Some(Transport::Usb),
        _ => None,
    }
}
fn choose(host: &str, target: &str, adapter: &str, policy: &str, rows: &str) -> Option<usize> {
    if host.is_empty() || target.is_empty() || rows.len() > 16384 {
        return None;
    }
    let pref = match policy {
        "auto" => vec![
            Transport::Ip,
            Transport::ExistingGateway,
            Transport::Bluetooth,
        ],
        "usb" => vec![Transport::Usb],
        other => vec![transport(other)?],
    };
    let profile = DeviceProfile {
        schema_version: PROFILE_SCHEMA,
        transport_peer: digest(&format!("controller:{host}")),
        target: digest(&format!("target:{adapter}:{target}")),
        mode: ConnectionMode::DirectAdapter,
        os_family: "unknown".into(),
        os_version: "unknown".into(),
        architecture: "unknown".into(),
        device_family: "unknown".into(),
        adapter_id: Some(adapter.into()),
        capabilities: vec![],
    };
    let binding = RouteBinding::from_profile(&profile).ok()?;
    let mut directory = RouteDirectory::new();
    let now = Instant::now();
    let expires_at = now + Duration::from_secs(10);
    let mut routes = Vec::new();
    for line in rows.lines() {
        let (kind, locator) = line.split_once(' ')?;
        if locator.len() != 64 || !locator.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        routes.push(RouteObservation {
            id: digest(line),
            binding: binding.clone(),
            path: RoutePath::AdapterHint {
                transport: transport(kind)?,
                locator: digest(locator),
            },
            observed_at: now,
            expires_at,
        });
    }
    directory.replace(routes.clone(), now).ok()?;
    let selected = directory
        .select(
            &binding,
            &RoutePolicy::new(pref).ok()?,
            Instant::now(),
            expires_at,
        )
        .ok()?;
    directory
        .revalidate(&selected, &binding, Instant::now())
        .ok()?;
    if routes
        .iter()
        .filter(|r| r.path.transport() == selected.observation().path.transport())
        .count()
        != 1
    {
        return None;
    }
    routes.iter().position(|r| r == selected.observation())
}
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mut rows = String::new();
    if let [host, target, adapter, policy] = args.as_slice() {
        if io::stdin().take(16385).read_to_string(&mut rows).is_ok() {
            if let Some(i) = choose(host, target, adapter, policy, &rows) {
                println!("{i}");
                return;
            }
        }
    }
    eprintln!("No unambiguous eligible Core Connect route");
    std::process::exit(2)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_adapter_uses_core_policy() {
        let h = "a".repeat(64);
        let rows = format!("usb {h}\nbluetooth {h}\nnetwork {h}\ngateway {h}");
        for a in ["apple", "android", "firetv", "display", "future"] {
            assert_eq!(choose("host", "target", a, "auto", &rows), Some(2));
            assert_eq!(choose("host", "target", a, "usb", &rows), Some(0));
            assert_eq!(
                choose("host", "target", a, "auto", &format!("usb {h}")),
                None
            );
            assert_eq!(
                choose("host", "target", a, "auto", &format!("bluetooth {h}")),
                Some(0)
            );
            assert_eq!(
                choose(
                    "host",
                    "target",
                    a,
                    "auto",
                    &format!("network {h}\nnetwork {}", "b".repeat(64))
                ),
                None
            );
        }
    }
}
