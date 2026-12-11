# QuickBooks Online file-export identity spike

Status: adjudicating evidence spike for blueprint lane PR20a  
Date: 2026-12-11  
Scope: documentation and evidence only. No production migration implementation.

## Decision

**QuickBooks Online file exports must use hash-only degraded object identity for v1.** The reviewed public evidence does not establish that file exports provide stable object IDs, object versions, mutation timestamps, or machine-readable tombstones across the required journal and bank-row object families. Transaction IDs are only partially evidenced for the Journal report in QuickBooks Online Advanced, not as a stable cross-tier, cross-region file-export contract.

Consequences:

1. The initial one-time file-import lane may proceed because it consumes one immutable snapshot and does not require cross-export object supersession.
2. File-based object-level delta import and file-based parallel-run identity claims are **not approved**. An edited exported row cannot be distinguished from a new row plus a missing row.
3. Parallel-run comparisons may use period/control-total/report comparisons and explicitly labelled row-hash exception evidence, but must not claim exact per-object QuickBooks lineage unless later empirical evidence proves stable exported identifiers.
4. QuickBooks API entities do have stronger documented identity semantics (`Id`, `SyncToken`, metadata timestamps, and CDC), but that evidence is API-only and does not upgrade file-export semantics.

## Evidence matrix

Legend: **official** = Intuit help/developer documentation; **official-community** = QuickBooks Team/moderator answer; **corroborating** = third-party or published sample evidence; **absent** = no affirmative evidence found, not proof of absence.

| Export surface / object family | Stable object ID | Version / mutation timestamp | Tombstone / deletion evidence | Complete repeatable extract evidence | Verdict |
| --- | --- | --- | --- | --- | --- |
| Export Data ZIP: General Ledger, Journal, Trial Balance, lists | No documented object ID in the export help. Intuit says reports and lists are exported as Excel files in one ZIP, but documents report/list content rather than entity identifiers. | No exported `SyncToken`, version, create time, or update time documented. | None documented. | Repeatability depends on same report configuration and unchanged source data; no export-generation contract documented. | **Hash-only** for v1. [E1] |
| General Ledger report | QuickBooks Team answer says General Ledger reports do **not** include a Transaction ID option. | No version/timestamp evidence. | None. | Published sample layouts contain date/type/number/name/memo/split/amount/balance fields, no stable object ID; layouts differ by amount representation. | **No stable identity**. [E5][E8] |
| Journal report | Transaction ID is available only in QuickBooks Online Advanced according to a QuickBooks Team answer. This is partial positive evidence, not a cross-tier contract. | No exported object version or mutation timestamp evidenced. | None. | Community evidence describes hit-or-miss availability across product tier/live/sample books and old/new layouts. | **Conditional supplemental identity only; not sufficient for v1 stable identity**. [E5][E6] |
| Bank-feed row export (`For review`) | No documented stable bank-row ID. Evidence describes exporting visible bank transactions to Excel/CSV. | No version/timestamp evidence. | None. | Export is one account at a time in third-party guidance; QuickBooks Team evidence says payee behavior differs between `For review` and categorized surfaces. No identity contract. | **Hash-only row fingerprint**. [E7][E9] |
| Manual bank CSV format | Not an export surface. Intuit's CSV import contract is only Date/Description/Amount or Date/Description/Credit/Debit. It contains no bank-row identity field. | None. | None. | Not applicable. | Confirms banks/CSV files cannot be assumed to carry stable IDs. [E2] |
| Account/customer/supplier/employee list exports | No stable object ID documented. Account List sample contains account number/name/type/detail type/description/balance. | None. | None. | Same-list repeatability not documented. | **Hash-only plus mapping approval**. [E1][E8] |
| Deleted transactions / audit log | Audit log can show details of deleted saved transactions manually, but Intuit states there is no available report for deleted transactions. | No export object version contract. | Human-facing audit evidence exists, but not a machine-readable tombstone export contract for migration delta. | Audit log history is not a complete repeatable migration extract in the reviewed evidence. | **No usable file-export tombstones**. [E3] |
| QuickBooks API entities (contrast only, not file evidence) | `Id` is the unique entity identifier; `SyncToken` is the entity version used for update locking. | `MetaData.CreateTime` and `MetaData.LastUpdatedTime` are documented read-only timestamps. | CDC can return deleted objects within its documented window. | CDC returns full payloads, tracks changes for up to 30 days, and caps responses at 1000 objects. | Stronger API semantics, but irrelevant to file-export approval. [E4][E10][E11] |

## Repeat-export identity comparison

No live QuickBooks tenant or repeated export pair was available to this spike. No empirical repeat-export comparison was fabricated.

The available comparison is weaker and is treated only as corroborating layout evidence:

- Three published fictional General Ledger export samples share title rows and business columns but expose no stable transaction/object identifier. One sample uses `Amount`; two use `Debit`, `Credit`, and `Amount`, demonstrating layout variability even in the small sample set. [E8]
- A migration-kit layout contract explicitly warns that QuickBooks Online lets users add, remove, and rename columns and that classic/enhanced report views can label them differently. [E8]

Because the safety-critical question is whether identity can be relied on across exports, lack of positive repeatable-export evidence must be treated as failure of proof. The migration system cannot assume identity it cannot verify.

## Degraded semantics required by the control plane

File-import object identity must therefore be represented as follows:

