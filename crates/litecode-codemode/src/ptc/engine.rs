//! QuickJS-NG driver. The context lives on this thread; host futures are
//! spawned onto the caller's tokio runtime and are not aborted when the
//! program stops.

use std::cell::RefCell;
use std::ffi::c_void;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::thread;
use std::time::Duration;

use std::panic::AssertUnwindSafe;

use futures_util::FutureExt;
use futures_util::future::{Either, select};
use rquickjs::context::EvalOptions;
use rquickjs::prelude::{Async, Rest};
use rquickjs::{
    AsyncContext, AsyncRuntime, Ctx, Error, Exception, Function, IntoJs, Object, Persistent,
    Promise, Value,
};
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;

use super::boundary::{self, BoundaryError};
use super::budget::BudgetClock;
use super::calls::Ledger;
use super::heap::LimitAlloc;
use super::output::OutputLedger;
use super::{ExecuteRequest, Failure, FailureKind, HostFn, Json, Outcome, ResourceKind};

/// Jobs executed while draining the queue after the program settles.
///
/// Hitting the ceiling fails the run. A lower silent cap used to drop a host
/// call that sat behind a few thousand microtasks and still report success.
const MAX_DRAIN_JOBS: usize = 1_000_000;

#[derive(Default)]
struct UnhandledRejections {
    count: usize,
    first: Option<String>,
}

fn truncate_chars(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let kept: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{kept}…")
    } else {
        kept
    }
}

struct Faults {
    interrupt: AtomicU8,
    memory: Arc<AtomicBool>,
    /// Set while the JS thread's stack pointer is below the armed limit.
    /// Cleared again once execution returns above that limit.
    stack: AtomicBool,
    /// `0` means the stack watch is not armed.
    stack_limit: AtomicUsize,
    /// Raw `JSContext*`, valid only while that context is alive.
    ctx: Arc<AtomicPtr<c_void>>,
    /// Byte offset of `JSContext.interrupt_counter`. `0` means unknown.
    counter_offset: Arc<AtomicUsize>,
    /// First contract violation of this run. The bit above says "one happened";
    /// this slot carries its text, so the terminal branch does not have to read
    /// it back out of an uncatchable exception.
    contract: Mutex<Option<ContractFault>>,
    /// A contract failure latched. Separate from `interrupt` because another
    /// fault recorded later must not un-latch it.
    contract_latched: AtomicBool,
    warnings: Mutex<Vec<String>>,
    warnings_dropped: AtomicUsize,
    field_miss_warnings: Mutex<Vec<String>>,
    field_miss_dropped: AtomicUsize,
}

/// One contract violation: the call does not hold under the tool's contract.
#[derive(Debug, Clone)]
struct ContractFault {
    code: String,
    tool: String,
    seq: u64,
    message: String,
}

impl Faults {
    const NONE: u8 = 0;
    const CANCEL: u8 = 1;
    const TIMEOUT: u8 = 2;
    const OUTPUT: u8 = 3;
    const STACK: u8 = 4;
    const MEMORY: u8 = 5;
    const CONTRACT: u8 = 6;

    /// Distinct warnings kept for one run. A loop with dynamic field names must
    /// not turn the report into a log file; the tail is counted, not cut dead.
    const MAX_WARNINGS: usize = 20;

    fn new() -> Arc<Self> {
        Arc::new(Self {
            interrupt: AtomicU8::new(Self::NONE),
            memory: Arc::new(AtomicBool::new(false)),
            stack: AtomicBool::new(false),
            stack_limit: AtomicUsize::new(0),
            ctx: Arc::new(AtomicPtr::new(std::ptr::null_mut())),
            counter_offset: Arc::new(AtomicUsize::new(0)),
            contract: Mutex::new(None),
            contract_latched: AtomicBool::new(false),
            warnings: Mutex::new(Vec::new()),
            warnings_dropped: AtomicUsize::new(0),
            field_miss_warnings: Mutex::new(Vec::new()),
            field_miss_dropped: AtomicUsize::new(0),
        })
    }

    fn record(&self, kind: u8) {
        self.interrupt.store(kind, Ordering::Release);
    }

    fn interrupt(&self) -> u8 {
        self.interrupt.load(Ordering::Acquire)
    }

    /// Latch a contract fault only if no fault has latched yet.
    ///
    /// First fault wins: a later one must not rewrite the terminal state, and
    /// the slot only carries a fault that actually latched.
    fn try_contract(&self, fault: ContractFault) -> bool {
        if self
            .interrupt
            .compare_exchange(
                Self::NONE,
                Self::CONTRACT,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return false;
        }
        // Slot first, flag second: whoever observes the flag is guaranteed to
        // find the text, because the store is Release and the load Acquire.
        self.set_contract(fault);
        self.contract_latched.store(true, Ordering::Release);
        true
    }

    fn contract_latched(&self) -> bool {
        self.contract_latched.load(Ordering::Acquire)
    }

    /// Keep the first violation: later ones add nothing the model can act on.
    fn set_contract(&self, fault: ContractFault) {
        let mut slot = self
            .contract
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if slot.is_none() {
            *slot = Some(fault);
        }
    }

    /// Record a runtime warning, once per distinct message.
    fn warn(&self, message: String) {
        Self::push_capped(&self.warnings, &self.warnings_dropped, message);
    }

    fn warn_field_miss(&self, message: String) {
        Self::push_capped(&self.field_miss_warnings, &self.field_miss_dropped, message);
    }

