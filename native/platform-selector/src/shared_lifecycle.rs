#![forbid(unsafe_code)]
//! Pure development-fixture metadata transition. No runtime or install authority.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Release {
    revision: String,
    artifact_sha256: String,
    target_id: String,
    protocol_major: u32,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_pin"
    )]
    signed_stage_receipt_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    stage_id: String,
    candidate: Release,
    consumer: String,
    receipt_sha256: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_pin"
    )]
    repair_readback_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct State {
    schema: u32,
    scope: String,
    instance_id: String,
    generation: u64,
    owners: Vec<String>,
    active: Option<Release>,
    previous: Option<Release>,
    pending: Option<Pending>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    instance_id: String,
    expected_generation: u64,
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Adopt {
        consumer: String,
        release: Release,
    },
    Stage {
        stage_id: String,
        candidate: Release,
        consumer: String,
    },
    StageRepair {
        stage_id: String,
        expected_active: Release,
        candidate: Release,
        consumer: String,
        repair_readback_sha256: String,
    },
    RecordHealth {
        stage_id: String,
        candidate: Release,
        receipt_sha256: String,
    },
    Activate {
        stage_id: String,
        candidate: Release,
        receipt_sha256: String,
    },
    Discard {
        stage_id: String,
        candidate: Release,
    },
    Detach {
        consumer: String,
    },
    Rollback {
        expected_active: Release,
        expected_previous: Release,
    },
}

// Omission preserves the original fixture schema; explicit null is rejected.
fn present_pin<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

fn err(s: &str) -> String {
    s.to_owned()
}
fn require(ok: bool, reason: &str) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(err(reason))
    }
}
fn lower_hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn alnum(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit()
}
fn ident(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 80
        && alnum(b[0])
        && alnum(b[b.len() - 1])
        && b.iter().all(|&c| alnum(c) || c == b'-')
}
fn owner(s: &str) -> bool {
    s == "standalone" || (s.starts_with("equip-") && s.len() > 6 && ident(s))
}
fn instance(s: &str) -> bool {
    s.starts_with("fixture-") && s.len() > 8 && ident(s)
}

impl Release {
    fn valid(&self) -> bool {
        lower_hex(&self.revision, 40)
            && lower_hex(&self.artifact_sha256, 64)
            && ident(&self.target_id)
            && self.protocol_major > 0
            && self
                .signed_stage_receipt_sha256
                .as_deref()
                .is_none_or(|h| lower_hex(h, 64))
    }
    fn same_contract(&self, other: &Self) -> bool {
        self.target_id == other.target_id && self.protocol_major == other.protocol_major
    }
    fn can_replace(&self, other: &Self) -> bool {
        self.same_contract(other)
            && self.artifact_sha256 != other.artifact_sha256
            && !self.aliases_stage(other)
    }
    fn aliases_stage(&self, other: &Self) -> bool {
        self.signed_stage_receipt_sha256.is_some()
            && self.signed_stage_receipt_sha256 == other.signed_stage_receipt_sha256
    }
    fn can_repair(&self, candidate: &Self, readback: &str) -> bool {
        self.valid()
            && candidate.valid()
            && self.same_contract(candidate)
            && self.revision == candidate.revision
            && self.artifact_sha256 == candidate.artifact_sha256
            && lower_hex(readback, 64)
            && self
                .signed_stage_receipt_sha256
                .as_deref()
                .is_some_and(|h| h != readback)
            && candidate
                .signed_stage_receipt_sha256
                .as_deref()
                .is_some_and(|h| h != readback)
            && !self.aliases_stage(candidate)
    }
}

