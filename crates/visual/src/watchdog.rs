//! Watchdog-driven execution timeout for Luau VMs.
//!
//! Leaving Luau's `cb.interrupt` callback permanently installed forces every loop
//! backedge and call/return onto the slow C-unwind FFI path (`VM_PROTECT` ->
//! `mlua::callback_error_ext` -> `catch_unwind`), costing ~5x-15x on tight loops.
//!
//! Instead, we install `mlua`'s interrupt callback once during VM setup, extract
//! `mlua`'s `interrupt_proc` function pointer from `lua_callbacks(L)->interrupt`,
//! and clear `cb.interrupt` to `NULL` for normal execution. A single shared
//! background watchdog thread only writes `interrupt_proc` back into
//! `cb.interrupt` (which Luau explicitly documents as safe from another thread in
//! `lua.h`) if a call actually exceeds its wall-clock budget.

use std::cell::Cell;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::os::raw::c_int;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering, fence};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use mlua::{Lua, VmState};

type LuauInterruptFn = unsafe extern "C-unwind" fn(*mut mlua::ffi::lua_State, c_int);

const _: () = assert!(
    std::mem::size_of::<Option<LuauInterruptFn>>() == std::mem::size_of::<AtomicPtr<c_void>>()
);
const _: () = assert!(
    std::mem::align_of::<Option<LuauInterruptFn>>() == std::mem::align_of::<AtomicPtr<c_void>>()
);

/// After a timeout fires, allow this many safepoints before raising again so
/// trusted prelude code catching a coroutine error (e.g. `coroutine.resume` in
/// plugin services calling `host.reply`) can finish cleanup cleanly, while
/// preventing user scripts from looping indefinitely inside `pcall`.
const POST_TIMEOUT_GRACE_TICKS: u32 = 64;

static NEXT_VM_ID: AtomicU64 = AtomicU64::new(1);

struct WatchEntry {
    id: u64,
    deadline: Instant,
    cb_interrupt: *mut *mut c_void,
    interrupt_fn: *mut c_void,
    timeout_state: Arc<AtomicU32>,
    fired: bool,
}

// SAFETY: `cb_interrupt` points to Luau's `global_State::cb.interrupt`, which
// `lua.h` guarantees is safe to write from an arbitrary thread. `BudgetGuard::drop`
// removes the `WatchEntry` while holding the watchdog mutex before `Lua` can be
// dropped, so the watchdog thread never dereferences `cb_interrupt` after `Lua`
// is closed.
unsafe impl Send for WatchEntry {}

type SharedWatchdog = Arc<(Mutex<Vec<WatchEntry>>, Condvar)>;

fn global_watchdog() -> &'static SharedWatchdog {
    static WATCHDOG: OnceLock<SharedWatchdog> = OnceLock::new();
    WATCHDOG.get_or_init(|| {
        let shared: SharedWatchdog = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        let bg = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("luau-watchdog".into())
            .spawn(move || watchdog_loop(bg))
            .expect("spawn luau watchdog thread");
        shared
    })
}

