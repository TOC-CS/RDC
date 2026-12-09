//! Explicit, interface-scoped Bonjour discovery. Construction performs no I/O.
//! Callers use DiscoveryService::refresh_live; all returned endpoints are untrusted.
//! Deadlines bound the poll loop, not arbitrary OS daemon scheduling delays.
#![deny(unsafe_op_in_unsafe_fn)]
#[cfg(any(target_os = "macos", test))]
mod exclusion;

use rdc_fc1_discovery::{DnsSdMdnsProvider, ProviderError, ProviderOutput, ProviderRequest};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

pub struct NativeDnsSdProvider {
    service_type: String,
    interface: u32,
    budget: Duration,
    cancel: Arc<AtomicBool>,
}

impl NativeDnsSdProvider {
    pub fn new(
        service_type: &str,
        interface: u32,
        budget: Duration,
    ) -> Result<Self, ProviderError> {
        let label = service_type
            .strip_prefix('_')
            .and_then(|v| v.strip_suffix("._tcp"));
        let valid_type = label.is_some_and(|s| {
            !s.is_empty()
                && s.len() <= 15
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && s.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
        });
        if !valid_type
            || interface == 0
            || interface >= 0x8000_0000
            || budget.is_zero()
            || budget > Duration::from_secs(1)
        {
            return Err(ProviderError::MalformedResponse);
        }
        Ok(Self {
            service_type: service_type.to_ascii_lowercase(),
            interface,
            budget,
            cancel: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn cancellation_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }
}

impl DnsSdMdnsProvider for NativeDnsSdProvider {
    fn poll(
        &mut self,
        request: &ProviderRequest,
        output: &mut dyn ProviderOutput,
    ) -> Result<(), ProviderError> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(ProviderError::Unavailable);
        }
        if request.max_advertisements == 0 || request.max_candidate_ttl_secs == 0 {
            return Err(ProviderError::MalformedResponse);
        }
        #[cfg(target_os = "macos")]
        {
            self.with_scan(|| native::collect(self, request, output))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (&self.service_type, self.interface, self.budget, output);
            Err(ProviderError::Unavailable)
        }
    }
}

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use rdc_fc1_discovery::{RawAdvertisement, RawInterface};
    use std::cell::Cell;
    use std::ffi::{c_char, c_void, CString};
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::ptr;
    use std::rc::Rc;
    use std::time::Instant;

    type Ref = *mut c_void;
    type BrowseReply = unsafe extern "C" fn(
        Ref,
        u32,
        u32,
        i32,
        *const c_char,
        *const c_char,
        *const c_char,
        *mut c_void,
    );
    type ResolveReply = unsafe extern "C" fn(
        Ref,
        u32,
        u32,
        i32,
        *const c_char,
        *const c_char,
        u16,
        u16,
        *const u8,
        *mut c_void,
    );
    type AddressReply = unsafe extern "C" fn(
        Ref,
        u32,
        u32,
        i32,
        *const c_char,
        *const libc::sockaddr,
        u32,
        *mut c_void,
    );
    const ADD: u32 = 2;
    const MORE: u32 = 1;
    const MULTICAST: u32 = 0x400;
    const MAX_EVENTS: usize = 64;

    // macOS SDK exports DNS-SD through libSystem.
    #[link(name = "System")]
    extern "C" {
        fn DNSServiceBrowse(
            out: *mut Ref,
            flags: u32,
            interface: u32,
            regtype: *const c_char,
            domain: *const c_char,
            callback: BrowseReply,
            context: *mut c_void,
        ) -> i32;
        fn DNSServiceResolve(
            out: *mut Ref,
            flags: u32,
            interface: u32,
            name: *const c_char,
            regtype: *const c_char,
            domain: *const c_char,
            callback: ResolveReply,
            context: *mut c_void,
        ) -> i32;
        fn DNSServiceGetAddrInfo(
            out: *mut Ref,
            flags: u32,
            interface: u32,
            protocol: u32,
            host: *const c_char,
            callback: AddressReply,
            context: *mut c_void,
        ) -> i32;
        fn DNSServiceRefSockFD(reference: Ref) -> libc::c_int;
        fn DNSServiceProcessResult(reference: Ref) -> i32;
        fn DNSServiceRefDeallocate(reference: Ref);
    }

    struct OwnedRef(Ref);
    impl Drop for OwnedRef {
        fn drop(&mut self) {
            // SAFETY: created only after a successful API call with a nonnull ref.
            // The guard is neither copied nor shared; contexts outlive this guard.
            unsafe { DNSServiceRefDeallocate(self.0) };
        }
    }

    struct Base {
        interface: u32,
        cancel: Arc<AtomicBool>,
        callbacks: Rc<Cell<usize>>,
        error: Option<ProviderError>,
    }
    trait Context {
        fn base(&mut self) -> &mut Base;
    }
    impl Base {
        fn new(provider: &NativeDnsSdProvider, callbacks: &Rc<Cell<usize>>) -> Self {
            Self {
                interface: provider.interface,
                cancel: Arc::clone(&provider.cancel),
                callbacks: Rc::clone(callbacks),
                error: None,
            }
        }
    }

    // SAFETY: DNS-SD invokes these callbacks synchronously from ProcessResult on
    // this thread, with the exact live Box<T> pointer supplied at creation. No
    // callback calls DNS-SD or user code. Every ref is dropped before its context.
    unsafe fn guarded<T: Context>(
        context: *mut c_void,
        error: i32,
        f: impl FnOnce(&mut T) -> Result<(), ProviderError>,
    ) {
        if context.is_null() {
            return;
        }
        let state = unsafe { &mut *context.cast::<T>() };
        let base = state.base();
        if base.error.is_some() {
            return;
        }
        if error != 0 {
            base.error = Some(ProviderError::BackendFailure);
            return;
        }
        if base.cancel.load(Ordering::Acquire) {
            base.error = Some(ProviderError::Unavailable);
            return;
        }
        if base.callbacks.get() >= MAX_EVENTS {
            base.error = Some(ProviderError::OutputLimitExceeded);
            return;
        }
        base.callbacks.set(base.callbacks.get() + 1);
        let result = catch_unwind(AssertUnwindSafe(|| f(state)));
        if let Err(err) = result.unwrap_or(Err(ProviderError::BackendFailure)) {
            state.base().error = Some(err);
        }
    }

    // SAFETY: success callback pointers are valid NUL-terminated API strings.
    // Copy only the bounded prefix; error callbacks never reach this function.
    unsafe fn text(pointer: *const c_char, max: usize) -> Result<String, ProviderError> {
        if pointer.is_null() {
            return Err(ProviderError::MalformedResponse);
        }
        let mut bytes = Vec::with_capacity(max.min(255));
        for i in 0..=max {
            let byte = unsafe { *pointer.add(i) } as u8;
            if byte == 0 {
                if bytes.is_empty() {
                    return Err(ProviderError::MalformedResponse);
                }
                return String::from_utf8(bytes).map_err(|_| ProviderError::MalformedResponse);
            }
            if i == max || byte < 32 || byte == 127 {
                return Err(ProviderError::MalformedResponse);
            }
            bytes.push(byte);
        }
        Err(ProviderError::MalformedResponse)
    }

    fn dns_eq(a: &str, b: &str) -> bool {
        a.strip_suffix('.')
            .unwrap_or(a)
            .eq_ignore_ascii_case(b.strip_suffix('.').unwrap_or(b))
    }
    fn local_host(host: &str) -> bool {
        let host = host.strip_suffix('.').unwrap_or(host);
        let Some((prefix, suffix)) = host.rsplit_once('.') else {
            return false;
        };
        suffix.eq_ignore_ascii_case("local")
            && !prefix.is_empty()
            && prefix.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
    }

    struct Browse {
        base: Base,
        regtype: String,
        names: Vec<String>,
    }
    impl Context for Browse {
        fn base(&mut self) -> &mut Base {
            &mut self.base
        }
    }
    struct Resolve {
        base: Base,
        target: Option<(String, u16)>,
    }
    impl Context for Resolve {
        fn base(&mut self) -> &mut Base {
            &mut self.base
        }
    }
    struct Addresses {
        base: Base,
        host: String,
        port: u16,
        ttl_cap: u32,
        limit: usize,
        hints: Vec<RawAdvertisement>,
        batch_complete: bool,
    }
    impl Context for Addresses {
        fn base(&mut self) -> &mut Base {
            &mut self.base
        }
    }

    unsafe extern "C" fn browse_cb(
        _: Ref,
        flags: u32,
        interface: u32,
        error: i32,
        name: *const c_char,
        regtype: *const c_char,
        domain: *const c_char,
        context: *mut c_void,
    ) {
        unsafe {
            guarded::<Browse>(context, error, |s| {
                if interface != s.base.interface {
                    return Err(ProviderError::MalformedResponse);
                }
                let name = text(name, 63)?;
                if !dns_eq(&text(regtype, 32)?, &s.regtype)
                    || !dns_eq(&text(domain, 255)?, "local.")
                {
                    return Err(ProviderError::MalformedResponse);
                }
                if flags & ADD == 0 {
                    s.names.retain(|n| !n.eq_ignore_ascii_case(&name));
                } else if !s.names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                    if s.names.len() == 8 {
                        return Err(ProviderError::OutputLimitExceeded);
                    }
                    s.names.push(name);
                }
                Ok(())
            })
        };
    }
    unsafe extern "C" fn resolve_cb(
        _: Ref,
        _: u32,
        interface: u32,
        error: i32,
        fullname: *const c_char,
        host: *const c_char,
        port: u16,
        _: u16,
        _: *const u8,
        context: *mut c_void,
    ) {
        unsafe {
            guarded::<Resolve>(context, error, |s| {
                if interface != s.base.interface {
                    return Err(ProviderError::MalformedResponse);
                }
                let _ = text(fullname, 255)?;
                let host = text(host, 255)?;
                let port = u16::from_be(port);
                if port == 0 || !local_host(&host) {
                    return Err(ProviderError::MalformedResponse);
                }
                match &s.target {
                    Some(old) if !dns_eq(&old.0, &host) || old.1 != port => {
                        Err(ProviderError::MalformedResponse)
                    }
                    _ => {
                        s.target = Some((host, port));
                        Ok(())
                    }
                }
            })
        };
    }

    // SAFETY: DNSServiceGetAddrInfo's address points to a valid sockaddr of its
    // family; Darwin sa_len is checked before reading the family-specific value.
    unsafe fn address_text(
        address: *const libc::sockaddr,
        interface: u32,
    ) -> Result<String, ProviderError> {
        if address.is_null() {
            return Err(ProviderError::MalformedResponse);
        }
        let family = unsafe { (*address).sa_family } as i32;
        let length = unsafe { (*address).sa_len } as usize;
        match family {
            libc::AF_INET if length >= std::mem::size_of::<libc::sockaddr_in>() => {
                let a = unsafe { ptr::read_unaligned(address.cast::<libc::sockaddr_in>()) };
                Ok(Ipv4Addr::from(a.sin_addr.s_addr.to_ne_bytes()).to_string())
            }
            libc::AF_INET6 if length >= std::mem::size_of::<libc::sockaddr_in6>() => {
                let a = unsafe { ptr::read_unaligned(address.cast::<libc::sockaddr_in6>()) };
                if a.sin6_scope_id != 0 && a.sin6_scope_id != interface {
                    return Err(ProviderError::MalformedResponse);
                }
                Ok(Ipv6Addr::from(a.sin6_addr.s6_addr).to_string())
            }
            _ => Err(ProviderError::MalformedResponse),
        }
    }
    unsafe extern "C" fn address_cb(
        _: Ref,
        flags: u32,
        interface: u32,
        error: i32,
        host: *const c_char,
        address: *const libc::sockaddr,
        ttl: u32,
        context: *mut c_void,
    ) {
        // An absent requested family is a normal negative answer. Ancillary
        // pointers are undefined on error; count/cancel this event without reading them.
        if error == -65554 {
            unsafe { guarded::<Addresses>(context, 0, |_| Ok(())) };
            return;
        }

        unsafe {
            guarded::<Addresses>(context, error, |s| {
                if interface != s.base.interface || !dns_eq(&text(host, 255)?, &s.host) {
                    return Err(ProviderError::MalformedResponse);
                }
                let address = address_text(address, interface)?;
                if flags & ADD == 0 || ttl == 0 {
                    s.hints.retain(|a| a.address != address);
                } else {
                    let hint = RawAdvertisement {
                        address: address.clone(),
                        port: u32::from(s.port),
                        interface: Some(RawInterface::indexed(interface)),
                        ttl_secs: ttl.min(s.ttl_cap),
                        observed_at: Instant::now(),
                    };
                    if let Some(i) = s.hints.iter().position(|a| a.address == address) {
                        s.hints[i] = hint;
                    } else {
                        if s.hints.len() >= s.limit {
                            return Err(ProviderError::OutputLimitExceeded);
                        }
                        s.hints.push(hint);
                    }
                }
                s.batch_complete = flags & MORE == 0;
                Ok(())
            })
        };
    }

    fn drive<T: Context>(
        state: &mut T,
        deadline: Instant,
        passes: &mut usize,
        start: impl FnOnce(*mut Ref, *mut c_void) -> i32,
        complete: impl Fn(&T) -> bool,
    ) -> Result<(), ProviderError> {
        if state.base().cancel.load(Ordering::Acquire) {
            return Err(ProviderError::Unavailable);
        }
        if Instant::now() >= deadline {
            return Ok(());
        }
        let mut raw = ptr::null_mut();
        let result = start(&mut raw, (state as *mut T).cast());
        // On an API error, the API does not initialize or transfer a reference.
        if result != 0 {
            return Err(ProviderError::BackendFailure);
        }
        if raw.is_null() {
            return Err(ProviderError::BackendFailure);
        }
        let reference = OwnedRef(raw);
        // SAFETY: owned live DNS-SD reference. This fd is observed only with poll.
        let fd = unsafe { DNSServiceRefSockFD(reference.0) };
        if fd < 0 {
            return Err(ProviderError::BackendFailure);
        }
        let mut interrupted = 0;
        loop {
            if let Some(error) = state.base().error {
                return Err(error);
            }
            if state.base().cancel.load(Ordering::Acquire) {
                return Err(ProviderError::Unavailable);
            }
            if complete(state) {
                return Ok(());
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(());
            };
            if remaining.is_zero() {
                return Ok(());
            }
            let timeout = remaining.as_millis().saturating_add(1).min(20) as i32;
            let mut pollfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one initialized pollfd for this scope, finite timeout.
            let ready = unsafe { libc::poll(&mut pollfd, 1, timeout) };
            if ready < 0 {
                if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR)
                    && interrupted < 64
                {
                    interrupted += 1;
                    continue;
                }
                return Err(ProviderError::BackendFailure);
            }
            if ready == 0 {
                continue;
            }
            if pollfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                return Err(ProviderError::BackendFailure);
            }
            if pollfd.revents & libc::POLLIN == 0 {
                return Err(ProviderError::BackendFailure);
            }
            if *passes >= MAX_EVENTS {
                return Err(ProviderError::OutputLimitExceeded);
            }
            if state.base().cancel.load(Ordering::Acquire) {
                return Err(ProviderError::Unavailable);
            }
            if Instant::now() >= deadline {
                return Ok(());
            }
            *passes += 1;
            // SAFETY: readiness was observed, context is live, and this is the only
            // reader. The API consumes its own daemon protocol; never raw socket I/O.
            if unsafe { DNSServiceProcessResult(reference.0) } != 0 {
                return Err(ProviderError::BackendFailure);
            }
        }
    }

    fn cstring(value: &str) -> Result<CString, ProviderError> {
        CString::new(value).map_err(|_| ProviderError::MalformedResponse)
    }

    pub(super) fn collect(
        provider: &NativeDnsSdProvider,
        request: &ProviderRequest,
        output: &mut dyn ProviderOutput,
    ) -> Result<(), ProviderError> {
        let started = Instant::now();
        let deadline = started
            .checked_add(provider.budget)
            .ok_or(ProviderError::MalformedResponse)?;
        let browse_until = started + (provider.budget / 3).min(Duration::from_millis(100));
        let callbacks = Rc::new(Cell::new(0));
        let mut passes = 0;
        let regtype = cstring(&provider.service_type)?;
        let domain = cstring("local.")?;
        let mut browse = Box::new(Browse {
            base: Base::new(provider, &callbacks),
            regtype: provider.service_type.clone(),
            names: Vec::with_capacity(8),
        });
        drive(
            browse.as_mut(),
            browse_until,
            &mut passes,
            |out, context| {
                // SAFETY: CString and boxed callback state outlive the owned query.
                unsafe {
                    DNSServiceBrowse(
                        out,
                        0,
                        provider.interface,
                        regtype.as_ptr(),
                        domain.as_ptr(),
                        browse_cb,
                        context,
                    )
                }
            },
            |_| false,
        )?;
        browse.names.sort();
        let limit = request.max_advertisements.min(32);
        let mut hints: Vec<RawAdvertisement> = Vec::with_capacity(limit);
        for (index, name) in browse.names.iter().enumerate() {
            if provider.cancel.load(Ordering::Acquire) {
                return Err(ProviderError::Unavailable);
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining_services = (browse.names.len() - index) as u32;
            let service_deadline = now + deadline.duration_since(now) / remaining_services;
            let resolve_deadline = now + service_deadline.duration_since(now) / 2;
            let name = cstring(name)?;
            let mut resolve = Box::new(Resolve {
                base: Base::new(provider, &callbacks),
                target: None,
            });
            drive(
                resolve.as_mut(),
                resolve_deadline,
                &mut passes,
                |out, context| {
                    // SAFETY: fixed local query, validated CString arguments and live Box.
                    unsafe {
                        DNSServiceResolve(
                            out,
                            MULTICAST,
                            provider.interface,
                            name.as_ptr(),
                            regtype.as_ptr(),
                            domain.as_ptr(),
                            resolve_cb,
                            context,
                        )
                    }
                },
                |s| s.target.is_some(),
            )?;
            let Some((host, port)) = resolve.target.take() else {
                continue;
            };
            let hostname = cstring(&host)?;
            let mut addresses = Box::new(Addresses {
                base: Base::new(provider, &callbacks),
                host,
                port,
                ttl_cap: request.max_candidate_ttl_secs.min(300),
                limit,
                hints: Vec::with_capacity(limit),
                batch_complete: false,
            });
            drive(
                addresses.as_mut(),
                service_deadline,
                &mut passes,
                |out, context| {
                    // SAFETY: both IP protocols, exact interface and validated local host.
                    unsafe {
                        DNSServiceGetAddrInfo(
                            out,
                            MULTICAST,
                            provider.interface,
                            3,
                            hostname.as_ptr(),
                            address_cb,
                            context,
                        )
                    }
                },
                |s| s.batch_complete,
            )?;
            for hint in addresses.hints.drain(..) {
                if let Some(existing) = hints.iter_mut().find(|a| {
                    a.address == hint.address
                        && a.port == hint.port
                        && a.interface == hint.interface
                }) {
                    let old_end =
                        existing.observed_at + Duration::from_secs(u64::from(existing.ttl_secs));
                    let new_end = hint.observed_at + Duration::from_secs(u64::from(hint.ttl_secs));
                    if new_end < old_end {
                        *existing = hint;
                    }
                } else {
                    if hints.len() >= limit {
                        return Err(ProviderError::OutputLimitExceeded);
                    }
                    hints.push(hint);
                }
            }
        }
        if provider.cancel.load(Ordering::Acquire) {
            return Err(ProviderError::Unavailable);
        }
        let finished = Instant::now();
        hints.retain(|a| {
            a.observed_at
                .checked_add(Duration::from_secs(u64::from(a.ttl_secs)))
                .is_some_and(|end| end > finished)
        });
        hints.sort_by(|a, b| (&a.address, a.port).cmp(&(&b.address, b.port)));
        for hint in hints {
            output.push(hint)?;
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        fn provider() -> NativeDnsSdProvider {
            NativeDnsSdProvider::new("_rdc._tcp", 2, Duration::from_millis(250)).unwrap()
        }
        fn base() -> Base {
            Base::new(&provider(), &Rc::new(Cell::new(0)))
        }
        fn v4() -> libc::sockaddr_in {
            // SAFETY: zero is a valid representation for this C POD struct.
            let mut s: libc::sockaddr_in = unsafe { std::mem::zeroed() };
            s.sin_len = std::mem::size_of_val(&s) as u8;
            s.sin_family = libc::AF_INET as u8;
            s.sin_addr.s_addr = u32::from_ne_bytes([192, 0, 2, 10]);
            s
        }
        fn addresses() -> Box<Addresses> {
            Box::new(Addresses {
                base: base(),
                host: "peer.local.".into(),
                port: 7777,
                ttl_cap: 30,
                limit: 2,
                hints: Vec::new(),
                batch_complete: false,
            })
        }
        #[test]
        fn callback_error_precedes_every_undefined_pointer() {
            let mut s = addresses();
            unsafe {
                address_cb(
                    ptr::null_mut(),
                    0,
                    0,
                    -1,
                    ptr::null(),
                    ptr::null(),
                    0,
                    (&mut *s as *mut Addresses).cast(),
                )
            };
            assert_eq!(s.base.error, Some(ProviderError::BackendFailure));
            assert!(s.hints.is_empty());
        }
        #[test]
        fn ipv4_callback_keeps_scope_port_and_monotonic_ttl_then_removes() {
            let mut s = addresses();
            let host = cstring("PEER.local.").unwrap();
            let ip = v4();
            let before = Instant::now();
            unsafe {
                address_cb(
                    ptr::null_mut(),
                    ADD | MORE,
                    2,
                    0,
                    host.as_ptr(),
                    (&ip as *const libc::sockaddr_in).cast(),
                    120,
                    (&mut *s as *mut Addresses).cast(),
                )
            };
            assert!(s.base.error.is_none());
            assert_eq!(s.hints.len(), 1);
            assert_eq!(s.hints[0].address, "192.0.2.10");
            assert_eq!(s.hints[0].port, 7777);
            assert_eq!(s.hints[0].ttl_secs, 30);
            assert!(s.hints[0].observed_at >= before);
            assert_eq!(s.hints[0].interface, Some(RawInterface::indexed(2)));
            unsafe {
                address_cb(
                    ptr::null_mut(),
                    ADD,
                    2,
                    0,
                    host.as_ptr(),
                    (&ip as *const libc::sockaddr_in).cast(),
                    0,
                    (&mut *s as *mut Addresses).cast(),
                )
            };
            assert!(s.hints.is_empty());
            assert!(s.batch_complete);
        }
        #[test]
        fn wrong_interface_and_truncated_sockaddr_are_rejected() {
            let host = cstring("peer.local.").unwrap();
            let mut ip = v4();
            for (interface, length) in [(3, 16), (2, 2)] {
                let mut s = addresses();
                ip.sin_len = length;
                unsafe {
                    address_cb(
                        ptr::null_mut(),
                        ADD,
                        interface,
                        0,
                        host.as_ptr(),
                        (&ip as *const libc::sockaddr_in).cast(),
                        30,
                        (&mut *s as *mut Addresses).cast(),
                    )
                };
                assert_eq!(s.base.error, Some(ProviderError::MalformedResponse));
                assert!(s.hints.is_empty());
            }
        }
        #[test]
        fn ipv6_scope_is_checked_before_accepting_address() {
            let mut ip: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
            ip.sin6_len = std::mem::size_of_val(&ip) as u8;
            ip.sin6_family = libc::AF_INET6 as u8;
            ip.sin6_addr.s6_addr = "fe80::1234".parse::<Ipv6Addr>().unwrap().octets();
            ip.sin6_scope_id = 2;
            assert_eq!(
                unsafe { address_text((&ip as *const libc::sockaddr_in6).cast(), 2) }.unwrap(),
                "fe80::1234"
            );
            ip.sin6_scope_id = 3;
            assert_eq!(
                unsafe { address_text((&ip as *const libc::sockaddr_in6).cast(), 2) },
                Err(ProviderError::MalformedResponse)
            );
        }
        #[test]
        fn resolve_uses_network_order_port_and_refuses_nonlocal_host() {
            for (host, valid) in [("peer.local.", true), ("peer.example.com.", false)] {
                let mut s = Box::new(Resolve {
                    base: base(),
                    target: None,
                });
                let name = cstring("Peer._rdc._tcp.local.").unwrap();
                let host = cstring(host).unwrap();
                unsafe {
                    resolve_cb(
                        ptr::null_mut(),
                        0,
                        2,
                        0,
                        name.as_ptr(),
                        host.as_ptr(),
                        7777u16.to_be(),
                        0,
                        ptr::null(),
                        (&mut *s as *mut Resolve).cast(),
                    )
                };
                assert_eq!(
                    s.target.as_ref().map(|v| v.1),
                    if valid { Some(7777) } else { None }
                );
                assert_eq!(s.base.error.is_none(), valid);
            }
        }
        #[test]
        fn browse_filters_type_domain_and_honors_removal() {
            let mut s = Box::new(Browse {
                base: base(),
                regtype: "_rdc._tcp".into(),
                names: Vec::new(),
            });
            let name = cstring("Peer").unwrap();
            let kind = cstring("_RDC._tcp.").unwrap();
            let domain = cstring("LOCAL.").unwrap();
            unsafe {
                browse_cb(
                    ptr::null_mut(),
                    ADD,
                    2,
                    0,
                    name.as_ptr(),
                    kind.as_ptr(),
                    domain.as_ptr(),
                    (&mut *s as *mut Browse).cast(),
                )
            };
            assert_eq!(s.names, vec!["Peer"]);
            unsafe {
                browse_cb(
                    ptr::null_mut(),
                    0,
                    2,
                    0,
                    name.as_ptr(),
                    kind.as_ptr(),
                    domain.as_ptr(),
                    (&mut *s as *mut Browse).cast(),
                )
            };
            assert!(s.names.is_empty());
            let wrong = cstring("example.com.").unwrap();
            unsafe {
                browse_cb(
                    ptr::null_mut(),
                    ADD,
                    2,
                    0,
                    name.as_ptr(),
                    kind.as_ptr(),
                    wrong.as_ptr(),
                    (&mut *s as *mut Browse).cast(),
                )
            };
            assert_eq!(s.base.error, Some(ProviderError::MalformedResponse));
        }
        #[test]
        fn browse_instance_labels_match_ascii_case_without_losing_literal_dots() {
            let mut state = Box::new(Browse {
                base: base(),
                regtype: "_rdc._tcp".into(),
                names: Vec::new(),
            });
            let kind = cstring("_rdc._tcp").unwrap();
            let domain = cstring("local.").unwrap();
            for (label, flags) in [
                ("Desk.", ADD),
                ("dESK.", ADD),
                ("Desk", ADD),
                ("DÉSK.", ADD),
                ("desk.", 0),
            ] {
                let name = cstring(label).unwrap();
                unsafe {
                    browse_cb(
                        ptr::null_mut(),
                        flags,
                        2,
                        0,
                        name.as_ptr(),
                        kind.as_ptr(),
                        domain.as_ptr(),
                        (&mut *state as *mut Browse).cast(),
                    )
                };
            }
            assert!(state.base.error.is_none());
            assert_eq!(state.names, vec!["Desk", "DÉSK."]);
        }

        #[test]
        fn expired_or_cancelled_drive_never_starts_a_native_query() {
            let mut s = Box::new(Resolve {
                base: base(),
                target: None,
            });
            let mut passes = 0;
            drive(
                s.as_mut(),
                Instant::now(),
                &mut passes,
                |_, _| panic!("must not start"),
                |_| false,
            )
            .unwrap();
            s.base.cancel.store(true, Ordering::Release);
            assert_eq!(
                drive(
                    s.as_mut(),
                    Instant::now() + Duration::from_secs(1),
                    &mut passes,
                    |_, _| panic!("must not start"),
                    |_| false
                ),
                Err(ProviderError::Unavailable)
            );
            assert_eq!(passes, 0);
        }
        #[test]
        fn absent_address_family_does_not_discard_the_available_family() {
            for negative_first in [true, false] {
                let mut state = addresses();
                let host = cstring("peer.local.").unwrap();
                let ip = v4();
                for negative in [negative_first, !negative_first] {
                    if negative {
                        unsafe {
                            address_cb(
                                ptr::null_mut(),
                                0,
                                0,
                                -65554,
                                ptr::null(),
                                ptr::null(),
                                0,
                                (&mut *state as *mut Addresses).cast(),
                            )
                        };
                    } else {
                        unsafe {
                            address_cb(
                                ptr::null_mut(),
                                ADD,
                                2,
                                0,
                                host.as_ptr(),
                                (&ip as *const libc::sockaddr_in).cast(),
                                30,
                                (&mut *state as *mut Addresses).cast(),
                            )
                        };
                    }
                }
                assert!(
                    state.base.error.is_none(),
                    "an absent family must not poison another family's answer"
                );
                assert_eq!(state.hints.len(), 1);
                assert_eq!(state.hints[0].address, "192.0.2.10");
            }
        }

        #[test]
        fn callback_output_and_event_counts_are_bounded() {
            let mut s = addresses();
            s.limit = 1;
            let host = cstring("peer.local.").unwrap();
            let mut ip = v4();
            for last in [10, 11] {
                ip.sin_addr.s_addr = u32::from_ne_bytes([192, 0, 2, last]);
                unsafe {
                    address_cb(
                        ptr::null_mut(),
                        ADD,
                        2,
                        0,
                        host.as_ptr(),
                        (&ip as *const libc::sockaddr_in).cast(),
                        30,
                        (&mut *s as *mut Addresses).cast(),
                    )
                };
            }
            assert_eq!(s.base.error, Some(ProviderError::OutputLimitExceeded));
            assert_eq!(s.hints.len(), 1);
            let mut s = addresses();
            s.base.callbacks.set(MAX_EVENTS);
            unsafe {
                address_cb(
                    ptr::null_mut(),
                    ADD,
                    2,
                    0,
                    ptr::null(),
                    ptr::null(),
                    30,
                    (&mut *s as *mut Addresses).cast(),
                )
            };
            assert_eq!(s.base.error, Some(ProviderError::OutputLimitExceeded));
        }
    }
}

#[cfg(any(target_os = "macos", test))]
impl NativeDnsSdProvider {
    fn with_scan(
        &self,
        collect: impl FnOnce() -> Result<(), ProviderError>,
    ) -> Result<(), ProviderError> {
        let key = exclusion::ScanKey::for_provider(self).ok_or(ProviderError::MalformedResponse)?;
        let _scan = exclusion::try_acquire(key).ok_or(ProviderError::Busy)?;
        if self.cancel.load(Ordering::Acquire) {
            return Err(ProviderError::Unavailable);
        }
        collect()
    }
}

#[cfg(test)]
#[test]
fn independent_providers_exclude_overlap_and_release_after_failure() {
    let make = |name: &str| NativeDnsSdProvider::new(name, 42, Duration::from_millis(10)).unwrap();
    let a = make("_RDC._tcp");
    let b = make("_rdc._tcp");
    let result = a.with_scan(|| {
        let other =
            std::thread::scope(|scope| scope.spawn(|| b.with_scan(|| Ok(()))).join().unwrap());
        assert_eq!(other, Err(ProviderError::Busy));
        Err(ProviderError::BackendFailure)
    });
    assert_eq!(result, Err(ProviderError::BackendFailure));
    assert_eq!(b.with_scan(|| Ok(())), Ok(()));

    // A cancelled acquisition must not execute its collector or retain a slot.
    a.cancellation_flag().store(true, Ordering::Release);
    assert_eq!(
        a.with_scan(|| panic!("cancelled scan executed collector")),
        Err(ProviderError::Unavailable)
    );
    assert_eq!(b.with_scan(|| Ok(())), Ok(()));

    // Unwinding through the actual admission wrapper must release the slot.
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        b.with_scan(|| panic!("test-only collector panic"))
    }));
    assert!(unwound.is_err());
    assert_eq!(b.with_scan(|| Ok(())), Ok(()));
}
