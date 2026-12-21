//! Contract state validation (issue #1220 / #1335).
//!
//! Pure helpers that validate invoice state transitions, check structural
//! invariants, prevent invalid states, recover from invalid snapshots, and
//! record a bounded state-change log. Not wired to contract storage or
//! entrypoints; the authoritative status lives in [`crate::types`] and would
//! be projected into [`ContractState`] before validation.

#![allow(dead_code)]

/// Maximum entries retained in the state-change log.
pub const MAX_LOG_ENTRIES: usize = 64;

/// Maximum entries retained in the validation-outcome log.
pub const MAX_VALIDATION_LOG_ENTRIES: usize = 64;

/// Normalised contract state mirroring the invoice lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContractState {
    /// Created but not yet open for payment.
    Draft,
    /// Open for contributions, not yet fully funded.
    Pending,
    /// Fully funded, not yet released.
    Funded,
    /// Partially released (milestone/instalment).
    PartiallyReleased,
    /// All recipients paid out; terminal.
    Released,
    /// Payers refunded; terminal.
    Refunded,
    /// Deadline passed unfunded; terminal.
    Expired,
    /// Creator-cancelled; terminal.
    Cancelled,
    /// Under dispute.
    Disputed,
    /// Moved to cold storage; terminal.
    Archived,
}

/// Errors returned by the validators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValidationError {
    /// The requested `from -> to` transition is not allowed.
    InvalidTransition,
    /// A structural invariant of the snapshot does not hold.
    InvariantViolated,
    /// `funded` exceeds `total_due`.
    OverFunded,
    /// A non-draft invoice must have at least one recipient.
    NoRecipients,
    /// A `Released`/`Funded` invoice must be fully funded.
    NotFullyFunded,
    /// `total_due` must be non-negative for a payable invoice.
    InvalidAmount,
    /// The state-change log is at capacity.
    LogFull,
    /// A terminal state was observed with non-terminal funding data.
    TerminalStateViolation,
    /// A deadline is inconsistent with the invoice state.
    InvalidDeadline,
    /// A partially released invoice must have released some funds.
    InvalidPartialRelease,
}

impl ValidationError {
    /// Stable, human-readable description used for logging.
    pub fn as_str(&self) -> &'static str {
        match self {
            ValidationError::InvalidTransition => "invalid_transition",
            ValidationError::InvariantViolated => "invariant_violated",
            ValidationError::OverFunded => "over_funded",
            ValidationError::NoRecipients => "no_recipients",
            ValidationError::NotFullyFunded => "not_fully_funded",
            ValidationError::InvalidAmount => "invalid_amount",
            ValidationError::LogFull => "log_full",
            ValidationError::TerminalStateViolation => "terminal_state_violation",
            ValidationError::InvalidDeadline => "invalid_deadline",
            ValidationError::InvalidPartialRelease => "invalid_partial_release",
        }
    }
}

/// Detailed outcome of validating a snapshot: every violated invariant is
/// collected rather than short-circuiting on the first one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValidationReport {
    pub invoice_id: u64,
    pub state: ContractState,
    pub violations: [Option<ValidationError>; 8],
    pub violation_count: usize,
}

impl ValidationReport {
    /// A report with no violations.
    pub fn ok(invoice_id: u64, state: ContractState) -> Self {
        Self {
            invoice_id,
            state,
            violations: [None; 8],
            violation_count: 0,
        }
    }

    /// True when the snapshot satisfied every invariant.
    pub fn is_valid(&self) -> bool {
        self.violation_count == 0
    }

    /// The first recorded violation, if any.
    pub fn first_violation(&self) -> Option<ValidationError> {
        self.violations[..self.violation_count]
            .iter()
            .find_map(|v| *v)
    }

    /// All recorded violations in detection order.
    pub fn violations(&self) -> &[Option<ValidationError>] {
        &self.violations[..self.violation_count]
    }

    fn push(&mut self, e: ValidationError) {
        if self.violation_count < self.violations.len() {
            self.violations[self.violation_count] = Some(e);
            self.violation_count += 1;
        }
    }
}

/// One recorded validation outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValidationLogEntry {
    pub invoice_id: u64,
    pub state: ContractState,
    pub valid: bool,
    pub first_error: Option<ValidationError>,
    pub ledger: u32,
    pub timestamp: u64,
}

/// Bounded append-only log of validation outcomes.
pub struct ValidationLog {
    entries: [ValidationLogEntry; MAX_VALIDATION_LOG_ENTRIES],
    len: usize,
}

