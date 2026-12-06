# Домен 03: Открытый банкинг РФ, расчёты 58н, сверка эквайринга/СБП/BNPL, Казначейство и квантильный прогноз ДДС

> **Архитектурный фундамент 2.0:** [00-ARCHITECTURE-OVERRIDE.md](../00-ARCHITECTURE-OVERRIDE.md), [01-rust-erp-sdk-structure-naming-and-pins.md](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md).
> **Кластер решений:** `ADR-037 .. ADR-040` (см. [05-edo-ukep-archive-and-bank-treasury.md](../decisions/05-edo-ukep-archive-and-bank-treasury.md), [01-platform-stack-rust-and-3-contours.md](../decisions/01-platform-stack-rust-and-3-contours.md), [DECISIONS.md](../DECISIONS.md))
> **Связанные спецификации:** [S01-database-schema-parity-and-rls-matrix.md](../specs/S01-database-schema-parity-and-rls-matrix.md), [03-tax-fsbu-ens-bank-and-edo-tables.md](../specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md), [03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md](../specs/flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md), [03-atcp-v2-axioma-ir-and-tks-edo-ports.md](../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md), [01-abilities-roles-and-active-persona-matrix.md](../specs/access/01-abilities-roles-and-active-persona-matrix.md), [02-sod-rules-is-sensitive-and-partner-conveyor.md](../specs/access/02-sod-rules-is-sensitive-and-partner-conveyor.md), [01-formal-accounting-and-tax-invariants.md](../specs/safety/01-formal-accounting-and-tax-invariants.md)
> **Закрываемые развилки и коллизии:** `DF-02`, `C-01`, `C-09`, `C-15`, `INV-NO-IO-IN-TX`, `Money Execution Ban`.

---

## 1. Владение крейтов, топология 3 контуров и реестр таблиц домена

### 1.1. Границы ответственности (`aifina-treasury`, `packs/ru/connector/bank/`, `aifina-ports`, `Proxyma`)

Домен открытого банкинга, эквайрингового клиринга, корпоративного казначейства и прогнозирования ликвидности исполняется в **Unified Rust Core** (`Edition 2024`, `rustc >= 1.99.1`, `#![forbid(unsafe_code)]` в доменных крейтах, `0%` серверного Dart): юрисдикционно-независимое казначейство живёт в **`crates/aifina-treasury`**, российские банковские коннекторы и валидатор 58н/762-П — в **`packs/ru/connector/bank/`**, а криптотранспорт ГОСТ TLS/mTLS, парсинг банковских файлов (`aifina-parser-sandbox`) и сетевое квотирование изолированы за чистыми Rust-портами **`crates/aifina-ports`** без единой ветки `if is_cloud` в доменном коде.

| Контур / Крейт / Пакет | Слой DAG AiFina 2.0 | Зона владения и живые точки сцепки |
|---|---|---|
| `crates/aifina-treasury` (`#![forbid(unsafe_code)]`) | Уровень 4 Core SDK | Юрисдикционно-независимое ядро казначейства: 4-уровневый `StatementDedup`, `DailyBalanceReconciler`, двухпроходный `AcquiringReconciliationEngine` (`57.03`), `L2RuleEngine`, казначейский автомат `PaymentRequestService`, матричный Платёжный календарь, `TaxPiggyBankService`, `ARCollectionScorer` и `CashGapForecastEngine` (`P10 / P50 / P90`). |
| `packs/ru/connector/bank/` | Уровень 8 Country Pack (`packs/ru`) | Адаптеры Топ-6 банков РФ и ЦБ ФАПИ (`TOCHKA`, `TBANK`, `ALFA`, `MODULBANK`, `SBER`, `VTB`, `CBR_OPENAPI`) за `BankConnectorPort`, генератор и валидатор поручений 762-П / 58н `PaymentOrderValidator` (правила из `ru.atcp`), динамические QR СБП / Цифровой рубль (`55.09`) и асинхронные Outbox-воркеры `BankSyncWorker`. |
| `crates/aifina-ports` (`BankConnectorPort`, `EgressPort`, `TabularParserPort`) | Уровень 1 (`0` `axum`/`sqlx`/`rusqlite`/`tokio`) | Чистые Rust-трейты: контракт чтения выписок, отправки безподписных черновиков строго с **`HumanActorProof`** (**`0` авто-списаний / auto-debit методов!**), регистрации динамических QR СБП и загрузки послиповых реестров эквайринга/BNPL. |
| `crates/aifina-api` + `crates/aifina-server` (`Axum 0.8` + `utoipa 6` + `rmcp >= 3.12.1` без `chrono`) | Уровень 8 Server Host | Единый Rust HTTP/WS/MCP хост: приём подписанных вебхуков банков `/api/v1/webhooks/bank/{provider}`, исполнение фоновых воркеров `BankSyncWorker` через Outbox / `DurableJobStorage` с защитой от split-brain на `RuntimeAuthority` (`sync_authority`) и экспозиция казначейских команд в OpenAPI 3.1 ([01-rest-openapi-v1-and-relic-wire-envelope.md](../specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md)) и Stateless MCP `2026-07-28` ([S03-contracts-rest-wire-mcp-atcp-and-finbridge.md](../specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md)). |
| `crates/aifina-xml-xsd` + `crates/aifina-parser-sandbox` | Слой 1 Инфраструктура | Потоковый парсер и генератор `1CClientBankExchange v1.02 / v1.03` (`kl_to_1c.txt`, `1c_to_kl.txt`) с байтовой автодетекцией кодировки, кодек `ISO 20022` (`camt.053.001.*`, `camt.054`, `pain.001.001.09` на `quick-xml >= 0.41.0` + `encoding_rs 0.8`) и разбор нестандартных `.xlsx/.xls/.csv` на **`calamine >= 0.39.0`** (`128 MiB` лимит против Zip-bomb), строго изолированные в **`aifina-parser-sandbox`** (`bwrap` / `sandbox-exec` / Win `JobObject`). |
| `crates/aifina-core`, `aifina-authz`, `aifina-org`, `aifina-parties`, `aifina-ledger`, `aifina-tax`, `aifina-store-pg`, `aifina-store-sqlite` | Слои 0–3 Core SDK | Иммутабельная Главная книга `fin_journal_entry` / `fin_journal_line` (`ΣДт == ΣКт` в `i64` minor), `PeriodCloseService`, справочники `party_party` / `party_identifier` / `ref_exchange_rate` (`rate_nano`) / `ref_production_calendar`, универсальный `aifina-tax` (10 таблиц, `.atcp` v2), `aifina-authz` PDP (`2 мкс`, `ai_forbidden`, `authz_sod_rule`, `authz_approval`), `cmd_receipt`, `TenantTx` (PG 19 `FORCE RLS`) и `sqlite3mc 2.7.1` (SQLite `>= 3.54` `STRICT`). |
| `Proxyma` (`32` таблицы `pxm_*`) + ГОСТ-шлюз | Слой внешнего Egress | Управляемый внешний HTTP-egress и приёмник вебхуков: терминация двустороннего mTLS RSA и ГОСТ Р 34.10-2012 на сертификатах НУЦ Минцифры / УЦ НСПК, хранение и ротация OAuth2-токенов в `SecretRef` (`AES-256-GCM`), квотирование GCRA в разрезе `(provider_code, org_id)`, circuit breaker, SSRF IP-pinning, `pxm_webhook_verifier` (ГОСТ JWS + JWK RS256) и **`DraftOnlyPayloadGuard`** (вырезание подписей и блокировка `/sign`), см. [S05-formal-invariants-golden-tax-and-upstream-prs.md](../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md). |
| `crates/aifina-bridges` (`Billium FinBridge`, `FlexCRM`, `AiResto`, `Agelto`) | Уровень 7 Platform SDK | Приём платёжных фактов `cash_in` / `cash_out` (`Billium`), синхронизация оплат счетов сделок `aifina.deal.invoices` (`FlexCRM`) и закрытых кассовых смен `shift.closed` / `payment.closed` (`AiResto` через `sync_inbox`). |

```mermaid
flowchart TB
    subgraph Contours["Три контура поставки (Unified Rust Core, 0 ветвлений if is_cloud в домене)"]
        Cloud["Cloud SaaS: aifina-server (Axum 0.8) + Proxyma (mTLS ГОСТ) + aifina-parser-sandbox (bwrap)"]
        OnPrem["On-Prem Server: aifina-server + Local Proxyma / Pinned Egress + aifina-parser-sandbox"]
        Desk["Standalone Desktop/Mobile: aifina-client-bridge (FRB v2 Native) + sqlite3mc 2.7.1 (SQLite >=3.54) + 1C 1.03"]
    end

    subgraph BankDomain["crates/aifina-treasury + packs/ru/connector/bank/ (Rust Edition 2024)"]
        Port["BankConnectorPort (HumanActorProof, 0 auto-debit) + StatementDedup (L0..L4)"]
        Pay["PaymentOrderValidator (762-П / 58н из ru.atcp) + AntiFraud BEC"]
        Acq["AcquiringReconciliationEngine (57.03: Карты 22% НДС, СБП 0%, BNPL)"]
        Trs["PaymentRequest FSM + Платёжный календарь + CashGapForecast (P10/P50/P90)"]
    end

    subgraph CoreSdk["Unified Rust Core SDK"]
        Authz["aifina-authz PDP (ai_forbidden, SoD, dualControl)"]
        Fin["aifina-ledger (fin_journal_entry, PeriodCloseService, FxRevaluation)"]
        Tax["aifina-tax + packs/ru (tax_threshold_state, CashBasisSplitEvent, ru.atcp 58н)"]
        Data["aifina-store-pg (sqlx 0.9 PG 19 FORCE RLS) / aifina-store-sqlite (STRICT WAL)"]
    end

    Cloud & OnPrem & Desk --> Port & Pay
    Port --> Acq & Trs
    Pay --> Authz
    Acq --> Fin & Tax
    Trs --> Authz & Fin & Tax & Data
```

### 1.2. Контракт `BankConnectorPort` (`crates/aifina-ports/src/bank.rs`)

```rust
// crates/aifina-ports/src/bank.rs  (#![forbid(unsafe_code)], 0 axum/sqlx/rusqlite/tokio)
pub trait BankConnectorPort: Send + Sync {
    fn fetch_statement(
        &self,
        req: StatementFetchRequest,
    ) -> BoxFuture<'_, Result<StatementFetchBatch, ProblemDetails>>;

    /// Принимает строго криптомаркер живой сессии человека (ai_forbidden == true),
    /// физически не передаёт ЭП списания средств. В интерфейсе 0 auto-debit методов!
    fn push_payment_order_draft(
        &self,
        connection: &BankConnectionRef,
        order: &ValidatedPaymentOrder,
        proof: &HumanActorProof,
    ) -> BoxFuture<'_, Result<DraftPushReceipt, ProblemDetails>>;

    fn register_dynamic_sbp_qr(
        &self,
        connection: &BankConnectionRef,
        account_number: &str,
        amount: Money,               // i64 minor + ISO 4217; wire {"currency":"RUB","minor":"..."}
        kind: SbpQrKind,
        invoice_doc_id: DocumentId,  // Prefixed ULID "doc_01J..."
    ) -> BoxFuture<'_, Result<SbpQrRegistration, ProblemDetails>>;

    fn fetch_acquiring_registry(
        &self,
        connection: &BankConnectionRef,
        merchant_id: &str,
        settlement_date: BusinessDate,
    ) -> BoxFuture<'_, Result<Option<AcquiringRegistryPayload>, ProblemDetails>>;
}
```

### 1.3. Реестр таблиц: базовые таблицы Core SDK и доменные таблицы `bnk_*` / `trs_*`