    fn push_capped(slot: &Mutex<Vec<String>>, dropped: &AtomicUsize, message: String) {
        let mut slot = slot.lock().unwrap_or_else(|poison| poison.into_inner());
        if slot.iter().any(|seen| seen == &message) {
            return;
        }
        if slot.len() >= Self::MAX_WARNINGS {
            dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        slot.push(message);
    }

    fn warnings(&self) -> Vec<String> {
        Self::drain_capped(&self.warnings, &self.warnings_dropped)
    }

    fn field_miss_warnings(&self) -> Vec<String> {
        Self::drain_capped(&self.field_miss_warnings, &self.field_miss_dropped)
    }

    fn drain_capped(slot: &Mutex<Vec<String>>, dropped: &AtomicUsize) -> Vec<String> {
        let mut lines = slot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        let count = dropped.load(Ordering::Acquire);
        if count > 0 {
            lines.push(format!("{count} more contract warnings"));
        }
        lines
    }

    fn contract_fault(&self) -> Option<ContractFault> {
        self.contract
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    fn memory_fault(&self) -> bool {
        self.memory.load(Ordering::Acquire)
    }

    fn stack_fault(&self) -> bool {
        self.stack.load(Ordering::Acquire)
    }

    fn disarm(&self) {
        self.ctx.store(std::ptr::null_mut(), Ordering::Release);
        self.counter_offset.store(0, Ordering::Release);
        self.stack_limit.store(0, Ordering::Release);
        self.stack.store(false, Ordering::Release);
    }
}

struct Protos {
    internal: Persistent<Object<'static>>,
    range: Persistent<Object<'static>>,
    syntax: Persistent<Object<'static>>,
    type_error: Persistent<Object<'static>>,
}

struct Flags {
    output: AtomicBool,
}

enum Stop {
    Cancel,
    Timeout,
    WallTimeout,
    Output,
}

enum ProgramEnd {
    Success,
    /// The user cancelled after the program had already finished.
    CancelledAfterFinish,
    Failure(Failure),
}

/// How the run ended.
enum EndKind {
    Success,
    CancelledAfterFinish,
    Failure(Failure),
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct ThreadWaker(thread::Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut context = Context::from_waker(&waker);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => return value,
            Poll::Pending => thread::park(),
        }
    }
}

pub(crate) fn drive_blocking(request: ExecuteRequest, handle: Handle) -> Outcome {
    block_on(drive(request, handle))
}

async fn drive(request: ExecuteRequest, handle: Handle) -> Outcome {
    let source = match super::ts_strip::strip(&request.source) {
        Ok(stripped) => stripped,
        Err(err) => {
            if request.cancel.is_cancelled() {
                return Outcome::from_failure(Failure::cancelled());
            }
            return Outcome::from_failure(err.into_failure());
        }
    };
    let clock = Arc::new(BudgetClock::with_wall_limit(
        request.budget,
        request.wall_budget,
    ));
    let calls = Arc::new(Ledger::new(
        request.limits.max_in_flight,
        request.cancel.clone(),
    ));
    let flags = Arc::new(Flags {
        output: AtomicBool::new(false),
    });
    let output = Rc::new(RefCell::new(OutputLedger::new(request.limits.output_bytes)));
    let user = request.cancel.clone();
    let grace = request.grace;
    let output_limit = request.limits.output_bytes;
    let stack_bytes = request.limits.stack_bytes;
    let protos: Rc<RefCell<Option<Protos>>> = Rc::new(RefCell::new(None));

    let faults = Faults::new();
    let runtime = match AsyncRuntime::new_with_alloc(LimitAlloc::new(
        request.limits.memory_bytes,
        Arc::clone(&faults.memory),
        Arc::clone(&faults.ctx),
        Arc::clone(&faults.counter_offset),
    )) {
        Ok(runtime) => runtime,
        Err(error) => return Outcome::from_failure(Failure::internal(error.to_string())),
    };

    // Track unhandled Promise rejections for a settle-time [warn]. Handled
    // rejections decrement so a catch/then clears the tally (WP-212).
    let rejections = Arc::new(Mutex::new(UnhandledRejections::default()));
    {
        let rejections = Arc::clone(&rejections);
        runtime
            .set_host_promise_rejection_tracker(Some(Box::new(
                move |_ctx, _promise, reason, is_handled| {
                    let mut state = rejections.lock().expect("rejection lock");
                    if is_handled {
                        state.count = state.count.saturating_sub(1);
                        if state.count == 0 {
                            state.first = None;
                        }
                        return;
                    }
                    state.count += 1;
                    if state.first.is_none() {
                        let message = boundary::describe(&reason).message;
                        state.first = Some(truncate_chars(&message, 200));
                    }
                },
            )))
            .await;
    }

    {
        let user = user.clone();
        let flags = Arc::clone(&flags);
        let clock = Arc::clone(&clock);
        let faults = Arc::clone(&faults);
        runtime
            .set_interrupt_handler(Some(Box::new(move || {
                note_stack(&faults);
                if user.is_cancelled() {
                    faults.record(Faults::CANCEL);
                    return true;
                }
                if flags.output.load(Ordering::Relaxed) {
                    faults.record(Faults::OUTPUT);
                    return true;
                }
                if clock.should_interrupt() {
                    faults.record(Faults::TIMEOUT);
                    return true;
                }
                // QuickJS's own stack overflow is a catchable RangeError. Abort
                // here so the program cannot catch it. The same interrupt that
                // notices the native stack is past the limit throws. The flag
                // is latched, so a later poll after a caught native backstop
                // throw still seals the run.
                if faults.stack_fault() {
                    faults.record(Faults::STACK);
                    return true;
                }
                // A refused heap allocation sets the fault in the allocator and
                // asks for this check on the next opcode. Returning true marks
                // the stop uncatchable, same as the stack seal.
                if faults.memory_fault() {
                    faults.record(Faults::MEMORY);
                    return true;
                }
                false
            })))
            .await;
    }

    let context = match AsyncContext::full(&runtime).await {
        Ok(context) => context,
        Err(error) => return Outcome::from_failure(Failure::internal(error.to_string())),
    };

    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
    let watcher = AbortOnDrop(spawn_watcher(
        handle.clone(),
        Arc::clone(&calls),
        Arc::clone(&clock),
        Arc::clone(&flags),
        user.clone(),
        stop_tx,
    ));
    let awaiting_promise = Arc::new(AtomicBool::new(false));

    let namespaces = request.namespaces.clone();
    let installed = context
        .async_with({
            let calls = Arc::clone(&calls);
            let clock = Arc::clone(&clock);
            let user = user.clone();
            let flags = Arc::clone(&flags);
            let faults = Arc::clone(&faults);
            let output = Rc::clone(&output);
            let protos = Rc::clone(&protos);
            let handle = handle.clone();
            async move |ctx| {
                install(
                    &ctx,
                    &namespaces,
                    &handle,
                    &calls,
                    &clock,
                    &user,
                    &flags,
                    &faults,
                    &output,
                )?;
                let saved = save_prototypes(&ctx)?;
                *protos.borrow_mut() = Some(saved);
                Ok(())
            }
        })
        .await;
    if let Err(failure) = installed {
        drop(watcher);
        drop(protos);
        drop(context);
        drop(runtime);
        return Outcome::from_failure(failure);
    }
    // Libs are loaded first. The user's stack cap applies to the program, so a
    // tight cap still leaves room to install the runtime's own helpers.
    // QuickJS's native check is only a backstop: it sits `stack_bytes + headroom`
    // deep so the uncatchable stack watch (armed at `stack_bytes`) always seals
    // first. The native check throws a plain, catchable RangeError.
    runtime
        .set_max_stack_size(native_stack_bytes(request.limits.stack_bytes))
        .await;

    let js_clock = Arc::clone(&clock);
    let js_user = user.clone();
    let js_flags = Arc::clone(&flags);
    let js_faults = Arc::clone(&faults);
    let js_awaiting = Arc::clone(&awaiting_promise);
    let js_output = Rc::clone(&output);
    let js_protos = Rc::clone(&protos);
    let end = {
        let _enter = handle.enter();
        let run_fut = context.async_with(async move |ctx| {
            let execution = run_program(
                ctx.clone(),
                source,
                output_limit,
                stack_bytes,
                &js_faults,
                &js_flags,
                &js_clock,
                &js_user,
                &js_protos,
                &js_awaiting,
            );
            settle(
                select(Box::pin(execution), Box::pin(stop_rx)).await,
                &js_output,
                &js_flags,
                &js_clock,
                &js_user,
                output_limit,
            )
        });
        let deadlock_fut = monitor_deadlock(&runtime, &calls, &awaiting_promise, &user);
        match select(Box::pin(run_fut), Box::pin(deadlock_fut)).await {
            Either::Left((end, _)) => end,
            Either::Right(((), _)) => ProgramEnd::Failure(Failure::exception(
                "run_code aborted: unresolved Promise deadlock (no timers or pending tools.* calls remain to settle it)",
                None,
            )),
        }
    };
    // A host call returns a promise before its Rust future is polled. Drain
    // every queued job (budget, cancellation, and the output cap still apply)
    // so a call behind a long microtask chain is submitted before we seal.
    let drained = drive_queued(
        &runtime,
        &clock,
        &user,
        &flags,
        &faults,
        &protos,
        output_limit,
    )
    .await;
    let end = reconcile_drain(end, drained, &faults);
    let pending = calls.seal(grace);
    if matches!(end, ProgramEnd::Success) && pending > 0 {
        let note = if pending == 1 {
            "1 host call was still running when the program finished and has been cancelled"
                .to_string()
        } else {
            format!(
                "{pending} host calls were still running when the program finished and have been cancelled"
            )
        };
        faults.warn(note);
    }
    // Final seal: the latch is set only by `note_stack` when the real stack
    // pointer crossed the watch limit (never by a message). A program that
    // caught the overflow and finished without reaching another interrupt
    // point is still a stack failure, not a success or plain exception.
    let end = seal_latched_stack(end, &faults);
    let end = if faults.contract_latched() {
        ProgramEnd::Failure(contract_failure(&faults))
    } else {
        end
    };
    {
        let state = rejections.lock().expect("rejection lock");
        if state.count > 0 {
            let first = state.first.as_deref().unwrap_or("rejection");
            let note = format!("unhandled promise rejection ({}): {}", state.count, first);
            faults.warn(note);
        }
    }
    faults.disarm();
    drop(watcher);
    drop(protos);
    drop(context);
    drop(runtime);

    let end = match end {
        ProgramEnd::Success => EndKind::Success,
        ProgramEnd::CancelledAfterFinish => EndKind::CancelledAfterFinish,
        ProgramEnd::Failure(failure) => EndKind::Failure(failure),
    };
    let entries = output.borrow().entries().to_vec();
    let dropped_undefined = output.borrow().dropped_undefined().clone();
    let warnings = faults.warnings();
    let field_miss_warnings = faults.field_miss_warnings();
    let calls = calls.snapshot();
    let duration_ms = clock.wall_elapsed().as_millis() as u64;
    match end {
        EndKind::Success => Outcome {
            entries,
            failure: None,
            warnings,
            field_miss_warnings,
            calls,
            duration_ms,
            dropped_undefined,
        },
        EndKind::CancelledAfterFinish => Outcome {
            entries,
            failure: Some(Failure::cancelled()),
            warnings,
            field_miss_warnings,
            calls,
            duration_ms,
            dropped_undefined,
        },
        EndKind::Failure(failure) => Outcome {
            entries,
            failure: Some(failure),
            warnings,
            field_miss_warnings,
            calls,
            duration_ms,
            dropped_undefined,
        },
    }
}

/// Poll queued jobs until every host future has either started or parked.
///
/// This does not wait for host calls to finish. A parked oneshot wait returns
/// no progress and the loop stops. `Some` is an engine stop (budget, cancel,
/// output, memory, stack) or the explicit drain ceiling — never a success that
/// left jobs behind.
async fn drive_queued(
    runtime: &AsyncRuntime,
    clock: &BudgetClock,
    user: &CancellationToken,
    flags: &Flags,
    faults: &Faults,
    protos: &RefCell<Option<Protos>>,
    output_limit: usize,
) -> Option<Failure> {
    let mut steps = 0usize;
    loop {
        if let Some(failure) = engine_stop(user, flags, clock, faults, output_limit) {
            return Some(failure);
        }
        if steps >= MAX_DRAIN_JOBS {
            return Some(Failure::internal("pending job limit exceeded"));
        }
        match runtime.execute_pending_job().await {
            Ok(true) => steps += 1,
            Ok(false) => return None,
            Err(error) => {
                steps += 1;
                let failure = error
                    .0
                    .with(|ctx| {
                        let value = ctx.catch();
                        classify_value(
                            &ctx,
                            &value,
                            false,
                            output_limit,
                            faults,
                            flags,
                            clock,
                            user,
                            protos,
                            0,
                        )
                    })
                    .await;
                if let ProgramEnd::Failure(failure) = failure
                    && stops_the_run(failure.kind)
                {
                    return Some(failure);
                }
            }
        }
    }
}

/// A program that already finished keeps its inspected output when the drain
/// then stops for budget or an internal fault. User cancel keeps the output
/// and records cancellation. Any other drain failure replaces the success.
fn reconcile_drain(end: ProgramEnd, drained: Option<Failure>, faults: &Faults) -> ProgramEnd {
    match (end, drained) {
        (ProgramEnd::Success, Some(failure)) => match failure.kind {
            FailureKind::Cancelled => ProgramEnd::CancelledAfterFinish,
            FailureKind::Timeout | FailureKind::Internal => {
                let note = match failure.kind {
                    FailureKind::Timeout => {
                        "host calls were still pending when the program finished; they were stopped"
                    }
                    _ => "host drain stopped after the program finished",
                };
                faults.warn(note.to_string());
                ProgramEnd::Success
            }
            _ => ProgramEnd::Failure(failure),
        },
        (end, _) => end,
    }
}

fn engine_stop(
    user: &CancellationToken,
    flags: &Flags,
    clock: &BudgetClock,
    faults: &Faults,
    output_limit: usize,
) -> Option<Failure> {
    if user.is_cancelled() {
        faults.record(Faults::CANCEL);
        return Some(Failure::cancelled());
    }
    if flags.output.load(Ordering::Relaxed) {
        faults.record(Faults::OUTPUT);
        return Some(Failure::output(output_limit));
    }
    if clock.exhausted() {
        faults.record(Faults::TIMEOUT);
        return Some(timeout_failure(clock));
    }
    None
}

fn timeout_failure(clock: &BudgetClock) -> Failure {
    if clock.wall_exhausted() {
        Failure::wall_timeout()
    } else {
        Failure::timeout()
    }
}

fn stops_the_run(kind: FailureKind) -> bool {
    matches!(
        kind,
        FailureKind::Timeout
            | FailureKind::Cancelled
            | FailureKind::ResourceLimit
            | FailureKind::OutputLimit
            | FailureKind::Internal
    )
}

fn spawn_watcher(
    handle: Handle,
    calls: Arc<Ledger>,
    clock: Arc<BudgetClock>,
    flags: Arc<Flags>,
    user: CancellationToken,
    stop_tx: tokio::sync::oneshot::Sender<Stop>,
) -> tokio::task::JoinHandle<()> {
    handle.spawn(async move {
        let mut stop_tx = Some(stop_tx);
        loop {
            let stop = if user.is_cancelled() {
                Some(Stop::Cancel)
            } else if flags.output.load(Ordering::Relaxed) {
                Some(Stop::Output)
            } else if clock.exhausted() {
                Some(if clock.wall_exhausted() {
                    Stop::WallTimeout
                } else {
                    Stop::Timeout
                })
            } else {
                None
            };
            if let Some(stop) = stop {
                calls.cancel_open();
                if let Some(tx) = stop_tx.take() {
                    let _ = tx.send(stop);
                }
                return;
            }
            let slice = clock
                .remaining()
                .clamp(Duration::from_millis(5), Duration::from_millis(20));
            tokio::select! {
                _ = tokio::time::sleep(slice) => {}
                _ = user.cancelled() => {}
            }
        }
    })
}

/// Detect `await new Promise(() => {})` deadlocks in the closed sandbox: once
/// `run_program` suspends on the top-level promise with zero host calls in
/// flight and zero pending QuickJS jobs/spawners across two consecutive probes
/// (~50ms apart), no timer or host callback exists to settle the promise.
async fn monitor_deadlock(
    runtime: &AsyncRuntime,
    calls: &Ledger,
    awaiting_promise: &AtomicBool,
    user: &CancellationToken,
) {
    let mut consecutive_idle = 0_u8;
    loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(25)) => {}
            _ = user.cancelled() => {
                // Let `run_fut` observe cancellation via `spawn_watcher` instead
                // of reporting a deadlock during cancellation.
                futures_util::future::pending::<()>().await;
                return;
            }
        }
        if !awaiting_promise.load(Ordering::Acquire) || calls.in_flight() > 0 {
            consecutive_idle = 0;
            continue;
        }
        if runtime.is_job_pending().await {
            consecutive_idle = 0;
            continue;
        }
        if !awaiting_promise.load(Ordering::Acquire) || calls.in_flight() > 0 {
            consecutive_idle = 0;
            continue;
        }
        consecutive_idle = consecutive_idle.saturating_add(1);
        if consecutive_idle >= 2 {
            return;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn settle<Left, Right>(
    raced: Either<
        (ProgramEnd, Left),
        (Result<Stop, tokio::sync::oneshot::error::RecvError>, Right),
    >,
    output: &RefCell<OutputLedger>,
    flags: &Flags,
    clock: &BudgetClock,
    user: &CancellationToken,
    output_limit: usize,
) -> ProgramEnd {
    let end = match raced {
        Either::Left((end, _)) => end,
        Either::Right((Ok(Stop::Cancel), _)) => ProgramEnd::Failure(Failure::cancelled()),
        Either::Right((Ok(Stop::Timeout), _)) => ProgramEnd::Failure(Failure::timeout()),
        Either::Right((Ok(Stop::WallTimeout), _)) => ProgramEnd::Failure(Failure::wall_timeout()),
        Either::Right((Ok(Stop::Output), _)) => ProgramEnd::Failure(Failure::output(output_limit)),
        Either::Right((Err(_), _)) => {
            ProgramEnd::Failure(Failure::internal("run watcher stopped"))
        }
    };
    if let ProgramEnd::Success = end {
        // The program already finished. Budget expiry must not rewrite that
        // into a timeout. Only a user cancel keeps the entries and records failure.
        if user.is_cancelled() {
            return ProgramEnd::CancelledAfterFinish;
        }
        return ProgramEnd::Success;
    }
    if output.borrow().tripped() || flags.output.load(Ordering::Relaxed) {
        return ProgramEnd::Failure(Failure::output(output_limit));
    }
    if user.is_cancelled() {
        return ProgramEnd::Failure(Failure::cancelled());
    }
    let _ = clock;
    end
}

struct Shared {
    handle: Handle,
    calls: Arc<Ledger>,
    clock: Arc<BudgetClock>,
    user: CancellationToken,
    flags: Arc<Flags>,
    faults: Arc<Faults>,
}

#[allow(clippy::too_many_arguments)]
fn install(
    ctx: &Ctx<'_>,
    namespaces: &[super::Namespace],
    handle: &Handle,
    calls: &Arc<Ledger>,
    clock: &Arc<BudgetClock>,
    user: &CancellationToken,
    flags: &Arc<Flags>,
    faults: &Arc<Faults>,
    output: &Rc<RefCell<OutputLedger>>,
) -> Result<(), Failure> {
    install_inspect(ctx, output, flags, faults)?;
    let shared = Shared {
        handle: handle.clone(),
        calls: Arc::clone(calls),
        clock: Arc::clone(clock),
        user: user.clone(),
        flags: Arc::clone(flags),
        faults: Arc::clone(faults),
    };
    for namespace in namespaces {
        install_namespace(ctx, namespace, &shared)?;
    }
    hide_blocking_intrinsics(ctx)?;
    install_encoding_globals(ctx)
}

fn install_inspect<'js>(
    ctx: &Ctx<'js>,
    output: &Rc<RefCell<OutputLedger>>,
    flags: &Arc<Flags>,
    faults: &Arc<Faults>,
) -> Result<(), Failure> {
    let output = Rc::clone(output);
    let flags = Arc::clone(flags);
    let faults = Arc::clone(faults);
    let function = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, args: Rest<Value<'js>>| -> rquickjs::Result<()> {
            if args.0.is_empty() {
                return Ok(());
            }
            let mut values = Vec::with_capacity(args.0.len());
            let mut dropped = boundary::DroppedUndefined::default();
            for value in &args.0 {
                match boundary::from_js_inspect(&ctx, value, &mut dropped) {
                    Ok(json) => values.push(json),
                    Err(thrown) => {
                        return Err(boundary::throw_message(&ctx, &thrown.message));
                    }
                }
            }
            let mut ledger = output.borrow_mut();
            ledger.merge_dropped_undefined(dropped);
            let accepted = ledger.push_values(values);
            if !accepted {
                flags.output.store(true, Ordering::Release);
                faults.record(Faults::OUTPUT);
                return Err(boundary::uncatchable(&ctx, "output limit"));
            }
            Ok(())
        },
    )
    .and_then(|function| function.with_name("inspect"))
    .map_err(|error| Failure::internal(error.to_string()))?;
    define_const(ctx, "inspect", function)
}

