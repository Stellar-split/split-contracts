# Issue #1275: Contract performance optimization (status)

**Status:** each requirement has a helper in `contracts/split/src/`, but most are not used by any entry point
and two are not compiled at all. This note lists which. No code is changed.

## Requirements against the code

| Requirement | Helper | Compiled? | Used by an entry point? |
|---|---|---|---|
| Operation caching | `tx_result_cache.rs` (issue #1172): fixed-capacity TTL cache with hit/miss stats | Yes (`mod tx_result_cache;`) | No |
| Operation caching (read-through) | `lazy_loader.rs` (issue #1018) | **No**: there is no `mod lazy_loader;` in `lib.rs` | No |
| Batch processing | `batch_processor.rs` (issue #1016): validated, chunked batches; `aggregation.rs` (issue #1022) coalesces requests per destination | `aggregation` yes (`pub mod aggregation;`); `batch_processor` **no** | No |
| Query optimization | `analytics.rs` keeps per-query metrics (`load_query_metrics`, `save_query_metrics`, imported in `lib.rs`); see `docs/ISSUE_1091_QUERY_CACHING_STATUS.md` | Yes | Metrics yes; no result caching |
| Resource pooling | `pool.rs` (issue #1020): bounded pool of reusable execution slots | Yes (`pub mod pool;`) | No |
| Measurement | `record_compute_usage` and `get_compute_cost_report` (issue #924) are live; `perf_profiling.rs` (issue #1190) reports on them | Yes | `perf_profiling` no |

## Gaps

- **The helpers are not connected.** Declared modules with no call sites do not change gas use. Wiring needs
  storage and entry-point decisions (for example where a cache lives, and what invalidates it) that belong with the
  maintainers.
- **Two helpers are not compiled.** `lazy_loader.rs` and `batch_processor.rs` have no `mod` line, so a build does not
  check them.
- **Soroban fits caching poorly.** Contract storage is the only cross-call memory, and reading a cache entry costs
  a storage read. A cache pays off only where it replaces more work than that read.

## What this change does

Records the status above. It changes no code. The behaviour was read, not run, and no tests were added.
