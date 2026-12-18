# Invoice lifecycle controls

This note documents the invoice lifecycle controls introduced for issues
#1237 through #1240. They are additive contract entry points; existing invoice
creation, payment, release, and refund entry points retain their behavior.

## Expiry, grace, and archival

`notify_expired(invoice_id)` remains permissionless after the deadline. It
marks a pending invoice as `Expired` and emits the existing `invoice_expired`
event, whose data includes the invoice id, deadline, funded amount, and
creator. Indexers can therefore distinguish an empty expired draft from an
invoice whose payer funds still need recovery.

An expired invoice with `funded == 0` is auto-archived in that same call. A
funded invoice is never archived at expiry: its payment records remain live
through the configured `refund_grace_secs` period. `refund(invoice_id)`
enforces that grace period for lazily expired pending invoices, emits the
existing refund/state events, and archives only after the terminal refund has
completed. `archive_invoice` and `archive_invoices_batch` also accept the
unfunded-expired case for deterministic recovery sweeps.

## Custom recipient percentages

Creators can set a payout schedule with:

```rust
set_invoice_custom_percentages(caller, invoice_id, ratios, denominator)
preview_invoice_custom_percentages(total, ratios, denominator)
clear_invoice_custom_percentages(caller, invoice_id)
```

The caller must be the primary creator, the invoice must be pending and
unfunded, `ratios.len()` must match the recipient count, every ratio must be
positive, and the sum must equal the positive `denominator` exactly. The
preview function uses the largest-remainder method, so its integer outputs
always sum to the supplied total; equal remainders break ties by recipient
order. `clear_invoice_custom_percentages` is explicit so a recipient edit
cannot silently rewrite a configured payout schedule.

## Display memo and note

Payment matching continues to use the existing fixed-size memo hash. The new
display fields are intentionally separate, creator-managed metadata:

- `set_invoice_display_memo` / `get_invoice_display_memo`: up to 128 bytes.
- `set_invoice_note`: up to 1,024 bytes, stored in the existing versioned
  `InvoiceMeta` record alongside its priority.
- `get_invoice_note`: returns the metadata record, including the new note.

Both writers require the caller to be the creator or an existing co-creator.
They are limited to pending invoices for memos; notes remain metadata and do
not participate in settlement arithmetic.

## Recipient management and access control

The creator may add, remove, or rebalance recipients only while an invoice is
pending, undisputed, and unfunded. Addresses are validated before insertion or
rotation, duplicate recipients are rejected, and removal preserves the total
amount with deterministic proportional redistribution. `remove_recipient` is
the public name for the existing rebalance-based removal flow. A custom
percentage schedule must first be cleared before recipients change, then a
new schedule may be set against the new list.
