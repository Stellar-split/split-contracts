# Issue #1280: Contract alerts and notifications (status)

**Status:** met. The alert system from issue #1033 in `contracts/split/src/monitoring.rs` covers each requirement
and is wired to entry points. The design is recorded in `docs/adr/0005-alert-delivery.md`. No code is changed.

## Requirements against the code

| Requirement | Where it is | Result |
|---|---|---|
| Alert rules | `add_alert_rule`, `remove_alert_rule`, `set_alert_rule_enabled`, `get_alert_rules` in `contracts/split/src/lib.rs`. A rule compares one metric to a threshold, with a severity and a cooldown. At most `MAX_ALERT_RULES` (20). | Present. |
| Event detection | Rules are evaluated after each recorded usage event (`on_usage`, called from `analytics::record`) for the metrics that event can change. `check_alerts` is open to anyone, so a keeper can catch `Below` conditions such as "no payments today". | Present. |
| Notification dispatch | Each alert is emitted as a `(split, alert, rule_id)` event and, when the admin has called `set_alert_receiver`, pushed to the receiver's `on_alert(alert)` with `try_invoke_contract`. A failing receiver never reverts the operation, and failures are counted in `MonitoringStats.failed_deliveries`. | Present. |
| Alert management | `acknowledge_alert`, `get_alert`, `get_recent_alerts` (newest 50 kept), `get_monitoring_stats`, `get_monitoring_dashboard`. | Present. |

Payment confirmation notifications are separate (`notifications.rs`, with `register_config` and
`dispatch_payment_confirmation`) and webhook subscriptions are in `webhooks.rs` (issue #930).

## Gaps

- **Delivery is at-least-once** through the event stream; relayers deduplicate by alert id (ADR 0005).
- **Only the newest 50 alerts stay in storage.** Older ones exist only in the event history.
- **The receiver has to exist.** With no receiver set, delivery is events only.

## What this change does

Records the status above. It changes no code. The behaviour was read, not run, and no tests were added.