fn install_namespace(
    ctx: &Ctx<'_>,
    namespace: &super::Namespace,
    shared: &Shared,
) -> Result<(), Failure> {
    let object = Object::new(ctx.clone()).map_err(|error| Failure::internal(error.to_string()))?;
    let fail = contract_fail_native(ctx, &shared.faults)?;
    let warn = contract_warn_native(ctx, &shared.faults)?;
    for binding in &namespace.functions {
        install_binding(ctx, &object, namespace, binding, shared, &warn)?;
    }
    let value = unknown_tool_proxy(ctx, object, &namespace.name, &fail)?;
    define_const(ctx, &namespace.name, value)
}

/// Contract failure native hook shared by namespace and result proxies.
/// Reading an unknown tool member fails immediately at property access.
fn contract_fail_native<'js>(
    ctx: &Ctx<'js>,
    faults: &Arc<Faults>,
) -> Result<Function<'js>, Failure> {
    let faults = Arc::clone(faults);
    Function::new(
        ctx.clone(),
        move |ctx: Ctx<'_>, code: String, name: String, message: String| -> rquickjs::Result<()> {
            // seq 0: no call was dispatched, so there is nothing to point at.
            Err(contract_fail(&ctx, &faults, &code, &name, 0, &message))
        },
    )
    .map_err(|error| Failure::internal(error.to_string()))
}

