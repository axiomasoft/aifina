---
type: analysis
tags: [aifina, research-archive]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/archive/ERP-IMPL/research/P7-design.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Archive/ERP-IMPL/research/P7-design.md"
archive_git_blob: 453397b6f9bb2bc0ff2571a7c1a02580070161d1
---

> D67 (2026-09-28): прежняя полная external acceptance P7.5 ниже — контракт
> отложенного backlog `docs/backlog/regcloud-external-acceptance.md`.
> Terminal P7.5 теперь SDK-only; production gates P7.6–P7.8 сохранены.

# P7 — implementation dossier (2026-09-27)

Это уточнение кодовой волны по замороженному канону, не исполнение IT-5–IT-12.
Сигнатуры ниже — целевые новые API; существующие API отмечены отдельно.
Имена новых private файлов можно уточнить при реализации без изменения гарантий.
Досье читается по секции выбранного item, вместе с его конечным Required Reads.

## 1. Подтверждённая карта кода

| Граница | Уже есть | Что требуется в P7 |
|:--|:--|:--|
| finance / regcontent | пустые баррелы, pubspec | P7.1: реализация Ledger и RC1–RC3 |
| data | OrgDataAccess, schema DSL, TemporalRepository, ProjectionBuilder | узкие финансовые операции внутри data; наружу без Drift/SQL |
| tax | calculate, TaxRuleResolver, TaxCalculationRepository, PayerStateRepository | сборщик finance facts и durable ProjectionSource; точный выход эмиссий |
| TaxResult | amountsPerTax и десятипольный trace | trace теряет дробный raw: нужен отдельный typed exact emission output |
| ProjectionSource | head(org), read(org, after, through) | устойчивый полный журнал по commit-порядку; EventBus не источник истины |
| docs/contracts | sync-protocol, test-perf-strategy, app-autoupdate-signing | P7.3 дополняет существующие контракты, не создаёт параллельные версии |
| module_api | незавершённая нормативная схема manifest (D47) | закрыть в P7.2 у владельца до consumption в UI |
| MCP / assistant | незакоммиченные прототипы/bridge | сохранить; использовать только после проверки контрактов, bridge вне workspace (D35) |

## 2. IT-5: финансовая транзакция

### 2.1 Domain / application

`domain/journal.dart`: immutable JournalEntry + JournalLine (>=2 legs),
EntryId/AccountVersionId на существующих ULID/OrgId. Все денежные поля — int minor.
Сохранять оригинальные currency/amount и baseAmount в functional currency.
Коллекции/JSON глубоко замораживать на границе; const-конструктор сам по себе
не делает входной mutable List неизменяемым. Reversal копирует замороженные
version IDs, суммы, курс, аналитики, taxCalculationId, ext; меняет side.

Целевой API (в finance, не расширять абстрактную грань contracts/DataAccess):

```dart
Future<Result<PostedEntry>> Ledger.post(PostRequest request);
Future<Result<PostedEntry>> Ledger.postSimple(SimplePostRequest request);
Future<Result<PostedEntry>> Ledger.reverse(ReverseRequest request);
Future<Result<PeriodCloseRecord>> PeriodCloseService.close(CloseRequest request);
Future<Result<PeriodCloseRecord>> PeriodCloseService.reopen(ReopenRequest request);
```

Org/actor берутся из host-bound контекста; caller не передаёт trusted=true,
произвольный org или overrideGranted. UI/AI/API вызывают зарегистрированную
команду через существующий CommandBus/PDP. Финансовая операция проверяет
scope, разрешённое действие и audit obligations; trusted storage не выдаётся
плагину. Money-exclusion существующего middleware сохраняется.
PostRequest содержит documentId?, occurredOn, description, origin,
idempotencyKey, legs с lineage account IDs и аналитиками; posting resolver
стемпит accountVersionId на occurredOn. Импорт не выбирает foreign version.
Для reversal отдельный внутренний путь использует сохранённые версии даже
после supersede/закрытия счёта, при этом проверяет право и период сторно.

