# Issue #1272: Security event monitoring (status)

**Status:** largely met by two live pieces: the security event log in `security_audit.rs` (issue #892) and the
alerting system in `monitoring.rs` (issue #1033). Events are not detected automatically. No code is changed.

## Requirements against the code

| Requirement | Where it is | Result |
|---|---|---|
| Event detection | `monitoring.rs` evaluates admin-defined `AlertRule`s on metrics after each recorded usage event (`on_usage`) and on demand (`check_alerts`, open to anyone). Security events themselves are logged by a caller: `log_security_event(reporter, kind, severity, invoice_id)` in `contracts/split/src/lib.rs`, callable by a registered auditor or the admin. | Metric breaches are detected automatically. Security events are reported manually. |
| Alert generation | Each breach stores an `Alert` in a bounded history (newest 50) and emits a `(split, alert, rule_id)` event. A rule has a severity and a cooldown. | Present. |
| Notification system | The alert is pushed to an optional receiver contract's `on_alert(alert)` with `try_invoke_contract`, so a failing receiver cannot revert the operation (`docs/adr/0005-alert-delivery.md`). Events carry it off-chain. | Present. |
| Event logging | `security_audit::log_security_event` appends to a bounded log; `get_security_events` reads it. | Present. |

## Gaps

- **Nothing raises a security event by itself.** An unauthorized call or a failed auth check reverts the
  transaction, so the contract cannot also record it. Security events therefore have to come from an off-chain
  watcher that calls `log_security_event`.
- **No link between the two systems.** A `log_security_event` call does not evaluate any alert rule, and an alert does
  not create a security event.

## What this change does

Records the status above. It changes no code. The behaviour was read, not run, and no tests were added.
