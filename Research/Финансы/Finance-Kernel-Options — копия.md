---
type: architecture
tags: [infrastructure, finance, reuse, kernel-options, w-01]
created: 2026-10-12
updated: 2026-10-12
status: reuse-recommended-kernel-unproven
parent: "[[Ecosystem-Overview]]"
archive_source: "Infrastructure/Workspace/Domains/Finance/Finance-Kernel-Options.md"
archive_git_blob: f7fe56ccd812fddfa3869a9334322182236bc59f
---

# Billium ↔ AiFina: common mechanisms and separate books

I-20/X-03/X-43; user asks to investigate shared package possibilities and the 1C approach. **Recommendation:** reuse existing values/financial writer/delivery first; common wire and fixtures now, Billium obligations/payment-allocation subledger as baseline. FinancialKernel remains an alternative, not a registered package or accepted extraction. [[Finance-Distribution-Recommendation-2026-10-12]], [[Finance-1C-Primary-Review-2026-10-12]].

## Responsibility and real consumer evidence

| Mechanism / data | Existing or documented consumers | Shared scope / retained owner |
|:--|:--|:--|
| Exact amount/currency/arithmetic | Implemented Dart SDK; prior inspected CoreX PHP value layer; Billium documented requirements | Reuse runtime value libraries + PHP/Dart conformance. Pricing/tax/FX decisions remain host policy |
| Invoice/open debt/payment allocation | Billium report/profile; AiFina consumes vendor invoice/payment facts for company recognition | Billing subledger owns seller obligations; company accounting maps facts, not a second writer of invoice rows |
| Balanced multi-leg immutable postings | SDK/AiFina company book; AiResto uses SDK foundation | Existing axioma_finance writer. Billium common-kernel requirement **not demonstrated** |
| Frozen publication/inbox/receipt | Existing SDK SyncStorage/SyncEngine; Billium/Commerz need analogous effects but different host/runtime APIs | Reuse contract vocabulary, retained receipts and existing source-owned delivery; not one generic Common/DB |
| Operational fact → accounting | Documented CRM/AiResto→AiFina consumers; proposed Billium/Commerz exporters | FinBridge contract/adapters with target-owned mapping; no additional general Ledger |
| Authority handover | Existing SDK ModeMigration/fences; local/cloud product requirement | Reuse same-schema migration primitive. Product control plane owns writer/routes/clone recovery |

A bill and accounting posting can refer to the same sale while answering different questions. Billing: what customer owes seller, how payments settle it, what refund/credit changes it. Accounting: which company's accounts/period/functional currency recognize that fact. Same amounts or similar rows do not demonstrate shared business lifecycle or one database writer.

## Does Billium require double-entry?

Original report §§Invoice-модуль (475–513), Partial refund/Allocation (834–862), PHP и Dart/Authority (967–1025) describes invoice/credit/payment/allocation and accounting export separately. Reviewed architecture does not establish Billium's chart of accounts, period close, company financial statements or revenue recognition mandate. Treat those requirements as **missing**, not prove they will never be needed.

Worked invariant without requiring GL: invoice net due 10000 minor units; captured/allocated 4000+3000; open debt 3000. Credit note 2000 plus refund 2000 after a settled 10000 sale reduces net obligation and allocation to 8000, keeping captured-minus-refunded money consistent. Prepayment 10000 with later allocation 2500 leaves 7500 unapplied monetary credit; non-monetary service grants are separate. Concurrency/idempotency and conservation are mandatory even without company GL.

Potential reason to add an internal double-entry subledger: multiple monetary prepaid liabilities, fee/settlement suspense balances, multi-party payable flows or auditable financial statements that need balanced movements and reversals. First name a consumer operation, exact accounts/invariant, correction, writer and report. A generic label “financial” or vendor ledger schema is not that evidence.

## Lessons from 1C, bounded primary verification

Official platform pages distinguish accumulation registers (resources/dimensions/settlements) from accounting registers linked to charts. Accounting registers can operate with or without correspondence; debit/credit is selected configuration. Documents drive configured posting algorithms and source references. In the **documented Drive default-accounting example up to 1.6.2**, settlement accumulation and accounting entries are separate tables/reports; manual GL changes do not change supplier balances.

Primary URLs and edition limits: [[Finance-1C-Primary-Review-2026-10-12]]. Perplexity FA-01 suggested the same separation but missed the Drive ≤1.6.2 note; primary source takes precedence. Our inference is mechanism/policy separation, not equivalence to 1C's proprietary implementation, immutable SDK journal or immediate safe two-writer behavior.

## Reuse gate against live ecosystem radar

Read `02-Knowledge/00-Strategy/Ecosystem_Tech_Radar.md` in this iteration. Relevant exact lines: 76/163 “Финансовый движок | axioma_finance + axioma_tax”; 78/162 “Offline-first синхронизация | axioma_sync”; 150 “CRM↔Fin мост (операционные фин-факты) | контракт FinBridge (spec+SDK php/dart, поверх axioma_sync)”. These are registry intent; current source determines available mechanisms.

| Unit | Verdict / rule | Evidence and limit |
|:--|:--|:--|
| Dart posting/delivery | **use-package, rule 2** | Existing finance/tax/sync source covers same-language responsibility; no replacement kernel/queue |
| Cross-runtime Money/wire | Reuse runtime packages + **keep-per-project, rule 5** for implementations | Rule 1 does not select a new vendor/pin without API/support acceptance; rule 2 reuses existing code; no common PHP+Dart application binary |
| FinBridge | Existing documented thin contract; rule 4 direction if adapters required | No new registry entry; source/target accounting policy remains external, runtime extraction needs two concrete adapters |
| FinancialKernel | **No build-new verdict yet** | Rule 1/2 precede extraction; existing Ledger covers Dart, Billium GL need absent. Rule 3/7 cannot fire from table resemblance |

PHP MoneyPHP/Brick Money, TigerBeetle and Fineract remain bounded previously reviewed alternatives in [[Primary-Verification-2026-10-12]]. Money libraries are not book writers; transfer/service models do not automatically cover ERP document/tax/period policy. No latest-version/licensing/vendor adoption is declared here.

## If common posting kernel becomes justified

Policy-free responsibility would be exact balanced legs within an explicit book, immutable append and linked reversal, stable command fingerprint/result, and transaction/storage ports enforcing one writer. Real consumers must independently need that same operation. Account applicability, financial periods, recognized revenue, tax/FX rules, seller settlement and commercial rights stay in owning policies.

Options: (1) spec+runtime adapters; (2) extract a narrow Dart finance core and separately conforming PHP implementation; (3) shared service with thin clients; (4) reuse whole private ERP runtime in a headless service. Option 1 is recommended now. Option 2 requires proof of policy seams/storage contracts; option 3 adds offline/service costs; option 4 preserves implementation but adds a Dart service behind PHP. None implies shared physical tables for vendor and customer books.

Current FinSchemaModule requires core/ref/doc/regc/tax/sys; FinanceContext/FinanceStorage use trusted OrgDataAccess; Ledger includes document/account/period/tax/FX/audit policy. Moving the existing directory is not neutral extraction. Do not add generic ports that merely expose those internals. [[Finance-Implementation-Prerequisites]] records evidence gates, interfaces, compatibility and remaining business facts.