Idempotency: UNIQUE(org_id, idempotency_key), null разрешён только для
локальной явно неповторяемой команды. UI/API/import/sync передают ключ.
Сохраняется canonical request hash (без generated IDs/clock). Повтор того
же запроса возвращает исходный результат; другой payload с тем же ключом —
ConflictFailure. Два конкурентных запроса не создают двух проводок/снапшотов.
Повтор успешного запроса после period close возвращает сохранённый результат,
но только после проверки текущего права чтения/вызова. Ключ хранится столько
же, сколько проводка; никаких TTL, допускающих повторный post.

Ошибки на Result-границе: ValidationFailure (legs, валюты, overflow),
NotFoundFailure (свой отсутствующий источник), PermissionFailure (PDP),
ConflictFailure (idempotency mismatch, already reversed, stale document,
stale facts),
PeriodClosedFailure (закрытый период), InfraFailure (storage). Не раскрывать
существование foreign-org объекта. Конкретные constructors брать из contracts.

### 2.2 Storage seam и схема

`FinSchemaModule` владеет fin_account, fin_account_version, fin_journal_entry,
fin_journal_line, fin_period_close, fin_balance_projection, fin_fx_revaluation
по 01 §8; отсутствие реализации FX revaluation не означает фиктивные записи.
Схема декларативна; fin_account_version использует temporalKey и четыре
темпоральных поля существующего SchemaModule; изменение только supersede().
`doc_*` остаются в data. Все tenant FK составные с org_id, включая original,
document, accountVersion, party, taxCalculation. Не создавать висячие FK на
отсутствующий модуль: schema composition проверяет зависимости fin→tax/doc/ref.

Добавить host-only `OrgDataAccess.finance` → `FinanceStorage` в data:
транзакция с lock организации, read by ID/key, fixed-shape append entry+legs,
чтение accounts/versions/FX, CAS draft→posted, append close/reopen, scoped
journal head/read, materialize balance. Публичные DTO/maps ограничены именами
полей, никакого произвольного table name/SQL и обратного импорта finance→data→finance.
Authorized user facet отвергает получение storage, как taxCalculations.
`DocumentRepository.createDraft` сохраняет существующую совместимость.

Дополнительные технические поля fin_journal_entry: `sequence` первой classified
группы, `request_hash`, `classification_version`. Дочерняя append-only таблица
`fin_posting_group(org_id, entry_id, sequence, effective_date, payload)` хранит
canonical PayerPosting JSON. UNIQUE(org_id, sequence); tenant+entry FK.
Налоговые группы входят в тот же durable журнал и транзакцию, не новый tax store.
Каждая группа имеет одну дату/год; разные rule.dateBasis дают разные группы.
Entry без налогового вклада имеет одну пустую группу на occurredOn.

Sequence tenant-local int64 >0 выделяется диапазоном под транзакционным org-lock
из последней committed позиции **групп**; весь post и close сериализованы тем
же lock. PG sequence/ULID/posted_at не считать commit-order: поздний commit
позиции N после N+1 останется за checkpoint навсегда. SQLite использует
single-writer transaction, PG — org advisory lock. Lock ordering:
org-ledger → projection org/key; обратный захват запрещён.

Строгое упорядочивание сохраняется при rollback/restart; head и read читают
зафиксированный префикс одной org. Все entries присутствуют, включая пустые
payer deltas. Adapter не фильтрует финансовые события по налоговой метрике.
Read проверяет contiguous sequence (after+1…through), иначе ошибка; одного
совпадения последнего head в ProjectionBuilder недостаточно. Декодер unknown
classification_version отказывает, не продвигает checkpoint.

Data-owned DDL enforcement: append-only entries/legs/close/audit (SQLite triggers,
PG triggers/REVOKE), tenant FK, положительные amounts, допустимые sides.
PG deferred constraint trigger проверяет конечный набор ног и равенство
SUM(debit.base_amount_minor)=SUM(credit.base_amount_minor); не row CHECK на
промежуточной вставке. SQLite приложение проверяет набор атомарно + triggers
защищают изменение/удаление. SQL/диалектные функции лежат только в data;
новый типизированный opt-in policy для финансового набора таблиц, без raw-SQL
escape hatch в SchemaModule. Проверить существующую установку и fresh schema.

### 2.3 Алгоритм post