В соответствии с `DDL 00` ([00-conventions-types-triggers-and-rls-templates.md](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md)) и [v2/01](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) все первичные и внешние ключи домена являются **Префиксными ULID** (`pay_01J...`, `org_01J...`, `pty_01J...`, `doc_01J...`, `jrn_01J...`, шаблон `^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`, `TEXT COLLATE "C" NOT NULL` в PostgreSQL 19 и `TEXT NOT NULL` с `length(id) BETWEEN 30 AND 31` в SQLite `>= 3.54` `STRICT` + `WAL`), тенантный ключ называется строго `org_id TEXT COLLATE "C" NOT NULL REFERENCES core_organization(id)`, денежные величины хранятся исключительно в `BIGINT` / `INTEGER` (`i64`) минорных единиц (`*_minor`, на проводе строго `{"currency":"RUB","minor":"1250050"}`, закон `Zero-Float`), а процентные ставки и вероятности — в `i64` масштаба `10^9` (`*_nano`) либо рационально `(rate_num, rate_den)` с явным `RoundingMode`. На всех таблицах в PostgreSQL 19 включён **Paired `FORCE ROW LEVEL SECURITY`** (`axioma_app` + `axioma_ledger_guard`, 8-GUC пролог). Полный DDL специфицирован в [03-tax-fsbu-ens-bank-and-edo-tables.md](../specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md).

#### А. Переиспользуемые базовые таблицы Core SDK (без дублирования в домене)

| Таблица Core SDK | Крейт-владелец AiFina 2.0 | Роль в домене Банка и Казначейства |
|---|---|---|
| `core_organization`, `party_party`, `party_identifier` | `aifina-org`, `aifina-parties` | Юрлица/ИП холдинга (`org_*`), контрагенты (`pty_*`), темпоральное хранение `ru.inn`, `ru.kpp`, `ru.bic` по схеме ISO 6523. |
| `imp_batch`, `imp_row` | `aifina-migration` / `aifina-treasury` | Базовый журнал пакетного импорта файлов и сырых строк с `bank_transaction_id` и `dedup_hash`. |
| `doc_document`, `doc_draft_entry`, `doc_attachment` | `aifina-docs` (`doc_*`) | Счета-основания, черновики проводок авторазноски (`proposed_fields`, `revision`) и исходные файлы выписок. |
| `fin_account`, `fin_account_version`, `fin_journal_entry`, `fin_journal_line`, `fin_period_lock` | `aifina-ledger` (`acc_*`, `jrn_*`) | Счета РСБУ (`51`, `52`, `55.03`, `55.04`, `55.09`, `57.01`, `57.02`, `57.03`, `60`, `62`, `66`, `67`, `68.90`, `71.01`, `76.07`, `76.09`, `91`), неизменяемые проводки и блокировка закрытого периода. |
| `ref_currency`, `ref_exchange_rate`, `ref_article`, `ref_direction`, `ref_production_calendar` | `aifina-org` / `aifina-ledger` | Валюты, курсы ЦБ РФ в `rate_nano`, статьи ДДС (`is_sensitive`), ЦФО/направления и производственный календарь переноса сроков уплаты налогов (п. 7 ст. 6.1 НК РФ). |
| `tax_ledger_entry`, `tax_threshold_state`, `tax_period_lock` | `aifina-tax` (`tax_*`) + `packs/ru` | Реалтайм-накопители налоговой базы и календарные обязательства для «Налоговой копилки». |
| `authz_ability`, `authz_sod_rule`, `authz_approval`, `authz_read_audit` | `aifina-authz` | Барьер `ai_forbidden = true`, правила разделения обязанностей SoD (`block` / `advisory`), кворум `dualControl` и аудит чтения чувствительных статей ФОТ/дивидендов. |
| `cmd_receipt`, `sync_authority` | `aifina-store-pg` / `aifina-store-sqlite` | Идемпотентность команд пуша черновиков (`cmd_*`, 30 дней) и лизинговый токен `RuntimeAuthority` для фонового поллинга и ротации OAuth2. |

#### Б. Доменные таблицы `crates/aifina-treasury` (префиксы `bnk_` и `trs_`, ID `pay_...`)

*Примечание о каноническом именовании:* в физическом `SchemaModule` домена все банковские таблицы несут короткий 4-символьный префикс `bnk_*` (соответствующий логическим именам `bank_*` в `ADR-038..039`), а казначейские — `trs_*`.

| Физическая таблица | Ключевые колонки и ограничения целостности | Назначение |
|---|---|---|
| `bnk_connection` | `id`, `org_id`, `provider_code` (`TBANK`, `SBER`, `ALFA`, `TOCHKA`, `VTB`, `MODULBANK`, `CBR_OPENAPI`, `OFFLINE_ONLY`), `status` (`ACTIVE`, `TOKEN_REFRESHING`, `TOKEN_EXPIRED`, `DEGRADED_CIRCUIT_OPEN`, `REVOKED`), `proxyma_endpoint_ref`, `oauth_secret_ref`, `token_generation BIGINT`, `fencing_token_seq BIGINT`, `ausn_authorized_flag BOOLEAN` | Подключение к OpenAPI банка без хранения логинов/паролей ДБО и ключей подписи списания; поколение токена для OAuth2 refresh-fencing. |
| `bnk_account` | `id`, `org_id`, `connection_id`, `account_number` (`20..36` цифр), `bank_bic` (`9` цифр), `corr_account`, `currency`, `account_kind` (`SETTLEMENT_51`, `FX_52`, `TRANSIT_FX_52`, `DEPOSIT_5503`, `CORP_CARD_5504`, `DIGITAL_RUBLE_5509`, `SPECIAL_RESTRICTED`), `gl_account_code`, `fns_art76_freeze_mode` (`NONE`, `AMOUNT`, `FULL_DEBIT_STOP`), `fns_art76_frozen_minor`, `irreducible_min_minor`, `committed_overdraft_minor`, `settled_balance_minor`, `intraday_hold_out_minor` | Реестр расчётных, валютных, депозитных, карточных, спецсчетов ГОЗ/эскроу и счетов цифрового рубля с онлайн-остатками и блокировками ст. 76 НК РФ. |
| `bnk_statement_import` | `id`, `org_id`, `bnk_account_id`, `imp_batch_id`, `source_channel` (`OPENAPI_POLL`, `OPENAPI_WEBHOOK`, `FILE_1C_103`, `FILE_ISO20022`, `FILE_CSV_XLSX`), `file_sha256`, `detected_encoding`, `period_from`, `period_to`, `is_closed_day_batch`, `records_inserted`, `records_enriched`, `records_skipped_dedup` | Аудит сессий импорта выписок с метриками дедупликации и зафиксированной кодировкой файла. |
| `bnk_daily_balance` | `id`, `org_id`, `bnk_account_id`, `statement_date`, `opening_balance_minor`, `total_inflow_minor`, `total_outflow_minor`, `closing_balance_minor`, `gl_closing_minor`, `variance_minor`, `reconciliation_status` (`RECONCILED_OK`, `INTRADAY_OPEN`, `GAP_DETECTED`), `UNIQUE(org_id, bnk_account_id, statement_date)` | Ежедневный замок схождения выписки банка со счётом `51/52` Главной книги; статус `GAP_DETECTED` блокирует `Hard Close` периода. |
| `bnk_transaction` | `id`, `org_id`, `bnk_account_id`, `import_id`, `provider_tx_id`, `provider_tx_id_mutable BOOLEAN`, `lifecycle_status` (`PENDING_HOLD`, `POSTED_SETTLED`, `CANCELED_HOLD`, `EXPIRED_HOLD`), `direction` (`IN`, `OUT`), `amount_minor > 0`, `doc_date`, `value_date`, `doc_number_norm`, `econ_fp`, `occurrence_seq`, `dedup_slot_key`, `counterparty_inn`, `counterparty_kpp`, `counterparty_account`, `counterparty_bic`, `payment_purpose`, `purpose_taint_source` (`DEFAULT 'untrusted_external'`), `kbk`, `oktmo`, `uin`, `payer_status_101`, `income_code_20`, `priority_21`, `qrc_id`, `sbp_trx_id`, `rrn`, `auth_code`, `ausn_bank_code`, `cat_source`, `cat_confidence_bps`, `draft_entry_id`, `journal_entry_id` | Каноническая строка банковской операции (интрадей-холд и проведённая операция закрытого дня) с частичными уникальными индексами `uq_bnk_tx_dedup_slot` и `uq_bnk_tx_provider_id`. |
| `bnk_payment_order` | `id` (ULID, сквозной `Idempotency-Key`), `org_id`, `payment_request_id`, `payer_bnk_account_id`, `doc_number` (`1..6` цифр), `doc_date`, `amount_minor`, `order_kind` (`COMMERCIAL`, `FX_TRANSFER`, `BUDGET_ENP`, `BUDGET_THIRD_PARTY`, `BUDGET_SFR_INJURY`, `BUDGET_OTHER_UIN`, `PAYROLL_REGISTRY`, `SELF_EMPLOYED_REGISTRY`, `OWN_TRANSFER`), `requisites_58n_762p_json`, `status` (`VALIDATED_READY`, `AWAITING_BANK_SIGNOFF`, `BANK_PROCESSING`, `EXECUTED`, `BANK_REJECTED`, `CANCELED`), `external_draft_id`, `bank_signoff_url`, `pushed_by_human_id`, `settled_bnk_tx_id` | Исходящее платёжное поручение или реестр выплат, прошедший валидатор 58н / 762-П и отправленный строго в виде черновика без ЭП. |
| `bnk_sbp_qr` | `id`, `org_id`, `bnk_account_id`, `qrc_id`, `qr_kind` (`B2B_DYNAMIC`, `B2C_DYNAMIC`, `CASHBOX_STATIC`), `invoice_doc_id`, `flex_deal_uuid`, `expected_amount_minor`, `status` (`ACTIVE`, `PAID`, `EXPIRED`, `REFUNDED`), `sbp_trx_id`, `settled_rail` (`SBP`, `DIGITAL_RUBLE`), `UNIQUE(org_id, qrc_id)` | Регистр выпущенных ссылок НСПК СБП и Цифрового рубля для мгновенного квитирования оплат `24/7`. |
| `bnk_acquiring_registry` | `id`, `org_id`, `bnk_account_id`, `provider_kind` (`CARD_ACQUIRING`, `SBP_BANK`, `SBP_PSP`, `BNPL_DOLYAME`, `BNPL_SPLIT`), `merchant_id`, `settlement_date`, `gross_sales_minor`, `gross_refunds_minor`, `fee_total_minor`, `fee_vat_minor`, `vat_treatment` (`VAT_22_425FZ`, `EXEMPT_ART149_SBP`, `BNPL_AGENT_VAT_22`), `net_payout_minor`, `settled_bnk_tx_id`, `fee_upd_doc_id`, `reconciliation_status` (`MATCHED_5703`, `PROVISIONAL`, `VARIANCE`) | Сводный реестр возмещения эквайринга, СБП или BNPL-провайдера, закрывающий счёт `57.03` и управляющий вычетом НДС 22% с комиссии. |
| `bnk_acquiring_slip` | `id`, `org_id`, `registry_id`, `terminal_id`, `op_type` (`SALE`, `REFUND`, `CHARGEBACK`), `op_timestamp`, `rrn`, `auth_code`, `qrc_id`, `bnpl_order_id`, `gross_minor`, `fee_minor`, `fee_vat_minor`, `pos_event_ref`, `matched_flag`, `refund_parent_slip_id` | Послиповая детализация эквайрингового/СБП/BNPL отчёта для матчинга с чеками ККТ и возвратами `T+N`. |
| `bnk_cat_rule` | `id`, `org_id`, `priority_order`, `direction`, `match_counterparty_inn`, `match_kbk_prefix`, `match_purpose_regex`, `target_operation_kind`, `target_gl_account`, `target_article_id`, `target_ausn_code`, `hit_count`, `override_count` | Детерминированные правила авторазноски организации, автоматически пополняемые при подтверждении правок главбуха. |
| `trs_bdds_limit` | `id`, `org_id`, `direction_id` (ЦФО), `article_id` (статья ДДС), `period_month`, `limit_minor`, `reserved_minor`, `consumed_minor`, `control_mode` (`SIGNAL`, `BLOCKING_ESCALATE`) | Месячные лимиты БДДС в разрезе ЦФО и статей с атомарным учётом резервов активных заявок. |
| `trs_payment_request` | `id`, `org_id`, `direction_id`, `article_id`, `bdds_limit_id`, `source_type` (`AP_INVOICE_EDO`, `TAX_CALENDAR`, `PAYROLL`, `DEBT_SCHEDULE`, `LEASE_FSBU25`, `INTERNAL_TRANSFER`, `MANUAL`), `source_doc_id`, `status`, `target_bnk_account_id`, `planned_pay_date`, `amount_minor`, `paid_minor`, `statutory_priority_21` (`1..5`), `business_priority` (`P1..P4`), `sod_verdict` (`CLEAN`, `ADVISORY_LOGGED`), `authz_approval_id`, `requester_user_id`, `deputy_escalate_at` | Заявка на расходование ДС с маршрутом согласования, проверкой SoD и размещением в Платёжном календаре. |
| `trs_financial_contract` | `id`, `org_id`, `bnk_account_id`, `contract_kind` (`TERM_LOAN`, `CREDIT_LINE`, `OVERDRAFT`, `LEASING_FSBU25`, `DEPOSIT_CALLABLE`, `DEPOSIT_IRREVOCABLE`, `INTERCOMPANY_LOAN`), `party_id`, `intercompany_pair_id`, `principal_limit_minor`, `outstanding_minor`, `rate_mode` (`FIXED`, `CBR_KEY_PLUS_MARGIN`), `fixed_or_margin_nano`, `amortization_mode`, `maturity_or_unlock_date`, `gl_principal_account`, `gl_interest_account` | Договоры кредитов, лизинга ФСБУ 25/2018 (`76.07.1 / 76.07.5`), депозитов (`55.03`) и внутригрупповых займов (`58.03 / 66.03`). |
| `trs_contract_schedule` | `id`, `org_id`, `contract_id`, `due_date`, `principal_due_minor`, `interest_est_minor`, `lease_vat_minor`, `applied_rate_nano`, `status` (`PLANNED`, `REQUESTED`, `PAID`), `settled_bnk_tx_id` | Плановый и фактический график погашения основного долга, лизинговых платежей и процентов в `int64`. |
| `trs_cash_forecast_snapshot` | `id`, `org_id`, `computed_at`, `horizon_days` (`30`, `90`), `free_b0_minor`, `tax_piggy_bank_minor`, `first_gap_date_p50`, `worst_balance_p10_minor`, `worst_balance_p50_minor`, `worst_balance_p90_minor`, `payload_explain_json` | Снимок 6-слойного квантильного прогноза ДДС `P10 / P50 / P90` с полной трассировкой драйверов до первичных документов. |