impl Default for ValidationLog {
    fn default() -> Self {
        Self {
            entries: [ValidationLogEntry {
                invoice_id: 0,
                state: ContractState::Draft,
                valid: true,
                first_error: None,
                ledger: 0,
                timestamp: 0,
            }; MAX_VALIDATION_LOG_ENTRIES],
            len: 0,
        }
    }
}

impl ValidationLog {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn entries(&self) -> &[ValidationLogEntry] {
        &self.entries[..self.len]
    }

    /// Append a validation outcome. Returns [`ValidationError::LogFull`] at
    /// capacity.
    pub fn record(&mut self, e: ValidationLogEntry) -> Result<(), ValidationError> {
        if self.len >= MAX_VALIDATION_LOG_ENTRIES {
            return Err(ValidationError::LogFull);
        }
        self.entries[self.len] = e;
        self.len += 1;
        Ok(())
    }

    /// Record the outcome of a [`ValidationReport`].
    pub fn record_report(
        &mut self,
        report: &ValidationReport,
        ledger: u32,
        timestamp: u64,
    ) -> Result<(), ValidationError> {
        self.record(ValidationLogEntry {
            invoice_id: report.invoice_id,
            state: report.state,
            valid: report.is_valid(),
            first_error: report.first_violation(),
            ledger,
            timestamp,
        })
    }
}

/// A point-in-time view of an invoice used for invariant checking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContractSnapshot {
    pub invoice_id: u64,
    pub state: ContractState,
    pub total_due: i128,
    pub funded: i128,
    pub recipient_count: u32,
    pub deadline_ts: u64,
}

/// One recorded state transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateChange {
    pub invoice_id: u64,
    pub from: ContractState,
    pub to: ContractState,
    pub ledger: u32,
    pub timestamp: u64,
}

/// Bounded append-only log of state changes.
pub struct StateChangeLog {
    entries: [StateChange; MAX_LOG_ENTRIES],
    len: usize,
}

impl Default for StateChangeLog {
    fn default() -> Self {
        Self {
            entries: [StateChange {
                invoice_id: 0,
                from: ContractState::Draft,
                to: ContractState::Draft,
                ledger: 0,
                timestamp: 0,
            }; MAX_LOG_ENTRIES],
            len: 0,
        }
    }
}

impl StateChangeLog {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn entries(&self) -> &[StateChange] {
        &self.entries[..self.len]
    }

    /// Append a recorded transition. Returns [`ValidationError::LogFull`] at
    /// capacity.
    pub fn record(&mut self, c: StateChange) -> Result<(), ValidationError> {
        if self.len >= MAX_LOG_ENTRIES {
            return Err(ValidationError::LogFull);
        }
        self.entries[self.len] = c;
        self.len += 1;
        Ok(())
    }
}

/// Allowed transitions. A transition must change the state; terminal states
/// (`Archived`) allow nothing out.
pub fn is_valid_transition(from: ContractState, to: ContractState) -> bool {
    use ContractState::*;
    if from == to {
        return false;
    }
    matches!(
        (from, to),
        (Draft, Pending)
            | (Pending, Funded)
            | (Pending, PartiallyReleased)
            | (Pending, Cancelled)
            | (Pending, Expired)
            | (Pending, Disputed)
            | (Funded, Released)
            | (Funded, Disputed)
            | (PartiallyReleased, Released)
            | (PartiallyReleased, Disputed)
            | (Disputed, Pending)
            | (Disputed, Released)
            | (Disputed, Refunded)
            | (Released, Archived)
            | (Refunded, Archived)
            | (Expired, Archived)
            | (Cancelled, Archived)
    )
}

/// Validate that a single `from -> to` transition is allowed.
pub fn validate_transition(from: ContractState, to: ContractState) -> Result<(), ValidationError> {
    if is_valid_transition(from, to) {
        Ok(())
    } else {
        Err(ValidationError::InvalidTransition)
    }
}

/// True for states that allow no outgoing transitions.
pub fn is_terminal(state: ContractState) -> bool {
    use ContractState::*;
    matches!(state, Released | Refunded | Expired | Cancelled | Archived)
}

/// True for states that require a non-zero deadline.
pub fn requires_deadline(state: ContractState) -> bool {
    use ContractState::*;
    matches!(state, Pending | Funded | PartiallyReleased | Expired | Disputed)
}

