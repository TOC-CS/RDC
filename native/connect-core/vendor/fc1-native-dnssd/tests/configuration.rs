use rdc_fc1_discovery::*;
use rdc_fc1_native_dnssd::NativeDnsSdProvider;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
struct Sink(usize);
impl ProviderOutput for Sink {
    fn push(&mut self, _: RawAdvertisement) -> Result<(), ProviderError> {
        self.0 += 1;
        Ok(())
    }
}
#[test]
fn explicit_local_service_configuration_requires_no_network() {
    assert!(NativeDnsSdProvider::new("_rdc._tcp", 2, Duration::from_millis(250)).is_ok());
}
#[test]
fn all_interface_and_reserved_indices_are_refused() {
    for i in [0, u32::MAX, u32::MAX - 1, u32::MAX - 2] {
        assert!(NativeDnsSdProvider::new("_rdc._tcp", i, Duration::from_millis(250)).is_err());
    }
}
#[test]
fn unsupported_or_injected_service_types_are_refused() {
    for s in [
        "",
        "_rdc._udp",
        "_rdc._tcp,evil",
        "_rdc._tcp.local.",
        "rdc._tcp",
        "_rdc\0._tcp",
    ] {
        assert!(NativeDnsSdProvider::new(s, 2, Duration::from_millis(250)).is_err());
    }
}
#[test]
fn poll_budget_is_finite_and_bounded() {
    for d in [Duration::ZERO, Duration::from_millis(1001), Duration::MAX] {
        assert!(NativeDnsSdProvider::new("_rdc._tcp", 2, d).is_err());
    }
}
#[test]
fn pre_cancelled_poll_emits_nothing_without_network() {
    let mut p = NativeDnsSdProvider::new("_rdc._tcp", 2, Duration::from_millis(250)).unwrap();
    p.cancellation_flag().store(true, Ordering::SeqCst);
    let mut sink = Sink(0);
    assert!(p
        .poll(
            &ProviderRequest {
                now: Instant::now(),
                max_advertisements: 32,
                max_candidate_ttl_secs: 300
            },
            &mut sink
        )
        .is_err());
    assert_eq!(sink.0, 0);
}