---

## 2. Прямой OpenAPI-коннектор Топ-6 банков РФ, OAuth2 Refresh-Fencing, 4-уровневый `StatementDedup` и авторазноска

### 2.1. Матрица прямых OpenAPI-коннекторов Топ-6 банков РФ и ГОСТ TLS/mTLS сайдкар

Протокол `1С:ДиректБанк` отвергнут как основной облачный транспорт из-за отсутствия реалтайм-вебхуков, динамических QR СБП, послиповых реестров эквайринга и необходимости серверных СКЗИ. Все внешние обращения к банкам выполняются **строго вне транзакций БД (`INV-NO-IO-IN-TX`)** через `BankConnectorPort` поверх `Proxyma` (и встроенного ГОСТ TLS/mTLS сайдкара на сертификатах НУЦ Минцифры РФ и УЦ НСПК). Все 6 банков входят в реестр уполномоченных банков АУСН ФНС России.

| Банк (`provider_code`) | Транспорт и криптоконтур в `Proxyma` | OAuth2 / OIDC и Scopes (0 паролей ДБО) | Живая лента (Intraday / Webhooks) vs Закрытый день | Создание черновика на подпись и GCRA лимиты |
|---|---|---|---|---|
| **Точка (`TOCHKA`)** | HTTPS TLS 1.2/1.3 (`:443`, корни НУЦ Минцифры), без клиентского mTLS | OAuth 2.0 (`authorization_code` TTL `2 мин`); scopes: `ReadStatements`, `CreatePaymentForSign`, `ReadSBPData`, `EditSBPData`, `ManageWebhookData` | 5 типов вебхуков (`text/plain` компактный `JWT RS256` по кэшируемому JWK Точки, 30 ретраев по 10 с) + `Get Authorized Card Transactions`; закрытый день: `Init Statement` -> `Get Statement` (`Ready`, TTL отчёта 24 ч); `trxId` 32 знака (СБП) vs 36 знаков (Цифровой рубль) | `POST /payment/v1.0/for-sign` -> `WaitingForCreate` + `Data.redirectURL` на подписание человеком в ДБО; GCRA `5 RPS` |
| **Т-Банк (`TBANK`)** | `business.tbank.ru/openapi` (TLS 1.2/1.3 НУЦ Минцифры); H2H контур `secured-openapi.tbank.ru` — двусторонний mTLS RSA или ГОСТ | OAuth 2.0 T-ID Bearer; гранулярные scopes на пару ИНН/КПП: `statement`, `opensme/inn/{inn}/kpp/{kpp}/payments/draft/create`, СБП и зарплатный проект | Вебхуки `oper-feed-operation` (IP-allowlist `91.194.226.0/23`, `91.218.132.0/22`, `212.233.80.0/22`) и `GET /api/v1/statement?withBalances=true`: `operationStatus=Authorization` (холд) vs `Transaction` (проводка). **В окне `22:00–03:00` `operationId` мутирует!** | `POST /api/v1/payment/create` (включая `thirdParty` по 58н) -> `documentId` на подпись в ЛК; GCRA: `/statement` `20 RPS`, `/payment/create` `10 RPS`, реестр ЗП `1 RPS` |
| **Альфа-Банк (`ALFA`)** | Шлюз `developers.alfabank.ru`: двусторонний **mTLS ГОСТ Р 34.10-2012 или RSA** поверх HTTPS UTF-8 | OAuth 2.0 (динамические `access_token` / `refresh_token`) либо годовой партнёрский ключ в `SecretRef` | Подписка `webhooks/create-webhook/v1`; выписки `transactions/statement/v1` (включая счета **цифрового рубля** `55.09`), разделение промежуточной (`StatementType=1`), текущего остатка (`2`) и окончательной закрытой выписки (`0`) | Создание черновика рублёвого/валютного поручения в Альфа-Бизнес без автосписания; GCRA `5 RPS`, резервный поллинг `10 мин` |
| **Модульбанк (`MODULBANK`)** | HTTPS TLS 1.2/1.3 на `api.modulbank.ru/v1` без клиентского mTLS | OAuth 2.0 Bearer; три изолированных scope: `account-info`, `operation-history`, `operation-upload` | HTTPS POST вебхуки с IP `185.137.76.36..39` (`SHA1Hash` верификация в `Proxyma`); история `POST /v1/operation-history/{accountId}` (`SendToBank` -> холд, `Executed` / `Received` / `PayReceived` -> закрытая проводка с `absId` и `ibsoId`) | `POST /v1/operation-upload` с `Idempotency-Key` -> статус `Draft` / `InSigning` (**эндпоинт `/v1/operation-upload/sign` жёстко заблокирован в `Proxyma`!**); GCRA `5 RPS` |
| **СберБизнес (`SBER`)** | Шлюз `mc.api.sberbank.ru:443`: строгий двусторонний **mTLS ГОСТ Р 34.10-2012** в сайдкаре `Proxyma` | OAuth 2.0 + OIDC СберБизнес ID (`/ic/sso/api/v2/oauth/token`, `access_token` `60 мин`, `refresh_token` `180 дн.`, `RqUID` 32-hex); scopes: `GET_STATEMENT_ACCOUNT`, `GET_STATEMENT_TRANSACTION`, `PAY_DOC_RU`, `qr/order.create` | Входящий mTLS Сбера (проверка SAN `CI00854520PROMCSYNGXExternal`) + RFC 7515 `application/jose` JWS (`alg: "gost34.10-2012"`). Интрадей: `GET /fintech/api/v2/statement/increment`; закрытый день (глубина 5 лет + тек. год): `statement/transactions` | `POST` РПП (`PAY_DOC_RU`) **без** `digestSignatures` -> `bankStatus: "CREATED"` на ручную подпись в СберБизнес; GCRA `5 RPS`, поллинг `5 мин` |
| **ВТБ (`VTB`)** + **`CBR_OPENAPI`** | Открытый API через `id.vtb.ru` / профиль ЦБ РФ **СТО БР ФАПИ.ПАОК-1.0-2024** и **ФАПИ.СЕК-1.6-2024** (Приказы ЦБ № ОД-2887..2889) на ГОСТ mTLS | OAuth 2.0 / FAPI 1.6 (PAR + PKCE + mTLS sender-constrained tokens) без использования серверной ЭП ЕИО | Push-уведомления в СБП и интернет-эквайринге; посуточная выгрузка закрытых выписок и интрадей-остатков с экспоненциальным джиттером на `HTTP 429` | Пуш черновика через REST OpenAPI либо выгрузка `1c_to_kl.txt` / `pain.001.001.09` на подпись в ДБО ВТБ; GCRA `2 RPS` |

### 2.2. Протокол OAuth2 Refresh-Fencing (защита одноразовых `refresh_token` от гонки воркеров)

В СберБизнес ID, ВТБ ФАПИ и Т-Банке действует политика **Refresh Token Rotation (single-use `refresh_token`)**: если два параллельных потока (например, плановый `BankSyncWorker` и интерактивный префлайт казначея) одновременно отправят старый `refresh_token`, первый запрос получит новую пару токенов, а второй вызовет тревогу компрометации на стороне банка с немедленным отзывом всей сессии (`TOKEN_EXPIRED`). Для 100% исключения гонки вводится двухконтурный **OAuth2 Refresh-Fencing**:
1. **Захват лизинга монопольного обновления:** воркер не хранит сырые токены в памяти процесса — он передаёт в `Proxyma` `connection_id` и ожидаемое поколение `token_generation`. При приближении истечения `access_token` (`expires_at - now() <= 120s`) или ответе `401 Unauthorized` координатор захватывает эксклюзивный монотонный `fencing_token_seq` через `RuntimeAuthority` (`sync_authority` для ресурса `bnk_oauth:{connection_id}`, `TTL = 15s`).
2. **Double-Checked Read после захвата замка:** получив `fencing_token_seq = N`, узел перечитывает `bnk_connection.token_generation`. Если другой воркер уже обновил токен (`token_generation > expected_gen`), повторный HTTP-вызов `/oauth/token` отменяется и используется свежий `SecretRef`.
3. **CAS-запись с проверкой забора:** после успешного обмена токена в банке запись нового зашифрованного `SecretRef` (`AES-256-GCM`) фиксируется атомарным условием `UPDATE bnk_connection SET oauth_secret_ref = $new, token_generation = token_generation + 1 WHERE id = $id AND fencing_token_seq = $N`. Запаздывающий («зомби») ответ сети со старым `fencing_token_seq < N` детерминированно отбрасывается.

### 2.3. Офлайн-шлюз в `crates/aifina-rs/crates/aifina-xml-xsd` (`1CClientBankExchange 1.03` и `ISO 20022`)

