# Intrusion Detection System (IDS)

Implemented in `contracts/split/src/intrusion_detection.rs` on `SplitContract`.

## Overview

The on-chain Intrusion Detection System monitors actor telemetry submitted by the contract admin, registered IDS sensors, or registered security auditors and executes immediate detection, alerting, containment, and structured logging inside a single transaction.

## Capabilities

| Capability | Implementation |
|---|---|
| **Anomaly detection** | Rolling-window `ActorBehaviorProfile` tracking per actor with deterministic detection (`detect_anomalies`) for velocity spikes, failed authorization bursts, absolute and statistical payment amount outliers (with outlier-proof baseline averaging), repeated cancellations, privileged escalation probes, integrity violations, quarantined-actor access, and multi-signal coordinated attacks. Read-only dry runs are available via `ids_preview_anomaly`. |
| **Alert system** | Immediate in-transaction `IdsAlert` generation stamped with the exact detection ledger and timestamp, real-time `(split, ids_alrt, alert_id)` event emission, optional non-reverting push to an external receiver's `on_ids_alert(alert)`, configurable non-critical deduplication cooldowns (always bypassed by `Critical` threats), and full `Active -> Acknowledged -> Resolved / FalsePositive` triage. |
| **Response actions** | Configurable severity policy (`IdsResponsePolicy`) plus manual admin execution (`ids_execute_response`) supporting `LogOnly`, `ThrottleActor`, `QuarantineActor`, `FreezeInvoice` (sets `admin_frozen` on the target invoice), and `PauseContract` (engages global contract pause). Automated responses run in the same transaction (`latency_secs == 0`) with clean recovery via `ids_release_quarantine` and `ids_unfreeze_invoice`. |
| **Logging & telemetry** | Sequenced, bounded security event log (`IdsLogEntry`, newest 200 retained) with `(split, ids_log, log_id)` events, queryable by ID, recency, actor, and `IdsLogCategory`, plus live contract-wide telemetry via `ids_get_stats`. |

## Entry Points

| Function | Access |
|---|---|
| `ids_set_config`, `ids_set_response_policy`, `ids_set_alert_receiver` | Admin |
| `ids_add_sensor`, `ids_remove_sensor` | Admin |
| `ids_evaluate_activity` | Admin, registered sensor, or security auditor |
| `ids_preview_anomaly` | Anyone (read-only) |
| `ids_acknowledge_alert`, `ids_resolve_alert` | Admin |
| `ids_execute_response`, `ids_release_quarantine`, `ids_unfreeze_invoice` | Admin |
| `ids_get_config`, `ids_get_response_policy`, `ids_get_sensors`, `ids_get_alert_receiver` | Anyone |
| `ids_get_actor_profile`, `ids_is_actor_quarantined`, `ids_is_actor_throttled`, `ids_get_quarantine` | Anyone |
| `ids_get_alert`, `ids_get_recent_alerts`, `ids_get_active_alerts`, `ids_get_recent_responses` | Anyone |
| `ids_get_log`, `ids_get_recent_logs`, `ids_get_logs_by_actor`, `ids_get_logs_by_category`, `ids_get_stats` | Anyone |

## Tests

Run the 6 IDS acceptance tests with:

```bash
cargo test -p split intrusion_detection
```
