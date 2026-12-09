//! Single-use native socket/TLS adapter for the owning request controller.
//! The controller performs current durable-authority checks before and after
//! this call. Route and TLS success alone confer no grants or Ready state.
use crate::{connect_authenticated, leaf_id, Identity, PairingBinding, TlsError, TlsTransport};
use rdc_connect_core::native_dial::dial_route;
use rdc_connect_core::outbound_attempt::{AttemptSpec, AuthenticatedStream, ConnectorError};
use rdc_connect_core::route_capture::{AttemptContext, AttemptToken};
use rdc_fc1_discovery::ConnectPermit;
use rustls::{pki_types::ServerName, RootCertStore};
use std::time::{Duration, Instant};

/// Sanitized TLS failure classification. No certificates, keys or error text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeTlsFailure {
    Input,
    Configuration,
    Io(std::io::ErrorKind),
    Tls,
    Pin,
    Protocol,
    Random,
    Core,
}

/// Transport-only observation, never an application Ready or authority grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeConnectOutcome {
    PreflightRejected,
    DialFailed(std::io::ErrorKind),
    TlsFailed(NativeTlsFailure),
    AuthenticatedTransportOnly,
}

/// Local monotonic phase durations. None means unobserved (including an
/// unavailable monotonic interval). IDs identify the supplied attempt token;
/// they do not establish that the attempt was accepted by its owning ledger.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeConnectObservation {
    pub run_id: u128,
    pub original_id: u128,
    pub route_generation: u64,
    pub preflight_elapsed: Option<std::time::Duration>,
    pub dial_elapsed: Option<std::time::Duration>,
    pub tls_elapsed: Option<std::time::Duration>,
    pub outcome: NativeConnectOutcome,
}

pub struct NativeTlsConnector {
    identity: Identity,
    roots: RootCertStore,
    server_name: ServerName<'static>,
}

impl NativeTlsConnector {
    /// Supply the caller's already approved identity and trust inputs. This
    /// constructor performs no I/O, enrollment or trust-store changes.
    pub fn new(identity: Identity, roots: RootCertStore, server_name: ServerName<'static>) -> Self {
        Self {
            identity,
            roots,
            server_name,
        }
    }

    /// Consume the connector for one owning controller callback. A failed
    /// operation is not a retry authorization. DNS identity verification uses
    /// the configured name; the TCP endpoint is exclusively the issued permit.
    pub fn connect(
        self,
        permit: &ConnectPermit,
        token: &AttemptToken,
        spec: &AttemptSpec,
        deadline: Instant,
    ) -> Result<AuthenticatedStream<TlsTransport>, ConnectorError> {
        self.connect_inner(permit, token, spec, deadline, None)
    }

    /// The same single-use connection path, with optional local phase timing.
    /// The observation grants no authority and does not settle the request.
    pub fn connect_observed(
        self,
        permit: &ConnectPermit,
        token: &AttemptToken,
        spec: &AttemptSpec,
        deadline: Instant,
    ) -> (
        Result<AuthenticatedStream<TlsTransport>, ConnectorError>,
        NativeConnectObservation,
    ) {
        let mut trace = NativeConnectObservation {
            run_id: token.run_id(),
            original_id: token.original_id(),
            route_generation: token.route_generation(),
            preflight_elapsed: None,
            dial_elapsed: None,
            tls_elapsed: None,
            outcome: NativeConnectOutcome::PreflightRejected,
        };
        let result = self.connect_inner(permit, token, spec, deadline, Some(&mut trace));
        (result, trace)
    }

