# Issue #1276: Contract versioning system (status)

**Status:** two versioning layers exist. Schema versioning is live. Semantic-version bookkeeping, upgrade
manifests, rollback and history exist in `contract_upgrade.rs` (issue #1010) but no entry point calls them. No code
is changed.

## Requirements against the code

| Requirement | Where it is | Result |
|---|---|---|
| Version tracking | Live: `schema_version` in `migrations.rs`, `CURRENT_SCHEMA_VERSION` is 3, and `require_schema_current` guards entry points. Module only: `contract_upgrade::get_version` / `init_version` keep a `ContractVersion { major, minor, patch }`. | Schema version live; semantic version not wired. |
| Upgrade logic | Live: `propose_upgrade`, `execute_upgrade`, `cancel_upgrade` in `contracts/split/src/lib.rs`. Module only: `propose_manifest`, `validate_upgrade`, `record_upgrade`, with a bounded history (`MAX_UPGRADE_HISTORY` 20). | Live path swaps the WASM; the manifest, validation and history are not used. |
| Rollback support | Module only: `record_upgrade(env, hash, is_rollback)` keeps the previous WASM hash and version, `assert_rollback_allowed` requires one and caps rollbacks at `MAX_ROLLBACK_COUNT` (3) until `reset_rollback_counter`. | Not wired. |
| Compatibility checks | Module only: `ContractVersion::is_upgrade_of` (a new version must be greater) and `validate_upgrade` (manifest present, and so on). Live: `require_schema_current` refuses to run on stale storage. | Schema check live; version check not wired. |

## Gaps

- **Not wired.** `pub mod contract_upgrade;` is declared; `lib.rs` has no references to it. `execute_upgrade` does not
  record a version or keep the previous hash, so a rollback cannot be validated.
- **Rollback depends on the admin.** The module's own comment says the current WASM hash is not readable on Soroban, so
  the previous hash has to come from a manifest the admin supplies.

## What this change does

Records the status above. It changes no code. The behaviour was read, not run, and no tests were added.