1. Проверить authenticated principal, action и форму команды. Открыть data
   transaction, взять org-ledger lock; найти idempotencyKey и сравнить request hash.
2. Прочитать текущие period close, документ/revision, accounts, currency factor
   и FX на business date. Проверить lifecycle документа и интервал счёта
   `[opened_on, closed_on)`; разрешённые overrides не следуют из payload.
3. Схватить committed head H. Catch-up PayerStateRepository до H внутри этой
   транзакции/соединения. Собрать TaxFacts из snapshot; requiredWatermark=H
   допустим консервативно, только если coverage всей выбранной метрики до H доказано.
   Empty metric = typed zero c доказанной coverage, не молчаливый fallback.
4. Resolve tax as-of knowledgeAt; calculate ровно один раз для одной facts granule.
   Подготовить exact emissions и классификацию базы из pinned content/host policy.
   Любое расхождение org/currency/hash/metric key — отказ до вставки.
5. Выделить диапазон sequence от H+1 для всех classified groups; сохранить tax_calculation+steps, final document fields,
   journal header+legs, классифицированные deltas и durable audit одной транзакцией.
   Проверить I1 по functional amounts с checked BigInt промежуточными суммами.
6. Commit. Только затем уведомить EventBus. Сбой уведомления не отменяет commit:
   projection catch-up/restart восстанавливается из durable journal. Не обещать
   exactly-once внешнюю доставку; повторные сигналы идемпотентны.

Для tax-free entry save расчёта не нужен, но classification=[] явно сохранена.
Не принимать arbitrary taxResult/deltas из пользовательской команды: их строит
host. Не писать накопители напрямую из calculate. Внешние вызовы под DB-lock
запрещены; локальные resolver/storage используют то же соединение.

### 2.4 Точный tax output — необходимое дополнение D54/D55

Новый immutable `TaxEmission` в tax: `ruleVersionId`, `taxCode`,
`roundingStepSeq`, `rawDecimal`, `emittedMinor`, `currencyCode`, `partyId?`,
`effectiveDate` (выбранная rule.dateBasis). `TaxResult.emissions` — список
по порядку rounding-шагов. Точный raw захватывается в существующем round(raw),
до `_floor` и Rounding.apply; не вычислять второй раз в finance и не разбирать note.
Сумма emitted по taxCode совпадает с amountsPerTax; каждое emission связано
ровно с одним rounding step. Empty result → пустой список. Существующий trace
с десятью полями/traceHash и factsSnapshot v1 не менять.

Конструктор TaxResult сохраняет source compatibility: optional emissions,
но отсутствие (legacy persisted result) отличается от достоверно пустого.
Fresh calculate всегда отдаёт complete emissions; finance отказывает в post,
если completeness отсутствует. Historical TaxCalculationRepository.read может
остаться legacy без emissions: replay восстанавливает exact output из pinned
ruleset+facts, а reversal читает original journal payload, не требует recalculation.
Exact output сохраняется в finance journal атомарно с расчётом; tax schema
не расширяется ради дублирования этого журнала. Отдельные unit tests проверяют
raw `10.4`, несколько правил/rounding steps, negative raw и split-party.

Finance собирает groups по effectiveDate из TaxEmission и pinned base classification.
H/head — последняя позиция групп, не число entries; диапазон entry коммитится
целиком. Tax source отдаёт все groups; balance source агрегирует entry один раз
на позиции его последней группы. Rebuild использует сохранённую классификацию,
не текущие host rules. Для одной composite metric, требуемой одновременно за
разные годы, текущий TaxFacts не несёт year в ключе: explicit conflict до post;
расширение snapshot формата требует отдельного решения, скрытый выбор года запрещён.

### 2.5 Сторно, периоды, FX, read models

Full reversal один на оригинал (UNIQUE tenant+reversal_of_id, nullable): повтор
с новым ключом даёт already-reversed, с исходным ключом — исходное сторно.
Сторно сторно не служит редактированием оригинала; исправление = новая запись
со своей командой. Signed metric deltas оригинала инвертируются точно, raw
через Decimal. Для текущепериодной корректировки business date и bucket
определены корректирующим документом; I12 проверяет совокупный баланс пары,
не ложную нейтральность внутри разных календарных периодов.

