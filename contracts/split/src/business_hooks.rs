//! Issue #1290: custom business-logic hooks (first slice).
//!
//! An extension table for business rules that run at defined points in a
//! contract's flow:
//!
//! - **Hook system**: [`HookPoint`] names the places a hook may run
//!   (before/after payment, release, refund).
//! - **Hook registration**: [`HookTable::register`] adds a hook (a 32-byte
//!   hook id, the point, a priority and an [`ErrorPolicy`]);
//!   [`HookTable::unregister`] and [`HookTable::set_enabled`] manage it.
//! - **Hook execution**: [`HookTable::run`] calls the enabled hooks for a
//!   point in priority order through a caller-supplied runner, since the
//!   contract decides how a hook id maps to code (for example a cross-contract
//!   call).
//! - **Error handling**: a failing hook either aborts the chain
//!   ([`ErrorPolicy::Abort`]) or is recorded and skipped
//!   ([`ErrorPolicy::Continue`]).
//!
//! It is not yet wired into any contract entry point.
#![allow(dead_code)]

/// Maximum hooks in a table.
pub const MAX_HOOKS: usize = 16;

/// Places a hook may run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookPoint {
    /// Before a payment is accepted.
    BeforePayment,
    /// After a payment is accepted.
    AfterPayment,
    /// Before funds are released.
    BeforeRelease,
    /// After funds are released.
    AfterRelease,
    /// Before a refund is paid.
    BeforeRefund,
}

/// What to do when a hook fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorPolicy {
    /// Stop running hooks and report the failure.
    Abort,
    /// Record the failure and run the next hook.
    Continue,
}

/// Errors returned by table operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookError {
    /// The table has no free slot.
    TableFull,
    /// The hook id is already registered.
    AlreadyRegistered,
    /// The hook id is not registered.
    UnknownHook,
}

/// A registered hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hook {
    /// Identifier the runner maps to code.
    pub id: [u8; 32],
    /// Where it runs.
    pub point: HookPoint,
    /// Lower numbers run first.
    pub priority: u8,
    /// Failure handling.
    pub policy: ErrorPolicy,
    /// `false` hooks are skipped.
    pub enabled: bool,
}

/// Outcome of running the hooks for one point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunReport {
    /// Hooks that ran and succeeded.
    pub succeeded: u32,
    /// Hooks that ran and failed (and were skipped by policy).
    pub failed_skipped: u32,
    /// Id of the hook that aborted the chain, if any.
    pub aborted_by: Option<[u8; 32]>,
}

impl RunReport {
    /// `true` when no hook aborted the chain.
    pub fn completed(&self) -> bool {
        self.aborted_by.is_none()
    }
}

/// Fixed-capacity hook table.
#[derive(Clone, Copy, Debug)]
pub struct HookTable {
    hooks: [Option<Hook>; MAX_HOOKS],
}

impl Default for HookTable {
    fn default() -> Self {
        Self::new()
    }
}

impl HookTable {
    /// Creates an empty table.
    pub const fn new() -> Self {
        Self { hooks: [None; MAX_HOOKS] }
    }

    /// Registers an enabled hook.
    pub fn register(&mut self, id: [u8; 32], point: HookPoint, priority: u8, policy: ErrorPolicy) -> Result<(), HookError> {
        if self.hooks.iter().flatten().any(|h| h.id == id) {
            return Err(HookError::AlreadyRegistered);
        }
        let slot = self.hooks.iter().position(|h| h.is_none()).ok_or(HookError::TableFull)?;
        self.hooks[slot] = Some(Hook { id, point, priority, policy, enabled: true });
        Ok(())
    }

    /// Removes a hook.
    pub fn unregister(&mut self, id: &[u8; 32]) -> Result<(), HookError> {
        let slot = self.hooks.iter().position(|h| matches!(h, Some(h) if h.id == *id)).ok_or(HookError::UnknownHook)?;
        self.hooks[slot] = None;
        Ok(())
    }

    /// Enables or disables a hook without removing it.
    pub fn set_enabled(&mut self, id: &[u8; 32], enabled: bool) -> Result<(), HookError> {
        let hook = self.hooks.iter_mut().flatten().find(|h| h.id == *id).ok_or(HookError::UnknownHook)?;
        hook.enabled = enabled;
        Ok(())
    }

    /// Runs the enabled hooks for `point` in ascending priority order (ties
    /// run in registration order). `runner` returns `true` when the hook
    /// succeeded.
    pub fn run<F>(&self, point: HookPoint, mut runner: F) -> RunReport
    where
        F: FnMut(&Hook) -> bool,
    {
        let mut report = RunReport { succeeded: 0, failed_skipped: 0, aborted_by: None };
        let mut last: Option<(u8, usize)> = None; // (priority, slot) of the previous hook run
        loop {
            // Pick the next hook after `last` in (priority, slot) order.
            let mut next: Option<(u8, usize)> = None;
            for (slot, h) in self.hooks.iter().enumerate() {
                let Some(h) = h else { continue };
                if h.point != point || !h.enabled {
                    continue;
                }
                let key = (h.priority, slot);
                if last.map_or(true, |l| key > l) && next.map_or(true, |n| key < n) {
                    next = Some(key);
                }
            }
            let Some((priority, slot)) = next else { break };
            last = Some((priority, slot));
            let Some(hook) = self.hooks[slot] else { break };
            if runner(&hook) {
                report.succeeded += 1;
            } else if hook.policy == ErrorPolicy::Abort {
                report.aborted_by = Some(hook.id);
                break;
            } else {
                report.failed_skipped += 1;
            }
        }
        report
    }
}