/// The surviving side of the contract channel: a wrong field name is reported
/// at the end, and the program reads `undefined` and keeps going.
fn contract_warn_native<'js>(
    ctx: &Ctx<'js>,
    faults: &Arc<Faults>,
) -> Result<Function<'js>, Failure> {
    let faults = Arc::clone(faults);
    Function::new(
        ctx.clone(),
        move |_ctx: Ctx<'_>, _code: String, _name: String, message: String| {
            faults.warn_field_miss(message);
        },
    )
    .map_err(|error| Failure::internal(error.to_string()))
}

/// Wraps one tool call so its resolved value is read through the contract.
///
/// Top level only. A property the tool's output schema does not declare is
/// reported once, above the output, naming that tool's real field list, and the
/// read yields `undefined`; a failed result (`ok === false`) is checked
/// against the failure envelope the same way, naming the real reason and
/// message. The program keeps going: a wrong field name is not a reason to
/// throw away its work.
fn wrap_result_proxy<'js>(
    ctx: &Ctx<'js>,
    function: Function<'js>,
    contract: &super::BindingContract,
    name: &str,
    warn: &Function<'js>,
) -> Result<Function<'js>, Failure> {
    const FACTORY: &str = r#"
        (fn, fields, name, warn) => {
            const blocked = new Set([
                "then", "toJSON", "toString", "valueOf", "inspect", "constructor"
            ]);
            return function (...args) {
                return fn(...args).then((value) => {
                    if (value === null || typeof value !== "object" || Array.isArray(value)) {
                        return value;
                    }
                    return new Proxy(value, {
                        get(target, property, receiver) {
                            if (typeof property === "symbol" || blocked.has(property)) {
                                return Reflect.get(target, property, receiver);
                            }
                            if (property === "media" && Object.prototype.hasOwnProperty.call(target, property)) {
                                return Reflect.get(target, property, receiver);
                            }
                            if (fields.indexOf(property) >= 0) {
                                return Reflect.get(target, property, receiver);
                            }
                            warn(
                                "not_found",
                                name,
                                "'" + name + "' result has no field '" + property +
                                    "'. fields: " + fields.join(", ")
                            );
                            return undefined;
                        }
                    });
                });
            };
        }
    "#;
    let factory = ctx
        .eval::<Function<'js>, _>(FACTORY)
        .map_err(|error| Failure::internal(error.to_string()))?;
    let fields = js_field_list(ctx, contract.fields.as_ref())?;
    factory
        .call::<_, Function<'js>>((function, fields, name, warn.clone()))
        .map_err(|error| Failure::internal(error.to_string()))
}

fn js_field_list<'js>(ctx: &Ctx<'js>, fields: &[String]) -> Result<Value<'js>, Failure> {
    let list = serde_json::Value::Array(
        fields
            .iter()
            .map(|field| serde_json::Value::String(field.clone()))
            .collect(),
    );
    boundary::to_js(ctx, Json::new(list)).map_err(Failure::internal)
}

fn unknown_tool_proxy<'js>(
    ctx: &Ctx<'js>,
    target: Object<'js>,
    namespace: &str,
    fail: &Function<'js>,
) -> Result<Value<'js>, Failure> {
    const FACTORY: &str = r#"
        (target, fail, root) => {
            const blocked = new Set([
                "then", "toJSON", "toString", "valueOf", "inspect", "constructor"
            ]);
            const cache = new Map();
            const isSuite = (value) =>
                value !== null && typeof value === "object" && !Array.isArray(value);
            const wrap = (value, path) => {
                if (!isSuite(value)) {
                    return value;
                }
                const hit = cache.get(value);
                if (hit !== undefined) {
                    return hit;
                }
                const proxy = new Proxy(value, {
                    get(suite, property, receiver) {
                        if (typeof property === "symbol" || blocked.has(property)) {
                            return Reflect.get(suite, property, receiver);
                        }
                        if (property in suite) {
                            return Reflect.get(suite, property, receiver);
                        }
                        const known = Object.keys(suite).sort();
                        fail(
                            "not_found",
                            path + property,
                            "tool '" + path + property + "' not found. available: " +
                                (known.length > 0 ? known.join(", ") : "(none)")
                        );
                    },
                    has(suite, property) {
                        return Reflect.has(suite, property);
                    }
                });
                cache.set(value, proxy);
                // Nested suites become proxies in place, so `get` always returns
                // the exact value the target holds (a proxy invariant) and
                // `tools.file === tools.file` holds without special casing.
                for (const key of Object.keys(value)) {
                    if (isSuite(value[key])) {
                        value[key] = wrap(value[key], path + key + ".");
                    }
                }
                return proxy;
            };
            return wrap(target, root + ".");
        }
    "#;
    let factory = ctx
        .eval::<Function<'js>, _>(FACTORY)
        .map_err(|error| Failure::internal(error.to_string()))?;
    factory
        .call::<_, Value<'js>>((target, fail.clone(), namespace))
        .map_err(|error| Failure::internal(error.to_string()))
}

/// A dotted binding name nests under the namespace: `suite.member` becomes
/// `tools.suite.member`. Custom code suites always use that shape, even for a
/// single member, so a custom suite never collapses into a bare `tools.member`.
fn install_binding<'js>(
    ctx: &Ctx<'js>,
    root: &Object<'js>,
    namespace: &super::Namespace,
    binding: &super::HostBinding,
    shared: &Shared,
    warn: &Function<'js>,
) -> Result<(), Failure> {
    let mut target = root.clone();
    let mut parts = binding.name.split('.').peekable();
    while let Some(part) = parts.next() {
        if part.is_empty() {
            return Err(Failure::internal(format!(
                "invalid tool binding '{}'",
                binding.name
            )));
        }
        if parts.peek().is_none() {
            let function = bind_host(
                ctx,
                binding.function.clone(),
                shared,
                namespace.name.clone(),
                binding.name.clone(),
            )?;
            let function = match binding.contract.as_deref() {
                Some(contract) => wrap_result_proxy(
                    ctx,
                    function,
                    contract,
                    &format!("{}.{}", namespace.name, binding.name),
                    warn,
                )?,
                None => function,
            };
            target
                .set(part, function)
                .map_err(|error| Failure::internal(error.to_string()))?;
            return Ok(());
        }
        let existing = target
            .get::<_, Value<'_>>(part)
            .map_err(|error| Failure::internal(error.to_string()))?;
        let next = if existing.is_undefined() {
            let object =
                Object::new(ctx.clone()).map_err(|error| Failure::internal(error.to_string()))?;
            target
                .set(part, object.clone())
                .map_err(|error| Failure::internal(error.to_string()))?;
            object
        } else if let Some(object) = existing.as_object() {
            object.clone()
        } else {
            return Err(Failure::internal(format!(
                "tool binding '{}' conflicts with an existing member '{}'",
                binding.name, part
            )));
        };
        target = next;
    }
    Ok(())
}

fn bind_host<'js>(
    ctx: &Ctx<'js>,
    host: HostFn,
    shared: &Shared,
    namespace: String,
    name: String,
) -> Result<Function<'js>, Failure> {
    let handle = shared.handle.clone();
    let calls = Arc::clone(&shared.calls);
    let clock = Arc::clone(&shared.clock);
    let user = shared.user.clone();
    let flags = Arc::clone(&shared.flags);
    let faults = Arc::clone(&shared.faults);
    let js_name = name
        .rsplit_once('.')
        .map_or(name.as_str(), |(_, member)| member)
        .to_string();
    Function::new(
        ctx.clone(),
        Async(move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
            call_host(
                ctx,
                args,
                host.clone(),
                handle.clone(),
                Arc::clone(&calls),
                Arc::clone(&clock),
                user.clone(),
                Arc::clone(&flags),
                Arc::clone(&faults),
                namespace.clone(),
                name.clone(),
            )
        }),
    )
    .and_then(|function| function.with_name(js_name.as_str()))
    .map_err(|error| Failure::internal(error.to_string()))
}