Soft close блокирует occurredOn <= lock; право fin_director + непустой reason
разрешает override с durable audit. Hard close требует отдельного reopen,
override flag недостаточен. `fin_period_close` append-only: reopen — новая запись
того же kind с `reopened_by_id`=ID закрытия; original не обновляется. Так
nullable linkage используется как event relation; actor хранится closed_by.
Название исторического поля документировать явно. Fold закрытий проверяет,
что link относится к собственной действующей close-записи; повторный reopen
не меняет состояние, чужая/несуществующая ссылка отвергается. Soft projection
`core_organization.period_locked_until` изменяется в той же транзакции; авторитет
— close journal. Все проверки блокировки и post атомарны под одним lock.

FX Converter использует ref_exchange_rate на дату с explicit rate_type/source,
не выбирает произвольную строку при нескольких источниках; сохраняет exchangeRateId
и baseAmountMinor. Для той же валюты курс null, base=amount; никакого сетевого
запроса/текущего курса при post/reversal/replay. Режим округления FX — explicit host policy из поддержанного money контракта;
при отсутствии policy — отказ, не скрытый default. Формула через checked BigInt:
`amountMinor * rateNano * 10^baseExponent / (10^9 * 10^transactionExponent)`,
единственное округление divRounded. FX balancing adjustment — явная отдельная нога,
не тихая подмена суммы. FxRevaluation пока unsupported Result без write.

BalanceProjection: group by org/accountVersion/currency плюс аналитики,
transaction amount отдельно от functional; rebuild с нуля из entries/legs,
никаких as-of joins на новые account versions. AccountBalance читает tenant
projection; UI/MCP аналитика остаётся через SemanticQuery, не прямой repo read.

## 3. IT-5: RC1–RC3

В P7.1: format/manifest.dart, format/rule_change.dart, format/content_pack.dart,
validate/payload_validator.dart, application/content_pack_service.dart,
registry/regc_schema.dart. RC1=типизированный формат, RC2=строгий parser/validator,
RC3=контракты verify/validate/apply/golden + схема registry. Полная реализация M3.7.
ParsedPack не VerifiedPack; пустой verifier не выдаёт trusted result.
Parser работает с byte/stream input, ограничивает archive bytes/uncompressed bytes,
число файлов/строк/глубину JSON; reject duplicate names/keys, zip-slip, symlink,
неизвестные поля, код/eval, неподдерживаемую версию, неверный hash/item_count.
Не извлекать архив на произвольный filesystem. Только allowlisted пути формата 01 §4.
Конкретные лимиты — explicit injected ParserLimits с тестом каждой границы.
В текущем lockfile archive отсутствует. RC1–RC3 принимает stream именованных
byte entries через ArchiveReader port, реализует JSON/manifest parser и boundary
limits; полный ZIP adapter входит в P7.6. Не писать ZIP parser вручную и не
выдавать контракт ArchiveReader за готовый .atcp importer.
Manifest/minSdk/contentSchema проверяются до любых writes; N-1 по versions.yaml.
Currency/activity/status/COA — данные, не enum налогов/стран. RuleChange
append|supersede; UPDATE нет; temporal validation использует существующий decoder.
Registry schema включает package/apply_log и operational tuf_state/subscription
по Δ01-10, но P7.1 не импортирует production content и не меняет trust roots.

## 4. Зависимости остальных IT и ownership

| Item | Начало | Выход / граница |
|:--|:--|:--|
| P7.2 | P7.1; notifications/auth lifecycle из P7.3 | host UI/router, MCP, assistant contracts; позднее UI не придумывает authN |
| P7.3 | P7.1; закрытые P3 contracts | H1–H10/P1–P7 документы; выполнить до P7.2 из-за 00 §12.2 |
| P7.4 | P7.2+P7.3 | SDK sync/fiscal/receipt/assistant; D64 допускает closed-deviations, AiResto/hardware pending |
| P7.5 | P6, формат RC P7.1 | D67: SDK acceptance tooling GREEN; external publisher/X5 deferred/unaccepted |
| P7.6 | P7.1/P7.3 | D68: SDK regcontent/ETL на synthetic fixtures; external SP-21/X5/AiFina deferred/unaccepted |
| P7.7 | P7.4/P7.6 | подтверждение R/F productionization на конкретных builds |
| P7.8 | P7.7 | developer kit в SDK и внешние platform deliverables |

