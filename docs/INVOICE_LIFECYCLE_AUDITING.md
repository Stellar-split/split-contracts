# Invoice lifecycle auditing

Issues #1233 through #1236 use the split contract's existing invoice lifecycle
as the source of truth.  They do not create a second payment ledger or a
parallel invoice state machine.

## Payment audit records

Every standard, token-converted, bridge, and pooled payment now appends a
bounded `PaymentAuditEntry` alongside the existing sharded payment ledger.
The entry records payer, credited token amount, post-payment funded balance,
action, ledger, and timestamp.  `get_payment_audit(invoice_id, offset, limit)`
returns up to 50 records per call.  The audit index retains the latest 100
entries per invoice; consumers requiring complete history must use the payment
shards/events, which remain the accounting source of truth.

## Metadata and creation

Invoice creation already validates recipients, positive amounts, total overflow,
fees, deadlines, token capability, and all configured optional controls before
an incremented invoice ID is persisted.  `InvoiceOptions2.metadata_hash`
stores the digest for off-chain metadata at creation.  The hash is an integrity
reference, not a URI fetch or arbitrary unbounded on-chain custom field.

## Status and amendments

`valid_transition` defines the lifecycle matrix and
`can_transition_invoice_status` exposes it to callers.  Terminal states cannot
be reopened.  The existing amendment workflow is
`propose_invoice_change` followed by unanimous `approve_invoice_change` by the
creator/co-creators.  An amendment must change a field; proposed deadlines must
remain in the future.  Applying an amendment, or directly updating the metadata
hash, increments the invoice revision and appends to the immutable audit trail.
