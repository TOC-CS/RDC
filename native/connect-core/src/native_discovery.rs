//! Explicit native discovery constructor; construction performs no network I/O.
//! Refresh is caller-owned. Route hints and context are never pairing authority.
#![forbid(unsafe_code)]

use crate::route_capture::{ConnectionCapture, Error};
use rdc_fc1_discovery::capture::CohortKey;
use rdc_fc1_discovery::{ConfiguredPeer, ConfiguredPeerFallback, DiscoveryError, ProviderError};
use rdc_fc1_native_dnssd::NativeDnsSdProvider;
use std::sync::{atomic::AtomicBool, Arc};
use std::time::Duration;

#[derive(Debug)]
pub enum NativeCaptureError {
    Provider(ProviderError),
    Fallback(DiscoveryError),
    Capture(Error),
}

/// Construct the existing owner-bound capture with the native provider and its
/// exact shared cancellation flag. No implicit discovery, dialing or pairing.
/// Non-macOS builds retain the provider's existing Unavailable poll behavior.
pub fn native_capture(
    service_type: &str,
    interface_index: u32,
    poll_budget: Duration,
    fallback_hints: Vec<ConfiguredPeer>,
    cohort: CohortKey,
    capacity: usize,
) -> Result<(ConnectionCapture<NativeDnsSdProvider>, Arc<AtomicBool>), NativeCaptureError> {
    let primary = NativeDnsSdProvider::new(service_type, interface_index, poll_budget)
        .map_err(NativeCaptureError::Provider)?;
    let cancellation = primary.cancellation_flag();
    let fallback =
        ConfiguredPeerFallback::new(fallback_hints).map_err(NativeCaptureError::Fallback)?;
    let capture = ConnectionCapture::new(primary, fallback, cohort, capacity)
        .map_err(NativeCaptureError::Capture)?;
    Ok((capture, cancellation))
}