X5 producer и M3.7 consumer не образуют взаимную блокировку: SDK client строится
на синтетических подписанных fixtures до X5; затем один integration acceptance
подтверждает X5+M3.7 на настоящем baseline. Product tax calendar требует X5,
а RC client implementation по D68 использует frozen format и synthetic signed
fixtures. Внешние verified SP-21 vectors остаются deferred/unaccepted.

Внешние вехи не закрываются Markdown-отчётом SDK. D67/D68 ограничивают
terminal GREEN P7.5/P7.6 SDK scope, сохраняя external acceptance отдельно
в backlog. P7.7/P7.8 требуют приёмки соответствующих donor outputs. D64 разрешает
SDK-only closed-deviations P7.4 без приёмки AiResto M2.5/hardware. Это исключение
не удовлетворяет требованию завершённых
product builds для P7.7. Запуск SDK item не даёт
разрешения на release, настоящие платежи, key ceremony или чужой репозиторий.
AiFina donor: repo aifina, plans/2026.07.27-AIFINA (D16). AiResto donor:
repo airesto, plans/AIRESTO. Publisher/RegHub/billing owner и команда должны быть
закреплены отдельным делегированным планом до внешней реализации; здесь хранится
ожидаемый контракт и evidence, а не выдуманный путь несуществующего репозитория.

Receipt внешней вехи: repo+plan+item, commit/build, contract version/hash,
команда проверки+environment class, exit/result, ссылки на raw artifacts,
review/authority evidence когда требуется, limitation, producer/consumer IDs.
Synthetic receipt не удовлетворяет production/X5/field gates. SDK verifier
проверяет локальные artifacts и digest; human проверяет предметное покрытие.

### Уточнение D61–D64 после P7.4 (finish D65)

Shared sync contract остаётся в contracts (D61); finance подключает adapter без
reverse dependency sync→finance. D62 делает использованные нижние зависимости
явными. D63 добавляет receipt→data и assistant→data для durable print jobs и
pending proposals: SQL/persistence только data, domain states/schema остаются
у domain package, доступ через host-scoped tenant/CAS capabilities. Ни нового
внешнего package, ни второго business write-path. Асинхронная сеть использует
AsyncLlmProvider; прежний LLMProvider совместим через SynchronousLlmAdapter.
Network provider не исполняет tools; authority остаётся у orchestration/PDP.

D64: stock ATOL JSON после lost response не доказывает исходный business key/hash.
Unknown → manual recovery, автоматический resend запрещён. Native ABI smoke без
устройства не доказывает hardware integration; дробные маркированные позиции
отклоняются до submission без reviewed profile. G1–G10 illustrative dev-seed
не подтверждает production RU content или экспертную X5 приёмку.

Evidence переиспользуется из `findings/P7.4-completion.md` и
`artifacts/P7.4/validation.json`; finish не повторяет продуктовые проверки.

## Refresh D72 — 2026-09-28, после SDK P7.7/P7.8

Предыдущие формулировки сохранены как история дизайна. Для актуального SDK
terminal acceptance применяются D70/D71 и текущие item specs P7.7/P7.8:
P7.7 производит support/redaction, collectors и offline verifier после SDK
P7.4/P7.6, без ожидания product builds. P7.8 производит developer kit/CLI,
headless contract suite и pending inventory после SDK P7.7.
R/F/SP actual-build soak/restore, hardware, productionization и platform donor
receipts остаются deferred/unaccepted. Synthetic/local checks и ожидаемый exit 1
на pending manifests подтверждают только SDK tooling. Они не удовлетворяют
внешним product/release prerequisites. Контракты внешней приёмки:
`docs/contracts/productionization-acceptance.md` и
`docs/contracts/platform-expansion-acceptance.md`.

D72 сводит уже принятый scope, не меняет денежные/temporal/tenant инварианты,
SQL ownership, публичные API или число пакетов. SDK outcomes терминальны;
новых атомарных Batch и циклов между SDK и внешними receipts не появляется.
