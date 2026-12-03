---
type: analysis
tags: [aifina, research-archive]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/archive/ERP-IMPL/research/P7-design-rag.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Archive/ERP-IMPL/research/P7-design-rag.md"
archive_git_blob: aa05d23ff8b72201898b6bf1a2adfbdf1400fd6a
---

# P7 — evidence / retrieval note

Дата: 2026-09-27. RAG:— (repo-grounded). Внешний поиск не проводился:
проход транскрибирует замороженный дизайн и реальные локальные API, не выбирает
новые версии SDK/зависимостей, не подтверждает актуальность законодательства,
цен, лицензий или доступность внешних сервисов. Соответствующая верификация
остаётся на boundary внешнего publisher/product implementation.

Решающие чтения:

- `plans/erp/00_MASTER_PLAN_V3.md` §9/§12.2: IT порядок, X5, notifications/auth prerequisite.
- `plans/erp/01_Data_Model_and_Tax_Engine.md` §2.4–2.6/§4/§6/§9: Ledger и .atcp инварианты.
- `plans/erp/02_Codebase_Architecture.md` §2.4/§3: ownership/data-only SQL, 16+5.
- `packages/axioma_data/lib/src/tenancy/org_data_access.dart`: finance port отсутствует.
- `packages/axioma_data/lib/src/schema/schema_module.dart`: typed schema, без raw SQL escape.
- `packages/axioma_data/lib/src/projections/projection_builder.dart`: source contract,
  checkpoint проверяет порядок/конечный head, но полноту внутри prefix гарантирует source.
- `packages/axioma_tax/lib/src/domain/calculate.dart`: raw внутри round(raw), TaxResult
  его не экспортирует; `_floor` в trace недостаточен для D54/D55.
- `packages/axioma_tax/lib/src/application/payer_state.dart`: один effectiveDate
  на PayerPosting; отсюда classified groups, а не одна дата на весь документ.
- `packages/axioma_tax/lib/src/infrastructure/repositories/payer_state_repository.dart`:
  атомарная materialization/checkpoint, существующий projection lock.
- `plans/ERP-IMPL/findings/P6.4-completion.md`: PT-14/PT-15 ещё требуют actual Ledger.
- `plans/ERP-IMPL/decisions/D43-oss-first-ui.md`: действующее решение OSS-first.
- `plans/ERP-IMPL/decisions/D47-module-api-schema-followup.md`: owner-side manifest follow-up.

Reuse: live Brain `02-Knowledge/00-Strategy/Ecosystem_Tech_Radar.md`, Dart/Flutter
и §2 прочитаны локально. Finance/tax → use-package, rule 2, строка:
«Финансовый движок | axioma_finance + axioma_tax». Persistence повторно использует
data/Drift; не создаётся новая DB-абстракция. Sync → axioma_sync. Distribution →
RegHub. PHP runtime не переносится в Dart; новые package count/stack не выбраны.

Продуктовые планы обнаружены read-only в repo aifina `plans/2026.07.27-AIFINA`
и repo airesto `plans/AIRESTO`; их код/статусы не изменялись и готовность не заявлена.
Raw/no-search provenance: `plans/ERP-IMPL/artifacts/P7-design-rag/README.md`.

## Refresh после P7.4 — finish D65

Начальные чтения выше описывают момент до P7.1 и сохранены как provenance.
На finish переиспользованы D58–D64, terminal journal и P7.4 validation receipt.
D63 сверено с §3.1 архитектурного канона и pubspec receipt/assistant: прямой
доступ к data нужен durable очередям. D64 явно сохраняет внешнюю приёмку pending.
Досье §4 и пример §8 приведены к этим решениям; обязательства P7.5–P7.8
не ослаблены. Новых внешних фактов/версий не выбирали, внешний поиск не нужен.
Продуктовые тесты не повторялись; текущий проход проверяет плановые контракты.

## Refresh D72 — 2026-09-28

Локально проверены D70/D71, текущие P7.7/P7.8 specs, terminal journal,
validation/SDK receipts и хеши связанных логов. Исходные наблюдения выше
сохраняют дату/provenance. Применимость внешней приёмки теперь разделена
с SDK acceptance по явным решениям владельца. Внешних фактов этот finish
не утверждает; повтор P8.1 и новая проверка версий остаются отдельной задачей.
Доказательства finish — `artifacts/finish-D72/`, сведение — D72.
