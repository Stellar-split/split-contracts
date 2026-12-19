# Issue #1270: Permission delegation (status)

**Status:** delegation exists in two forms. The live one is all-or-nothing. The one with permission levels,
expiry, revocation and tracking (`invoice_delegation.rs`, issue #1185) is a helper that no entry point uses.
No code is changed.

## Requirements against the code

| Requirement | Where it is | Result |
|---|---|---|
| Delegation creation | Live: `delegate_invoice(invoice_id, delegate)`, `set_delegation(invoice_id, on_behalf_of, delegate)`, `authorise_delegate(beneficiary, delegate)` in `contracts/split/src/lib.rs`. Helper: `DelegationRegistry::grant`. | Live for the single all-rights delegate; levels exist only in the helper. |
| Permission grants | Helper: `DelegationLevel` (`View`, `Manage`, `Full`) and `DelegatedAction`; `DelegationRegistry::authorize` checks an action against the delegate's active level. Live code has no levels. | Helper only. |
| Revocation support | Live: `revoke_delegate(invoice_id)`. Helper: `revoke`, `revoke_all`, optional expiry (`is_active`). | Live for one delegate; richer in the helper. |
| Delegation audit | Helper: `get`, `level_of`, `active_count`. Live: `get_delegate(invoice_id)` returns the current delegate only. | Partial. |

## Gaps

- **Not wired.** `mod invoice_delegation;` is declared but `lib.rs` never calls into it. An invoice creator cannot
  grant a `View` or `Manage` delegation today.
- **Fixed capacity.** `MAX_DELEGATIONS` is 16 in the helper's table; a contract would need per-invoice storage.
- **No expiry on live delegation.** `delegate_invoice` has no expiry argument.

## What this change does

Records the status above. It changes no code. The behaviour was read, not run, and no tests were added.