impl State {
    fn validate(&self) -> Result<(), String> {
        require(
            self.schema == 1 && self.scope == "development_fixture" && instance(&self.instance_id),
            "invalid fixture state",
        )?;
        require(
            self.owners.len() <= 64
                && self.owners.iter().all(|s| owner(s))
                && self.owners.windows(2).all(|w| w[0] < w[1]),
            "invalid owner references",
        )?;
        match &self.active {
            None => require(
                self.previous.is_none() && self.owners.is_empty(),
                "invalid inactive state",
            )?,
            Some(a) => {
                require(a.valid(), "invalid active release")?;
                if let Some(p) = &self.previous {
                    require(p.valid() && a.can_replace(p), "invalid previous release")?;
                }
            }
        }
        if let Some(p) = &self.pending {
            require(
                ident(&p.stage_id)
                    && owner(&p.consumer)
                    && p.candidate.valid()
                    && p.receipt_sha256.as_deref().is_none_or(|h| lower_hex(h, 64)),
                "invalid staged release",
            )?;
            if let Some(readback) = &p.repair_readback_sha256 {
                require(
                    self.active
                        .as_ref()
                        .is_some_and(|a| a.can_repair(&p.candidate, readback))
                        && self.owners.binary_search(&p.consumer).is_ok()
                        && p.receipt_sha256.as_deref().is_none_or(|h| {
                            h != readback
                                && Some(h) != p.candidate.signed_stage_receipt_sha256.as_deref()
                                && self
                                    .active
                                    .as_ref()
                                    .and_then(|a| a.signed_stage_receipt_sha256.as_deref())
                                    != Some(h)
                        }),
                    "invalid staged repair",
                )?;
            } else if let Some(a) = &self.active {
                require(a.can_replace(&p.candidate), "incompatible staged release")?;
            }
            if let Some(previous) = &self.previous {
                require(
                    !previous.aliases_stage(&p.candidate) || previous == &p.candidate,
                    "staged receipt aliases prior release",
                )?;
            }
        }
        Ok(())
    }
    fn attach(&mut self, consumer: String) -> Result<bool, String> {
        require(owner(&consumer), "invalid owner reference")?;
        match self.owners.binary_search(&consumer) {
            Ok(_) => Ok(false),
            Err(i) => {
                require(self.owners.len() < 64, "owner reference limit")?;
                self.owners.insert(i, consumer);
                Ok(true)
            }
        }
    }
    fn pending_exact(&self, stage_id: &str, candidate: &Release) -> Result<&Pending, String> {
        require(
            ident(stage_id) && candidate.valid(),
            "invalid staged request",
        )?;
        let p = self
            .pending
            .as_ref()
            .ok_or_else(|| err("no staged release"))?;
        require(
            p.stage_id == stage_id && &p.candidate == candidate,
            "staged identity mismatch",
        )?;
        Ok(p)
    }
}

