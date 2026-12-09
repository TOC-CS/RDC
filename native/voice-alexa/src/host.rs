use super::{
    begin_verified_envelope, render_reply, stop_response, Current, Missing, Pending, Turn,
};
use rdc_connect_core::{
    voice_status::{Access, Binding, Receipt, Reply, StatusKind},
    PeerId,
};
use serde_json::Value;
use std::time::Instant;

/// An immutable, mutually consistent trusted host snapshot for one attempt.
///
/// Refresh this view before every delivery, including recovery. The adapter
/// never caches it or treats request input as permission.
#[derive(Clone, Copy)]
pub struct HostView<'a> {
    /// Independently mapped caller, or None when the account is unlinked.
    pub principal: Option<PeerId>,
    /// Current alias selections, including the current grant and selected original.
    pub routes: &'a [Current<'a>],
    /// Trusted latest state per original binding. Duplicate rows are inconclusive.
    pub receipts: &'a [Receipt],
}

fn resolve_current<'a>(
    routes: &[Current<'a>],
    principal: PeerId,
    alias: &str,
    kind: StatusKind,
) -> Result<Current<'a>, Missing> {
    let mut found = None;
    for current in routes {
        if current.binding.principal == principal
            && current.alias == alias
            && current.binding.capability == kind
        {
            if found.is_some() {
                return Err(Missing::Ambiguous);
            }
            found = Some(*current);
        }
    }
    found.ok_or(Missing::Unavailable)
}

fn unique_receipt(receipts: &[Receipt], binding: Binding) -> Option<Receipt> {
    let mut matching = receipts.iter().filter(|r| r.binding == binding);
    let first = *matching.next()?;
    matching.next().is_none().then_some(first)
}

impl<'a> HostView<'a> {
    /// Given an already verified envelope, resolve only within the nonzero
    /// provider-scoped principal. Control and help never invoke the resolver.
    pub fn begin_verified(
        self,
        body: &[u8],
        authority: &str,
        now: Instant,
        deadline: Instant,
    ) -> Option<Turn> {
        begin_verified_envelope(body, authority, now, deadline, |alias, kind| {
            let principal = self
                .principal
                .filter(|p| *p != [0; 32])
                .ok_or(Missing::Unavailable)?;
            resolve_current(self.routes, principal, alias, kind)
        })
    }
}

impl Pending {
    /// Re-render from a fresh trusted snapshot, rechecking the principal,
    /// unique route, binding, access, profile, and original deadline.
    #[must_use]
    pub fn render_from(&self, host: HostView<'_>, now: Instant) -> Value {
        if self.cancelled {
            return stop_response();
        }

        let binding = self.binding();
        let principal = binding.principal;
        if host.principal != Some(principal) {
            return render_reply(Reply::Unverified);
        }
        let current = match resolve_current(
            host.routes,
            principal,
            self.alias.as_str(),
            binding.capability,
        ) {
            Ok(current) => current,
            Err(_) => return render_reply(Reply::Unverified),
        };

        if current.binding != binding {
            return render_reply(Reply::Unverified);
        }

        let receipt = if current.access == Access::Allowed {
            unique_receipt(host.receipts, binding)
        } else {
            None
        };

        // StatusQuery::reply performs the remaining original-route, access,
        // and deadline checks against this freshly selected current route.
        self.render(current, now, receipt)
    }
}