#[allow(clippy::too_many_arguments)]
async fn call_host<'js>(
    ctx: Ctx<'js>,
    args: Rest<Value<'js>>,
    host: HostFn,
    handle: Handle,
    calls: Arc<Ledger>,
    clock: Arc<BudgetClock>,
    user: CancellationToken,
    flags: Arc<Flags>,
    faults: Arc<Faults>,
    namespace: String,
    name: String,
) -> rquickjs::Result<Value<'js>> {
    invoke(
        ctx, args.0, host, handle, calls, clock, user, flags, faults, namespace, name,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn invoke<'js>(
    ctx: Ctx<'js>,
    args: Vec<Value<'js>>,
    host: HostFn,
    handle: Handle,
    calls: Arc<Ledger>,
    clock: Arc<BudgetClock>,
    user: CancellationToken,
    flags: Arc<Flags>,
    faults: Arc<Faults>,
    namespace: String,
    name: String,
) -> rquickjs::Result<Value<'js>> {
    let json_args = match args.as_slice() {
        [] => Json::new(serde_json::Value::Null),
        [one] => match boundary::from_js_with(
            one,
            boundary::UndefinedPolicy::Strip,
            boundary::NonFinitePolicy::Reject,
        ) {
            Ok(json) => json,
            Err(BoundaryError::Illegal(message)) => {
                return Err(boundary::throw_type(&ctx, &message));
            }
            Err(BoundaryError::Thrown(thrown)) => {
                return Err(boundary::throw_message(&ctx, &thrown.message));
            }
        },
        many => {
            // Extra arguments stay generic: the host receives one JSON array,
            // in call order. A single argument is still that value alone.
            let mut items = Vec::with_capacity(many.len());
            for arg in many {
                items.push(
                    match boundary::from_js_with(
                        arg,
                        boundary::UndefinedPolicy::Strip,
                        boundary::NonFinitePolicy::Reject,
                    ) {
                        Ok(json) => json,
                        Err(BoundaryError::Illegal(message)) => {
                            return Err(boundary::throw_type(&ctx, &message));
                        }
                        Err(BoundaryError::Thrown(thrown)) => {
                            return Err(boundary::throw_message(&ctx, &thrown.message));
                        }
                    },
                );
            }
            Json::from_array(items)
        }
    };

    // Seal the run: once the contract has been violated, nothing else runs.
    if faults.contract_latched() {
        return Err(boundary::uncatchable(&ctx, "stopped"));
    }
    let Some(ticket) = calls.begin(&namespace, &name, clock.wall_elapsed()) else {
        return Err(boundary::throw_type(&ctx, "in-flight call limit exceeded"));
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    let token = ticket.token.clone();
    let pause = BudgetClock::handle(&clock);
    let finish_calls = Arc::clone(&calls);
    let finish_clock = Arc::clone(&clock);
    let idx = ticket.idx;
    let seq = ticket.seq;
    let remaining = clock.remaining();
    handle.spawn(async move {
        let info = super::CallInfo {
            seq: ticket.seq,
            remaining,
        };
        let result = AssertUnwindSafe(host.call(json_args, token, pause, info))
            .catch_unwind()
            .await;
        let mapped = match result {
            Ok(Ok(value)) => Ok(Json::new(value)),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(super::HostError::new("host function panicked")),
        };
        finish_calls.finish(idx, finish_clock.wall_elapsed());
        let _ = tx.send(mapped);
    });

    let received = rx.await;
    if user.is_cancelled() {
        faults.record(Faults::CANCEL);
        return Err(boundary::uncatchable(&ctx, "stopped"));
    }
    if flags.output.load(Ordering::Relaxed) {
        faults.record(Faults::OUTPUT);
        return Err(boundary::uncatchable(&ctx, "stopped"));
    }
    if clock.exhausted() {
        faults.record(Faults::TIMEOUT);
        return Err(boundary::uncatchable(&ctx, "stopped"));
    }
    match received {
        Ok(Ok(value)) => match boundary::to_js(&ctx, value) {
            Ok(js) => Ok(js),
            Err(message) => Err(boundary::throw_type(&ctx, &message)),
        },
        Ok(Err(error)) => Err(raise_host_error(&ctx, &faults, error, &name, seq)),
        Err(_) => Err(boundary::throw_message(
            &ctx,
            "host call ended without a result",
        )),
    }
}

fn raise_host_error(
    ctx: &Ctx<'_>,
    faults: &Faults,
    error: super::HostError,
    tool: &str,
    seq: u64,
) -> Error {
    match error.kind {
        super::HostErrorKind::Type => boundary::throw_type(ctx, &error.message),
        super::HostErrorKind::Error => boundary::throw_message(ctx, &error.message),
        super::HostErrorKind::Contract { code, tool } => {
            contract_fail(ctx, faults, &code, &tool, seq, &error.message)
        }
        super::HostErrorKind::Tool {
            code,
            details,
            retryable,
        } => throw_tool_error(
            ctx,
            &error.message,
            &code,
            details.as_ref(),
            retryable,
            tool,
            seq,
            false,
        ),
    }
}

/// The one form of "this call does not hold" that ends the run.
///
/// Rust sites raise it through `HostError::contract`; both sides end up here,
/// so there is a single place that records the fault and a single throw.
fn contract_fail(
    ctx: &Ctx<'_>,
    faults: &Faults,
    code: &str,
    tool: &str,
    seq: u64,
    message: &str,
) -> Error {
    faults.try_contract(ContractFault {
        code: code.to_string(),
        tool: tool.to_string(),
        seq,
        message: message.to_string(),
    });
    throw_tool_error(ctx, message, code, None, false, tool, seq, true)
}

/// The terminal failure for a run that hit a contract violation.
fn contract_failure(faults: &Faults) -> Failure {
    match faults.contract_fault() {
        Some(fault) => {
            let mut failure = Failure::exception(fault.message, None);
            failure.tool_error = Some(super::ToolErrorInfo {
                code: fault.code,
                tool: fault.tool,
                seq: fault.seq,
                details: None,
            });
            failure
        }
        None => Failure::internal("contract failure"),
    }
}

fn throw_tool_error(
    ctx: &Ctx<'_>,
    message: &str,
    code: &str,
    details: Option<&serde_json::Value>,
    retryable: bool,
    tool: &str,
    seq: u64,
    uncatchable: bool,
) -> Error {
    const FACTORY: &str = r#"
        (function (message, code, details, retryable, tool, seq) {
            const error = new Error(message);
            const define = (key, value) => Object.defineProperty(error, key, {
                value: value,
                writable: false,
                enumerable: true,
                configurable: false
            });
            define("code", code);
            define("tool", tool);
            define("seq", seq);
            define("__litecode_host_call__", true);
            if (details !== undefined && details !== null) define("details", details);
            if (retryable === true) define("retryable", true);
            return error;
        })
    "#;
    let factory = match ctx.eval::<Function<'_>, _>(FACTORY) {
        Ok(factory) => factory,
        Err(error) => return error,
    };
    let details = match details {
        Some(value) => match boundary::to_js(ctx, Json::new(value.clone())) {
            Ok(js) => js,
            Err(message) => return boundary::throw_type(ctx, &message),
        },
        None => Value::new_undefined(ctx.clone()),
    };
    match factory.call::<_, Object<'_>>((message, code, details, retryable, tool, seq as f64)) {
        Ok(error) => match Exception::from_object(error) {
            Some(exception) => {
                if uncatchable {
                    boundary::mark_uncatchable(ctx, exception.as_value());
                }
                exception.throw()
            }
            None => boundary::throw_message(ctx, message),
        },
        Err(error) => error,
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_program(
    ctx: Ctx<'_>,
    source: String,
    output_limit: usize,
    stack_bytes: usize,
    faults: &Faults,
    flags: &Flags,
    clock: &BudgetClock,
    user: &CancellationToken,
    protos: &RefCell<Option<Protos>>,
    awaiting_promise: &AtomicBool,
) -> ProgramEnd {
    if let Err(failure) = arm_stack_watch(&ctx, faults, stack_bytes) {
        return ProgramEnd::Failure(failure);
    }
    let source_lines = source.lines().count() as u32;
    let wrapped = format!("(async () => {{\n{source}\n}})()\n");
    let mut options = EvalOptions::default();
    options.strict = false;
    options.filename = Some("program.js".into());
    let promise = match ctx.eval_with_options::<Promise, _>(wrapped, options) {
        Ok(promise) => promise,
        Err(error) => {
            return classify(
                &ctx,
                error,
                true,
                output_limit,
                faults,
                flags,
                clock,
                user,
                protos,
                source_lines,
            );
        }
    };
    // Mark only the outer async wrapper promise as observed so a failure of the
    // main program (already reported via `into_future` below) never also logs
    // a duplicate "[warn] unhandled promise rejection" for the wrapper itself.
    if let Ok(mark) = ctx.eval::<Function<'_>, _>("(p) => { p.catch(() => {}); }") {
        let _ = mark.call::<_, ()>((promise.clone(),));
    }
    struct AwaitGuard<'a>(&'a AtomicBool);
    impl Drop for AwaitGuard<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    awaiting_promise.store(true, Ordering::Release);
    let _await_guard = AwaitGuard(awaiting_promise);
    let awaited = promise.into_future::<Value<'_>>().await;
    drop(_await_guard);
    let end = match awaited {
        Ok(_value) => {
            // The stack watch may be disarmed, so the allocator cannot poke
            // the interrupt counter. A caught allocation failure still leaves
            // the fault set; that must not resolve as success.
            if faults.memory_fault() {
                return ProgramEnd::Failure(Failure::resource(
                    ResourceKind::Memory,
                    "out of memory",
                    None,
                ));
            }
            ProgramEnd::Success
        }
        Err(error) => classify(
            &ctx,
            error,
            false,
            output_limit,
            faults,
            flags,
            clock,
            user,
            protos,
            source_lines,
        ),
    };
    // A contract failure is terminal even when some path still delivered a value.
    if faults.contract_latched() {
        return ProgramEnd::Failure(contract_failure(faults));
    }
    end
}

