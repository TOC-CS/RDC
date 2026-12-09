use rdc_mobile_timing::{releases, Event::*};

#[test]
fn release_boundaries_in_both_orders() {
    let cases = [0, 1, 149, 150, 1999, 2000];
    for short in cases {
        for long in cases.into_iter().filter(|&v| v >= short) {
            let a = [Move(0), Down, Move(50), Move(2000), Pause(short), Up];
            let b = [
                Move(0),
                Down,
                Move(50),
                Move(2000),
                Pause(short),
                Pause(0),
                Pause(long - short),
                Up,
            ];
            assert_eq!(releases(&[&a, &b]), Some(vec![2050 + short, 2050 + long]));
            assert_eq!(releases(&[&b, &a]), Some(vec![2050 + long, 2050 + short]));
        }
    }
}

#[test]
fn ticks_use_the_longest_duration_and_release_at_tick_start() {
    let a = [Move(0), Down, Move(50), Pause(20), Up];
    let b = [Move(0), Down, Move(50), Pause(100), Pause(40), Up];
    assert_eq!(releases(&[&a, &b]), Some(vec![150, 190]));
    assert_eq!(releases(&[&a]), Some(vec![70]));
}

#[test]
fn malformed_is_never_a_valid_schedule() {
    let a = [Move(0), Down, Move(50), Up];
    assert_eq!(releases(&[]), None);
    assert_eq!(releases(&[&a, &a, &a]), None);
    for bad in [
        &[][..],
        &[Move(1), Down, Move(50), Up],
        &[Down, Down, Move(50), Up],
        &[Move(0), Down, Pause(50), Up],
        &[Move(0), Down, Move(0), Up],
        &[Move(0), Down, Move(50), Up, Pause(0)],
        &[Move(0), Down, Move(50)],
        &[Move(0), Down, Move(u32::MAX), Up],
        &[Move(0), Down, Move(50), Down, Up],
        &[Move(0), Down, Move(2000), Pause(2000), Pause(51), Up],
    ] {
        assert_eq!(releases(&[bad]), None);
    }
    let mut many = vec![Move(0), Down, Move(50)];
    many.extend([Pause(0); 61]);
    many.push(Up);
    assert_eq!(releases(&[&many]), None);
}

#[test]
fn apple_bridge_validates_bounds_and_order() {
    use rdc_mobile_timing::rdc_mobile_releases_v1 as read;
    let events = [65536u32, 1, 65636, 131072, 131222, 2, 65536, 1, 65636, 2];
    // SAFETY: the array covers both valid tracks. Null and oversized input
    // are explicitly rejected before access by the interface contract.
    unsafe {
        assert_eq!(read(events.as_ptr(), 6, 4), (250u64 << 32) | 100);
        assert_eq!(read(events.as_ptr(), 6, 0), 250u64 << 32);
        assert_eq!(read(std::ptr::null(), 4, 0), 0);
        assert_eq!(read(events.as_ptr(), usize::MAX, 4), 0);
        assert_eq!(read(events.as_ptr(), 4, 1), 0);
        assert_eq!(read(events.as_ptr(), 4, 0), 0);
        let bad = [65536u32, 1, u32::MAX, 2];
        assert_eq!(read(bad.as_ptr(), 4, 0), 0);
    }
}
