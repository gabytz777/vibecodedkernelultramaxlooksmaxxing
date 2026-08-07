//! # process.rs
//!
//! The process abstraction used by the cooperative scheduler.
//!
//! A process is a heap-allocated, stackless task: it is represented by a name,
//! a pid, some bookkeeping and a `Box<dyn FnMut(&mut ProcessContext)>` closure.
//! Every call to the closure is one *quantum* of work; the process cooperates
//! by calling [`ProcessContext::sleep`] or returning (which gives the CPU back
//! to the scheduler).
//!
//! ## Process states
//!
//! - **Ready**: waiting for the scheduler to run it.
//! - **Sleeping**: waiting for a timer to reach `wake_tick`.
//! - **Finished**: the closure has returned, the process is dead.

use core::fmt;

use crate::timer::ticks;

use alloc::boxed::Box;
use alloc::string::{String, ToString};

/// A unique process id.
pub type Pid = u32;

/// The current state of a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    Ready,
    Sleeping,
    Finished,
}

/// A running process.
pub struct Process {
    pub pid: Pid,
    pub name: alloc::string::String,
    pub state: ProcessState,
    /// The tick at which a sleeping process should wake up.
    pub wake_tick: u64,
    /// Ticks of CPU time consumed so far.
    pub ticks_used: u64,
    /// The tick at which the process was spawned.
    pub started: u64,
    /// The number of quanta the process has run.
    pub quanta: u64,
    /// The process body.
    pub func: Option<Box<dyn FnMut(&mut ProcessContext) + Send>>,
}

impl Process {
    /// Creates a new process in the `Ready` state.
    pub fn new(pid: Pid, name: &str, func: Box<dyn FnMut(&mut ProcessContext) + Send>) -> Process {
        Process {
            pid,
            name: name.to_string(),
            state: ProcessState::Ready,
            wake_tick: 0,
            ticks_used: 0,
            started: ticks(),
            quanta: 0,
            func: Some(func),
        }
    }
}

/// The interface a running process sees. It is constructed by the scheduler
/// for the duration of one quantum.
pub struct ProcessContext<'a> {
    pub(crate) process: &'a mut Process,
}

impl<'a> ProcessContext<'a> {
    /// The pid of the current process.
    pub fn pid(&self) -> Pid {
        self.process.pid
    }

    /// The name of the current process.
    pub fn name(&self) -> &str {
        &self.process.name
    }

    /// Ticks of CPU time used by the current process.
    pub fn ticks_used(&self) -> u64 {
        self.process.ticks_used
    }

    /// Number of times the process has been scheduled.
    pub fn quanta(&self) -> u64 {
        self.process.quanta
    }

    /// Puts the current process to sleep for `ms` milliseconds. The process is
    /// woken up (made `Ready`) when the timer reaches the target tick.
    pub fn sleep(&mut self, ms: u64) {
        self.process.state = ProcessState::Sleeping;
        self.process.wake_tick = ticks() + ms / crate::timer::MILLIS_PER_TICK;
    }

    /// Marks the current process as finished. The process is removed on the
    /// next scheduler pass.
    pub fn exit(&mut self) {
        self.process.state = ProcessState::Finished;
        self.process.func = None;
    }
}

impl fmt::Display for ProcessState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProcessState::Ready => write!(f, "ready"),
            ProcessState::Sleeping => write!(f, "sleeping"),
            ProcessState::Finished => write!(f, "finished"),
        }
    }
}