#[allow(clippy::too_many_arguments)]
fn classify(
    ctx: &Ctx<'_>,
    error: Error,
    from_eval: bool,
    output_limit: usize,
    faults: &Faults,
    flags: &Flags,
    clock: &BudgetClock,
    user: &CancellationToken,
    protos: &RefCell<Option<Protos>>,
    source_lines: u32,
) -> ProgramEnd {
    match error {
        Error::Exception => {
            let value = ctx.catch();
            classify_value(
                ctx,
                &value,
                from_eval,
                output_limit,
                faults,
                flags,
                clock,
                user,
                protos,
                source_lines,
            )
        }
        Error::Allocation => ProgramEnd::Failure(Failure::resource(
            ResourceKind::Memory,
            "out of memory",
            None,
        )),
        other => ProgramEnd::Failure(Failure::internal(other.to_string())),
    }
}

#[allow(clippy::too_many_arguments)]
fn classify_value<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    from_eval: bool,
    output_limit: usize,
    faults: &Faults,
    flags: &Flags,
    clock: &BudgetClock,
    user: &CancellationToken,
    protos: &RefCell<Option<Protos>>,
    source_lines: u32,
) -> ProgramEnd {
    // A contract failure is terminal and carries its own text. Check it before
    // the generic uncatchable stop, which has no message to give.
    if faults.contract_latched() {
        return ProgramEnd::Failure(contract_failure(faults));
    }
    if value.is_uncatchable_error() {
        let failure = match faults.interrupt() {
            Faults::CANCEL => Failure::cancelled(),
            Faults::OUTPUT => Failure::output(output_limit),
            Faults::TIMEOUT => timeout_failure(clock),
            Faults::STACK => Failure::resource(ResourceKind::Stack, "stack overflow", None),
            Faults::MEMORY => Failure::resource(ResourceKind::Memory, "out of memory", None),
            _ if user.is_cancelled() => Failure::cancelled(),
            _ if flags.output.load(Ordering::Relaxed) => Failure::output(output_limit),
            _ if clock.exhausted() => timeout_failure(clock),
            _ => Failure::internal("uncatchable stop"),
        };
        return ProgramEnd::Failure(failure);
    }

    let thrown = boundary::describe(value);
    let saved = protos.borrow();
    if faults.memory_fault()
        && (value.is_null()
            || value.is_undefined()
            || saved
                .as_ref()
                .is_some_and(|protos| proto_is(ctx, value, &protos.internal)))
    {
        let message = if value.is_null() || value.is_undefined() {
            "out of memory".to_string()
        } else {
            thrown.message
        };
        return ProgramEnd::Failure(Failure::resource(
            ResourceKind::Memory,
            message,
            thrown.stack,
        ));
    }
    if saved
        .as_ref()
        .is_some_and(|protos| proto_is(ctx, value, &protos.range))
        && faults.stack_fault()
    {
        return ProgramEnd::Failure(Failure::resource(
            ResourceKind::Stack,
            thrown.message,
            thrown.stack,
        ));
    }
    if from_eval
        && saved
            .as_ref()
            .is_some_and(|protos| proto_is(ctx, value, &protos.syntax))
    {
        return ProgramEnd::Failure(Failure::syntax(thrown.message, thrown.stack, source_lines));
    }
    if let Some(info) = tool_error_info(ctx, value) {
        let mut failure = Failure::exception(thrown.message, thrown.stack);
        failure.tool_error = Some(info);
        return ProgramEnd::Failure(failure.locate_runtime(source_lines));
    }
    if saved
        .as_ref()
        .is_some_and(|protos| proto_is(ctx, value, &protos.type_error))
    {
        let mut failure = Failure::exception(thrown.message, thrown.stack);
        failure.uncaught_type_error = true;
        return ProgramEnd::Failure(failure.locate_runtime(source_lines));
    }
    let message = match thrown.message.as_str() {
        "'console' is not defined" | "console is not defined" => {
            "console is not defined — use inspect(value) to emit output".to_string()
        }
        "'setTimeout' is not defined" | "setTimeout is not defined" => {
            "setTimeout is not defined — use await tools.wait({ seconds }) to pause".to_string()
        }
        "'fs' is not defined" | "fs is not defined" => {
            "fs is not defined — use await tools.read / glob / exec for filesystem access".to_string()
        }
        "'libs' is not defined" | "libs is not defined" => {
            "libs is not defined — use standard JavaScript helpers instead".to_string()
        }
        _ => thrown.message,
    };
    ProgramEnd::Failure(Failure::exception(message, thrown.stack).locate_runtime(source_lines))
}

fn tool_error_info<'js>(
    _ctx: &Ctx<'js>,
    value: &Value<'js>,
) -> Option<super::ToolErrorInfo> {
    let object = value.as_object()?;
    if object
        .get::<_, bool>("__litecode_host_call__")
        .ok()
        != Some(true)
    {
        return None;
    }
    let code = object
        .get::<_, String>("code")
        .unwrap_or_else(|_| "internal".into());
    let tool = object.get::<_, String>("tool").unwrap_or_default();
    let seq = object
        .get::<_, f64>("seq")
        .ok()
        .map(|number| number as u64)
        .unwrap_or(0);
    let details = object
        .get::<_, Value<'_>>("details")
        .ok()
        .and_then(|details| {
            if details.is_undefined() || details.is_null() {
                return None;
            }
            boundary::from_js(&details)
                .ok()
                .map(|json| json.into_value())
        });
    Some(super::ToolErrorInfo {
        code,
        tool,
        seq,
        details,
    })
}

fn proto_is<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    expected: &Persistent<Object<'static>>,
) -> bool {
    let Ok(expected) = expected.clone().restore(ctx) else {
        return false;
    };
    value
        .as_object()
        .and_then(|object| object.get_prototype())
        .is_some_and(|proto| proto == expected)
}

/// QuickJS throws a catchable `RangeError` for stack overflow and keeps no flag.
/// Sample the native stack from the interrupt handler. The same call that sees
/// the stack past the limit returns true, and QuickJS marks that interrupt
/// uncatchable, so `try/catch` cannot swallow the seal.
const STACK_NEAR_BYTES: usize = 48 * 1024;
const STACK_POLL_FAR: i32 = 32;
const STACK_POLL_NEAR: i32 = 1;
/// Bytes of `JSContext` that are known to contain `interrupt_counter` on the
/// pinned QuickJS-NG 0.14 layout (64-bit, no NaN boxing).
const CONTEXT_SCAN_BYTES: usize = 576;

/// Turn any end into `ResourceLimit/Stack` once the stack watch latched.
fn seal_latched_stack(end: ProgramEnd, faults: &Faults) -> ProgramEnd {
    if !faults.stack_fault() {
        return end;
    }
    match end {
        ProgramEnd::Failure(failure) if failure.resource == Some(ResourceKind::Stack) => {
            ProgramEnd::Failure(failure)
        }
        ProgramEnd::Failure(failure) => ProgramEnd::Failure(Failure::resource(
            ResourceKind::Stack,
            "stack overflow",
            failure.stack,
        )),
        _ => ProgramEnd::Failure(Failure::resource(
            ResourceKind::Stack,
            "stack overflow",
            None,
        )),
    }
}

fn note_stack(faults: &Faults) {
    let limit = faults.stack_limit.load(Ordering::Relaxed);
    if limit == 0 {
        return;
    }
    let sp = stack_pointer();
    // Latch: the throw unwinds before we classify, and the promise job that
    // delivers it runs at a shallow stack and would otherwise clear the flag.
    if sp < limit {
        faults.stack.store(true, Ordering::Release);
    }
    // Once latched, poll on every check so a program that caught a native
    // backstop RangeError is stopped at its very next interrupt point.
    let latched = faults.stack.load(Ordering::Relaxed);
    let ctx = faults.ctx.load(Ordering::Relaxed);
    let offset = faults.counter_offset.load(Ordering::Relaxed);
    if ctx.is_null() || offset == 0 {
        return;
    }
    let next = if latched || sp.saturating_sub(limit) < STACK_NEAR_BYTES {
        STACK_POLL_NEAR
    } else {
        STACK_POLL_FAR
    };
    unsafe { write_counter(ctx, offset, next) }
}

fn arm_stack_watch(ctx: &Ctx<'_>, faults: &Faults, stack_bytes: usize) -> Result<(), Failure> {
    let stack_bytes = effective_stack_bytes(stack_bytes);
    if stack_bytes == 0 {
        faults.disarm();
        return Ok(());
    }
    let raw = js_context(ctx);
    unsafe {
        rquickjs::qjs::JS_UpdateStackTop(rquickjs::qjs::JS_GetRuntime(raw));
    }
    let base = stack_pointer();
    let limit = base.saturating_sub(stack_bytes);
    if limit == 0 {
        faults.disarm();
        return Ok(());
    }
    faults.stack_limit.store(limit, Ordering::Release);
    faults.ctx.store(raw.cast(), Ordering::Release);
    let Some(offset) = discover_counter_offset(ctx, raw) else {
        faults.disarm();
        return Err(Failure::internal(
            "stack watch could not find the interrupt counter",
        ));
    };
    faults.counter_offset.store(offset, Ordering::Release);
    unsafe { write_counter(raw.cast(), offset, STACK_POLL_NEAR) }
    Ok(())
}

