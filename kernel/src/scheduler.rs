//! # scheduler.rs
//!
//! A cooperative, round-robin scheduler for background processes.
//!
//! The shell runs as the *foreground* task. Whenever the shell is idle (waiting
//! for keyboard input) or between commands, it calls [`run_pending`], which
//! gives every ready background process one quantum and returns. A process that
//! calls [`ProcessContext::sleep`] is skipped until its wake-up time arrives.
//!
//! ## Why this design?
//!
//! True preemptive multitasking requires switching stacks and saving CPU
//! registers (a full context switch). This kernel demonstrates the *logic* of a
//! scheduler — process table, states, round-robin, sleeping — without the
//! architecture-specific context-switch glue, which keeps the code small and
//! readable.

use spin::Mutex;

use crate::alloc::boxed::Box;
use crate::alloc::vec;
use crate::alloc::vec::Vec;
use crate::process::{Pid, Process, ProcessContext, ProcessState};
use crate::timer::ticks;

/// The maximum number of processes the scheduler will run per `run_pending`
/// call. This bounds the time spent away from the shell.
const QUANTA_PER_CALL: usize = 16;

/// The scheduler's process table.
struct Scheduler {
    processes: Vec<Process>,
    next_pid: Pid,
    /// Round-robin cursor.
    cursor: usize,
}

/// The global scheduler.
static SCHEDULER: Mutex<Scheduler> = Mutex::new(Scheduler {
    processes: Vec::new(),
    next_pid: 1,
    cursor: 0,
});

/// Initializes the scheduler.
pub fn init() {
    // Nothing to do: the scheduler starts with an empty process table.
}

/// Spawns a new background process and returns its pid.
pub fn spawn(name: &str, func: Box<dyn FnMut(&mut ProcessContext) + Send>) -> Pid {
    let mut s = SCHEDULER.lock();
    let pid = s.next_pid;
    s.next_pid += 1;
    s.processes.push(Process::new(pid, name, func));
    pid
}

/// Runs ready background processes until either all are blocked/finished or
/// `QUANTA_PER_CALL` processes have run.
///
/// Returns `true` if at least one process ran.
pub fn run_pending() -> bool {
    let mut s = SCHEDULER.lock();
    let now = ticks();
    let mut ran = false;

    // Wake sleeping processes whose time has come.
    for p in s.processes.iter_mut() {
        if p.state == ProcessState::Sleeping && p.wake_tick <= now {
            p.state = ProcessState::Ready;
        }
    }
    // Remove finished processes.
    s.processes.retain(|p| p.state != ProcessState::Finished);

    if s.processes.is_empty() {
        return false;
    }

    for _ in 0..QUANTA_PER_CALL {
        // Find the next ready process, starting at the cursor.
        let len = s.processes.len();
        let mut ran_this_scan = false;
        for offset in 0..len {
            let idx = (s.cursor + offset) % len;
            if s.processes[idx].state == ProcessState::Ready {
                let mut ctx = ProcessContext {
                    process: &mut s.processes[idx],
                };
                // Take the closure out so we can call it without holding a
                // borrow into the process (which `&mut ctx` would conflict
                // with), then put it back.
                let func = ctx.process.func.take();
                if let Some(mut f) = func {
                    f(&mut ctx);
                    if ctx.process.state != ProcessState::Finished {
                        ctx.process.func = Some(f);
                    }
                }
                ctx.process.ticks_used += 1;
                ctx.process.quanta += 1;
                s.cursor = (idx + 1) % len;
                ran = true;
                ran_this_scan = true;
                break;
            }
        }
        if !ran_this_scan {
            break;
        }
    }
    ran
}

/// Kills a process by pid. Returns `true` if a process was killed.
pub fn kill(pid: Pid) -> bool {
    let mut s = SCHEDULER.lock();
    if let Some(pos) = s.processes.iter().position(|p| p.pid == pid) {
        s.processes[pos].state = ProcessState::Finished;
        s.processes[pos].func = None;
        true
    } else {
        false
    }
}

/// Returns a snapshot of the process table for the `ps` command.
pub fn snapshot() -> alloc::vec::Vec<(Pid, alloc::string::String, ProcessState, u64, u64, u64)> {
    let s = SCHEDULER.lock();
    s.processes
        .iter()
        .map(|p| {
            (
                p.pid,
                p.name.clone(),
                p.state,
                p.ticks_used,
                p.quanta,
                p.started,
            )
        })
        .collect()
}

/// Called from the timer interrupt. Currently a no-op placeholder; sleeping
/// processes are woken lazily by `run_pending`. It exists so the interrupt
/// handler has a stable hook to call as the scheduler evolves.
pub fn timer_tick() {
    // Waking is handled inside `run_pending` on the next idle pass.
}

/// Spawns the built-in demonstration processes (used by `kernel_main` and the
/// `demo` command).
pub fn spawn_demos() -> Vec<Pid> {
    let clock = spawn("clock", Box::new(|ctx| {
        ctx.sleep(1000);
        crate::klog!("[clock] pid {} says the time is {} (q={})", ctx.pid(), crate::timer::uptime_string(), ctx.quanta());
    }));
    let counter = spawn("counter", Box::new(|ctx| {
        ctx.sleep(500);
        crate::klog!("[counter] pid {} counting... (q={})", ctx.pid(), ctx.quanta());
    }));
    vec![clock, counter]
}