Для контура `Standalone Desktop`, изолированных инсталляций `Air-Gap` и резервной подгрузки выписок при деградации API банка крейт `aifina-xml-xsd` реализует конечный автомат разбора и генерации банковских файлов:
- **Байтовый автодетектор кодировки `1CClientBankExchange v1.02 / v1.03`:** банковские ДБО систематически выгружают `UTF-8` файл с ложным заголовком `Кодировка=Windows`. До построчного чтения парсер анализирует сырой срез `&[u8]`: (1) префикс BOM `EF BB BF` -> `UTF-8`; (2) строгая проверка `std::str::from_utf8` + поиск байтовых паттернов `СекцияРасчСчет` / `СекцияДокумент` -> `UTF-8`; (3) иначе частотная гистограмма октетов кириллицы выбирает `windows-1251` (`0xC0..0xFF`) против `IBM866` (`0x80..0xAF`, `0xE0..0xEF`).
- **Мультисчётная устойчивость и `Zero-Float`:** файл с несколькими блоками `СекцияРасчСчет ... КонецРасчСчет` сегментируется по 20-значному расчётному счёту; отсутствие одного из счетов в справочнике `bnk_account` не прерывает импорт известных счетов (в отличие от 1С), а создаёт карточку быстрого добавления р/с. Все суммы формата `^\s*(-?\d+)(?:[.,](\d{1,2}))?\s*$` парсятся напрямую в `i64` копеек без `f64`, склеиваются legacy-поля `НазначениеПлатежа1..6` и бюджетные теги `1.03` (`СтатусСоставителя`, `ПоказательКБК`, `ОКАТО`, `Код`, `КодНазПлатежа`, `Очередность`).
- **Двусторонний `ISO 20022`:** импорт закрытых выписок `camt.053.001.*` (сверка балансов `OPBD`, `CLBD`, `CLAV`; `Sts/Cd == 'BOOK'` -> `POSTED_SETTLED` по `BookgDt` и `AcctSvcrRef`/`EndToEndId`), интрадей-уведомлений `camt.054` (`PDNG` -> `PENDING_HOLD`) и экспорт исходящих поручений `pain.001.001.09` с подстановкой ULID поручения в `PmtId/EndToEndId`.

### 2.4. Четырёхуровневая дедупликация `StatementDedup` (REST live ↔ Закрытый день ↔ `1CClientBankExchange`)

Алгоритм `StatementDedup` решает фундаментальное противоречие между гибридным импортом (`.txt` / `camt.053` + живые вебхуки + закрытая выписка API), ночной сменой `operationId` в Т-Банке (`22:00–03:00`) и реальными платежами-«близнецами» одного дня (два отдельных платежа одному поставщику на одинаковую сумму с одинаковым текстом назначения и даже совпадающим номером мемориального ордера банка).

Для каждой проведённой банком записи (`POSTED_SETTLED`) под транзакционным замком счёта и операционного дня **`pg_advisory_xact_lock(hashtextextended(org_id || ':' || acct_20 || ':' || value_date, 0))`** (`BEGIN IMMEDIATE` в SQLite) вычисляются нормализованный экономический отпечаток `econ_fp` и порядковый слот близнеца внутри закрытого дня `dedup_slot_key`:
- `econ_fp = SHA256(acct_20 || '|' || value_date || '|' || dir || '|' || amount_minor || '|' || trim(cp_acc) || ':' || trim(cp_inn) || '|' || lstripZeros(doc_no))`, где `lstripZeros("000142") == "142"` (и `"0"` для пустого номера) побайтово уравнивает JSON API и `1CClientBankExchange`, а отказ от наименования контрагента в хэше защищает от различий кавычек и регистров между каналами.
- Индекс близнеца `occurrence_seq = 1..K` назначается **с учётом уже записанных в БД строк `bnk_transaction` за `(org_id, bnk_account_id, value_date, econ_fp)`**: сначала сопоставляются свободные файловые/мутабельные слоты (`provider_tx_id IS NULL OR provider_tx_id_mutable = true`), а подтверждённые неизменяемые `provider_tx_id` (`provider_tx_id_mutable = false`) никогда не перезаписываются, формируя уникальный ключ `dedup_slot_key = SHA256(econ_fp || '|' || occurrence_seq)`.

```mermaid
flowchart TD
    InOp["Входящая запись (REST Webhook / Intraday API / Закрытая выписка / 1C 1.03 .txt)"] --> L0{"L0: Операция в холде или без ДатаСписано/Поступило?"}
    L0 -->|"Да (Authorization / PDNG / Незакрытый .txt)"| Hold["Upsert PENDING_HOLD (обновляет intraday_hold_out_minor, 0 проводок в ГК 51/52)"]
    L0 -->|"Нет (Settled / BOOK / Закрытый день)"| L1{"L1: Совпал неизменяемый provider_tx_id?"}
    L1 -->|"Да, уже POSTED_SETTLED"| Noop["NOOP (идемпотентный пропуск / дозапись тех. полей)"]
    L1 -->|"Да, висел в PENDING_HOLD"| Promote["Перевод PENDING_HOLD -> POSTED_SETTLED + фиксация dedup_slot_key"]
    L1 -->|"Нет (.txt без ID или новый/ночной mutable ID)"| Calc["Расчёт econ_fp (lstripZeros) и слота близнеца dedup_slot_key (1..K)"]
    Calc --> L2{"L2: Слот dedup_slot_key занят файлом .txt или mutable ID Т-Банка?"}
    L2 -->|"Да"| Enrich["Upsert-Enrich на месте: дописать provider_tx_id, qrc_id, rrn (0 дублей, проводка ГК сохранена!)"]
    L2 -->|"Свободен"| L3{"L3: Найден 5-дневный PENDING_HOLD по RRN/AuthCode/карте?"}
    L3 -->|"Да"| Promote
    L3 -->|"Нет"| Ins["INSERT POSTED_SETTLED + вызов DailyBalanceReconciler (51/52)"]
    Promote & Enrich & Ins --> Bal["Проверка opening + Σin - Σout == closing == gl_closing_51"]
```

Четыре уровня разрешения входящего потока:
1. **`L0` (`Intraday Hold Staging`):** карточные авторизации, платежи `SendToBank` / `PDNG` и строки `1CClientBankExchange` с пустыми `ДатаСписано` / `ДатаПоступило` сохраняются со статусом `PENDING_HOLD`. Они мгновенно уменьшают свободный оперативный остаток `B_0^free` в казначействе, но физически отсечены от `fin_journal_entry` и налоговых регистров УСН/ОСНО.
2. **`L1` (`Immutable Provider ID Match`):** при совпадении `(org_id, bnk_account_id, provider_tx_id)` с `provider_tx_id_mutable = false` выполняется `NOOP` (если уже `POSTED_SETTLED`) либо атомарное продвижение `PENDING_HOLD -> POSTED_SETTLED`.
3. **`L2` (`Cross-Channel Upsert-Enrich in place`):** если клиент загрузил `.txt` выписку (`provider_tx_id IS NULL`) или принял ночной вебхук Т-Банка (`provider_tx_id_mutable = true`), а затем дождался закрытой выписки OpenAPI, система находит незанятый файловый/мутабельный слот по `dedup_slot_key` и обогащает его `provider_tx_id`, `qrc_id`, `rrn` на месте **без создания дубликата, без перезаписи уже подтверждённого неизменяемого `provider_tx_id` и без пересоздания `fin_journal_entry`**.
4. **`L3` (`Hold Clearance`) и `L4` (`ClosedDayAuthoritativeReconcile` + спот-переоценка `52.тр`):** если слот свободен, движок гасит 5-дневный `PENDING_HOLD` по `(rrn, auth_code)` / карте либо выполняет `INSERT`. При приходе авторитетной закрытой выписки дня (`camt.053 BOOK / OpenAPI Closed > 1C .txt закрытого дня > Intraday Webhook`) с выполненным `OPBD + Σin - Σout == CLBD` уровень **`L4`** автоматически списывает неподтверждённые зависшие холды/мутабельные вебхуки дня в `SUPERSEDED_BY_CLOSED_DAY` и проверяет `closing_balance_minor == gl_closing_minor` (`GAP_DETECTED` блокирует `Hard Close`). Для транзитного валютного счёта **`52.тр`** (`TRANSIT_FX_52`) перед любой продажей валюты (`57.22`) или переводом на `52.тек` (`FX_52`) принудительно исполняется спот-переоценка остатка на дату операции (`cur_balance = 0 => rub_balance = 0`, `0` зависших рублёвых копеек).

### 2.5. Двухступенчатая авторазноска: `L2RuleEngine` + `Tier 1 AI` с изоляцией `taint_source = untrusted_external`

Поле `НазначениеПлатежа` и наименование плательщика во входящей выписке контролируются внешним отправителем (любое третье лицо может перевести `1,00 ₽` с промпт-инъекцией в тексте назначения), поэтому при записи в `bnk_transaction` им безусловно присваивается метка недоверенного происхождения **`purpose_taint_source = 'untrusted_external'`**.

1. **Ступень 1 — Детерминированный офлайн-движок `L2RuleEngine` (`< 50 мкс`, 65–85% потока без LLM):**
   - *Приоритет 10 (Собственные счета организации):* совпадение `counterparty_account` с `bnk_account` того же `org_id` формирует проводку через `57.01` (перевод между своими р/с, `0,00 ₽` в КУДиР и P&L), `55.04` (бизнес-карта), `55.03` (депозит) или `57.02 / 57.22` (конвертация валюты с расчётом курсового спреда `FxRevaluation` в `91.01/91.02`, на УСН 15% с 2026 г. включаемого в расходы по пп. 45 п. 1 ст. 346.16 НК РФ).
   - *Приоритет 20 (Точные ключи клиринга):* непустой `qrc_id` / `sbp_trx_id` за `O(1)` закрывает `bnk_sbp_qr` и счёт `62.01 / 62.02`; выплаты по договорам эквайринга/BNPL передаются в `AcquiringReconciliationEngine` (`57.03`).
   - *Приоритет 30 (Налоговые и казначейские маркеры):* ИНН `7727406020` + счёт `03100...` + КБК `18201061201010000510` при списании разносятся на `Дт 68.90 Кт 51`, а при поступлении — строго на **возврат переплаты ЕНС `Дт 51 Кт 68.90`** (`0,00 ₽` налогооблагаемого дохода по ст. 41 и п. 1 ст. 346.15 НК РФ); КБК `7971021200006...` — на `69.11` (СФР травматизм).
   - *Приоритет 40 (Возвраты контрагентов):* поступление с маркерами `возврат|ошибочн|расторжен|переплат` при дебетовом сальдо `60.02` разносится в `Дт 51 Кт 60.02` (с автовосстановлением ранее принятого к вычету авансового НДС `Дт 76.ВА Кт 68.02`; на УСН 15% возврат незакрытого аванса даёт `0,00 ₽` в КУДиР, а возврат за ранее списанный в расходы товар формирует запись со знаком «минус» в Графе 5 «Расходы» без завышения Графы 4 «Доходы» и порога 20 млн ₽).
   - *Приоритет 50 (Номера счетов и договоров):* извлечение номера/даты счёта в связке с ИНН контрагента закрывает документ и автоматически расщепляет сумму на постоплату (`62.01 / 60.01`) и аванс (`62.02 / 60.02`) по текущему сальдо `aifina-ledger`.
   - *Приоритет 60 (Обученные правила `bnk_cat_rule`):* срабатывание подтверждённых правил конкретной организации.