/// Collect every violated invariant of a snapshot into a [`ValidationReport`].
pub fn validate_state(s: &ContractSnapshot) -> ValidationReport {
    use ContractState::*;
    let mut r = ValidationReport::ok(s.invoice_id, s.state);

    // Amounts.
    if s.total_due < 0 {
        r.push(ValidationError::InvalidAmount);
    }
    if s.funded < 0 || s.funded > s.total_due {
        r.push(ValidationError::OverFunded);
    }

    // Recipients.
    if s.state != Draft && s.recipient_count == 0 {
        r.push(ValidationError::NoRecipients);
    }

    // Deadlines.
    if requires_deadline(s.state) && s.deadline_ts == 0 {
        r.push(ValidationError::InvalidDeadline);
    }
    if s.state == Draft && s.deadline_ts != 0 && s.funded != 0 {
        r.push(ValidationError::InvalidDeadline);
    }

    // Funding consistency per state.
    match s.state {
        Funded | Released if s.funded != s.total_due => {
            r.push(ValidationError::NotFullyFunded);
        }
        PartiallyReleased if s.funded == 0 || s.funded >= s.total_due => {
            r.push(ValidationError::InvalidPartialRelease);
        }
        Pending if s.funded >= s.total_due && s.total_due > 0 => {
            r.push(ValidationError::InvariantViolated);
        }
        Expired | Cancelled | Refunded if s.funded != 0 => {
            r.push(ValidationError::TerminalStateViolation);
        }
        Archived if s.funded != 0 && s.funded != s.total_due => {
            r.push(ValidationError::TerminalStateViolation);
        }
        _ => {}
    }

    r
}

/// Check the structural invariants of a snapshot. Returns the first violated
/// invariant, or `Ok(())` if the snapshot is consistent.
pub fn check_invariants(s: &ContractSnapshot) -> Result<(), ValidationError> {
    match validate_state(s).first_violation() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Convenience: a snapshot satisfies all invariants.
pub fn is_valid_state(s: &ContractSnapshot) -> bool {
    check_invariants(s).is_ok()
}

/// Outcome of a recovery attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecoveryOutcome {
    pub recovered: bool,
    pub repaired: bool,
    pub error: Option<ValidationError>,
}

/// Attempt to repair an invalid snapshot in place.
///
/// Recovery is conservative: it clamps amounts into a consistent range,
/// restores a missing deadline, and falls back to a safe state when the
/// current state cannot be reconciled with the funding data. Returns `Ok`
/// with the repaired snapshot when a consistent state could be produced, or
/// the first unrecoverable violation otherwise.
pub fn recover_state(s: &mut ContractSnapshot) -> Result<RecoveryOutcome, ValidationError> {
    use ContractState::*;
    let report = validate_state(s);
    if report.is_valid() {
        return Ok(RecoveryOutcome {
            recovered: true,
            repaired: false,
            error: None,
        });
    }

    let mut repaired = *s;

    // Clamp amounts.
    if repaired.total_due < 0 {
        repaired.total_due = 0;
    }
    if repaired.funded < 0 {
        repaired.funded = 0;
    }
    if repaired.funded > repaired.total_due {
        repaired.funded = repaired.total_due;
    }

    // Restore a missing deadline for states that require one.
    if requires_deadline(repaired.state) && repaired.deadline_ts == 0 {
        repaired.deadline_ts = 1;
    }

    // Reconcile state with funding data.
    match repaired.state {
        Funded | Released if repaired.funded != repaired.total_due => {
            repaired.state = if repaired.funded == 0 {
                Pending
            } else {
                PartiallyReleased
            };
        }
        PartiallyReleased if repaired.funded == 0 || repaired.funded >= repaired.total_due => {
            repaired.state = if repaired.funded == 0 {
                Pending
            } else {
                Funded
            };
        }
        Pending if repaired.funded >= repaired.total_due && repaired.total_due > 0 => {
            repaired.state = Funded;
        }
        Expired | Cancelled | Refunded if repaired.funded != 0 => {
            repaired.funded = 0;
        }
        Archived if repaired.funded != 0 && repaired.funded != repaired.total_due => {
            repaired.funded = repaired.total_due;
        }
        _ => {}
    }

    // A non-draft invoice without recipients cannot be repaired safely.
    if repaired.state != Draft && repaired.recipient_count == 0 {
        if repaired.state == Pending || repaired.state == Draft {
            repaired.state = Draft;
        } else {
            return Err(ValidationError::NoRecipients);
        }
    }

    let after = validate_state(&repaired);
    if after.is_valid() {
        *s = repaired;
        Ok(RecoveryOutcome {
            recovered: true,
            repaired: true,
            error: None,
        })
    } else {
        Err(after.first_violation().unwrap_or(ValidationError::InvariantViolated))
    }
}

