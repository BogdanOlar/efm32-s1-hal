//! The trace hooks of the executor, which the profiler of the HAL implements
//!
//! A test calls them as an executor does, to be at a known place of a poll, or for what an executor only does at moments
//! which no test can choose. The profiler takes the rest of such a test for what the hooks say.

unsafe extern "Rust" {
    fn _embassy_trace_poll_start(executor: u32);
    fn _embassy_trace_executor_idle(executor: u32);
    fn _embassy_trace_task_ready_begin(executor: u32, task: u32);
    fn _embassy_trace_task_exec_begin(executor: u32, task: u32);
    fn _embassy_trace_task_exec_end(executor: u32, task: u32);
}

/// The profiler doesn't tell the executors apart
const EXECUTOR: u32 = 0;
/// A task which doesn't exist, as the tasks from this one on
pub const TASK: u32 = 0x1000_0000;

/// An executor starts to poll its tasks
pub fn poll_start() {
    // SAFETY: the profiler of the HAL defines the hooks, which can be called anywhere
    unsafe { _embassy_trace_poll_start(EXECUTOR) }
}

/// An executor has polled its tasks
pub fn idle() {
    // SAFETY: as above
    unsafe { _embassy_trace_executor_idle(EXECUTOR) }
}

/// Something has woken up a task, which its executor polls next
pub fn ready(task: u32) {
    // SAFETY: as above
    unsafe { _embassy_trace_task_ready_begin(EXECUTOR, task) }
}

pub fn task_start(task: u32) {
    // SAFETY: as above
    unsafe { _embassy_trace_task_exec_begin(EXECUTOR, task) }
}

pub fn task_end(task: u32) {
    // SAFETY: as above
    unsafe { _embassy_trace_task_exec_end(EXECUTOR, task) }
}
