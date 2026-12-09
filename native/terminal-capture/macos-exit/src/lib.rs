use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Duration;

/// Wait for a hint about an owned, unreaped child. The caller still checks
/// the exit status and remains responsible for cancellation and reaping.
pub fn wait(pid: u32, idle: Duration) {
    // SAFETY: kqueue returns a new owned descriptor. Both event buffers and
    // the timeout live through kevent. Darwin packs event fields, so reads
    // use unaligned raw pointers. No process handles or signals are issued.
    unsafe {
        let fd = libc::kqueue();
        if fd < 0 {
            std::thread::sleep(idle);
            return;
        }
        let kq = OwnedFd::from_raw_fd(fd);
        let change = libc::kevent {
            ident: pid as libc::uintptr_t,
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_ONESHOT,
            fflags: libc::NOTE_EXIT,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        let mut event: libc::kevent = std::mem::zeroed();
        let timeout = libc::timespec {
            tv_sec: idle.as_secs() as libc::time_t,
            tv_nsec: idle.subsec_nanos() as _,
        };

        let n = libc::kevent(kq.as_raw_fd(), &change, 1, &mut event, 1, &timeout);
        let error = match n {
            ..=-1 => std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO),
            0 => return,
            _ => {
                let flags = std::ptr::addr_of!(event.flags).read_unaligned();
                if flags & libc::EV_ERROR == 0 {
                    return;
                }
                std::ptr::addr_of!(event.data).read_unaligned() as libc::c_int
            }
        };
        if error != libc::ESRCH && error != libc::EINTR {
            std::thread::sleep(idle);
        }
    }
}
