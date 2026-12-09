use std::io;

use rdc_connect_core::offer_handshake::Role;
use rdc_connect_core::session_exchange::{ChannelContext, SessionOffer};
use rdc_connect_core::session_stream::{DeadlineIo, SessionStream, StreamError};

#[allow(dead_code)]
fn establish_contract<S: DeadlineIo>(
    stream: S,
    role: Role,
    channel: ChannelContext,
    local: &SessionOffer,
) -> Result<SessionStream<S>, StreamError> {
    SessionStream::establish(stream, role, channel, local)
}

#[allow(dead_code)]
fn call_contract<S: DeadlineIo>(
    stream: &mut SessionStream<S>,
    inner: &[u8],
) -> Result<(), StreamError> {
    stream.call(inner).map(|_| ())
}

#[allow(dead_code)]
fn lifecycle_contract<S: DeadlineIo>(stream: &mut SessionStream<S>) {
    let _ = stream.is_closed();
    let _ = stream.session_id();
    stream.close();
}

#[cfg(unix)]
#[allow(dead_code)]
fn serve_contract<S: DeadlineIo>(
    stream: &mut SessionStream<S>,
    store: &mut rdc_connect_core::durable::DurableCore,
) -> Result<(), StreamError> {
    stream.serve_one(store)
}

#[test]
fn stream_error_preserves_io_kind_and_closed_is_distinct() {
    let timeout = StreamError::Io(io::ErrorKind::TimedOut);

    assert_eq!(timeout, StreamError::Io(io::ErrorKind::TimedOut));
    assert_ne!(timeout, StreamError::Closed);
}

#[cfg(unix)]
#[test]
fn deadline_stream_satisfies_deadline_io() {
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    use rdc_connect_core::deadline_io::DeadlineStream;

    let (stream, _peer) = UnixStream::pair().expect("local Unix stream pair");
    let mut stream = DeadlineStream::from_unix(stream, Instant::now() + Duration::from_secs(30));

    assert!(DeadlineIo::check_deadline(&mut stream).is_ok());
}
