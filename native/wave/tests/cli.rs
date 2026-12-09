use std::io::Write;
use std::process::{Command, Output, Stdio};

fn run(width: &str, input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rdc-wave-peaks"))
        .arg(width)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

fn bytes(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

#[test]
fn emits_signed_min_max_pairs_for_every_bin() {
    let out = run("2", &bytes(&[-1, 17, 32767, 5, -32768]));
    assert!(out.status.success());
    assert_eq!(out.stdout, bytes(&[-1, 17, -32768, 32767]));
    let out = run("2", &bytes(&[-3]));
    assert!(out.status.success());
    assert_eq!(out.stdout, bytes(&[-3; 4]));
}

#[test]
fn invalid_inputs_fail_without_partial_output() {
    for (width, input) in [
        ("2", &[][..]),
        ("2", &[1]),
        ("bad", &[0, 0]),
        ("0", &[0, 0]),
        ("1601", &[0, 0]),
    ] {
        let out = run(width, input);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }
}
