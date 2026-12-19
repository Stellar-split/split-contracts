# Issue #1266: Rate limiting and throttling (status)

**Status:** the requirements are implemented in `contracts/split/src/rate_limiting.rs` (issue #1008), but no
contract entry point calls it. The module is declared (`pub mod rate_limiting;`) and never used, so it does not
limit anything today. This note maps each requirement to the code and lists what is missing. No code is changed:
the change that would wire it in could not be built or tested in this run.

## Requirements against the code

| Requirement | Where it is | Result |
|---|---|---|
| Rate limit rules | `configure`, `get_config`, `remove_config`, `get_operations` keep a `RateLimitConfig` per operation symbol. At most `MAX_RATE_LIMITED_OPS` (20) operations. | Present in the module. |
| Throttle logic | `check` is a sliding-window counter per (operation, user). After a denial, `enforce` increments a violation streak and the next window is stretched exponentially, capped by `MAX_BACKOFF_MULTIPLIER` (32) and the config's `max_backoff_steps`. | Present in the module. |
| Quota tracking | `RateLimitState` per (operation, user) via `get_state`, `reset_user_state`; aggregate `RateLimitAnalytics` (`total_checked`, `total_denied`, `total_backoffs`, `denied_by_op`) via `get_analytics`, and `denial_rate_bps`. | Present in the module. |
| Error responses | `enforce` returns `Err(ContractError::RateLimitExceeded)` and emits a denied event carrying `retry_after_secs`. | Present in the module. |

## What is live instead

- `velocity.rs` (issue #912) is called on the payment path (`velocity::enforce` in `lib.rs`) and has an admin entry
  point, `set_velocity_config`. It limits payments per payer per window by count and amount, plus a cooldown.
- `lib.rs` has its own limiter: `set_rate_limit(admin, window_ledgers, max_payments)` and the per-invoice
  `enforce_invoice_rate_limit` / `record_invoice_rate_limit`.

## Gaps

- **No entry points.** Nothing in `lib.rs` calls `rate_limiting::configure`, `enforce` or `get_analytics`, so an
  operator cannot configure per-operation limits, and no operation is throttled by this module.
- **No call sites.** No contract function calls `rate_limiting::enforce`, so the exponential backoff never applies.
- **Two parallel limiters.** `set_rate_limit` and the velocity module overlap with this one. Pick one set of
  semantics before wiring, so a payer is not counted twice.

## What this change does

Records the status above. It changes no code. The behaviour was read, not run, and no tests were added.