2. **Ступень 2 — Изолированный классификатор `AI Tier 1` (с эскалацией сложных кейсов в `Tier 3`):**
   - Входящая строка со статусом `taint_source = untrusted_external` передаётся в AI-классификатор (`aifina-authz` `SpotlightingEncoder` + `FrozenPlanBounds`) в режиме **Zero-Tool Constrained Decoding (`tools = []`)**: текст назначения оборачивается в блок данных `[[UNTRUSTED_BANK_MEMO]] ... [[/UNTRUSTED_BANK_MEMO]]`, а выходная JSON-схема содержит исключительно классификационные коды (`operation_kind`, `gl_account_code`, `article_id`, `ausn_code`, `confidence_bps`, `explanation_ru`) — в ней **физически нет полей суммы, даты, счёта списания или реквизитов получателя**.
   - Детерминированный Rust-код (`crates/aifina-treasury`) копирует `amount_minor`, `currency`, `direction` и `value_date` напрямую из `bnk_transaction` в черновик `doc_draft_entry`. Записи с `confidence_bps >= 9200` подаются в пакетное утверждение `ConfirmationService`, записи `< 9200` — в очередь ручной выверки; правка главбуха автоматически создаёт/обновляет правило в `bnk_cat_rule`. Для клиентов на **АУСН** система дополнительно сверяет `ausn_verified_code` с банковским `ausn_bank_code` и сигнализирует о расхождениях до дедлайна **7-го числа следующего месяца**.

---

## 3. Генератор бюджетных и налоговых платёжек (Приказ Минфина № 58н), префлайт и запрет `ai_forbidden = true`

### 3.1. Правила генерации и математической валидации платёжных поручений (Приказ № 58н и Положение ЦБ № 762-П)

С `2026-04-01` Приказ Минфина России от 16.05.2025 № 58н полностью заменил Приказ № 107н. Все шаблоны казначейских реквизитов, КБК, кодов ТОФК и региональных ОСФР поставляются через подписанный Ed25519 TUF-пакет `ru.atcp` (`crates/aifina-tax`, CI-бан `L03`), а синхронный сервис `PaymentOrderValidator` (`packs/ru/connector/bank/`) блокирует (`HARD_BLOCK`) любую невалидную платёжку до обращения к сети:

| Группа полей поручения | ЕНП за себя (НДС, прибыль, УСН, АУСН, НДФЛ, взносы ФНС) | ЕНП за третье лицо (учредитель / ЮЛ группы) | Взносы СФР от НС и ПЗ («травматизм», вне ЕНП) | Госпошлины в суд и неналоговые платежи по УИН (вне ЕНП) |
|---|---|---|---|---|
| **Поле 101 (Статус)** | Строго **`"01"`** (статус `"02"` упразднён) | Строго **`"01"`** | Строго **`"08"`** | `"01"` (госпошлина в суд, администрируемая ФНС) / `"08"` (иные госорганы) / `"19"` (взыскания по исп. листу взамен `"31"`) |
| **Поля 8, 60 (ИНН), 102 (КПП плательщика)** | Наименование ЮЛ или `ФИО (ИП)` в скобках (`<= 160` знаков); свой ИНН; **поле `102 = "0"` строго для всех, включая российские ЮЛ!** | Реквизиты плательщика ДС (`102 = "0"`) + блок **«Фактический плательщик»** (`thirdParty` в API банка / ИНН должника по правилам маппинга банка) | Наименование ЮЛ / обособки или `ФИО (ИП)`; свой ИНН; **реальный 9-значный КПП** ЮЛ/филиала (для ИП — `"0"`) | Наименование ЮЛ или `ФИО (ИП)`; свой ИНН; **реальный 9-значный КПП** ЮЛ (для ИП — `"0"`; при перечислении удержанного сбора ФССП — ИНН должника) |
| **Поля 16, 61 (ИНН), 103 (КПП получателя)** | `Казначейство России (ФНС России)`, ИНН `7727406020`, КПП **`770701001`** (старый КПП `770801001` заблокирован валидатором!) | `Казначейство России (ФНС России)`, ИНН `7727406020`, КПП **`770701001`** | `УФК по {региону} (ОСФР по {региону} л/с ...)`, региональные ИНН и КПП отделения СФР из `.atcp` | Тульские реквизиты ФНС (`7727406020` / `770701001`) для судебных пошлин КБК `182...` либо региональное УФК ведомства |
| **Поля 13–15, 17 (Банк, БИК, ЕКС, Казн. счёт)** | `ОКЦ № 7 ГУ Банка России по ЦФО//УФК по Тульской области, г. Тула`, БИК `017003983`, ЕКС `40102810445370000059`, казн. счёт `03100643000000018500` | Те же единые тульские реквизиты ЕНС | Региональный ОКЦ Банка России, БИК ТОФК, ЕКС `40102...` и казначейский счёт `03100...` ОСФР из `.atcp` | Тульские реквизиты ФНС либо региональные реквизиты УФК администратора дохода |
| **Поле 104 (КБК)** | **`18201061201010000510`** | **`18201061201010000510`** | Взносы: `79710212000061000160`; пени: `...2100160`; штрафы: `...3000160` | 20-значный отдельный КБК начисления (напр., `18210801000011050110` арбитражный суд) |
| **Поле 105 (ОКТМО)** | Строго **`"0"`** | Строго **`"0"`** | **Реальный 8-значный ОКТМО** страхователя | **Реальный 8-значный ОКТМО** по месту нахождения суда / госоргана |
| **Поле 22 (Код / УИН) и поля 106–110** | Поле `22 = "0"` (пустое запрещено!); поля `106–109 = "0"`; поле `110` не заполняется (пусто по 762-П / 58н) | Поле `22 = "0"`; поля `106–109 = "0"`; поле `110` пусто | Поле `22 = "0"` (или 20/25-значный УИН требования СФР); поля `106–109 = "0"`; `110` пусто | Поле `22` = **20/25-значный УИН** постановления (при первичном иске без УИН — `"0"`); поля `106–109 = "0"`; `110` пусто |
| **Поле 24 (Назначение, `1..210` знаков)** | Строго **`"ЕНП"`** | `"{ИНН}//{КПП (0)}//{Наименование} // ЕНП"` | `"Страховые взносы в СФР на ОСС от НС и ПЗ за {мес. год}. Рег. № {номер}"` | Наименование суда, истец/ответчик и предмет иска либо реквизиты постановления |

Дополнительные детерминированные контроли `PaymentOrderValidator` и сетевого префлайта:
1. **Контрольный ключ счёта по БИК (Письмо ЦБ РФ № 515):** замена клиринговой литеры в 6-м разряде (`A->0, B->1, C->2, E->3, H->4, K->5, M->6, P->7, T->8, X->9`), проверка взвешенной суммы `23` цифр с весами `[7, 1, 3, ...]` по модулю `10 == 0` (для коммерческих счетов префикс `БИК[6..8]`, для корсчетов РКЦ и ЕКС `40102...` — `"0" + БИК[4..5]`; казначейские счета `03100.../03200...` в поле `17` не подчиняются ключу № 515 и валидируются по маске `^03[12]\d{2}643\d{12}$` и справочнику ТОФК `.atcp`).
2. **Контрольные разряды ИНН и УИН (поле `22`):** проверка 10-значного ИНН ЮЛ и двух контрольных разрядов 12-значного ИНН ФЛ/ИП; двухпроходная проверка 20/25-значного УИН ГИС ГМП по модулю `11` (веса `1..10`, при остатке `10` — сдвинутые веса `3..10, 1, 2`).
3. **Выплаты физлицам — поле `20` (`Наз. пл.`) и удержания `//ВЗС//`:** обязательный контроль кода вида дохода Приложения 1 к 762-П (`1` — зарплата, отпускные, вознаграждения ГПХ, дивиденды; `2` — периодические выплаты ст. 101 229-ФЗ без взыскания, алименты; `3` — периодические выплаты по возмещению вреда здоровью; `4` — разовые выплаты ст. 101 229-ФЗ, включая суточные и командировочные возмещения; `5` — разовые по вреду здоровью; пусто — выдача/возврат займа, перевод собственных средств ИП). При кодах `1`, `3`, `5` и наличии удержанной суммы по исполнительному документу в начало поля `24` автоматически формируется маркер **`//ВЗС//{рубли}-{копейки}//`** (например, `//ВЗС//12500-00//`).
4. **Четырёхфакторный префлайт получателя (`Proxyma` + `AntiFraudEngine`):** (а) проверка отсутствия блокировки счетов получателя по ст. 76 НК РФ (`service.nalog.ru/bi.do`); (б) проверка отсутствия «красного» уровня риска платформы ЗСК ЦБ РФ; (в) для реестров выплат самозанятым — онлайн-проверка статуса плательщика НПД на дату выплаты (`statusnpd.nalog.ru`) с автоисключением утративших статус до отправки денег и последующим контролем чека `lknpd.nalog.ru`; (г) анти-BEC проверка (`ADR-037`): если для известного ИНН поставщика подставлен новый р/с из неформализованного канала без УКЭП, выставляется блокирующий карантин `BEC_BANK_ACCOUNT_MISMATCH`.

### 3.2. Трёхуровневый запрет подписи и отправки платежей ИИ (`Money Execution Ban`)

В архитектуре AiFina 2.0 действует абсолютный инвариант: **ни один ИИ-агент, MCP-клиент, фоновая сага `ScenarioRunner` или автоматическое правило не способны подписать платёж или инициировать отправку платёжного документа в банк**. Способность `bank.payment.sign_send` (а также гранулярные способности `bank.draft.push`, `payment.execute`, `payment.settle`, `bank.payroll.push` в [01-abilities-roles-and-active-persona-matrix.md](../specs/access/01-abilities-roles-and-active-persona-matrix.md)) защищена на трёх независимых рубежах:

```mermaid
sequenceDiagram
    autonumber
    participant AI as "AI Agent / MCP (Tier 1..3)"
    participant Human as "Казначей / Главбух (Human Session)"
    participant Pdp as "aifina-authz PDP (2 мкс Rust)"
    participant Port as "BankConnectorPort (crates/aifina-ports)"
    participant Pxm as "Proxyma DraftOnlyPayloadGuard"
    participant Dbo as "ДБО Банка РФ (Мобильный / Web)"

    AI->>Pdp: "Попытка вызвать bank.payment.sign_send / bank.draft.push"
    Pdp-->>AI: "DENY (authz_ability.ai_forbidden == true: actor_kind == 'ai' || delegated_by_ai)"
    Human->>Pdp: "PushPaymentDraftCommand (actor_kind = 'human', SoD + dualControl OK)"
    Pdp-->>Port: "Decision::Permit + криптотокен HumanActorProof"
    Port->>Pxm: "push_payment_order_draft(order, &HumanActorProof) вне БД TX"
    Note over Pxm: "Вырезание digestSignatures, блокировка /sign, инъекция ГОСТ mTLS + OAuth2"
    Pxm->>Dbo: "POST черновика без ЭП (/for-sign | /payment/create | CREATED)"
    Dbo-->>Human: "Статус AWAITING_BANK_SIGNOFF + redirectURL в ДБО"
    Human->>Dbo: "Личная подпись в банке (SMS / FaceID / Рутокен КЭП)"
    Dbo-->>Pxm: "Webhook исполненной операции -> StatementDedup -> Дт 60/68.90 Кт 51"
```

1. **Барьер 1 — Ядро `aifina-authz` PDP и типизированный порт:** в таблице `authz_ability` для `bank.payment.sign_send`, `bank.draft.push`, `payment.execute`, `payment.settle` и `bank.payroll.push` жёстко установлен атрибут **`ai_forbidden = true`**. Предикат `Pdp::can()` отвергает запрос за `2 мкс`, если `subject.actor_kind != ActorKind::Human` либо в цепочке делегирования присутствует ИИ (`delegated_by_ai == true`). Сигнатура метода `BankConnectorPort::push_payment_order_draft` на уровне компилятора Rust требует невскрываемый маркер `&HumanActorProof`, выпускаемый исключительно `aifina-authz` по живой пользовательской сессии (и в интерфейсе порта **физически 0 auto-debit методов**).
2. **Барьер 2 — Шлюз `Proxyma` (`DraftOnlyPayloadGuard`):** исходящий прокси принудительно удаляет из JSON/XML любые поля электронных подписей (`digestSignatures` и аналоги), блокирует HTTP-маршруты автоподписания (`/v1/operation-upload/sign`, `WSImportSignedDocument`) и пропускает только запросы создания черновиков (`for-sign`, `payment/create`, `PAY_DOC_RU` со статусом `CREATED`). Ключи подписи списания средств на серверах AiFina физически отсутствуют.
3. **Барьер 3 — Авторизация в контуре банка:** фактическое списание денег с расчётного счёта происходит исключительно в приложении или веб-кабинете самого банка после прохождения человеком двухфакторной аутентификации (СМС, Push/FaceID или аппаратный токен УКЭП директора). При ручной правке черновика внутри ДБО финальная сверка выполняется по приходу исполненной строки в `StatementDedup`.

