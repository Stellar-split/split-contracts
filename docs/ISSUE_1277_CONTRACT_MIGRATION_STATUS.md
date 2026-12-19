# Issue #1277: Contract migration utilities (status)

**Status:** forward migration of stored data is implemented and used. Validation after a migration and rollback of a
migration are not. A planning helper exists but is not compiled. No code is changed.

## Requirements against the code

| Requirement | Where it is | Result |
|---|---|---|
| Data migration | `migrations.rs`: `run_pending_migrations` applies `migration_v2` then `migration_v3` in order, stamping the schema version after each. Entry points: `migrate(admin)` and `migrate_invoice(admin, invoice_id)` in `contracts/split/src/lib.rs`. The version is stamped after each step, so calling `migrate` again resumes where it stopped. A fresh contract is stamped by `init_schema_version`. | Present. |
| Transformation logic | `migration_v2` backfills a default `InvoiceMeta` for every existing invoice; `migration_v3` renames the storage key (read under the old key, write under the new one, remove the old). `migrate_invoice` upgrades one legacy-layout invoice record. | Present, hard-coded per version. |
| Validation checks | `require_schema_current` makes every entry point except `migrate` panic with `MigrationRequired` while storage is stale. There is no check that a migration produced valid data. | Partial. |
| Rollback procedures | None. A migration overwrites records in place and `schema_version` only moves forward. | Not present. |

## `upgrade_toolkit.rs`

`contracts/split/src/upgrade_toolkit.rs` (issue #1192) has `plan_migration` (steps between a stored and a target
schema version) and a resumable cursor for batched migration. `lib.rs` has no `mod upgrade_toolkit;`, so this file is
not compiled or used.

## Gaps

- **No undo.** Without a stored copy of the old records, a bad migration cannot be reversed on-chain. The state
  snapshot helper (`state_snapshots.rs`, issue #1278) is a building block for that.
- **No post-migration validation.** A migration should check the invariants that `contract_state_validation.rs`
  already defines before it stamps the new version.
- **No batching inside a step.** `migration_v2` and `migration_v3` loop over every invoice id in one call, so a
  contract with many invoices can run out of instruction budget partway through a step. `upgrade_toolkit.rs` is
  the intended batching layer but is not compiled.

## What this change does

Records the status above. It changes no code. The behaviour was read, not run, and no tests were added.
