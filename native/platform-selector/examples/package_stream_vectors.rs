//! Separately invoked actual QA fixture interoperability. No live Core authority.
use rdc_platform_selector::package_stream::{
    digest, read_request, read_response, write_request, write_response, FileSpec, Receiver, Source,
};
use std::{collections::BTreeMap, fs, io::Cursor, path::PathBuf};
fn main() {
    let root = PathBuf::from(
        std::env::var_os("RDC_INSTALLER_VECTOR_DIR").expect("explicit pinned QA fixture"),
    );
    let payload = fs::read(root.join("payload.bin")).unwrap();
    assert_eq!(payload.len(), 1744);
    assert_eq!(
        digest(&payload),
        "db81904ea6a5c79d8588aea02517f7b0b36352763d4f63181ee51f1734da8df4"
    );
    let manifest_pin =
        "b0b98c82274fc8ad7827af5ad25e4a856632f4ffe23d19fb25320259e383708a".to_owned();
    let first_raw = fs::read(root.join("request0.bin")).unwrap();
    assert_eq!(
        digest(&first_raw),
        "8dfe300754a0a4d5f3df5f24cadb84e0dee95538c930c83fb3f5ed65c604470e"
    );
    let first = read_request(&mut Cursor::new(first_raw)).unwrap();
    assert_eq!(first.manifest_sha256, manifest_pin);
    let name = first.name;
    let files = vec![FileSpec {
        name: name.clone(),
        bytes: payload.len() as u64,
        sha256: digest(&payload),
    }];
    let source = Source::new(
        manifest_pin.clone(),
        files.clone(),
        BTreeMap::from([(name.clone(), payload.clone())]),
    )
    .unwrap();
    let mut receiver = Receiver::new(manifest_pin, files).unwrap();
    for (i, length) in [512, 512, 720].into_iter().enumerate() {
        let request = receiver.request(&name, length).unwrap();
        let expected_req = fs::read(root.join(format!("request{i}.bin"))).unwrap();
        let expected_resp = fs::read(root.join(format!("response{i}.bin"))).unwrap();
        let req_pins = [
            "8dfe300754a0a4d5f3df5f24cadb84e0dee95538c930c83fb3f5ed65c604470e",
            "645401529bb43bf2bdde724fcc1a728dcefbe6bf95944b8c1cd1f4b08b04294f",
            "ab359414ab3ef7fc620e782dce4dc6e83f61efd2018d12a7f048a950b931c835",
        ];
        let resp_pins = [
            "6b6149b1b7b1b3eaf5d0975e9dcf00b635e439e2cea41178f8c145f7f410a1c7",
            "0d214fca6c060957310693f1b1be8f223a5727475d5bf3f1c8a15a731ffb7717",
            "6bbb5b6f78aa26c2f8ada00f7dc832232c8ae3f9d7268455bbd9acca8891f226",
        ];
        assert_eq!(digest(&expected_req), req_pins[i]);
        assert_eq!(digest(&expected_resp), resp_pins[i]);
        let mut actual = Vec::new();
        write_request(&mut actual, &request).unwrap();
        assert_eq!(actual, expected_req);
        let mut response = Vec::new();
        write_response(&mut response, &request, source.range(&request).unwrap()).unwrap();
        assert_eq!(response, expected_resp);
        let data = read_response(&mut Cursor::new(response), &request).unwrap();
        receiver.accept(&request, &data).unwrap();
    }
    assert_eq!(receiver.finish().unwrap()[&name], payload);
    println!(
        "Native dynamic codec matches all three actual pinned Python frames and 1744-byte payload."
    );
}
