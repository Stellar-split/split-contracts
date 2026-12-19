# Invoice portal operations

Issues #1241 through #1244 add bounded, invoice-backed operations for a
portal or SDK.  They deliberately keep bytes, document rendering, and search
tokenisation off chain: Soroban is the source of truth for the invoice state,
not an unbounded document or reporting store.

## Entrypoint map

| Portal action | Contract entrypoint |
| --- | --- |
| Record or list attachment metadata | `add_invoice_attachment`, `list_invoice_attachments` |
| Index and query normalised text terms | `add_invoice_search_term`, `search_invoices` |
| Obtain canonical export data | `export_invoice` |
| Create, inspect, or release an invoice escrow | `create_escrow_account`, `get_escrow_account`, `release_escrow_account` |

The attachment URI and selected export format are descriptive inputs. Neither
authorises a remote fetch nor changes the transfer rules applied by the
existing invoice lifecycle.

## Attachments

`add_invoice_attachment` records a content hash, URI, media type, byte size,
and creation timestamp.  Only the creator or a co-creator can add metadata
while an invoice is pending.  The contract accepts at most 16 attachments per
invoice and each declared file must be no larger than 10 MiB.  Document bytes
are never uploaded to contract storage.  A consumer must fetch a URI itself
and compare its content hash with `content_hash` before treating it as the
attached document.

`list_invoice_attachments` returns this metadata.  It intentionally returns
no file contents or credentials.

## Search and filtering

The contract exposes a bounded term index rather than an unbounded scan of
invoice text.  A client normalises and tokenises human text, calls
`add_invoice_search_term` for each term while the invoice is pending, and
uses `search_invoices` for each query term.  Multi-term intersection remains
client-side.  Results can be narrowed by lifecycle status and an inclusive
deadline range, then sorted by id, deadline, or funded amount.  Each term has
at most 100 indexed invoice ids and a query returns at most 100 ids.

This design makes the full-text search vocabulary explicit and avoids a
storage- or CPU-unbounded substring search on a smart contract.

## Exports

`export_invoice` returns an `InvoiceExportRecord`, the canonical data needed
to render an invoice export.  `InvoiceExportFormat::{Json,Csv,Pdf}` tells the
caller which client-side renderer was requested.  JSON, CSV, and PDF bytes
are purposely generated off chain, so a PDF renderer cannot make contract
state non-deterministic or consume a transaction's resource budget.

## Managed escrow account

`create_escrow_account` creates one invoice-backed escrow-account record.  It
does not deploy a second account or move tokens: the existing split contract
vault remains the sole custodian.  `get_escrow_account` derives the live
balance and state from the invoice, so normal payments, releases, refunds,
and expiry stay authoritative.  `release_escrow_account` is creator or
co-creator authorised and routes into the existing release machinery; all
existing funding, dispute, and pause checks are preserved.

## Upgrade note

The implementation adds three persistent key shapes: attachment metadata,
term-index membership, and escrow accounts.  These shapes are included in
the storage-key snapshot.  Existing invoice XDR records are unchanged, so no
invoice migration is required for this feature.