    fn preflight(
        &self,
        permit: &ConnectPermit,
        token: &AttemptToken,
        spec: &AttemptSpec,
    ) -> Result<PairingBinding, ConnectorError> {
        // Compare all public route fields, not just a generation counter.
        // The outer owning capture independently checks the opaque token.
        if token.original_id() != spec.original_id
            || token.route_generation() != spec.route.generation()
            || token.context()
                != (AttemptContext {
                    peer_id: spec.local_peer,
                    target_id: spec.remote_peer,
                    authority_generation: spec.local_generation.0,
                })
            || permit.generation() != spec.route.generation()
            || permit.address() != spec.route.address()
            || permit.port() != spec.route.port()
            || permit.interface() != spec.route.interface()
            || permit.source() != spec.route.source()
            || permit.valid_until() != spec.route.expires_at()
        {
            return Err(ConnectorError::Authentication);
        }
        let binding = PairingBinding::from_trusted_pairing(
            spec.local_peer,
            spec.remote_peer,
            spec.local_pin,
            spec.remote_pin,
        )
        .map_err(|_| ConnectorError::Authentication)?;
        if self.roots.is_empty()
            || self.identity.chain.first().map(leaf_id) != Some(spec.local_pin.0)
        {
            return Err(ConnectorError::Authentication);
        }
        Ok(binding)
    }

    fn connect_inner(
        self,
        permit: &ConnectPermit,
        token: &AttemptToken,
        spec: &AttemptSpec,
        deadline: Instant,
        mut trace: Option<&mut NativeConnectObservation>,
    ) -> Result<AuthenticatedStream<TlsTransport>, ConnectorError> {
        let binding = measure(trace.as_mut().map(|v| &mut v.preflight_elapsed), || {
            self.preflight(permit, token, spec)
        })?;
        let deadline = deadline.min(spec.deadline).min(permit.valid_until());
        let socket = match measure(trace.as_mut().map(|v| &mut v.dial_elapsed), || {
            dial_route(permit, deadline)
        }) {
            Ok(socket) => socket,
            Err(error) => {
                let kind = error.kind();
                if let Some(v) = &mut trace {
                    v.outcome = NativeConnectOutcome::DialFailed(kind);
                }
                return Err(ConnectorError::Io(kind));
            }
        };
        let authenticated = match measure(trace.as_mut().map(|v| &mut v.tls_elapsed), || {
            connect_authenticated(socket, self.identity, self.roots, binding, self.server_name)
        }) {
            Ok(authenticated) => authenticated,
            Err(error) => {
                if let Some(v) = &mut trace {
                    v.outcome = NativeConnectOutcome::TlsFailed(classify(&error));
                }
                return Err(match error {
                    TlsError::Io(kind) => ConnectorError::Io(kind),
                    _ => ConnectorError::Authentication,
                });
            }
        };
        let (transport, channel, local_pin, remote_pin) = authenticated.into_parts();
        if let Some(v) = trace {
            v.outcome = NativeConnectOutcome::AuthenticatedTransportOnly;
        }
        Ok(AuthenticatedStream::from_trusted_adapter(
            transport, token, permit, channel, local_pin, remote_pin,
        ))
    }
}

// Do not sample clocks on the ordinary connector path. An observation adds no
// callback, transport operation, retry, or deadline extension.
fn measure<T>(slot: Option<&mut Option<Duration>>, operation: impl FnOnce() -> T) -> T {
    match slot {
        None => operation(),
        Some(slot) => {
            let start = Instant::now();
            let result = operation();
            *slot = Instant::now().checked_duration_since(start);
            result
        }
    }
}

fn classify(error: &TlsError) -> NativeTlsFailure {
    match error {
        TlsError::Input => NativeTlsFailure::Input,
        TlsError::Configuration => NativeTlsFailure::Configuration,
        TlsError::Io(kind) => NativeTlsFailure::Io(*kind),
        TlsError::Tls => NativeTlsFailure::Tls,
        TlsError::Pin => NativeTlsFailure::Pin,
        TlsError::Protocol => NativeTlsFailure::Protocol,
        TlsError::Random => NativeTlsFailure::Random,
        TlsError::Core(_) => NativeTlsFailure::Core,
    }
}