1. **Hash-only object identity.** The source identity key is derived from canonical normalized row content plus enough source context to avoid collisions (artifact/batch scope, report/object type, account/section where applicable, and deterministic duplicate ordinal). It is a fingerprint, not a QuickBooks object ID.
2. **Edits are not supersessions.** If a source row changes, its hash changes. The new row is a new hash-only object and the old row is missing from the later extract; the file evidence cannot prove that both rows are versions of one logical QuickBooks object.
3. **No authoritative tombstones.** Absence from a later export may mean deletion, report-filter change, export omission, or changed row identity. It can create an exception/reconciliation signal only, not an authoritative source tombstone.
4. **Duplicate rows require deterministic ordinal disambiguation.** Identical legitimate rows must receive stable ordinals only after a documented canonical ordering. Ordering instability becomes a data-quality exception.
5. **Supplemental Transaction IDs are evidence, not proof.** When a QuickBooks Online Advanced Journal export includes Transaction ID, store it as supplemental source evidence. It may help an accountant investigate, but v1 migration semantics must not depend on it until repeat-export fixtures prove tier/region/layout behavior.
6. **API semantics remain out of scope.** API `Id`/`SyncToken`/CDC evidence must not be used to claim file-export stability. If exact object-level delta is required, that is a future API-lane decision, not a file-lane assumption.

## Gate outcome for downstream lanes

- PR21 initial file intake/parsing: may proceed using immutable artifacts and hash-only identity because initial migration is snapshot-scoped.
- PR29 file-based delta/parallel-run: **blocked for object-level exactly-once claims** unless a later spike produces repeated real tenant exports demonstrating stable identifiers and deletion behavior.
- Parallel-run reporting: allowed as report/control-total comparison plus exception evidence; not as authoritative per-object state comparison.
- Corrective remediation: must treat hash-only mismatches as investigation signals and require accountant/owner review rather than automatic supersession.

## Evidence sources

- [E1] Intuit, “Export your QuickBooks Online data”: reports and lists export as Excel files in one ZIP; no stable object identity contract is documented. https://quickbooks.intuit.com/learn-support/en-us/help-article/list-management/export-reports-lists-data-quickbooks-online/L1xleDrLp_US_en_US
- [E2] Intuit, “Format CSV files in Excel to get bank transactions into QuickBooks”: manual bank CSV formats are Date/Description/Amount or Date/Description/Credit/Debit. https://quickbooks.intuit.com/learn-support/en-us/help-article/bank-transactions/format-csv-files-excel-bank-transactions-quickbooks/L4BjLWckq_US_en_US
- [E3] Intuit, “Use the audit log to re-enter deleted transactions in QuickBooks Online”: deleted transactions cannot be restored; audit log can show details; “There is no available report for deleted transactions.” https://quickbooks.intuit.com/learn-support/en-us/help-article/audit-log/use-audit-log-enter-deleted-transactions/L8RHvqYB4_US_en_US
- [E4] Intuit SDK documentation, `ModificationMetaData`: `CreateTime` and `LastUpdatedTime` are read-only entity timestamps. https://static.developer.intuit.com/sdkdocs/qbv3doc/ippdotnetdevkitv3/html/6778a6b6-f6c2-70fb-08e7-5aa13cbbc118.htm
- [E5] QuickBooks Community, “Transaction ID Missing from Reports”: QuickBooks Team states General Ledger reports do not include Transaction ID and Journal report Transaction ID is available only in QuickBooks Online Advanced. https://quickbooks.intuit.com/community/reports-and-accounting-32/transaction-id-missing-from-reports-114846
- [E6] QuickBooks Community, “Transaction ID now missing in QBOL Journal Report”: user-visible evidence of layout/product variability around Journal Transaction ID. https://quickbooks.intuit.com/community/reports-and-accounting-5/transaction-id-now-missing-in-qbol-journal-report-59762
- [E7] QuickBooks Community, “Exported Bank Transactions to Excel are missing Payee”: QuickBooks Team answers distinguish `For review` and categorized export behavior. https://quickbooks.intuit.com/community/reports-87/exported-bank-transactions-to-excel-are-missing-payee-178440
- [E8] ZeraBooks QuickBooks Online migration-kit samples and layout contract, including fictional General Ledger exports with no object-ID columns and variable amount columns. https://github.com/ZeraBooks/quickbooks-online-migration-kit/tree/main/samples/qbo-exports and https://github.com/ZeraBooks/quickbooks-online-migration-kit/blob/main/templates/qbo-report-layouts.json
- [E9] CSVtoQBO guidance on QuickBooks bank-line export surfaces; corroborating non-Intuit evidence that `For review` exports contain bank line data rather than a documented stable row identifier. https://csvtoqbo.com/blog/export-quickbooks-transactions-to-excel
- [E10] Intuit SDK documentation, `IntuitEntity.SyncToken`: entity version used for optimistic update locking. https://static.developer.intuit.com/sdkdocs/qbv3doc/ippdotnetdevkitv3/html/5d539a7b-9e16-5085-3ecc-e0ab5dff7504.htm
- [E11] Intuit developer blog, “Stay in sync with CDC”: CDC endpoint, entity IDs, full payloads, 30-day lookback, 1000-object cap, and deleted objects within the lookback period. https://blogs.intuit.com/2023/08/24/building-smarter-with-intuit-stay-in-sync-with-cdc/