/// Validate a transition, check the prospective snapshot's invariants, and
/// record the change. The state is only committed once both validation and
/// logging succeed, so a full log leaves the snapshot untouched.
pub fn apply_transition(
    s: &mut ContractSnapshot,
    log: &mut StateChangeLog,
    to: ContractState,
    ledger: u32,
    timestamp: u64,
) -> Result<(), ValidationError> {
    validate_transition(s.state, to)?;
    let prev = s.state;
    let mut next = *s;
    next.state = to;
    check_invariants(&next)?;
    log.record(StateChange {
        invoice_id: s.invoice_id,
        from: prev,
        to,
        ledger,
        timestamp,
    })?;
    *s = next;
    Ok(())
}

/// Validate a snapshot, record the outcome in `vlog`, and attempt recovery
/// when the snapshot is invalid. Returns the validation report describing the
/// snapshot as it was observed (before any repair).
pub fn validate_and_recover(
    s: &mut ContractSnapshot,
    vlog: &mut ValidationLog,
    ledger: u32,
    timestamp: u64,
) -> ValidationReport {
    let report = validate_state(s);
    let _ = vlog.record_report(&report, ledger, timestamp);
    if !report.is_valid() {
        let _ = recover_state(s);
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(
        id: u64,
        state: ContractState,
        total: i128,
        funded: i128,
        rc: u32,
        dl: u64,
    ) -> ContractSnapshot {
        ContractSnapshot {
            invoice_id: id,
            state,
            total_due: total,
            funded,
            recipient_count: rc,
            deadline_ts: dl,
        }
    }

    #[test]
    fn valid_transitions_allowed() {
        use ContractState::*;
        assert!(is_valid_transition(Draft, Pending));
        assert!(is_valid_transition(Pending, Funded));
        assert!(is_valid_transition(Funded, Released));
        assert!(is_valid_transition(Released, Archived));
        assert!(is_valid_transition(Pending, Disputed));
        assert!(is_valid_transition(Disputed, Released));
    }

    #[test]
    fn invalid_transitions_rejected() {
        use ContractState::*;
        assert!(!is_valid_transition(Released, Pending)); // no going back
        assert!(!is_valid_transition(Archived, Pending)); // terminal
        assert!(!is_valid_transition(Draft, Released)); // skips steps
        assert!(!is_valid_transition(Pending, Pending)); // no-op
        assert_eq!(
            validate_transition(Released, Pending),
            Err(ValidationError::InvalidTransition)
        );
    }

    #[test]
    fn invariants_pass_for_valid_snapshot() {
        let s = snap(1, ContractState::Funded, 1000, 1000, 2, 1000);
        assert!(is_valid_state(&s));
        assert_eq!(check_invariants(&s), Ok(()));
    }

    #[test]
    fn invariants_detect_violations() {
        // over-funded
        assert_eq!(
            check_invariants(&snap(1, ContractState::Pending, 1000, 1200, 2, 1000)),
            Err(ValidationError::OverFunded)
        );
        // released but not fully funded
        assert_eq!(
            check_invariants(&snap(1, ContractState::Released, 1000, 500, 2, 1000)),
            Err(ValidationError::NotFullyFunded)
        );
        // no recipients on a payable invoice
        assert_eq!(
            check_invariants(&snap(1, ContractState::Pending, 1000, 0, 0, 1000)),
            Err(ValidationError::NoRecipients)
        );
        // negative total
        assert_eq!(
            check_invariants(&snap(1, ContractState::Pending, -1, 0, 1, 1000)),
            Err(ValidationError::InvalidAmount)
        );
    }

    #[test]
    fn state_change_log_records_in_order() {
        let mut log = StateChangeLog::new();
        assert!(log.is_empty());
        log.record(StateChange {
            invoice_id: 1,
            from: ContractState::Draft,
            to: ContractState::Pending,
            ledger: 1,
            timestamp: 10,
        })
        .unwrap();
        log.record(StateChange {
            invoice_id: 1,
            from: ContractState::Pending,
            to: ContractState::Funded,
            ledger: 2,
            timestamp: 20,
        })
        .unwrap();
        assert_eq!(log.len(), 2);
        assert_eq!(log.entries()[0].to, ContractState::Pending);
        assert_eq!(log.entries()[1].to, ContractState::Funded);
    }

    #[test]
    fn apply_transition_validates_and_logs() {
        let mut s = snap(1, ContractState::Pending, 1000, 1000, 2, 1000);
        let mut log = StateChangeLog::new();
        // Valid: Pending -> Funded (already fully funded).
        assert!(apply_transition(&mut s, &mut log, ContractState::Funded, 5, 50).is_ok());
        assert_eq!(s.state, ContractState::Funded);
        assert_eq!(log.len(), 1);
        assert_eq!(log.entries()[0].from, ContractState::Pending);
        assert_eq!(log.entries()[0].to, ContractState::Funded);
        // Invalid: Funded -> Pending is rejected; state and log unchanged.
        assert_eq!(
            apply_transition(&mut s, &mut log, ContractState::Pending, 6, 60),
            Err(ValidationError::InvalidTransition)
        );
        assert_eq!(s.state, ContractState::Funded);
        assert_eq!(log.len(), 1);
    }

    #[test]
    fn validate_state_reports_all_violations() {
        // Over-funded, missing recipients, and missing deadline at once.
        let s = snap(7, ContractState::Pending, 1000, 1200, 0, 0);
        let report = validate_state(&s);
        assert!(!report.is_valid());
        assert_eq!(report.invoice_id, 7);
        assert_eq!(report.state, ContractState::Pending);
        assert_eq!(report.first_violation(), Some(ValidationError::OverFunded));
        let errs: Vec<_> = report.violations().iter().filter_map(|v| *v).collect();
        assert!(errs.contains(&ValidationError::OverFunded));
        assert!(errs.contains(&ValidationError::NoRecipients));
        assert!(errs.contains(&ValidationError::InvalidDeadline));
        assert_eq!(report.violation_count, errs.len());
    }

    #[test]
    fn terminal_states_reject_outstanding_funds() {
        assert_eq!(
            check_invariants(&snap(1, ContractState::Expired, 1000, 100, 2, 1000)),
            Err(ValidationError::TerminalStateViolation)
        );
        assert_eq!(
            check_invariants(&snap(1, ContractState::Cancelled, 1000, 100, 2, 1000)),
            Err(ValidationError::TerminalStateViolation)
        );
        assert_eq!(
            check_invariants(&snap(1, ContractState::Refunded, 1000, 100, 2, 1000)),
            Err(ValidationError::TerminalStateViolation)
        );
        assert!(is_terminal(ContractState::Released));
        assert!(is_terminal(ContractState::Archived));
        assert!(!is_terminal(ContractState::Pending));
    }

    #[test]
    fn recovery_repairs_invalid_snapshot() {
        // Over-funded pending invoice with a missing deadline.
        let mut s = snap(3, ContractState::Pending, 1000, 1500, 2, 0);
        assert!(!is_valid_state(&s));
        let outcome = recover_state(&mut s).unwrap();
        assert!(outcome.recovered);
        assert!(outcome.repaired);
        assert_eq!(s.funded, 1000);
        assert_eq!(s.deadline_ts, 1);
        assert_eq!(s.state, ContractState::Funded);
        assert!(is_valid_state(&s));

        // A valid snapshot is left untouched.
        let mut ok = snap(4, ContractState::Funded, 1000, 1000, 2, 1000);
        let outcome = recover_state(&mut ok).unwrap();
        assert!(outcome.recovered);
        assert!(!outcome.repaired);
        assert_eq!(ok, snap(4, ContractState::Funded, 1000, 1000, 2, 1000));
    }

    #[test]
    fn validation_log_records_outcomes() {
        let mut vlog = ValidationLog::new();
        assert!(vlog.is_empty());
        let mut s = snap(9, ContractState::Pending, 1000, 1000, 2, 1000);
        let report = validate_and_recover(&mut s, &mut vlog, 10, 100);
        assert!(!report.is_valid());
        assert_eq!(vlog.len(), 1);
        assert!(!vlog.entries()[0].valid);
        assert_eq!(vlog.entries()[0].invoice_id, 9);
        assert_eq!(
            vlog.entries()[0].first_error,
            Some(ValidationError::InvariantViolated)
        );
        // Recovery moved the fully funded pending invoice to Funded.
        assert_eq!(s.state, ContractState::Funded);
        assert!(is_valid_state(&s));

        let report = validate_and_recover(&mut s, &mut vlog, 11, 110);
        assert!(report.is_valid());
        assert_eq!(vlog.len(), 2);
        assert!(vlog.entries()[1].valid);
        assert_eq!(vlog.entries()[1].first_error, None);
    }
}