---

## 4. Двухпроходная сверка эквайринга, СБП и BNPL/Долями через счёт `57.03` (425-ФЗ НДС 22% vs СБП, возвраты T+N)

### 4.1. Архитектура двухпроходной сверки `AcquiringReconciliationEngine` на счёте `57.03`

В рознице, общепите (`AiResto`), онлайн-биллинге (`Billium`) и B2B/B2C продажах (`FlexCRM`) сумма зачисления на расчётный счёт `51` **никогда не равна валовой выручке чеков**: провайдер перечисляет нетто-возмещение на `T+1..T+3` (в понедельник единым траншем за пятницу–воскресенье) за вычетом удержанной комиссии и сальдированных возвратов. Прямой учёт по выписке `Дт 51 Кт 90.01` искажает выручку РСБУ, занижает налоговую базу УСН (п. 1 ст. 346.15 НК РФ) и вызывает автотребования ФНС из-за разрыва с чеками ОФД.

Движок `AcquiringReconciliationEngine` сводит три асинхронных потока на транзитном счёте **`57.03` («Продажи по платёжным картам и QR в пути»)** в разрезе `(merchant_id, terminal_id, shift_ref)`:
- **Поток `S1` (Фискальные чеки и смены на дату продажи `T_sale`):** события `payment.closed` / `shift.closed` из `AiResto`, факты `cash_in` / `cash_out` из `billium_contracts` и чеки ОФД формируют валовую проводку `Дт 57.03 Кт 90.01.1 (62.01 / 62.02) = G` и возвраты смены `Дт 90.01.1 (62) Кт 57.03 = R`.
- **Поток `S2` (Послиповый реестр провайдера `bnk_acquiring_registry` + `bnk_acquiring_slip`):** загружается по API банка/НСПК/BNPL или парсером `aifina-xml-xsd` / `AgentHub`.
- **Поток `S3` (Нетто-зачисление на счёт `51` в дату расчёта `T_settle`):** строка `bnk_transaction` (`POSTED_SETTLED`) на сумму `N`.

```mermaid
flowchart LR
    S1["Поток S1: Чеки ККТ AiResto / Billium / ОФД (T_sale)"] -->|"Дт 57.03 Кт 90.01.1 / 62 (Брутто G - R)"| Acc57["Счёт 57.03 (Переводы в пути)"]
    S2["Поток S2: Послиповый реестр Банка / НСПК / BNPL Долями"] --> Pass1["Проход 1: Сцепка Слип <-> Чек (qrc_id, RRN, AuthCode, bnpl_order_id)"]
    Acc57 --> Pass1
    Pass1 --> Pass2["Проход 2: Пакетное квитирование с 51 + bounded subset-sum выходных"]
    S3["Поток S3: Выписка 51 (Нетто-выплата N на T_settle)"] --> Pass2
    Pass2 -->|"Дт 51 Кт 57.03 = N"| Settle51["Закрытие нетто-транша 57.03"]
    Pass2 -->|"Карты и BNPL (425-ФЗ): Дт 76.09/60 Кт 57.03 -> Дт 91.02 + Дт 19.04 (НДС 22%)"| Vat22["Вычет НДС 22% по УПД банка/BNPL"]
    Pass2 -->|"СБП ЦБ РФ (пп.3 п.3 ст.149 НК): Дт 91.02 Кт 57.03 (0% / без НДС)"| SbpEx["Прямой расход без НДС"]
    Pass2 -->|"CashBasisSplitEvent на T_settle"| Kudir["КУДиР УСН: Доход = N + Fee (Брутто!)"]
```

Двухпроходный детерминированный алгоритм:
1. **Проход 1 (`Slip-to-Receipt Matching S1 ↔ S2`):** иерархическое сцепление каждого слипа провайдера с фискальной операцией по ключам: (а) точный `qrc_id` / `sbp_trx_id` (`length == 32` — СБП ЦБ РФ; `length == 36` — Цифровой рубль на счёте `55.09`); (б) `bnpl_order_id` для сервисов оплаты частями (`Долями`, `Яндекс Сплит`, `Подели`); (в) кортеж `(terminal_id, rrn, op_type, gross_minor)`; (г) резервный кортеж `(terminal_id, auth_code, gross_minor, op_timestamp ± 120s)`.
2. **Проход 2 (`Signed Payout Settlement S2/S1 ↔ S3`, `CARRY_FORWARD` и защита от неоднозначности `subset-sum`):** связывает реестр с банковским зачислением на `51` по полному знаковому уравнению **`net_payout_minor == Σ gross_sales_minor - Σ gross_refunds_minor - Σ chargebacks_minor + Σ representments_minor - Σ fee_withheld_minor - prior_negative_carry_in_minor + negative_carry_out_minor`** (поддерживая дни, когда возвраты/чарджбэки превышают продажи `net_payout_minor = 0`, с переносом отрицательного остатка `CARRY_FORWARD` на следующую выплату). Если сводная понедельничная выплата поступила раньше реестра `S2`, решатель сначала проверяет упорядоченный FIFO-префикс смен, а при общем поиске `bounded exact subset-sum` в случае нахождения **`>= 2` различных комбинаций смен** на ту же сумму переводит выплату в **`AMBIGUOUS_SUBSET_HOLD`** без угадывания до прихода `S2` или решения человека.

### 4.2. Налоговая матрица 2026+ (425-ФЗ: НДС 22% на эквайринг и BNPL vs льгота СБП ЦБ РФ и возвраты T+N)

С **`2026-01-01`** Федеральный закон от 28.11.2025 № 425-ФЗ отменил освобождение от НДС по пп. 3.1 и 4 п. 3 ст. 149 НК РФ: **комиссии за карточный торговый и интернет-эквайринг, процессинг и агентские комиссии BNPL-сервисов облагаются НДС по базовой ставке 22%** (`22/122`), по которым банки и BNPL-операторы выставляют сводные счета-фактуры / УПД 5.03 в ЭДО. Одновременно **пп. 3 п. 3 ст. 149 НК РФ сохранён в силе**: банковские комиссии за переводы по **СБП ЦБ РФ** и РКО **не облагаются НДС** (тогда как технологические шлюзы сторонних PSP-агрегаторов и аренда POS-терминалов облагаются НДС 22%).

| Канал / Событие | Проводки РСБУ в `aifina-ledger` | Налоговый учёт ОСНО и УСН со ставкой НДС 22% | Налоговый учёт УСН без вычета НДС (освобождение `<= 20 млн ₽` или спецставки НДС 5% / 7%) |
|---|---|---|---|
| **1. Карточный эквайринг (`VAT_22_425FZ`, 425-ФЗ с 2026-01-01)** | На `T_sale`: `Дт 57.03 Кт 90.01.1 (62) = G` и начисление расхода без НДС по дате операции `Дт 91.02 (44) Кт 76.09.ЭКВ = F_net_est`. На `T_settle`: `Дт 51 Кт 57.03 = N` и `Дт 76.09.ЭКВ Кт 57.03 = F_total`. По сводному месячному УПД/СФ банка в ЭДО: выверка `F_net` + **`Дт 19.04 Кт 76.09.ЭКВ = F_vat22`** -> вычет **`Дт 68.02 Кт 19.04`** | Выручка `G` и расход `F_net` признаются в периоде `T_sale`, а **вычет входного НДС 22%** регистрируется в Книге покупок строго по сводному месячному СФ/УПД банка с автоподгонкой копеечной дельты `F_upd - Σ F_withheld` | На `T_sale` в КУДиР = `0,00 ₽`. На `T_settle` `CashBasisSplitEvent` пишет в **Графу 4 КУДиР полную сумму `(G - R) = N + F_total`**. Комиссия с НДС `F_total` списывается `Дт 91.02 Кт 57.03` (и в **Графу 5 КУДиР** на УСН 15% в дату `T_settle`) |
| **2. СБП ЦБ РФ (`EXEMPT_ART149_SBP`, пп. 3 п. 3 ст. 149 НК РФ)** | На `T_sale`: `Дт 57.03 Кт 90.01.1 (62) = G` (либо прямое `Дт 51 Кт 62` при мгновенном B2B СБП T+0). Удержание банковской комиссии СБП: **`Дт 91.02 Кт 57.03 (51) = F_sbp`** (счёт `19.04` не используется!) | Полная сумма `F_sbp` идёт в прочие расходы **без НДС** (освобождение пп. 3 п. 3 ст. 149 НК РФ). Если подключён сторонний PSP-интегратор СБП — его техсбор проводится отдельно через `60.01 + 19.04` (НДС 22%) | На дату `T_settle` в Графу 4 КУДиР — полная брутто-сумма `N + F_sbp`; на УСН 15% в Графу 5 КУДиР — `F_sbp` |
| **3. BNPL / Долями / Яндекс Сплит (`BNPL_AGENT_VAT_22`)** | Покупатель уходит с товаром на `T_sale` (`Дт 57.03 Кт 90.01.1 / 62 = G`, рассрочку физлица перед BNPL несёт провайдер). На `T+1` приходит `N = G - F_bnpl`: `Дт 51 Кт 57.03 = N`, `Дт 76.09 (60.01) Кт 57.03 = F_bnpl`. По УПД 5.03 BNPL-оператора: **`Дт 91.02 (44.01) + Дт 19.04 Кт 76.09 (60.01)`** | Выручка `G` признаётся полностью на `T_sale`; агентское/информационное вознаграждение BNPL-сервиса облагается **НДС 22%**, входной НДС принимается к вычету по УПД оператора в ЭДО | В Графу 4 КУДиР на дату выплаты провайдера `T_settle` записывается полная цена товара `G = N + F_bnpl`; на УСН 15% вознаграждение `F_bnpl` списывается в Графу 5 после подписания УПД оператора |
| **4. Возвраты покупателям `T+N` и чарджбэки** | *Внутри открытого реестра:* уменьшает выплату `(G - R)`. *Возврат спустя `N` дней после выплаты (`T_refund > T_settle`, включая переходящий квартал):* чек возврата ККТ создаёт `Дт 90.01.1 (62) Кт 57.03 = R` (`refund_parent_slip_id`); банк удерживает `R` из следующей выплаты на `51` либо списывает отдельным ордером `Дт 57.03 Кт 51 = R`. При возврате провайдером комиссии — сторно `91.02` и восстановление НДС `19.04 / 68.02` по УКД 5.02 банка; если по тарифу комиссия не возвращается — остаётся в расходах `91.02` | Корректировка реализации и вычет НДС с возврата по чеку возврата ККТ / УКД 5.02 на дату `T_refund` (ст. 171, 172 НК РФ) | На дату фактического удержания/списания возврата с р/с (`T_refund_settle`) `CashBasisSplitEvent` формирует запись **со знаком «минус» в Графе 4 «Доходы» КУДиР** текущего периода (`-R`, п. 1 ст. 346.17 НК РФ) |

Для **корпоративных бизнес-карт** учёт разветвляется по `bnk_account.account_kind`: карта на выделенном спецсчёте ведётся на `55.04` (пополнение `Дт 55.04 Кт 51` = `0,00 ₽` расхода), привязанная к р/с — на `51`. Проведённое списание карты формирует подотчёт держателя `Дт 71.01 Кт 55.04 (51)` и аппаратно блокируется от включения в налоговые расходы УСН 15% и ОСНО до привязки валидированного чека ККТ в `АО-1` или УПД 5.03 в ЭДО (см. [05-edo-ukep-archive-and-bank-treasury.md](../decisions/05-edo-ukep-archive-and-bank-treasury.md) и [03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md](../specs/flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md)).

