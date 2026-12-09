//! Experimental Unix direct-child lifecycle, using the verified capture core.
//! Admission, permissions and durable identity remain the caller's responsibility.
//! This component never attaches to an external PID or signals a process group.
//! Descendant handles can outlive the direct child; that yields incomplete output.
//! The caller must supply bounded-duration, non-panicking sinks and ack callbacks.
use super::{
    capture,
    control::{ControlDecision, ControlPulse, ControlSnapshot, ProgressWriter, StreamCounters},
    CaptureReport,
};
use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};

pub const MAX_INPUT_FRAME: usize = 262_144;
const IDLE: Duration = Duration::from_millis(1);

#[derive(Clone, Copy, Debug)]
pub struct RunOptions {
    pub timeout: Duration,
    pub drain_grace: Duration,
    pub reap_grace: Duration,
    pub max_retained: u64,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            drain_grace: Duration::from_millis(100),
            reap_grace: Duration::from_secs(2),
            max_retained: 4096,
        }
    }
}

impl RunOptions {
    fn valid(self) -> bool {
        !self.timeout.is_zero()
            && self.timeout <= Duration::from_secs(604_800)
            && !self.drain_grace.is_zero()
            && self.drain_grace <= Duration::from_secs(10)
            && !self.reap_grace.is_zero()
            && self.reap_grace <= Duration::from_secs(10)
    }
}

