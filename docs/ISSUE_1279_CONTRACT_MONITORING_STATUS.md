# Issue #1279: Contract monitoring and observability (status)

**Status:** metrics, alerting, a dashboard and performance reports are live. A health check helper exists but is
not exposed. No code is changed.

## Requirements against the code

| Requirement | Where it is | Result |
|---|---|---|
| Metrics collection | `analytics.rs` (issue #1034) records usage (`set_enabled`, `get_usage_totals`, `get_usage_dashboard` in `contracts/split/src/lib.rs`). `monitoring.rs` reads metrics from it (`get_metrics`). | Present. |
| Health checks | `contract_health.rs` (issue #1187): `delta` and `assess` turn two `MonitoringStats` snapshots plus the unacknowledged alert backlog into a `HealthStatus`. | Helper only. `mod contract_health;` is declared and nothing calls it; there is no entry point. |
| Performance tracking | `record_compute_usage` and `get_compute_cost_report` (issue #924) are live. `perf_profiling.rs` (issue #1190) derives averages, spread and an `Insight`. | Raw reports live; `perf_profiling` is declared and not called. |
| Dashboard support | `get_usage_dashboard` (analytics) and `get_monitoring_dashboard` (stats, rules, current metric values and recent alerts in one read). | Present. |

## Gaps

- **No on-chain health endpoint.** `contract_health::assess` needs a previous stats snapshot, so a caller (or an
  off-chain monitor) has to keep one and call it; no function does that today.
- **Performance insight is not exposed.** `perf_profiling` is compiled but unused.
- **Observability stops at events and storage reads.** Soroban has no logging or tracing sink, so history older
  than the bounded alert list (newest 50) only exists in the event stream. See `docs/adr/0003-observability-from-event-helpers.md`.

## What this change does

Records the status above. It changes no code. The behaviour was read, not run, and no tests were added.