---

## 5. Казначейство (`PaymentRequest` FSM + SoD), Платёжный календарь и квантильный прогноз ДДС `P10 / P50 / P90`

### 5.1. Конечный автомат `PaymentRequest` и правила разделения обязанностей SoD (`block` / `advisory`)

Казначейский контур масштабируется настройкой `treasury_governance_mode` от индивидуального предпринимателя до многоуровневого холдинга:
- **`SOLO_FASTTRACK` (микробизнес и ИП):** кнопка «В оплату» на входящем счёте ЭДО/OCR или в налоговом календаре за один шаг создаёт заявку в статусе `SCHEDULED` и валидированный черновик `bnk_payment_order`.
- **`CONTROLLED_MATRIX` (МСБ и холдинги с ЦФО):** заявка резервирует лимит БДДС в `trs_bdds_limit` (`projected_minor = consumed_minor + reserved_minor + request_minor`: режим `SIGNAL` подсвечивает сверхбюджетную дельту, режим `BLOCKING_ESCALATE` переводит заявку в `ESCALATED_CFO` с требованием способности `treasury.limit.override`), проходит проверку матрицы SoD (`authz_sod_rule` в [02-sod-rules-is-sensitive-and-partner-conveyor.md](../specs/access/02-sod-rules-is-sensitive-and-partner-conveyor.md)) и кворума 4-глаз `Obligation::dualControl` (`authz_approval`), а при зависании согласования свыше **24 часов** (`deputy_escalate_at`) автоматически маршрутизируется заместителю.

```mermaid
stateDiagram-v2
    state "DRAFT (Черновик заявки ЦФО / Автогенерация из ЭДО или ЕНС)" as Draft
    state "PENDING_APPROVAL (Резерв БДДС + ожидание SoD / dualControl)" as Pending
    state "ESCALATED_CFO (Превышение лимита BLOCKING или SLA > 24 ч)" as Escalated
    state "APPROVED (Кворум authz_approval собран)" as Approved
    state "SCHEDULED (Размещена в матрице Платёжного календаря)" as Scheduled
    state "PUSHED_TO_BANK (Черновик ПП в ДБО, ждёт MFA подписи)" as Pushed
    state "PARTIALLY_PAID (Частичное списание по выписке)" as Partial
    state "PAID (Полностью закрыта через StatementDedup)" as Paid
    state "REJECTED (Отклонена, резерв БДДС освобождён)" as Rejected
    state "EXPIRED (Истёк срок актуальности, резерв снят)" as Expired

    [*] --> Draft
    Draft --> Scheduled : "SOLO_FASTTRACK (1 клик для ИП/микро-ООО)"
    Draft --> Pending : "CONTROLLED_MATRIX (захват reserved_minor)"
    Pending --> Escalated : "projected > limit (BLOCKING) или таймаут 24 ч"
    Pending --> Approved : "aifina-authz Permit (SoD + dualControl)"
    Escalated --> Approved : "Одобрение CFO (treasury.limit.override)"
    Pending --> Rejected : "Отказ согласующего"
    Escalated --> Rejected : "Отказ CFO"
    Approved --> Scheduled : "Привязка к дате и расчётному счёту"
    Scheduled --> Pushed : "PaymentOrderValidator 58н + HumanActorProof"
    Pushed --> Partial : "Частичная оплата POSTED_SETTLED"
    Pushed --> Paid : "Полная оплата POSTED_SETTLED"
    Partial --> Paid : "Доплата остатка"
    Scheduled --> Expired : "CURRENT_DATE > expires_at"
```

Матрица казначейских правил разделения обязанностей (`authz_sod_rule.severity` в `aifina-authz`):

| Код правила SoD | Конфликтующая пара действий в рамках сделки / контрагента | Режим `CONTROLLED_MATRIX` (`severity = 'block'`) | Режим малого штата 1–2 чел. (`severity = 'advisory'`) |
|---|---|---|---|
| `SOD-TRS-01` | Инициатор заявки (`treasury.request.create`) vs Утверждающий (`treasury.request.approve`) | Жёсткий отказ `PermissionFailure(SOD_CONFLICT)` в `Pdp` | Разрешено с обязательной записью `ADVISORY_LOGGED` в `sys_audit_record` и дайджестом собственнику |
| `SOD-TRS-02` | Редактор р/с контрагента (`party.bank_account.edit`) vs Отправитель черновика в банк (`bank.draft.push`) в окне 72 ч | Жёсткий блок до подтверждения реквизитов вторым лицом (`dualControl`) против внутреннего фрода | Предупреждающий баннер + обязательное подтверждение изменения р/с владельцем в ДБО |
| `SOD-TRS-03` | Расчётчик ведомости ЗП (`payroll.sheet.calculate`) vs Отправитель зарплатного реестра (`bank.payroll.push`) | Жёсткий блок: пуш реестра выполняет казначей/главбух, не рассчитывавший начисления | Разрешено с логированием `authz_read_audit` (`is_sensitive = true`) и контролем дельты ФОТ |

### 5.2. Матричный Платёжный календарь и элиминация внутригрупповых потоков

Интерактивный Платёжный календарь строится как 3D-матрица **`Дни × Организации холдинга × Банковские счета`**. Внутри ячейки дня платежи ранжируются строго по законной очерёдности списания **ст. 855 ГК РФ (`1..5`)** (очереди `1–2` — исполнительные листы по вреду здоровью, алиментам и выходным пособиям; `3` — оплата труда и поручения налоговых органов; `4` — иные денежные взыскания; `5` — добровольные налоги ЕНП и коммерческие платежи), а внутри 5-й очереди — по бизнес-приоритетам `P1_TAX_STATUTORY -> P2_DEBT_COVENANT -> P3_CRITICAL_OPEX -> P4_DEFERRABLE`.

Если сводный остаток компании на дату `t` положителен, но на конкретном счёте `a` плановые оттоки превышают доступный баланс, календарь зажигает индикатор **`LOCAL_ACCOUNT_GAP`** и предлагает в 1 клик перенести заявку на профицитный счёт либо сгенерировать связку межсчётного перевода через `57.01`. Внутренние переводы (`57.01`), размещение и возврат тела депозитов (`55.03`; при этом проценты по вкладам ИП в банках РФ с 2026 г. освобождены от УСН и облагаются НДФЛ) и выдача/возврат тела внутригрупповых займов (`58.03 ↔ 66.03` по `intercompany_pair_id`) автоматически элиминируются из операционного CF и исключаются из налоговых доходов/расходов.

### 5.3. Детерминированный + квантильный прогноз ДДС `P10 / P50 / P90` на 30/90 дней (`CashGapForecastEngine`)

Линейная экстраполяция прошлых остатков счёта `51` (ARIMA/Prophet) запрещена, поскольку она слепа к ступенчатым списаниям ЕНС 28-го числа, заморозкам по ст. 76 НК РФ и безотзывным вкладам. Движок `CashGapForecastEngine` собирает прогноз снизу вверх в `int64` копеек по **6 слоям** на горизонте `t = 1..30` и `t = 1..90` дней для трёх квантилей **`P10` (стресс)**, **`P50` (базовый)** и **`P90` (оптимистичный)**:

1. **Слой 1 — Единый периметр `fin_cash_scope` (`1250 == 4500 ОДДС`) и истинный свободный остаток `B_0^free`:**
   - Строка `1250` Баланса, строка `4500` ОДДС (ПБУ 23/2011) и казначейство опираются на единый классификатор **`fin_cash_scope`** (`50`, `51`, `52`, `55.04`, `55.09`, `57` и только депозиты `55.03` до востребования / с исходным сроком `<= 3 мес.`, тогда как вклады `> 3 мес.` классифицируются в стр. `1240`). Из оперативного `B_0^free` дополнительно исключаются срочные депозиты `55.03` с датой разблокировки `d_unlock > t_0` (их тело и проценты встают притоком в день `d_unlock`), нераспределённая выручка на транзитном счёте **`52.тр`** до прохождения валютного контроля 181-И, целевые спецсчета ГОЗ 275-ФЗ (`55.ИГК`), казначейского сопровождения и эскроу (`is_restricted_special = true`), а также отложенные камеральные начисления на субсчёте **`68.90.P`** (`ACCEPTED_CAMERAL_PENDING`).
   - По каждому операционному счёту `a` (`51`, `52`, `55.04`, `55.09`) вычитаются исходящие интрадей-холды `H_out(a)`, неснижаемый остаток `R_min(a)` и блокировки ФНС по **ст. 76 НК РФ**: при коде причины `1` вычитается сумма отрицательного сальдо ЕНС `fns_art76_frozen_minor`, а при коде причины `2` (несдача декларации) коммерческие списания со счёта заблокированы полностью (`R_fns76(a) = B_settled(a)`). Формула: `B_0^free = Σ max(0, B_settled(a) - H_out(a) - R_fns76(a) - R_min(a))`. Неиспользованный лимит овердрафта не смешивается с `B_0^free`, а выводится отдельно в `available_overdraft_headroom_minor`.

2. **Слой 2 — Обязательные налоговые оттоки ЕНС 25/28 числа и СФР (`TaxPiggyBank`):**
   - Онлайн-сервис читает накопленные за текущий период обязательства из `aifina-tax` (`tax_ledger_entry` / `tax_threshold_state`) за вычетом свободного положительного сальдо счёта `68.90`: `TaxSetAside = max(0, Σ T_accrued - S_68.90^+)`.
   - График `O_t^tax` расставляется строго по рабочим дням `ref_production_calendar` из `.atcp` (с переносом выходных на ближайший рабочий день по п. 7 ст. 6.1 НК РФ):
     - **25-е число месяца:** подача уведомления об исчисленных суммах (с учётом досрочного резервирования положительного сальдо ЕНС налоговым органом по НДФЛ и страховым взносам) + уплата налога **АУСН**;
     - **28-е число месяца:** единый срок списания **ЕНП** (1/3 квартального НДС 22%/5%/7%, авансы/налог УСН и налог на прибыль, единый тариф страховых взносов ФНС, НДФЛ, удержанный за период с 1 по 22 число);
     - **3-е / 5-е число следующего месяца:** уведомление до 3-го и уплата до **5-го числа** НДФЛ, удержанного с 23 по последнее число месяца (в декабре — последний рабочий день года, напр. `2026-12-30` за период 23–31 декабря);
     - **15-е число месяца:** уплата взносов в СФР на травматизм.

3. **Слой 3 — Детерминированные контрактные и кадровые оттоки (`O_t^sched + O_t^payroll + O_t^fsbu25`):**
   - Утверждённые заявки `trs_payment_request` в Платёжном календаре.
   - Обязательные даты выплаты аванса и расчёта **заработной платы (ФОТ)** по трудовому календарю организации.
   - Платежи по кредитам и договорам **аренды / лизинга ФСБУ 25/2018** из `trs_contract_schedule` (погашение обязательства по аренде `76.07.1`, процентный расход `76.07.5` и НДС арендного платежа; для плавающих ставок `КС ЦБ РФ + маржа` дневное начисление считается в `i128` по `rate_nano` из `.atcp` на базе `Actual/365` или `Actual/366` с явным `RoundingMode`).

