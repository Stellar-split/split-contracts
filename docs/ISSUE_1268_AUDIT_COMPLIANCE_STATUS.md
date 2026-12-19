# Issue #1268: Audit logging and compliance (status)

**Status:** the issue repeats the scope of #1009 and #1087. A per-invoice audit log is live; the contract-wide
compliance log in `audit_logging.rs` implements the rest but nothing writes to it. This note maps the
requirements and points to the existing analysis in `ISSUE_1087_AUDIT_LOGGING_STATUS.md`. No code is changed.

## Requirements against the code

| Requirement | Where it is | Result |
|---|---|---|
| Event logging | Live: `append_audit_entry(env, id, action, actor)` in `contracts/split/src/lib.rs` records an `AuditEntry { action, actor, timestamp }` per invoice; read with `get_audit_log(invoice_id)`. Not live: `audit_logging::append` (a contract-wide log with sequence numbers and event kinds) is never called. | Partial. |
| Change tracking | The per-invoice log records the action and actor for invoice mutations. Admin configuration calls (for example `set_treasury`, `set_creation_fee`) do not append an entry. See the gaps in `ISSUE_1087_AUDIT_LOGGING_STATUS.md`. | Partial. |
| Compliance reporting | `audit_logging.rs` provides `get_stats`, `count_by_kind`, `entries_in_range`, `get_entry`, `get_entries_from` and an `AuditReader` role gate (`add_reader`, `remove_reader`, `is_authorised_reader`). | Present in the module. Not exposed through any contract entry point. |
| Data retention | `audit_logging.rs`: `set_retention_secs` / `get_retention_secs` (default 90 days), `purge_expired`, a hard cap of 500 entries (`MAX_LOG_ENTRIES`), and an optional `data_hash` so the off-chain payload can be tamper-evident. | Present in the module. Not exposed. |

## Gaps

- **Not wired.** `pub mod audit_logging;` is declared, but `lib.rs` has no calls into it and no entry points for
  `add_reader`, `set_retention_secs`, `purge_expired` or the report functions.
- **Two logs, two meanings.** The per-invoice log is append-only; the compliance log evicts the oldest entry past
  500 and can purge by age. A regulator reading "immutable" has to know which log is meant.
- **No ledger sequence** in the per-invoice `AuditEntry`, only the timestamp.

## What this change does

Records the status above. It changes no code. The behaviour was read, not run, and no tests were added.