/// Evaluate only a development-fixture metadata record. Caller owns durable
/// original-operation recovery and actual independent receipt verification.
pub fn transition(state: &Value, request: &Value) -> Result<Value, String> {
    // serde Option fields normally accept absent keys. Require them explicitly.
    let obj = state
        .as_object()
        .ok_or_else(|| err("invalid state object"))?;
    require(
        obj.len() == 8
            && [
                "schema",
                "scope",
                "instance_id",
                "generation",
                "owners",
                "active",
                "previous",
                "pending",
            ]
            .iter()
            .all(|k| obj.contains_key(*k)),
        "invalid state fields",
    )?;
    if !state["pending"].is_null() {
        require(
            state["pending"].as_object().is_some_and(|p| {
                (p.len() == 4
                    || (p.len() == 5
                        && p.get("repair_readback_sha256")
                            .is_some_and(Value::is_string)))
                    && ["stage_id", "candidate", "consumer", "receipt_sha256"]
                        .iter()
                        .all(|k| p.contains_key(*k))
            }),
            "invalid pending fields",
        )?;
    }
    let old: State = serde_json::from_value(state.clone()).map_err(|_| err("invalid state"))?;
    old.validate()?;
    let req: Request =
        serde_json::from_value(request.clone()).map_err(|_| err("invalid request"))?;
    require(
        req.instance_id == old.instance_id && req.expected_generation == old.generation,
        "fixture identity or generation mismatch",
    )?;
    let mut new = old.clone();
    let effect = match req.action {
        Action::Adopt { consumer, release } => {
            require(
                release.valid() && new.active.as_ref() == Some(&release),
                "active release mismatch",
            )?;
            if new.attach(consumer)? {
                "adopted"
            } else {
                "already_owned"
            }
        }
        Action::Stage {
            stage_id,
            candidate,
            consumer,
        } => {
            require(
                ident(&stage_id) && candidate.valid() && owner(&consumer),
                "invalid stage request",
            )?;
            require(new.pending.is_none(), "stage already pending")?;
            if let Some(a) = &new.active {
                require(a.can_replace(&candidate), "incompatible staged release")?;
            }
            new.pending = Some(Pending {
                stage_id,
                candidate,
                consumer,
                receipt_sha256: None,
                repair_readback_sha256: None,
            });
            "staged"
        }
        Action::StageRepair {
            stage_id,
            expected_active,
            candidate,
            consumer,
            repair_readback_sha256,
        } => {
            require(
                ident(&stage_id)
                    && new.pending.is_none()
                    && new.active.as_ref() == Some(&expected_active)
                    && new.owners.binary_search(&consumer).is_ok()
                    && expected_active.can_repair(&candidate, &repair_readback_sha256),
                "invalid same-release repair request",
            )?;
            new.pending = Some(Pending {
                stage_id,
                candidate,
                consumer,
                receipt_sha256: None,
                repair_readback_sha256: Some(repair_readback_sha256),
            });
            "repair_staged_fixture"
        }
        Action::RecordHealth {
            stage_id,
            candidate,
            receipt_sha256,
        } => {
            require(lower_hex(&receipt_sha256, 64), "invalid receipt digest")?;
            let p = new.pending_exact(&stage_id, &candidate)?;
            match &p.receipt_sha256 {
                Some(h) => {
                    require(h == &receipt_sha256, "conflicting health receipt")?;
                    "health_already_recorded"
                }
                None => {
                    new.pending
                        .as_mut()
                        .ok_or_else(|| err("no staged release"))?
                        .receipt_sha256 = Some(receipt_sha256);
                    "health_recorded"
                }
            }
        }
        Action::Activate {
            stage_id,
            candidate,
            receipt_sha256,
        } => {
            require(lower_hex(&receipt_sha256, 64), "invalid receipt digest")?;
            let p = new.pending_exact(&stage_id, &candidate)?;
            require(
                p.receipt_sha256.as_deref() == Some(receipt_sha256.as_str()),
                "health receipt not bound",
            )?;
            let p = new.pending.take().ok_or_else(|| err("no staged release"))?;
            if p.repair_readback_sha256.is_some() {
                // The damaged instance is retained by the caller and original
                // journal, but must never become the automatic rollback target.
                // The previously qualified other-release reference stays intact.
                new.active = Some(p.candidate);
                "repair_selected_fixture"
            } else {
                new.attach(p.consumer)?;
                new.previous = new.active.replace(p.candidate);
                "activated_fixture"
            }
        }
        Action::Discard {
            stage_id,
            candidate,
        } => {
            new.pending_exact(&stage_id, &candidate)?;
            new.pending = None;
            "stage_discarded"
        }
        Action::Detach { consumer } => {
            require(owner(&consumer), "invalid owner reference")?;
            require(
                new.pending.as_ref().is_none_or(|p| p.consumer != consumer),
                "owner has pending stage",
            )?;
            let i = new
                .owners
                .binary_search(&consumer)
                .map_err(|_| err("owner reference absent"))?;
            new.owners.remove(i);
            if new.owners.is_empty() {
                "explicit_removal_review_required"
            } else {
                "reference_removed"
            }
        }
        Action::Rollback {
            expected_active,
            expected_previous,
        } => {
            require(
                new.pending.is_none()
                    && expected_active.valid()
                    && expected_previous.valid()
                    && new.active.as_ref() == Some(&expected_active)
                    && new.previous.as_ref() == Some(&expected_previous),
                "rollback identity mismatch",
            )?;
            std::mem::swap(&mut new.active, &mut new.previous);
            "rolled_back_fixture"
        }
    };
    if new != old {
        new.generation = new
            .generation
            .checked_add(1)
            .ok_or_else(|| err("generation exhausted"))?;
    }
    new.validate()?;
    Ok(
        json!({"state":new,"result":{"schema":1,"scope":"development_fixture","effect":effect,
        "install_authorized":false,"pairing_authorized":false,"operation_authorized":false}}),
    )
}