4. **Слой 4 — Контрактный AR Aging и байесовский скоринг инкассации дебиторки (`I_t^AR(q)`):**
   - Для каждого неоплаченного счёта покупателю `i` на сумму `A_i` со сроком оплаты по договору `d_i` и текущей просрочкой `age_i = max(0, t_0 - d_i)` по 365-дневной истории оплат дебитора `c` вычисляются медианный лаг задержки `δ_med`, 80-й перцентиль `δ_80` и байесовски сглаженная надёжность `p_i = round((w_c * ρ_c + (1 - w_c) * ρ_prior) * S_aging(age_i) / 10^9)`, где вес доверия `w_c = N_c / (N_c + 5)`.
   - Ступенчатая функция старения `S_aging(age_i)`: `0 дн. -> 1.00`, `1–7 дн. -> 0.90`, `8–15 дн. -> 0.75`, `16–30 дн. -> 0.55`, `31–45 дн. -> 0.30`. **Жёсткий отсекатель токсичной дебиторки:** при просрочке **`age_i > 45 дней`** либо наличии у покупателя блокировки по ст. 76 НК РФ или «красной» метки ЗСК ЦБ РФ полагается **`S_aging = 0`** — безнадёжный долг полностью исключается из `P50` и `P10`, не создавая ложного ощущения платёжеспособности.
   - Распределение по квантилям: в **`P50`** приток `roundHalfEven(A_i * p_i)` ставится на рабочий день `max(t_0 + 1, d_i + max(0, δ_med))`; в стрессовом **`P10`** учитываются только счета с `age_i <= 15 дн.` и `p_i >= 0.70` со сдвигом на `δ_80` и дисконтом `0.80`; в оптимистичном **`P90`** все счета с `age_i <= 45 дн.` приходят в полной сумме `A_i` без дополнительного лага.

5. **Слой 5 — Сезонный операционный приток B2C со сдвигом эквайринга (`I_t^B2C(q)`):**
   - По 8-недельной истории точек продаж (`AiResto` / розница) вычисляются квантили `P10 / P50 / P90` выручки каждого дня недели `пн..вс` с поправкой на праздники `.atcp`. Доля наличных и СБП отражается в день `t`, а доля карточного эквайринга переносится на ближайший банковский день расчётов `nextSettlementDay(t)` (выручка пятницы–воскресенья падает притоком в понедельник!) за вычетом эффективной комиссии, плюс в дни `t = 1..3` добавляется фактическое незакрытое сальдо счёта `57.03`.

6. **Слой 6 — Рекуррентная сборка `B_t(q)` и объяснимые рекомендации (`INV-REPORT-1` / `INV-DRILL-1`):**
   - Для каждого дня `t = 1..H` и квантиля `q ∈ {P10, P50, P90}`: `B_t(q) = B_{t-1}(q) + I_t^AR(q) + I_t^B2C(q) + I_t^unlock_5503 - O_t^tax - O_t^sched - O_t^payroll - O_t^fsbu25`.
   - При обнаружении `B_t(P50) < 0` (кассовый разрыв базового сценария) или `B_t(P10) < 0` (стресс-разрыв) формируется снимок `trs_cash_forecast_snapshot` с текстовым резюме перед цифрами (`INV-REPORT-1`), сквозным проваливанием от любого дня до конкретных ULID заявок и счетов (`INV-DRILL-1`) и ранжированными действиями покрытия: (1) оплата недоимки ЕНП напрямую с заблокированного по ст. 76 НК РФ счёта (бюджетное поручение `01` исполняется банком поверх блокировки и снимает арест со счёта); (2) отправка динамического B2B QR СБП дебиторам; (3) сдвиг заявок `P4_DEFERRABLE` или овердрафтный мост до даты разблокировки депозита `55.03`.

---

## 6. Закрытые развилки, матрица доменных рисков и формальные инварианты

### 6.1. Перечень закрытых архитектурных развилок и коллизий домена

| Код узла | Суть архитектурной развилки / конфликта | Зафиксированное каноническое решение |
|---|---|---|
| `DF-02` (Банк) | Прямые OpenAPI банков в Cloud против автономной работы в Standalone и Air-Gap | Единый порт `BankConnectorPort` + `Proxyma` (ГОСТ mTLS + OAuth2 refresh-fencing) в Cloud/On-Prem и нативный Rust-парсер `1CClientBankExchange 1.03` / `ISO 20022` в `aifina-xml-xsd` со склейкой каналов на уровне `L2 Upsert-Enrich`. |
| `C-01` / `C-09` | Упрощённый учёт ДДС «по сумме прихода на 51» против строгого РСБУ и налоговой базы УСН / НДС 2026 | Обязательный двухпроходный клиринг через счёт `57.03`, `CashBasisSplitEvent` (брутто-доход УСН = нетто + комиссия на дату `T_settle`) и раздельный учёт НДС 22% на карточный эквайринг / BNPL по 425-ФЗ против льготы ст. 149 НК РФ для СБП ЦБ РФ. |
| `C-15` | Валютная переоценка и коммерческий спред покупки/продажи валюты (`57.02`) на ОСНО и УСН 2026 | Чистый расчёт `FxRevaluation` в `aifina-ledger` (`i128` / `rate_nano` + явный `RoundingMode`): в налоговую базу попадает строго курсовой спред `91.01 / 91.02` (с 2026 г. отрицательный спред уменьшает базу УСН 15% по пп. 45 п. 1 ст. 346.16 НК РФ), а тело конвертации защищено от обложения. |
| `58н-2026` | Отмена Приказа Минфина № 107н с `2026-04-01` и массовые возвраты невыясненных платежей | Поставка правил Приказа № 58н из `ru.atcp` с `HARD_BLOCK` в `PaymentOrderValidator` (`packs/ru/connector/bank/`): на ЕНП `101="01"`, `102="0"` (включая ЮЛ), `103="770701001"`, `105="0"`, `22="0"`, блок `Фактический плательщик` при оплате за третьих лиц. |
| `Money-Ban` | Риск несанкционированного списания средств при компрометации промпта ИИ или API-сессии | 3-барьерный запрет: `ai_forbidden = true` на `bank.payment.sign_send` / `bank.draft.push` в `aifina-authz` + `&HumanActorProof` в Rust `BankConnectorPort` (`0` auto-debit методов) + вырезание подписей `DraftOnlyPayloadGuard` в `Proxyma` + личная MFA-подпись человека в ДБО банка. |

### 6.2. Матрица эксплуатационных рисков и технических контрмер

| Доменный риск | Вектор проявления | Детерминированный защитный механизм |
|---|---|---|
| **Гонка ротации одноразового `refresh_token`** | Два воркера одновременно вызывают `/oauth/token` Сбера/Т-Банка, инвалидируя банковскую сессию | Лизинг `fencing_token_seq` в `sync_authority` + повторная проверка `token_generation` под замком + CAS-обновление `SecretRef` в `Proxyma`. |
| **Мутация `operationId` Т-Банка ночью (`22:00–03:00`) и переход `.txt -> API`** | Задвоение оборотов счёта `51` или, наоборот, потеря реальных парных платежей одного дня | Мультимножественный слот `dedup_slot_key = SHA256(econ_fp || '|' || occurrence_seq)` с `lstripZeros(doc_no)` и обновлением `Upsert-Enrich` на месте без сброса проводки ГК. |
| **Prompt Injection через входящий платёж на `1,00 ₽`** | Текст в `НазначениеПлатежа` требует создать исходящий возврат на счёт злоумышленника | Метка `taint_source = untrusted_external`, изолированный тег `[[UNTRUSTED_BANK_MEMO]]`, `tools = []`, жёсткое копирование суммы/направления из `bnk_transaction` и `ai_forbidden = true` на исходящих платежах. |
| **Сбой API одного из банков в день закрытия месяца** | Недогруженная за 4 часа выписка искажает закрытие периода | Circuit breaker `Proxyma` (`DEGRADED_CIRCUIT_OPEN`), блокировка `Hard Close` при `GAP_DETECTED` в `bnk_daily_balance`, аварийный импорт `.txt` за 10 секунд с последующим бесшовным `L2`-обогащением после починки API. |
| **Иллюзия платёжеспособности перед списанием ЕНС 28-го числа** | На счетах `3 млн ₽`, но `2,4 млн ₽` на безотзывном вкладе `55.03` и `250 тыс. ₽` под арестом ст. 76 НК РФ | Слой 1 `CashGapForecastEngine` вычитает безотзывные депозиты и блокировки ст. 76 НК РФ из `B_0^free`, а Слой 4 обнуляет дебиторку старше 45 дней (`S_aging = 0`), сигнализируя о разрыве за 7–14 дней. |

### 6.3. Формальные инварианты домена (связка с CI-верификацией `S05` / `aifina-ci`)

Полная математическая спецификация и property-based генераторы Rust (`proptest` в `aifina-ci`) для перечисленных ниже инвариантов закреплены в [01-formal-accounting-and-tax-invariants.md](../specs/safety/01-formal-accounting-and-tax-invariants.md) и [02-statutory-golden-vectors-and-xsd-ks-harness.md](../specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md):

- **`INV-BNK-01 (Zero-Float & Prefixed ULID Parity)`:** во всех таблицах `bnk_*` и `trs_*` отсутствуют поля `REAL / FLOAT / DOUBLE PRECISION`; суммы хранятся строго в `i64` минорных единиц (`BIGINT` / `INTEGER`, на проводе `{"currency":"RUB","minor":"..."}`), ставки — в `i64` `rate_nano (10^9)` или `(rate_num, rate_den)` с явным `RoundingMode`, PK/FK — в Префиксных ULID (`pay_...`, `TEXT COLLATE "C"` в PG 19 / `length(id) BETWEEN 30 AND 31` в SQLite `STRICT`).
- **`INV-BNK-02 (Hold Isolation)`:** любая запись `bnk_transaction` со статусом `lifecycle_status != 'POSTED_SETTLED'` обязана иметь `journal_entry_id IS NULL` и нулевую эмиссию в налоговые регистры `aifina-tax`.
- **`INV-BNK-03 (Twin-Preserving Idempotent Dedup)`:** для любого набора из `K >= 1` реальных идентичных операций внутри закрытого дня перестановка порядка загрузки каналов (`FILE_1C_103 -> OPENAPI_POLL`, `OPENAPI_WEBHOOK -> OPENAPI_POLL`) порождает ровно `K` строк `POSTED_SETTLED` и ровно `K` неизменных проводок `fin_journal_entry`.
- **`INV-BNK-04 (Daily Statement-to-GL Continuity)`:** переход `fin_period_lock` в состояние `HARD_CLOSED` невозможен, если хотя бы для одного активного счёта `bnk_account` в закрываемом периоде нарушено равенство `opening_balance_minor + total_inflow_minor - total_outflow_minor == closing_balance_minor == gl_closing_minor`.
- **`INV-BNK-05 (Money Execution Ban)`:** ни при какой последовательности входных данных (включая скомпрометированный промпт ИИ и вредоносное `НазначениеПлатежа`) вызов `BankConnectorPort::push_payment_order_draft` невозможен при `actor_kind != 'human'` или `delegated_by_ai == true`, в порте 0 auto-debit методов, а полезная нагрузка в `Proxyma` никогда не содержит криптографической подписи списания средств.
- **`INV-BNK-06 (Gross Cash-Basis Acquiring Conservation)`:** для каждого закрытого реестра эквайринга/СБП/BNPL на дату `T_settle` сумма эмиссии дохода в `CashBasisSplitEvent` строго равна `net_payout_minor + fee_total_minor == gross_sales_minor - gross_refunds_minor`, а выделение входного НДС `19.04` выполняется тогда и только тогда, когда `vat_treatment IN ('VAT_22_425FZ', 'BNPL_AGENT_VAT_22')` и налогоплательщик обладает правом на вычет НДС.
- **`INV-TRS-01 (Conservative Forecast Monotonicity)`:** для каждого горизонта `t ∈ 1..90` выполняется нестрогое неравенство квантилей `closing_p10_minor(t) <= closing_p50_minor(t) <= closing_p90_minor(t)`, причём любой счёт дебитора с просрочкой `age > 45` дней даёт вклад `0` копеек в `P10` и `P50`.
