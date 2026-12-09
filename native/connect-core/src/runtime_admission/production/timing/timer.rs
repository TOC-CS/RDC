//! A blocking wait for a staged cue. Never treats a timer event as permission
//! to act. Callers must sample the same clock again and check the cue window.
use std::{io, time::Duration};

/// Sleep once without polling. Recheck authorization, route, pressure, deadline
/// and the peer's clock on return. Reject or retain a failed wait. A successful
/// return can still be early or late. Only use with a positive Window::Wait.
pub fn wait_once(delay: Duration) -> io::Result<()> {
    if delay.is_zero() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "zero cue wait"));
    }
    #[cfg(target_os = "macos")]
    {
        // Reserve minimal coalescing for the last quarter second. Long waits
        // can wake early to recheck the clock before arming the final timer.
        let last = Duration::from_millis(250);
        if delay <= last {
            return apple(delay);
        }
        std::thread::sleep(delay - Duration::from_millis(200));
    }
    #[cfg(not(target_os = "macos"))]
    std::thread::sleep(delay);
    Ok(())
}

#[cfg(target_os = "macos")]
fn apple(delay: Duration) -> io::Result<()> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let micros = isize::try_from(delay.as_nanos().div_ceil(1000))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "cue duration overflow"))?;
    // SAFETY: kqueue takes no pointers and returns a new descriptor or -1.
    let fd = unsafe { libc::kqueue() };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the new descriptor is owned only here. All exits close it.
    let queue = unsafe { OwnedFd::from_raw_fd(fd) };
    let change = libc::kevent {
        ident: 1,
        filter: libc::EVFILT_TIMER,
        flags: libc::EV_ADD | libc::EV_ONESHOT,
        fflags: libc::NOTE_USECONDS | libc::NOTE_CRITICAL,
        data: micros,
        udata: std::ptr::null_mut(),
    };
    let mut event = change;
    // SAFETY: both event buffers hold one ABI event and remain live across
    // the blocking call. Only the private one-shot timer can wake this queue.
    let n = unsafe {
        libc::kevent(
            queue.as_raw_fd(),
            &change,
            1,
            &mut event,
            1,
            std::ptr::null(),
        )
    };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    if n != 1
        || event.flags & (libc::EV_ERROR | libc::EV_EOF) != 0
        || event.filter != libc::EVFILT_TIMER
        || event.ident != 1
        || event.data < 1
    {
        return Err(io::Error::other("cue timer did not expire normally"));
    }
    Ok(())
}