fn watchdog_loop(shared: SharedWatchdog) {
    let (lock, cvar) = &*shared;
    let mut entries = lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let now = Instant::now();
        let mut next_deadline: Option<Instant> = None;
        for entry in entries.iter_mut() {
            if entry.fired {
                continue;
            }
            if now >= entry.deadline {
                entry.fired = true;
                entry.timeout_state.store(1, Ordering::Release);
                fence(Ordering::SeqCst);
                // SAFETY: `entry` is still armed (caller holds `BudgetGuard` and
                // cannot drop `Lua` until `disarm` removes this entry under `lock`).
                unsafe {
                    (*AtomicPtr::from_ptr(entry.cb_interrupt))
                        .store(entry.interrupt_fn, Ordering::Release);
                }
            } else {
                next_deadline = Some(match next_deadline {
                    Some(earliest) => earliest.min(entry.deadline),
                    None => entry.deadline,
                });
            }
        }
        match next_deadline {
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                if !wait.is_zero() {
                    let (guard, _) = cvar
                        .wait_timeout(entries, wait)
                        .unwrap_or_else(|e| e.into_inner());
                    entries = guard;
                }
            }
            None => {
                entries = cvar.wait(entries).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

/// Per-VM handle for arming wall-clock execution budgets without hot-path
/// interrupt overhead.
///
/// Must be dropped before the owning `mlua::Lua` (Rust drops struct fields in
/// declaration order, so declare `LuaWatchdog` before `Lua`).
pub struct LuaWatchdog {
    id: u64,
    cb_interrupt: *mut *mut c_void,
    interrupt_fn: *mut c_void,
    timeout_state: Arc<AtomicU32>,
    depth: Cell<u32>,
    _not_send_sync: PhantomData<*const ()>,
}

impl LuaWatchdog {
    /// Installs the timeout callback on `lua` and immediately clears Luau's
    /// `cb.interrupt` slot so normal execution incurs zero interrupt overhead.
    pub fn install(lua: &Lua, timeout_message: &'static str) -> Self {
        let timeout_state = Arc::new(AtomicU32::new(0));
        let state = Arc::clone(&timeout_state);
        lua.set_interrupt(move |_| {
            let step = state.load(Ordering::Acquire);
            if step == 0 {
                return Ok(VmState::Continue);
            }
            state.store(step.wrapping_add(1).max(1), Ordering::Relaxed);
            if (step - 1).is_multiple_of(POST_TIMEOUT_GRACE_TICKS) {
                return Err(mlua::Error::RuntimeError(timeout_message.into()));
            }
            Ok(VmState::Continue)
        });

        // SAFETY: `lua` is owned on the current thread and not executing user
        // code yet. `lua_callbacks(L)` returns `&L->global->cb`, whose address
        // remains valid until `lua_close` when `Lua` is dropped. We read and
        // immediately clear `cb.interrupt` while leaving `mlua`'s
        // `ExtraData::interrupt_callback` installed.
        let (cb_interrupt, interrupt_fn) = unsafe {
            let cb = mlua::ffi::lua_callbacks(lua.state());
            assert!(!cb.is_null(), "lua_callbacks returned null");
            let slot = std::ptr::addr_of_mut!((*cb).interrupt) as *mut *mut c_void;
            assert!(
                (slot as usize).is_multiple_of(std::mem::align_of::<AtomicPtr<c_void>>()),
                "lua_Callbacks::interrupt is not pointer-aligned"
            );
            let fn_ptr = (*AtomicPtr::from_ptr(slot)).swap(std::ptr::null_mut(), Ordering::AcqRel);
            assert!(
                !fn_ptr.is_null(),
                "mlua::Lua::set_interrupt did not install interrupt_proc"
            );
            (slot, fn_ptr)
        };

        Self {
            id: NEXT_VM_ID.fetch_add(1, Ordering::Relaxed),
            cb_interrupt,
            interrupt_fn,
            timeout_state,
            depth: Cell::new(0),
            _not_send_sync: PhantomData,
        }
    }

    /// Arms a timeout budget for the lifetime of the returned RAII guard.
    pub fn guard(&self, budget: Duration) -> BudgetGuard<'_> {
        let depth = self.depth.get();
        self.depth.set(depth + 1);
        if depth == 0 {
            self.arm(budget);
        }
        BudgetGuard { watchdog: self }
    }

    fn arm(&self, budget: Duration) {
        if budget.is_zero() {
            self.timeout_state.store(1, Ordering::Release);
            fence(Ordering::SeqCst);
            // SAFETY: VM is alive for at least as long as the `BudgetGuard`.
            unsafe {
                (*AtomicPtr::from_ptr(self.cb_interrupt))
                    .store(self.interrupt_fn, Ordering::Release);
            }
            return;
        }
        let deadline = Instant::now() + budget;
        self.timeout_state.store(0, Ordering::Release);
        let (lock, cvar) = &**global_watchdog();
        let mut entries = lock.lock().unwrap_or_else(|e| e.into_inner());
        let earliest_before = entries
            .iter()
            .filter(|e| !e.fired)
            .map(|e| e.deadline)
            .min();
        entries.push(WatchEntry {
            id: self.id,
            deadline,
            cb_interrupt: self.cb_interrupt,
            interrupt_fn: self.interrupt_fn,
            timeout_state: Arc::clone(&self.timeout_state),
            fired: false,
        });
        if earliest_before.is_none_or(|earliest| deadline < earliest) {
            cvar.notify_one();
        }
    }

    fn disarm(&self) {
        let (lock, _) = &**global_watchdog();
        let mut entries = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = entries.iter().position(|e| e.id == self.id) {
            entries.swap_remove(pos);
        }
        // SAFETY: Holding `lock` guarantees the watchdog thread is not touching
        // `cb_interrupt`, and removing `self.id` ensures it never will again.
        unsafe {
            (*AtomicPtr::from_ptr(self.cb_interrupt)).store(std::ptr::null_mut(), Ordering::Release);
        }
        self.timeout_state.store(0, Ordering::Release);
    }
}

/// RAII guard that disarms the watchdog and clears `cb.interrupt` on drop.
pub struct BudgetGuard<'a> {
    watchdog: &'a LuaWatchdog,
}