#[derive(Debug)]
pub struct InputFrame {
    pub seq: u64,
    pub bytes: Vec<u8>,
    pub close: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    Cancelled,
    TimedOut,
    Interrupted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutcomeKind {
    Completed,
    NonzeroExit,
    Cancelled,
    TimedOut,
    Interrupted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreDispatchError {
    InvalidOptions,
    CancelledBeforeStart,
    Setup(io::ErrorKind),
    Spawn(io::ErrorKind),
}

#[derive(Debug)]
pub struct RunOutcome {
    pub kind: OutcomeKind,
    pub stop_reason: Option<StopReason>,
    pub exit_status: Option<ExitStatus>,
    pub capture: CaptureReport,
    pub input_failed: bool,
    pub control_failed: bool,
    pub acknowledged_frames: u64,
    pub last_ack: Option<u64>,
    /// If exit could not be verified, ownership is returned for explicit recovery.
    /// Never redispatch the original job on the basis of this outcome.
    pub unresolved_child: Option<Child>,
}

struct Progress {
    frame: InputFrame,
    offset: usize,
}

struct Pump<'a, F, O>
where
    O: FnMut(ControlSnapshot) -> ControlDecision,
{
    child: Child,
    output: UnixStream,
    input: Option<UnixStream>,
    rx: Receiver<InputFrame>,
    ack: F,
    cancel: &'a AtomicBool,
    observer: Option<ControlPulse<O>>,
    counters: Option<&'a StreamCounters>,
    options: RunOptions,
    started: Instant,
    exit: Option<ExitStatus>,
    exit_at: Option<Instant>,
    stopped_at: Option<Instant>,
    stop_reason: Option<StopReason>,
    active: Option<Progress>,
    last_seq: u64,
    last_ack: Option<u64>,
    acknowledged_frames: u64,
    input_failed: bool,
    control_failed: bool,
}

impl<F, O> Pump<'_, F, O>
where
    F: FnMut(u64) -> bool,
    O: FnMut(ControlSnapshot) -> ControlDecision,
{
    fn close_input(&mut self) {
        if let Some(input) = self.input.take() {
            let _ = input.shutdown(Shutdown::Write);
        }
    }

    fn stop_input(&mut self) {
        // An active or queued frame was never durably acknowledged.
        if self.active.take().is_some() || self.rx.try_recv().is_ok() {
            self.input_failed = true;
        }
        self.close_input();
    }

    fn fail_input(&mut self) {
        self.input_failed = true;
        self.active = None;
        self.close_input();
    }

    fn poll_child(&mut self) -> bool {
        if self.exit.is_some() {
            return false;
        }
        match self.child.try_wait() {
            Ok(Some(status)) => {
                self.exit = Some(status);
                self.exit_at = Some(Instant::now());
                self.stop_input();
                true
            }
            Ok(None) => false,
            Err(_) => {
                // A failed status probe cannot establish safe signal ownership.
                // Do not send a signal after that uncertainty.
                self.control_failed = true;
                if self.stopped_at.is_none() {
                    self.stopped_at = Some(Instant::now());
                    self.stop_reason = Some(StopReason::Interrupted);
                    self.stop_input();
                }
                false
            }
        }
    }

    fn request_stop(&mut self, reason: StopReason) {
        if self.stopped_at.is_some() || self.exit.is_some() {
            return;
        }
        self.stopped_at = Some(Instant::now());
        self.stop_reason = Some(reason);
        self.stop_input();
        // Check the owned child immediately before using its handle, never an
        // external PID. A known exited or uncertain child is not signalled.
        self.poll_child();
        if self.exit.is_none() && !self.control_failed && self.child.kill().is_err() {
            self.control_failed = true;
        }
    }

    fn input_step(&mut self) -> bool {
        if self.input_failed {
            return false;
        }
        if self.input.is_none() {
            if self.rx.try_recv().is_ok() {
                self.input_failed = true;
                return true;
            }
            return false;
        }
        if self.active.is_none() {
            match self.rx.try_recv() {
                Ok(frame) => {
                    if frame.seq == 0
                        || frame.seq <= self.last_seq
                        || frame.bytes.len() > MAX_INPUT_FRAME
                    {
                        self.fail_input();
                        return true;
                    }
                    self.last_seq = frame.seq;
                    self.active = Some(Progress { frame, offset: 0 });
                }
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => {
                    self.close_input();
                    return true;
                }
            }
        }
        let mut active = self.active.take().expect("active frame established");
        if active.offset < active.frame.bytes.len() {
            let end = active
                .offset
                .saturating_add(65536)
                .min(active.frame.bytes.len());
            let bytes = &active.frame.bytes[active.offset..end];
            let Some(input) = self.input.as_mut() else {
                self.fail_input();
                return true;
            };
            match input.write(bytes) {
                Ok(n) if n > 0 && n <= bytes.len() => active.offset += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    self.active = Some(active);
                    return false;
                }
                _ => {
                    self.fail_input();
                    return true;
                }
            }
        }
        if active.offset < active.frame.bytes.len() {
            self.active = Some(active);
            return true;
        }
        if active.frame.close {
            let Some(input) = self.input.take() else {
                self.fail_input();
                return true;
            };
            if input.shutdown(Shutdown::Write).is_err() {
                self.fail_input();
                return true;
            }
        }
        // This acknowledges only bytes accepted by the OS and a successful
        // requested EOF, not proof that the child interpreted the bytes.
        if !(self.ack)(active.frame.seq) {
            self.fail_input();
            return true;
        }
        let Some(count) = self.acknowledged_frames.checked_add(1) else {
            self.fail_input();
            return true;
        };
        self.acknowledged_frames = count;
        self.last_ack = Some(active.frame.seq);
        true
    }

    // Called only between complete capture chunks and before input dispatch.
    // The initial pulse publishes the owned child before any input or capture.
    fn observe_control(&mut self) -> bool {
        let (Some(observer), Some(counters)) = (&mut self.observer, self.counters) else {
            return false;
        };
        let decision = observer.observe_if_due(ControlSnapshot {
            child_id: self.child.id(),
            elapsed: self.started.elapsed(),
            stream: counters.snapshot(),
            acknowledged_frames: self.acknowledged_frames,
            last_ack: self.last_ack,
        });
        match decision {
            Some(ControlDecision::Cancel) => {
                self.request_stop(StopReason::Cancelled);
                true
            }
            Some(ControlDecision::Interrupt) => {
                self.request_stop(StopReason::Interrupted);
                true
            }
            _ => false,
        }
    }

    fn tick(&mut self) -> bool {
        let mut progress = self.poll_child();
        if self.exit.is_none() && self.stopped_at.is_none() {
            if self.cancel.load(Ordering::Acquire) {
                self.request_stop(StopReason::Cancelled);
                progress = true;
            } else if self.started.elapsed() >= self.options.timeout {
                self.request_stop(StopReason::TimedOut);
                progress = true;
            } else {
                progress |= self.observe_control();
                if self.exit.is_none() && self.stopped_at.is_none() {
                    progress |= self.input_step();
                }
            }
        }
        progress
    }

    fn cleanup_expired(&self) -> bool {
        self.exit.is_none()
            && self
                .stopped_at
                .is_some_and(|t| t.elapsed() >= self.options.reap_grace)
    }
}

impl<F, O> Read for Pump<'_, F, O>
where
    F: FnMut(u64) -> bool,
    O: FnMut(ControlSnapshot) -> ControlDecision,
{
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            self.tick();
            if self.cleanup_expired() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            // An inherited descriptor can keep writing forever. Bound that
            // distinct state without manufacturing EOF or claiming tree cleanup.
            if self
                .exit_at
                .is_some_and(|t| t.elapsed() >= self.options.drain_grace)
            {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match self.output.read(buf) {
                Ok(n) => {
                    if let Some(counters) = self.counters {
                        counters.record_read(n);
                    }
                    return Ok(n);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                            | io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => return Err(e),
            }
        }
    }
}

/// Run one already-authorized command. An Err is exclusively pre-dispatch.
/// After spawn, an incomplete result always retains the original outcome and
/// any unresolved owned child. This experimental direct-child backend is not
/// eligible for commands requiring process-tree lifecycle parity.
pub fn run_owned<W: Write, F: FnMut(u64) -> bool>(
    command: Command,
    options: RunOptions,
    input: Receiver<InputFrame>,
    cancel: &AtomicBool,
    writer: &mut W,
    acknowledge: F,
) -> Result<RunOutcome, PreDispatchError> {
    run_owned_impl::<W, F, fn(ControlSnapshot) -> ControlDecision>(
        command,
        options,
        input,
        cancel,
        writer,
        acknowledge,
        None,
    )
}

/// Optional caller-supplied control observation. The first observation is
/// immediately after spawn, before input/capture. Later observations are
/// rate-limited and only made while the direct child is still live.
/// The caller must provide a bounded, non-panicking observer; observation
/// alone never proves a durable transaction or process-tree cleanup.
pub fn run_owned_observed<W, F, O>(
    command: Command,
    options: RunOptions,
    input: Receiver<InputFrame>,
    cancel: &AtomicBool,
    writer: &mut W,
    acknowledge: F,
    observer: ControlPulse<O>,
) -> Result<RunOutcome, PreDispatchError>
where
    W: Write,
    F: FnMut(u64) -> bool,
    O: FnMut(ControlSnapshot) -> ControlDecision,
{
    run_owned_impl(
        command,
        options,
        input,
        cancel,
        writer,
        acknowledge,
        Some(observer),
    )
}

fn run_owned_impl<W, F, O>(
    mut command: Command,
    options: RunOptions,
    input: Receiver<InputFrame>,
    cancel: &AtomicBool,
    writer: &mut W,
    acknowledge: F,
    observer: Option<ControlPulse<O>>,
) -> Result<RunOutcome, PreDispatchError>
where
    W: Write,
    F: FnMut(u64) -> bool,
    O: FnMut(ControlSnapshot) -> ControlDecision,
{
    if !options.valid() {
        return Err(PreDispatchError::InvalidOptions);
    }
    if cancel.load(Ordering::Acquire) {
        return Err(PreDispatchError::CancelledBeforeStart);
    }
    let setup = |e: io::Error| PreDispatchError::Setup(e.kind());
    let (parent_in, child_in) = UnixStream::pair().map_err(setup)?;
    let (parent_out, child_out) = UnixStream::pair().map_err(setup)?;
    let child_err = child_out.try_clone().map_err(setup)?;
    parent_in.set_nonblocking(true).map_err(setup)?;
    // Wait on output itself. A separate sleep can overshoot by tens of ms.
    parent_out.set_read_timeout(Some(IDLE)).map_err(setup)?;
    command
        .stdin(Stdio::from(OwnedFd::from(child_in)))
        .stdout(Stdio::from(OwnedFd::from(child_out)))
        .stderr(Stdio::from(OwnedFd::from(child_err)));
    if cancel.load(Ordering::Acquire) {
        return Err(PreDispatchError::CancelledBeforeStart);
    }
    let started = Instant::now();
    let child = command
        .spawn()
        .map_err(|e| PreDispatchError::Spawn(e.kind()))?;
    // Command retains its Stdio endpoints; drop all those copies before reading.
    drop(command);
    let counters = StreamCounters::new();
    let observed = observer.is_some();
    let mut pump = Pump {
        child,
        output: parent_out,
        input: Some(parent_in),
        rx: input,
        ack: acknowledge,
        cancel,
        observer,
        counters: observed.then_some(&counters),
        options,
        started,
        exit: None,
        exit_at: None,
        stopped_at: None,
        stop_reason: None,
        active: None,
        last_seq: 0,
        last_ack: None,
        acknowledged_frames: 0,
        input_failed: false,
        control_failed: false,
    };
    let captured = if observed {
        pump.observe_control();
        let mut tracked_writer = ProgressWriter::new(writer, &counters);
        capture(&mut pump, &mut tracked_writer, options.max_retained)
    } else {
        capture(&mut pump, writer, options.max_retained)
    };
    if !captured.eof {
        pump.poll_child();
        pump.request_stop(StopReason::Interrupted);
    }
    // EOF-first is not exit. Keep monitoring input and cancellation until
    // the owned child exits, or an explicit bounded cleanup cannot verify it.
    while pump.exit.is_none() && !pump.cleanup_expired() {
        if !pump.tick() {
            // EOF may precede exit. Wake promptly while keeping control checks bounded.
            #[cfg(target_os = "macos")]
            rdc_macos_exit::wait(pump.child.id(), IDLE);
            #[cfg(not(target_os = "macos"))]
            std::thread::sleep(IDLE);
        }
    }
    pump.stop_input();
    let verified = pump.exit.is_some() && !pump.control_failed;
    let kind = if !verified {
        OutcomeKind::Interrupted
    } else {
        match pump.stop_reason {
            Some(StopReason::Cancelled) => OutcomeKind::Cancelled,
            Some(StopReason::TimedOut) => OutcomeKind::TimedOut,
            Some(StopReason::Interrupted) => OutcomeKind::Interrupted,
            None if pump.input_failed
                || !captured.eof
                || captured.read_failed
                || captured.write_failed
                || captured.counter_overflow =>
            {
                OutcomeKind::Interrupted
            }
            None if pump.exit.as_ref().is_some_and(ExitStatus::success) => OutcomeKind::Completed,
            None => OutcomeKind::NonzeroExit,
        }
    };
    Ok(RunOutcome {
        kind,
        stop_reason: pump.stop_reason,
        exit_status: pump.exit,
        capture: captured,
        input_failed: pump.input_failed,
        control_failed: pump.control_failed,
        acknowledged_frames: pump.acknowledged_frames,
        last_ack: pump.last_ack,
        unresolved_child: if pump.exit.is_none() {
            Some(pump.child)
        } else {
            None
        },
    })
}
