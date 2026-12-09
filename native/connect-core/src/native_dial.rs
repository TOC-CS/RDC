//! One bounded TCP dial to the exact endpoint of an issued discovery permit.
//! A successful socket is neither peer authentication nor authority to act.
//! Never discard an explicit interface scope or retry a failed connect.
use crate::deadline_io::DeadlineStream;
use rdc_fc1_discovery::ConnectPermit;
use std::io;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))
}

/// Connect once, without DNS resolution, using the shorter of the request
/// deadline and permit lifetime. The caller owns route/authority validation.
pub fn dial_route(permit: &ConnectPermit, deadline: Instant) -> io::Result<DeadlineStream> {
    let deadline = deadline.min(permit.valid_until());
    remaining(deadline)?;
    if !permit.allows_native_endpoint() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let address = permit.address();
    let port = permit.port();
    let invalid = match address {
        IpAddr::V4(ip) => ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast(),
        IpAddr::V6(ip) => {
            ip.is_unspecified()
                || ip.is_multicast()
                || (ip.is_unicast_link_local() && permit.interface().is_none())
        }
    };
    if port == 0 || invalid {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }

    let endpoint = SocketAddr::new(address, port);
    let stream = match permit.interface() {
        None => TcpStream::connect_timeout(&endpoint, remaining(deadline)?)?,
        Some(scope) => {
            #[cfg(target_os = "macos")]
            {
                darwin::connect_scoped(endpoint, scope, deadline, permit.requires_loopback())?
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = scope;
                return Err(io::Error::from(io::ErrorKind::Unsupported));
            }
        }
    };
    remaining(deadline)?;
    let peer = stream.peer_addr()?;
    if peer.ip() != address || peer.port() != port {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut stream = DeadlineStream::from_tcp(stream, deadline);
    stream.check_deadline()?;
    Ok(stream)
}

#[cfg(target_os = "macos")]
mod darwin {
    use super::remaining;
    use rdc_fc1_discovery::InterfaceScope;
    use std::ffi::CString;
    use std::io;
    use std::mem::{size_of, zeroed};
    use std::net::{SocketAddr, TcpStream};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::time::Instant;

    fn resolve_scope(scope: &InterfaceScope) -> io::Result<u32> {
        let by_name = match scope.name() {
            Some(name) => {
                let name =
                    CString::new(name).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
                if name.as_bytes().len() >= libc::IF_NAMESIZE {
                    return Err(io::Error::from(io::ErrorKind::InvalidInput));
                }
                // SAFETY: CString supplies a live NUL-terminated name.
                let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
                if index == 0 {
                    return Err(io::Error::from(io::ErrorKind::NotFound));
                }
                Some(index)
            }
            None => None,
        };
        let index = match (scope.index(), by_name) {
            (Some(a), Some(b)) if a == b && a != 0 => a,
            (Some(_), Some(_)) => return Err(io::Error::from(io::ErrorKind::InvalidInput)),
            (Some(a), None) | (None, Some(a)) if a != 0 => a,
            _ => return Err(io::Error::from(io::ErrorKind::InvalidInput)),
        };
        let mut name = [0 as libc::c_char; libc::IF_NAMESIZE];
        // SAFETY: the buffer has IF_NAMESIZE writable bytes as required.
        let found = unsafe { libc::if_indextoname(index, name.as_mut_ptr()) };
        if found.is_null() {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        Ok(index)
    }

    fn sys_result(result: libc::c_int) -> io::Result<()> {
        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn set_int(fd: RawFd, level: libc::c_int, option: libc::c_int, value: u32) -> io::Result<()> {
        // SAFETY: fd is owned by the caller; the pointer addresses a live
        // 32-bit value and the supplied length is exactly that value's size.
        sys_result(unsafe {
            libc::setsockopt(
                fd,
                level,
                option,
                (&value as *const u32).cast(),
                size_of::<u32>() as libc::socklen_t,
            )
        })
    }

    fn get_int(fd: RawFd, level: libc::c_int, option: libc::c_int) -> io::Result<u32> {
        let mut value = 0u32;
        let mut len = size_of::<u32>() as libc::socklen_t;
        // SAFETY: both output pointers refer to valid writable local storage.
        sys_result(unsafe {
            libc::getsockopt(fd, level, option, (&mut value as *mut u32).cast(), &mut len)
        })?;
        if len as usize != size_of::<u32>() {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(value)
    }

    fn wait_connected(fd: RawFd, deadline: Instant) -> io::Result<()> {
        loop {
            let left = remaining(deadline)?;
            let millis = left.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32;
            let mut event = libc::pollfd {
                fd,
                events: libc::POLLOUT,
                revents: 0,
            };
            // SAFETY: event is one initialized writable pollfd for a live fd.
            let result = unsafe { libc::poll(&mut event, 1, millis) };
            if result < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            remaining(deadline)?;
            if result == 0 {
                continue;
            }
            if event.revents & libc::POLLNVAL != 0 {
                return Err(io::Error::from_raw_os_error(libc::EBADF));
            }
            let error = get_int(fd, libc::SOL_SOCKET, libc::SO_ERROR)?;
            if error != 0 {
                return Err(io::Error::from_raw_os_error(error as i32));
            }
            if event.revents & libc::POLLOUT != 0
                && event.revents & (libc::POLLERR | libc::POLLHUP) == 0
            {
                return Ok(());
            }
            return Err(io::Error::from(io::ErrorKind::ConnectionAborted));
        }
    }

    fn start_connect(fd: RawFd, endpoint: SocketAddr, index: u32) -> io::Result<bool> {
        // SAFETY: Darwin sockaddr types are plain integer/byte C structs.
        // Zero initialization plus explicit family, size, port and address
        // yields a valid socket address. connect reads only the given bytes.
        let result = unsafe {
            match endpoint {
                SocketAddr::V4(endpoint) => {
                    let mut addr: libc::sockaddr_in = zeroed();
                    addr.sin_len = size_of::<libc::sockaddr_in>() as u8;
                    addr.sin_family = libc::AF_INET as libc::sa_family_t;
                    addr.sin_port = endpoint.port().to_be();
                    addr.sin_addr.s_addr = u32::from_ne_bytes(endpoint.ip().octets());
                    libc::connect(
                        fd,
                        (&addr as *const libc::sockaddr_in).cast(),
                        size_of::<libc::sockaddr_in>() as libc::socklen_t,
                    )
                }
                SocketAddr::V6(endpoint) => {
                    let mut addr: libc::sockaddr_in6 = zeroed();
                    addr.sin6_len = size_of::<libc::sockaddr_in6>() as u8;
                    addr.sin6_family = libc::AF_INET6 as libc::sa_family_t;
                    addr.sin6_port = endpoint.port().to_be();
                    addr.sin6_addr.s6_addr = endpoint.ip().octets();
                    if endpoint.ip().is_unicast_link_local() {
                        addr.sin6_scope_id = index;
                    }
                    libc::connect(
                        fd,
                        (&addr as *const libc::sockaddr_in6).cast(),
                        size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                    )
                }
            }
        };
        if result == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EINPROGRESS | libc::EALREADY | libc::EINTR | libc::EWOULDBLOCK) => Ok(false),
            _ => Err(error),
        }
    }

    fn check_loopback_scope(index: u32) -> io::Result<()> {
        // SAFETY: the static C string is valid for the call.
        let loopback = unsafe { libc::if_nametoindex(c"lo0".as_ptr()) };
        if loopback == 0 || index != loopback {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    #[test]
    fn synthetic_scope_refuses_non_loopback_index_without_opening_a_socket() {
        assert_eq!(
            check_loopback_scope(u32::MAX).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    pub(super) fn connect_scoped(
        endpoint: SocketAddr,
        scope: &InterfaceScope,
        deadline: Instant,
        loopback_only: bool,
    ) -> io::Result<TcpStream> {
        let index = resolve_scope(scope)?;
        if loopback_only {
            check_loopback_scope(index)?;
        }
        remaining(deadline)?;
        let (family, level, option) = match endpoint {
            SocketAddr::V4(_) => (libc::AF_INET, libc::IPPROTO_IP, libc::IP_BOUND_IF),
            SocketAddr::V6(_) => (libc::AF_INET6, libc::IPPROTO_IPV6, libc::IPV6_BOUND_IF),
        };
        // SAFETY: socket returns a new, owned descriptor on success.
        let fd = unsafe { libc::socket(family, libc::SOCK_STREAM, libc::IPPROTO_TCP) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: success above transferred exclusive ownership of this fd.
        let owned = unsafe { OwnedFd::from_raw_fd(fd) };
        let fd = owned.as_raw_fd();
        // SAFETY: fcntl operates on our live fd with the correct integer args.
        sys_result(unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) })?;
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        sys_result(flags)?;
        sys_result(unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) })?;
        set_int(fd, libc::SOL_SOCKET, libc::SO_NOSIGPIPE, 1)?;
        set_int(fd, level, option, index)?;
        if get_int(fd, level, option)? != index {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }

        remaining(deadline)?;
        if !start_connect(fd, endpoint, index)? {
            wait_connected(fd, deadline)?;
        }
        remaining(deadline)?;
        if get_int(fd, level, option)? != index || resolve_scope(scope)? != index {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let stream = TcpStream::from(owned);
        stream.set_nonblocking(false)?;
        let peer = stream.peer_addr()?;
        if peer.ip() != endpoint.ip() || peer.port() != endpoint.port() {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        if let SocketAddr::V6(peer) = peer {
            let actual_scope = peer.scope_id();
            if (peer.ip().is_unicast_link_local() && actual_scope != index)
                || (!peer.ip().is_unicast_link_local()
                    && actual_scope != 0
                    && actual_scope != index)
            {
                return Err(io::Error::from(io::ErrorKind::InvalidData));
            }
        }
        remaining(deadline)?;
        Ok(stream)
    }
}
