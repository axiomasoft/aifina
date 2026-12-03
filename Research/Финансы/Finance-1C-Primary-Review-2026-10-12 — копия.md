---
type: evidence
tags: [infrastructure, finance, 1c, primary-verification]
created: 2026-10-12
updated: 2026-10-12
status: bounded-primary-verified
parent: "[[Ecosystem-Overview]]"
archive_source: "Infrastructure/Research/Evidence/Finance-1C-Primary-Review-2026-10-12.md"
archive_git_blob: 029c1853d2bf86c9250ea501bdad7f049ffb7dd1
---

# 1C primary review for finance reuse

Retrieval 2026-10-12, this iteration, web search/open of official 1C/1Ci pages. RAG:✅. Perplexity [[Perplexity-FA-01-2026-10-12]] supplied useful recommendations; primary checks below independently verified only the stated public concepts, never private SDK facts. Exact Perplexity query/body/sources/timestamps are in `Perplexity-Finance-FA-01-Raw-2026-10-12.json`. Existing Billiot original and historical research remain unchanged.

| Claim | Independently read primary source / scope | Limitation |
|:--|:--|:--|
| Accumulation registers support numeric resources by dimensions, movements, balances/turnovers, recorder/line/period, and mutual settlements | https://v8.1c.ru/platforma/registr-nakopleniya/ — Structure, Recorder, Uniqueness, Register kinds | Platform 1C:Enterprise 8 conceptual page; no exact current patch/edition pin |
| Accounting register binds chart; correspondence mode provides required debit/credit fields, non-correspondence mode has single Account field | https://v8.1c.ru/platforma/registr-buhgalterii/ — Structure | **Double-entry is a selected register mechanism**, not every monetary record; no storage API equivalence to SDK established |
| Posting algorithms and register dimensions/resources are configured by application/document logic | Same register pages; https://1c-dn.com/library/tutorials/practical_developer_guide_creating_register_records_of_document/ | Shared platform machinery does not make product accounting policies identical |
| Concrete script types include AccountingRegisterRecord.<name>, AccountingRegisterExtDimensions.<name>, AccountingRegisterRecordKey.<name> | https://1c-dn.com/library/tutorials/practical_developer_guide_accounting_register_script_objects/ | RecordSet diagram itself not read as API text; no guessed method signatures or source commit |
| Supplier invoice can feed inventory/supplier-balance accumulation registers and separate accounting register; manually adjusting accounting entry does not alter supplier balance report | https://kb.1ci.com/1C_Drive/Guides/1C_Drive_User_Guide/Default_accounting/Accounting_journal_entries/ | **Page explicitly limits full default-accounting support to Drive ≤1.6.2**; not a claim about latest Drive behavior |

Perplexity said the Drive page lacked a release number. Primary body contains the ≤1.6.2 limitation; use the latter. It also cannot establish current commercial edition, immutable/storno-only behavior, runtime transaction equivalence, original-session provenance or multi-writer safety for Axioma.

Our inference: borrow separation of mechanism and application policy, source-document provenance and multiple independent registers. A settlement/allocation balance can be a subledger without making it the company's chart of accounts. Share exact values/wire/conformance first; retain Billiot obligations and AiFina company books separately. Register storage similarity is not evidence for shared database ownership or a common GL package. [[Finance-Kernel-Options]], [[Finance-Distribution-Recommendation-2026-10-12]].

Search queries: `site.1c-dn.com accumulation registers accounting registers recorder chart of accounts`; `site.v8.1c.ru регистр бухгалтерии регистр накопления план счетов платформа`. Six official URLs opened, including the script API and Drive page. No 1C executable, proprietary configuration source, latest release or edition audit was performed.
