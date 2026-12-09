use rdc_platform_selector::package_stream::{
    digest, read_request, read_response, write_request, write_response, FileSpec, Receiver,
    Request, Source,
};
use std::{collections::BTreeMap, io::Cursor};

fn fixture() -> (Source, Receiver) {
    let data = b"abcdefghi".to_vec();
    let files = vec![FileSpec {
        name: "qa.ipk".into(),
        bytes: data.len() as u64,
        sha256: digest(&data),
    }];
    let pin = digest(b"independently reviewed manifest fixture");
    (
        Source::new(
            pin.clone(),
            files.clone(),
            BTreeMap::from([("qa.ipk".into(), data)]),
        )
        .unwrap(),
        Receiver::new(pin, files).unwrap(),
    )
}
#[test]
fn range_codec_and_dynamic_resume() {
    let (s, mut r) = fixture();
    for length in [2, 3, 4] {
        let a = r.request("qa.ipk", length).unwrap();
        let mut wire = Vec::new();
        write_request(&mut wire, &a).unwrap();
        assert_eq!(read_request(&mut Cursor::new(wire)).unwrap(), a);
        let bytes = s.range(&a).unwrap();
        let mut wire = Vec::new();
        write_response(&mut wire, &a, bytes).unwrap();
        let data = read_response(&mut Cursor::new(wire), &a).unwrap();
        r.accept(&a, &data).unwrap();
    }
    assert_eq!(r.finish().unwrap()["qa.ipk"], b"abcdefghi");
}
#[test]
fn reject_wrong_prefix_replay_and_final_corruption() {
    let (s, mut r) = fixture();
    let a = r.request("qa.ipk", 2).unwrap();
    let mut wrong = a.clone();
    wrong.prefix_sha256 = "0".repeat(64);
    assert!(s.range(&wrong).is_err());
    r.accept(&a, s.range(&a).unwrap()).unwrap();
    assert!(r.accept(&a, b"ab").is_err());
    let a = r.request("qa.ipk", 7).unwrap();
    assert!(r.accept(&a, b"badxxxx").is_err());
    assert!(r.finish().is_err());
    r.accept(&a, s.range(&a).unwrap()).unwrap();
    assert!(r.finish().is_ok());
}
#[test]
fn exact_request_schema_and_response_binding() {
    let (_, r) = fixture();
    let a = r.request("qa.ipk", 2).unwrap();
    let mut wire = Vec::new();
    write_response(&mut wire, &a, b"ab").unwrap();
    let mut wrong = a.clone();
    wrong.offset = 1;
    assert!(read_response(&mut Cursor::new(&wire), &wrong).is_err());
    assert!(read_response(&mut Cursor::new(&wire[..wire.len() - 1]), &a).is_err());
    for raw in [
        b"RDP1\0\0\x10\x01".as_slice(),
        b"RDP1\0\0\0\x02{}".as_slice(),
    ] {
        assert!(read_request(&mut Cursor::new(raw)).is_err());
    }
    let raw = serde_json::to_vec(&a).unwrap();
    let text = String::from_utf8(raw)
        .unwrap()
        .replace("\"length\":2", "\"length\":2,\"length\":2");
    let mut frame = b"RDP1".to_vec();
    frame.extend_from_slice(&(text.len() as u32).to_be_bytes());
    frame.extend_from_slice(text.as_bytes());
    assert!(read_request(&mut Cursor::new(frame)).is_err());
}
#[test]
fn file_closure_and_name_constraints() {
    let pin = digest(b"pin");
    let row = FileSpec {
        name: "qa.ipk".into(),
        bytes: 1,
        sha256: digest(b"x"),
    };
    assert!(Source::new(
        pin.clone(),
        vec![row.clone()],
        BTreeMap::from([("qa.ipk".into(), b"y".to_vec())])
    )
    .is_err());
    assert!(Receiver::new(
        pin.clone(),
        vec![
            row.clone(),
            FileSpec {
                name: "QA.ipk".into(),
                ..row.clone()
            }
        ]
    )
    .is_err());
    assert!(Receiver::new(
        pin,
        vec![FileSpec {
            name: "../qa".into(),
            ..row
        }]
    )
    .is_err());
}
#[test]
fn request_json_matches_python_canonical_order() {
    let a = Request {
        length: 3,
        manifest_sha256: "a".repeat(64),
        name: "qa.ipk".into(),
        offset: 0,
        prefix_sha256: digest(b""),
    };
    let mut raw = Vec::new();
    write_request(&mut raw, &a).unwrap();
    let expected = format!("{{\"length\":3,\"manifest_sha256\":\"{}\",\"name\":\"qa.ipk\",\"offset\":0,\"prefix_sha256\":\"{}\"}}", "a".repeat(64), digest(b""));
    assert_eq!(&raw[8..], expected.as_bytes());
}

#[cfg(unix)]
#[test]
fn successive_dynamic_ranges_one_ordered_stream() {
    use std::{os::unix::net::UnixStream, time::Duration};
    let (source, mut receiver) = fixture();
    let (mut client, mut server) = UnixStream::pair().unwrap();
    for stream in [&client, &server] {
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
    }
    let peer = std::thread::spawn(move || {
        for _ in 0..3 {
            source.serve_one(&mut server).unwrap();
        }
    });
    for length in [2, 3, 4] {
        receiver.receive_one(&mut client, "qa.ipk", length).unwrap();
    }
    assert_eq!(receiver.finish().unwrap()["qa.ipk"], b"abcdefghi");
    peer.join().unwrap();
}
