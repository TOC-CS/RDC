use rdc_connect_core::deadline_io::DeadlineStream;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

// Only ephemeral loopback sockets; no external addresses or persistent listener.
fn pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let client =
        TcpStream::connect_timeout(&listener.local_addr().unwrap(), Duration::from_secs(2))
            .unwrap();
    let (server, _) = listener.accept().unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    (client, server)
}

#[test]
fn native_tcp_deadline_admits_exact_local_roundtrip() {
    let (client, mut peer) = pair();
    let mut stream = DeadlineStream::from_tcp(client, Instant::now() + Duration::from_secs(2));
    stream.write_all(b"CORE").unwrap();
    stream.flush().unwrap();
    let mut frame = [0; 4];
    peer.read_exact(&mut frame).unwrap();
    assert_eq!(&frame, b"CORE");
    peer.write_all(b"BACK").unwrap();
    stream.read_exact(&mut frame).unwrap();
    assert_eq!(&frame, b"BACK");
}

#[test]
fn native_tcp_stalled_partial_read_retires_stream() {
    let (client, mut peer) = pair();
    peer.write_all(b"C").unwrap();
    let mut stream = DeadlineStream::from_tcp(client, Instant::now() + Duration::from_millis(150));
    let mut frame = [0; 4];
    assert_eq!(
        stream.read_exact(&mut frame).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert!(stream.is_poisoned());
    assert_eq!(
        stream.write(b"x").unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
}
