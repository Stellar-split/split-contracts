# Issue #1101: Payment failure tracking (status)

**Status:** partly covered. Failed payouts to recipients are tracked, with a reason and a retry. Failed
payment attempts by payers cannot be tracked on chain.

## Why payer failures are not stored

A `pay` call that fails reverts the transaction, so nothing it would write survives. A contract cannot
keep a record of a payment that was rejected by the same transaction. Failed payer attempts are visible
in the transaction results that wallets, RPC providers and indexers keep. The error code in each result
is explained in [`ERROR_CODES_SPLIT.md`](./ERROR_CODES_SPLIT.md).

## What is tracked: failed payouts

When a transfer to a recipient fails during release, the contract catches it, keeps going with the other
recipients, and records the failure:

| Requirement | Where it is in `contracts/split/src/lib.rs` |
|---|---|
| Failure tracking | `record_failed_payout(env, invoice_id, recipient, amount, reason)` stores the owed amount under `failed_payout_record_key`, retry metadata under `failed_payout_retry_key`, and adds the recipient to `failed_payouts_key`. `get_failed_payouts(invoice_id)` returns recipient addresses; `get_failed_payout_retry(invoice_id, recipient)` returns the amount, state, attempt count, and next eligible ledger. |
| Reason codes | The reason is a string. Every current call site passes `"TransferFailed"`. It is published in the `PayoutFailed` event (topics `(split, PayoutFailed, invoice_id)`, data `(recipient, amount, reason)`). Retry scheduling emits `(split, pay_rtry, invoice_id)` with recipient, attempt count, due ledger, and state. |
| Retry logic | `retry_failed_payout(invoice_id, recipient)` requires recipient authorization and applies exponential ledger backoff. It stops after five transfer attempts. `claim_pending_payout` and `claim_fallback` remain available recovery paths. |
| Failure analysis | A watcher can read `PayoutFailed` events, and the audit log gets a `pay_fail` entry. |
| Failure stats | Not present. There is no counter of failed payouts and no per-reason breakdown. |

## Remaining gaps

- There is a single reason string, so analysis by reason needs more than one value.
- Payer-side failures still cannot be stored inside a reverted payment transaction; clients must use
  transaction results for those failures.
