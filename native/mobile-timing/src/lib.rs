//! Independently check scheduled contact releases. No device timing is inferred.
#[derive(Clone, Copy, Debug)]
pub enum Event {
    Move(u32),
    Pause(u32),
    Down,
    Up,
}

/// Return release times in source order for the bounded RDC gesture format.
pub fn releases(tracks: &[&[Event]]) -> Option<Vec<u32>> {
    use Event::*;
    if !(1..=2).contains(&tracks.len()) {
        return None;
    }
    for track in tracks {
        if track.len() > 64 {
            return None;
        }
        let [Move(0), Down, middle @ .., Up] = *track else {
            return None;
        };
        if !middle
            .iter()
            .all(|e| matches!(e, Move(0..=2000) | Pause(0..=2000)))
            || !middle.iter().any(|e| matches!(e, Move(1..=2000)))
        {
            return None;
        }
    }
    let mut result = vec![0; tracks.len()];
    let mut elapsed = 0;
    for tick in 0..tracks.iter().map(|t| t.len()).max()? {
        let mut duration = 0;
        for (i, track) in tracks.iter().enumerate() {
            match track.get(tick) {
                Some(Move(ms) | Pause(ms)) => duration = duration.max(*ms),
                Some(Up) => result[i] = elapsed,
                Some(Down) | None => {}
            }
        }
        elapsed += duration;
        if elapsed > 4050 {
            return None;
        }
    }
    Some(result)
}

/// Verify a Swift caller's concatenated event tracks without retaining memory.
/// Returns the two scheduled release times packed in caller order, or zero.
///
/// # Safety
/// For valid track lengths a non-null aligned pointer must reference a readable
/// array of first_count + second_count initialized u32s for this entire call.
#[no_mangle]
pub unsafe extern "C" fn rdc_mobile_releases_v1(
    events: *const u32,
    first_count: usize,
    second_count: usize,
) -> u64 {
    if !(4..=64).contains(&first_count)
        || (second_count != 0 && !(4..=64).contains(&second_count))
        || events.is_null()
        || !events.is_aligned()
    {
        return 0;
    }
    // SAFETY: caller supplies the readable buffer. Both lengths were bounded above.
    let raw = unsafe { std::slice::from_raw_parts(events, first_count + second_count) };
    let mut decoded = Vec::with_capacity(raw.len());
    for &word in raw {
        decoded.push(match word {
            1 => Event::Down,
            2 => Event::Up,
            0x10000..=0x107d0 => Event::Move(word - 0x10000),
            0x20000..=0x207d0 => Event::Pause(word - 0x20000),
            _ => return 0,
        });
    }
    let (a, b) = decoded.split_at(first_count);
    let times = if b.is_empty() {
        releases(&[a])
    } else {
        releases(&[a, b])
    };
    match times {
        Some(t) => (u64::from(t[0]) << 32) | u64::from(t.get(1).copied().unwrap_or(0)),
        None => 0,
    }
}
