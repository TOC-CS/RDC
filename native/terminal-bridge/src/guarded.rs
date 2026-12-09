use crate::{db::Db, group::Group};
use rdc_terminal_capture::{
    control::ControlSnapshot,
    durable::{Completion, DurablePort, Gate, Observation, Receipt},
};

pub struct Guarded<'a> {
    pub db: &'a mut Db,
    pub group: Group,
}

impl DurablePort for Guarded<'_> {
    type Fence = f64;

    fn verify_claim(&mut self, f: &f64) -> Gate {
        self.db.verify_claim(f)
    }

    fn observe(&mut self, f: &f64, s: ControlSnapshot) -> Observation {
        self.db.observe(f, s)
    }

    fn acknowledge(&mut self, f: &f64, seq: u64) -> Receipt {
        self.db.acknowledge(f, seq)
    }

    fn finish(&mut self, f: &f64, e: Completion<'_>) -> Receipt {
        if self.group.close().is_err() {
            return Receipt::Uncertain;
        }
        self.db.finish(f, e)
    }
}
