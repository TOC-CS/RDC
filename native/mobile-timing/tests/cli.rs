use std::process::Command;

#[test]
fn checks_real_wire_shape_and_rejects_malformed_cli_input() {
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_rdc-mobile-timing"))
            .args(args)
            .output()
            .unwrap()
    };
    let r = run(&["m0,d,m50,m100,p0,p0,p150,u", "m0,d,m50,m100,p0,u"]);
    assert!(r.status.success());
    assert_eq!(r.stdout, b"[300, 150]\n");
    for args in [
        &[][..],
        &["m0,d,m9999999999999,u"],
        &["m0,d,z1,u"],
        &["m0,d,m1,u", "m0,d,m1,u", "m0,d,m1,u"],
    ] {
        let r = run(args);
        assert!(!r.status.success());
        assert!(r.stdout.is_empty());
    }
}