/// Same ceiling as rquickjs: larger values disable the check.
const MAX_SANE_STACK: usize = 1 << 24;
/// Minimum distance between the watch limit and QuickJS's native limit. The
/// watch polls on every call once within [`STACK_NEAR_BYTES`], so a few frames
/// past the watch limit are enough; this leaves a wide margin for big frames
/// (native helpers, regexp, JSON) between two polls.
const STACK_NATIVE_HEADROOM_MIN: usize = 64 * 1024;
/// Thread stack beyond the native QuickJS limit: Rust/tokio frames below the
/// arm point, host glue, and C code QuickJS runs without a stack check.
pub(crate) const JS_THREAD_STACK_SAFETY: usize = 2 * 1024 * 1024;

/// QuickJS native max stack: `stack_bytes + max(64 KiB, stack_bytes / 2)`,
/// capped at the rquickjs ceiling. `0` (or an over-ceiling cap) keeps the
/// request unchanged, matching the disarmed watch.
pub(crate) fn native_stack_bytes(stack_bytes: usize) -> usize {
    let watch = effective_stack_bytes(stack_bytes);
    if watch == 0 {
        return stack_bytes;
    }
    let headroom = (watch / 2).max(STACK_NATIVE_HEADROOM_MIN);
    watch.saturating_add(headroom).min(MAX_SANE_STACK)
}

/// OS stack for the `ptc-js` thread: native limit + safety. `None` keeps the
/// platform default when no native limit is enforced.
pub(crate) fn js_thread_stack_bytes(stack_bytes: usize) -> Option<usize> {
    let native = effective_stack_bytes(native_stack_bytes(stack_bytes));
    (native != 0).then(|| native + JS_THREAD_STACK_SAFETY)
}

fn effective_stack_bytes(limit: usize) -> usize {
    if limit == 0 || limit > MAX_SANE_STACK {
        0
    } else {
        limit
    }
}

fn discover_counter_offset(ctx: &Ctx<'_>, raw: *mut rquickjs::qjs::JSContext) -> Option<usize> {
    // Burn the counter once so the next window starts from a fresh 10000,
    // then see which i32 drops by about one short loop. A wrap (the counter
    // is reloaded to 10000 inside the probe) is counted too.
    eval_discard(ctx, "for (let i = 0; i < 20000; i++);")?;
    let before = snapshot_ints(raw);
    eval_discard(ctx, "for (let i = 0; i < 800; i++);")?;
    let mut found = None;
    for offset in (0..CONTEXT_SCAN_BYTES).step_by(4) {
        let earlier = before[offset / 4];
        let now = unsafe { read_i32(raw.cast(), offset) };
        if !(1..=10_000).contains(&earlier) || !(1..=10_000).contains(&now) {
            continue;
        }
        let consumed = if now < earlier {
            earlier - now
        } else {
            earlier + (10_000 - now)
        };
        if (200..9_000).contains(&consumed) {
            if found.is_some() {
                return None;
            }
            found = Some(offset);
        }
    }
    found
}

fn snapshot_ints(raw: *mut rquickjs::qjs::JSContext) -> Vec<i32> {
    (0..CONTEXT_SCAN_BYTES)
        .step_by(4)
        .map(|offset| unsafe { read_i32(raw.cast(), offset) })
        .collect()
}

fn eval_discard(ctx: &Ctx<'_>, source: &str) -> Option<()> {
    match ctx.eval::<Value<'_>, _>(source) {
        Ok(_) => Some(()),
        Err(Error::Exception) => {
            let _ = ctx.catch();
            None
        }
        Err(_) => None,
    }
}

/// `Ctx` is a `NonNull<JSContext>` plus a zero-sized lifetime marker.
/// rquickjs 0.14 keeps the pointer accessor crate-private.
fn js_context(ctx: &Ctx<'_>) -> *mut rquickjs::qjs::JSContext {
    unsafe { std::ptr::read(std::ptr::from_ref(ctx).cast()) }
}

fn stack_pointer() -> usize {
    let mut slot = 0u8;
    std::hint::black_box(&raw mut slot) as usize
}

unsafe fn read_i32(ctx: *mut c_void, offset: usize) -> i32 {
    unsafe { ctx.cast::<u8>().add(offset).cast::<i32>().read() }
}

unsafe fn write_counter(ctx: *mut c_void, offset: usize, value: i32) {
    unsafe { ctx.cast::<u8>().add(offset).cast::<i32>().write(value) }
}

fn save_prototypes(ctx: &Ctx<'_>) -> Result<Protos, Failure> {
    Ok(Protos {
        internal: Persistent::save(ctx, eval_object(ctx, "InternalError.prototype")?),
        range: Persistent::save(ctx, eval_object(ctx, "RangeError.prototype")?),
        syntax: Persistent::save(ctx, eval_object(ctx, "SyntaxError.prototype")?),
        type_error: Persistent::save(ctx, eval_object(ctx, "TypeError.prototype")?),
    })
}

fn hide_blocking_intrinsics(ctx: &Ctx<'_>) -> Result<(), Failure> {
    const SOURCE: &str = r#"
        (function () {
            for (const name of ["Atomics", "SharedArrayBuffer"]) {
                const desc = Object.getOwnPropertyDescriptor(globalThis, name);
                if (!desc) continue;
                if (desc.configurable) {
                    delete globalThis[name];
                } else if (desc.writable) {
                    globalThis[name] = undefined;
                }
            }
        })()
    "#;
    match ctx.eval::<(), _>(SOURCE) {
        Ok(()) => Ok(()),
        Err(Error::Exception) => Err(Failure::internal(boundary::take_exception(ctx).message)),
        Err(error) => Err(Failure::internal(error.to_string())),
    }
}