impl Drop for BudgetGuard<'_> {
    fn drop(&mut self) {
        let depth = self.watchdog.depth.get() - 1;
        self.watchdog.depth.set(depth);
        if depth == 0 {
            self.watchdog.disarm();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mlua::{LuaOptions, StdLib};

    #[test]
    fn watchdog_leaves_interrupt_null_and_beats_permanent_interrupt() {
        const SCRIPT: &str = r#"
            local acc = 0
            for i = 1, 500000 do
                acc += (i % 7) * 0.5
            end
            return acc
        "#;

        // Baseline: permanent `set_interrupt` ticking every backedge (old approach).
        let old_lua = Lua::new_with(StdLib::MATH, LuaOptions::default()).unwrap();
        let ticks = Cell::new(0u32);
        let deadline = Instant::now() + Duration::from_secs(5);
        old_lua.set_interrupt(move |_| {
            let t = ticks.get().wrapping_add(1);
            ticks.set(t);
            if t.is_multiple_of(256) && Instant::now() > deadline {
                return Err(mlua::Error::runtime("timeout"));
            }
            Ok(VmState::Continue)
        });
        let old_start = Instant::now();
        let old_sum: f64 = old_lua.load(SCRIPT).eval().unwrap();
        let old_elapsed = old_start.elapsed();

        // Watchdog-driven timeout + compiler optimization level 2 (new approach).
        let new_lua = Lua::new_with(StdLib::MATH, LuaOptions::default()).unwrap();
        new_lua.set_compiler(mlua::chunk::Compiler::new().set_optimization_level(2));
        let watchdog = LuaWatchdog::install(&new_lua, "time budget exceeded");
        let new_start = Instant::now();
        let new_sum: f64 = {
            let _guard = watchdog.guard(Duration::from_secs(5));
            // Verify `cb.interrupt` stays NULL during normal execution.
            let cb_slot = unsafe {
                let cb = mlua::ffi::lua_callbacks(new_lua.state());
                (*AtomicPtr::from_ptr(
                    std::ptr::addr_of_mut!((*cb).interrupt) as *mut *mut c_void,
                ))
                .load(Ordering::Acquire)
            };
            assert!(cb_slot.is_null(), "cb.interrupt should remain NULL before deadline");
            new_lua.load(SCRIPT).eval().unwrap()
        };
        let new_elapsed = new_start.elapsed();

        assert_eq!(old_sum, new_sum);
        println!(
            "500k Luau loop: permanent set_interrupt={old_elapsed:?} vs watchdog+O2={new_elapsed:?} ({:.1}x faster)",
            old_elapsed.as_secs_f64() / new_elapsed.as_secs_f64().max(1e-9)
        );
        assert!(
            new_elapsed < old_elapsed,
            "expected watchdog ({new_elapsed:?}) to beat permanent interrupt ({old_elapsed:?})"
        );
    }

    #[test]
    fn zero_budget_and_panic_cleanup_disarm_cleanly() {
        let lua = Lua::new_with(StdLib::MATH, LuaOptions::default()).unwrap();
        let watchdog = LuaWatchdog::install(&lua, "time budget exceeded");

        // Zero budget trips immediately on first loop backedge.
        let err = {
            let _guard = watchdog.guard(Duration::ZERO);
            lua.load("for i = 1, 10 do end").exec().unwrap_err()
        };
        assert!(err.to_string().contains("time budget exceeded"), "{err}");

        // Panic while guarded still runs Drop and clears cb.interrupt.
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = watchdog.guard(Duration::from_secs(5));
            panic!("intentional panic while guarded");
        }));
        assert!(panicked.is_err());

        // Subsequent normal call works cleanly with cb.interrupt cleared.
        let value: i64 = {
            let _guard = watchdog.guard(Duration::from_secs(1));
            lua.load("return 42").eval().unwrap()
        };
        assert_eq!(value, 42);
    }
}
