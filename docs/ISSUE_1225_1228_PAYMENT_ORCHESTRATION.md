# Payment orchestration: multi-token, waterfall, conditional and batch flows

This document describes the bounded payment APIs introduced for issues #1225
through #1228. All amounts are integer token units. No operation uses floating
point arithmetic or holds newly-distributed funds in the split contract.

## Multi-token distributions

`distribute_multi_token_payment` accepts up to eight unique SEP-41 token legs,
a recipient list, and recipient basis-point shares. It validates every token
balance, each fee rate, duplicate-token input, and that shares sum to 10,000
before making its first transfer. For each token, the fee is sent to the fee
recipient and the net is distributed using the largest-remainder algorithm.
The returned `MultiTokenDistribution` records gross amount, fee, net amount
and each recipient payout.

`preview_multi_token_distribution` runs the same validation and calculation
without transfer or authorization, for clients that need a preflight result.
If a later transfer fails, Soroban transaction atomicity reverts all legs.

## Waterfalls

`execute_payment_waterfall` pays capped recipients in ascending priority order.
At most one `fallback` recipient may be supplied; it receives the remainder
after every capped payment. If no fallback is configured, the remainder stays
with the payer. The contract saves `WaterfallState`, keyed by payer and the
caller-provided waterfall id, and emits `wf_exec` for auditability.
The record uses persistent storage and receives the standard persistent-entry
TTL bump; its key is listed in `STORAGE_KEY_REGISTRY.md`.
`waterfall_id` is payer-scoped and one-time: a completed state cannot be
overwritten by another execution.

## Conditional payments

`execute_conditional_payment` supports `Always`, ledger lower/upper bounds,
and a payer-balance condition. It transfers only after the condition succeeds:

- `cond_pay` is emitted for a completed transfer.
- `cond_skip` is emitted for a condition that is currently false.

Invalid amounts and invalid balance thresholds are rejected rather than
silently treated as a failed condition.

## Events

| Topic | Data | Meaning |
| --- | --- | --- |
| `(mt_dist, token)` | `(payer, gross, fee, net)` | A multi-token leg was settled; the returned distribution contains the ordered recipient payouts. |
| `(wf_exec, payer, waterfall_id)` | `(gross, fee, distributed, remainder)` | A waterfall was evaluated and its final state was stored. |
| `(cond_pay, token)` | `(payer, target, amount)` | A conditional payment was executed. |
| `(cond_skip, token)` | `(payer, target, amount)` | A conditional payment was skipped because its condition was false. |

## Batches

The pre-existing `open_payment_batch`, `add_to_payment_batch`,
`execute_payment_batch`, `cancel_payment_batch`, and `get_payment_batch` APIs
provide the persisted batch lifecycle. A batch validates all items and settles
them atomically with one token transfer; its `PaymentBatchStatus` records
`Open`, `Executed`, or `Cancelled`. `BatchExecutionReport` and
`get_batching_stats` expose per-batch and cumulative gas-saving information.