fn install_encoding_globals(ctx: &Ctx<'_>) -> Result<(), Failure> {
    const SOURCE: &str = r#"
        (function () {
            const B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            if (typeof globalThis.atob !== "function") {
                Object.defineProperty(globalThis, "atob", {
                    value: function atob(input) {
                        const s = String(input).replace(/[\t\n\f\r ]+/g, "");
                        if (s.length % 4 === 1) throw new TypeError("Invalid base64 string");
                        let out = "", acc = 0, bits = 0;
                        for (let i = 0; i < s.length; i++) {
                            const ch = s[i];
                            if (ch === "=") break;
                            const idx = B64.indexOf(ch);
                            if (idx < 0) throw new TypeError("Invalid base64 character");
                            acc = (acc << 6) | idx;
                            bits += 6;
                            if (bits >= 8) {
                                bits -= 8;
                                out += String.fromCharCode((acc >> bits) & 0xff);
                            }
                        }
                        return out;
                    },
                    writable: true,
                    configurable: true,
                });
            }
            if (typeof globalThis.btoa !== "function") {
                Object.defineProperty(globalThis, "btoa", {
                    value: function btoa(input) {
                        const s = String(input);
                        let out = "";
                        for (let i = 0; i < s.length; i += 3) {
                            const a = s.charCodeAt(i);
                            const b = i + 1 < s.length ? s.charCodeAt(i + 1) : 0;
                            const c = i + 2 < s.length ? s.charCodeAt(i + 2) : 0;
                            if (a > 0xff || b > 0xff || c > 0xff) {
                                throw new TypeError("btoa: character outside Latin1 range");
                            }
                            const n = (a << 16) | (b << 8) | c;
                            out += B64[(n >> 18) & 63] + B64[(n >> 12) & 63];
                            out += i + 1 < s.length ? B64[(n >> 6) & 63] : "=";
                            out += i + 2 < s.length ? B64[n & 63] : "=";
                        }
                        return out;
                    },
                    writable: true,
                    configurable: true,
                });
            }
            if (typeof globalThis.TextEncoder !== "function") {
                class TextEncoder {
                    get encoding() { return "utf-8"; }
                    encode(input = "") {
                        const s = String(input);
                        const bytes = [];
                        for (let i = 0; i < s.length; i++) {
                            let cp = s.charCodeAt(i);
                            if (cp >= 0xd800 && cp <= 0xdbff && i + 1 < s.length) {
                                const lo = s.charCodeAt(i + 1);
                                if (lo >= 0xdc00 && lo <= 0xdfff) {
                                    cp = 0x10000 + ((cp - 0xd800) << 10) + (lo - 0xdc00);
                                    i++;
                                }
                            }
                            if (cp < 0x80) {
                                bytes.push(cp);
                            } else if (cp < 0x800) {
                                bytes.push(0xc0 | (cp >> 6), 0x80 | (cp & 0x3f));
                            } else if (cp < 0x10000) {
                                bytes.push(0xe0 | (cp >> 12), 0x80 | ((cp >> 6) & 0x3f), 0x80 | (cp & 0x3f));
                            } else {
                                bytes.push(
                                    0xf0 | (cp >> 18),
                                    0x80 | ((cp >> 12) & 0x3f),
                                    0x80 | ((cp >> 6) & 0x3f),
                                    0x80 | (cp & 0x3f)
                                );
                            }
                        }
                        return new Uint8Array(bytes);
                    }
                }
                Object.defineProperty(globalThis, "TextEncoder", {
                    value: TextEncoder,
                    writable: true,
                    configurable: true,
                });
            }
            if (typeof globalThis.TextDecoder !== "function") {
                class TextDecoder {
                    constructor(label = "utf-8", options = {}) {
                        const norm = String(label || "utf-8").trim().toLowerCase();
                        if (norm === "utf-8" || norm === "utf8" || norm === "unicode-1-1-utf-8") {
                            this._encoding = "utf-8";
                        } else if (norm === "latin1" || norm === "iso-8859-1" || norm === "ascii" || norm === "us-ascii" || norm === "windows-1252") {
                            this._encoding = "latin1";
                        } else {
                            throw new RangeError(`TextDecoder: unsupported encoding '${label}'`);
                        }
                        this._fatal = Boolean(options && options.fatal);
                        this._ignoreBOM = Boolean(options && options.ignoreBOM);
                    }
                    get encoding() { return this._encoding; }
                    get fatal() { return this._fatal; }
                    get ignoreBOM() { return this._ignoreBOM; }
                    decode(input) {
                        if (input === undefined || input === null) return "";
                        let bytes;
                        if (input instanceof Uint8Array) {
                            bytes = input;
                        } else if (input instanceof ArrayBuffer) {
                            bytes = new Uint8Array(input);
                        } else if (ArrayBuffer.isView(input)) {
                            bytes = new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
                        } else {
                            throw new TypeError("TextDecoder.decode: expected ArrayBuffer or ArrayBufferView");
                        }
                        if (this._encoding === "latin1") {
                            let out = "";
                            for (let i = 0; i < bytes.length; i++) out += String.fromCharCode(bytes[i]);
                            return out;
                        }
                        let i = 0;
                        if (!this._ignoreBOM && bytes.length >= 3 && bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf) {
                            i = 3;
                        }
                        let out = "";
                        const fail = () => {
                            if (this._fatal) throw new TypeError("TextDecoder: invalid UTF-8 byte sequence");
                            out += "\uFFFD";
                        };
                        while (i < bytes.length) {
                            const b0 = bytes[i++];
                            if (b0 < 0x80) {
                                out += String.fromCharCode(b0);
                            } else if ((b0 & 0xe0) === 0xc0) {
                                if (i >= bytes.length) { fail(); break; }
                                const b1 = bytes[i++];
                                if ((b1 & 0xc0) !== 0x80) { i--; fail(); continue; }
                                const cp = ((b0 & 0x1f) << 6) | (b1 & 0x3f);
                                if (cp < 0x80) { fail(); continue; }
                                out += String.fromCharCode(cp);
                            } else if ((b0 & 0xf0) === 0xe0) {
                                if (i + 1 >= bytes.length) { fail(); break; }
                                const b1 = bytes[i++], b2 = bytes[i++];
                                if ((b1 & 0xc0) !== 0x80 || (b2 & 0xc0) !== 0x80) { i -= 2; fail(); continue; }
                                const cp = ((b0 & 0x0f) << 12) | ((b1 & 0x3f) << 6) | (b2 & 0x3f);
                                if (cp < 0x800 || (cp >= 0xd800 && cp <= 0xdfff)) { fail(); continue; }
                                out += String.fromCharCode(cp);
                            } else if ((b0 & 0xf8) === 0xf0) {
                                if (i + 2 >= bytes.length) { fail(); break; }
                                const b1 = bytes[i++], b2 = bytes[i++], b3 = bytes[i++];
                                if ((b1 & 0xc0) !== 0x80 || (b2 & 0xc0) !== 0x80 || (b3 & 0xc0) !== 0x80) { i -= 3; fail(); continue; }
                                const cp = ((b0 & 0x07) << 18) | ((b1 & 0x3f) << 12) | ((b2 & 0x3f) << 6) | (b3 & 0x3f);
                                if (cp < 0x10000 || cp > 0x10ffff) { fail(); continue; }
                                const u = cp - 0x10000;
                                out += String.fromCharCode(0xd800 + (u >> 10), 0xdc00 + (u & 0x3ff));
                            } else {
                                fail();
                            }
                        }
                        return out;
                    }
                }
                Object.defineProperty(globalThis, "TextDecoder", {
                    value: TextDecoder,
                    writable: true,
                    configurable: true,
                });
            }
        })()
    "#;
    match ctx.eval::<(), _>(SOURCE) {
        Ok(()) => Ok(()),
        Err(Error::Exception) => Err(Failure::internal(boundary::take_exception(ctx).message)),
        Err(error) => Err(Failure::internal(error.to_string())),
    }
}

fn eval_object<'js>(ctx: &Ctx<'js>, source: &str) -> Result<Object<'js>, Failure> {
    match ctx.eval::<Object<'_>, _>(source) {
        Ok(object) => Ok(object),
        Err(Error::Exception) => {
            let thrown = boundary::take_exception(ctx);
            Err(Failure::internal(thrown.message))
        }
        Err(error) => Err(Failure::internal(error.to_string())),
    }
}

fn define_const<'js, T>(ctx: &Ctx<'js>, name: &str, value: T) -> Result<(), Failure>
where
    T: IntoJs<'js>,
{
    ctx.globals()
        .set("__litecode_slot", value)
        .map_err(|error| Failure::internal(error.to_string()))?;
    match ctx.eval::<(), _>("Object.freeze(__litecode_slot)") {
        Ok(()) => {}
        Err(Error::Exception) => {
            let thrown = boundary::take_exception(ctx);
            return Err(Failure::internal(thrown.message));
        }
        Err(error) => return Err(Failure::internal(error.to_string())),
    }
    let source = format!(
        "Object.defineProperty(globalThis, '{name}', {{ value: __litecode_slot, writable: false, configurable: false, enumerable: true }}); delete globalThis.__litecode_slot;"
    );
    match ctx.eval::<(), _>(source) {
        Ok(()) => Ok(()),
        Err(Error::Exception) => {
            let thrown = boundary::take_exception(ctx);
            Err(Failure::internal(thrown.message))
        }
        Err(error) => Err(Failure::internal(error.to_string())),
    }
}

#[cfg(test)]
mod settle_tests {
    use super::*;

    #[test]
    fn success_is_not_rewritten_when_the_clock_is_already_exhausted() {
        let clock = BudgetClock::new(Duration::from_millis(1));
        thread::sleep(Duration::from_millis(5));
        assert!(clock.exhausted());
        let output = RefCell::new(OutputLedger::new(1024));
        let flags = Flags {
            output: AtomicBool::new(false),
        };
        let user = CancellationToken::new();
        let end = settle::<(), ()>(
            Either::Left((ProgramEnd::Success, ())),
            &output,
            &flags,
            &clock,
            &user,
            1024,
        );
        assert!(matches!(end, ProgramEnd::Success));
    }

    #[test]
    fn timeout_during_drain_keeps_success_and_warns() {
        let faults = Faults::new();
        let end = reconcile_drain(ProgramEnd::Success, Some(Failure::timeout()), &faults);
        assert!(matches!(end, ProgramEnd::Success));
        assert!(
            faults
                .warnings()
                .iter()
                .any(|text| text.contains("host calls were still pending when the program finished")),
            "{:?}",
            faults.warnings()
        );
    }

    #[test]
    fn cancel_during_drain_marks_cancelled_after_finish() {
        let faults = Faults::new();
        let end = reconcile_drain(ProgramEnd::Success, Some(Failure::cancelled()), &faults);
        assert!(matches!(end, ProgramEnd::CancelledAfterFinish));
    }

    #[test]
    fn other_drain_failures_replace_success() {
        let faults = Faults::new();
        let end = reconcile_drain(ProgramEnd::Success, Some(Failure::output(32)), &faults);
        match end {
            ProgramEnd::Failure(failure) => assert_eq!(failure.kind, FailureKind::OutputLimit),
            _ => panic!("expected the output failure to replace success"),
        }
    }
}

#[cfg(test)]
mod contract_latch_tests {
    use super::{ContractFault, Faults};

    fn fault() -> ContractFault {
        ContractFault {
            code: "invalid_args".into(),
            tool: "read".into(),
            seq: 1,
            message: "bad input".into(),
        }
    }

    /// Another fault landed first: the contract failure must not take over the
    /// terminal state, and must not write the slot either.
    #[test]
    fn cancel_first_keeps_cancel() {
        let faults = Faults::new();
        faults.record(Faults::CANCEL);
        assert!(!faults.try_contract(fault()));
        assert_eq!(faults.interrupt(), Faults::CANCEL);
        assert!(!faults.contract_latched());
        assert!(faults.contract_fault().is_none());
    }

    /// The third place the code appears: the ToolError identity a program would
    /// see. It is built from the slot, so it cannot drift from the header.
    #[test]
    fn contract_failure_carries_the_tool_error_code() {
        let faults = Faults::new();
        assert!(faults.try_contract(fault()));
        let failure = super::contract_failure(&faults);
        let info = failure
            .tool_error
            .expect("a contract failure keeps its ToolError identity");
        assert_eq!(info.code, "invalid_args");
        assert_eq!(info.tool, "read");
        assert_eq!(failure.message, "bad input");
    }

    /// The contract failure landed first: a later fault may overwrite the
    /// interrupt word, but the latch and the text stay.
    #[test]
    fn contract_first_stays_contract() {
        let faults = Faults::new();
        assert!(faults.try_contract(fault()));
        faults.record(Faults::CANCEL);
        assert!(faults.contract_latched());
        let kept = faults.contract_fault().expect("slot keeps the first fault");
        assert_eq!(kept.code, "invalid_args");
        assert_eq!(kept.message, "bad input");
    }
}
