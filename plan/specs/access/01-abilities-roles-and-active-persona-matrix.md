# 01. Каталог привилегий `authz_ability`, Роли и Матрица Активной Персоны

> **Родительский хаб:** [S04 Безопасность, персоны, SoD и лицензирование](../S04-access-personas-sod-and-3plane-licensing.md)
> **Архитектура AiFina 2.0:** [00-ARCHITECTURE-OVERRIDE.md](../../00-ARCHITECTURE-OVERRIDE.md), [v2/01 Rust ERP SDK & Pins](../v2/01-rust-erp-sdk-structure-naming-and-pins.md), [v2/03 Studio & 3-Level SDK](../v2/03-studio-managed-forms-and-3level-sdk.md).
> **Базовые решения:** [DECISIONS.md](../../DECISIONS.md), [ADR-008](../../decisions/01-platform-stack-rust-and-3-contours.md), [ADR-010..ADR-013](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [ADR-035, ADR-040](../../decisions/05-edo-ukep-archive-and-bank-treasury.md), [ADR-051](../../decisions/07-payroll-hr-zup-and-ndfl.md), [ADR-053](../../decisions/08-skd2-ux-and-1c-migration.md), [ADR-062..ADR-065](../../decisions/09-studio-sdk-agentools-and-ai.md), [ADR-067, ADR-070](../../decisions/10-ecosystem-reghub-verification-and-swarm.md).

---

## 1. Физическая модель `authz_ability`, уровни `write_tier (0..3)` и политика MFA

Реестр привилегий хранится в глобальной таблице `authz_ability` Rust-крейта **`crates/aifina-authz`** (`#![forbid(unsafe_code)]`, Edition 2024, Prefixed ULID `org_01J...` / `usr_01J...`, индексируемой по `UNIQUE (key)`) и заполняется детерминированными сидами ядра и валидированных манифестов расширений (`source IN ('core', 'first_party_conf', 'reghub_plugin')`).

### 1.1 Маппинг атрибутов `authz_ability` и обязательств `authz_policy`

| Логический атрибут спеки | Физическое хранение в `crates/aifina-authz` | Допустимые значения и семантика исполнения в `Pdp` / `ToolCoordinator` |
| :--- | :--- | :--- |
| **`key`** | `authz_ability.key` (`TEXT UNIQUE`) | Иерархический идентификатор `<domain>.<resource>.[<subresource>.]<verb>` (`^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*){2,3}$`). |
| **`write_tier`** | `authz_ability.risk_class` (`TEXT`) + `ToolTier` (`aifina-api` / `rmcp >= 3.12.1`) | `0` (`tier_0_read`) — чтение, расчёт без мутаций, `explain`; `1` (`tier_1_draft`) — обратимые черновики, парсинг и стейджинг без проводок ГК; `2` (`tier_2_commit`) — проведение в ГК/субкниги, мутация справочников (в MCP требует `prepare -> approve -> commit` либо 9 гейтов `Tier 3`); `3` (`tier_3_critical`) — необратимые внешние эффекты, подпись УКЭП/банка, замки периодов, права и крипто-шреддинг. |
| **`sensitivity`** | `authz_ability.sensitivity` (`TEXT`) | `public`, `internal`, `commercial`, `sensitive_article` (`ref_article.is_sensitive`), `pii_subject` (`pii_vault_*`), `executive_payroll` (пофамильный ФОТ и группа руководства; принудительно включает `AuditReadObligation`). |
| **`ai_forbidden`** | `authz_ability.ai_forbidden` (`BOOLEAN NOT NULL`) | При `true` привилегия жестко исключается из `Pdp::effective_abilities` для `ActorKind::Ai` и любых сессий с `delegated_by_ai == true`, вырезается на Ступени 0 `ProgressiveDisclosureRouter` и блокируется в `PdpCommitAuthorizer`. |
| **`requires_mfa`** | `ConfirmObligation { step_up_mfa: true }` в `authz_policy.obligations` | При `true` требует свежего (`age <= 300 с`) криптографического подтверждения фактора человека `HumanActorProof` (`crates/aifina-ports`: WebAuthn Passkey, TOTP, аппаратная ГОСТ УКЭП через `CryptoProvider` / `cryptoki >= 0.12.1` / КриптоПро `libcades`/DSS или сессия Госключа/ДБО). |

---

## 2. Полный иерархический каталог привилегий `authz_ability` по всем доменам

### 2.1 Организация, контрагенты и контур безопасности (`org.*`, `authz.*`, `pii.*`, `lic.*`)

| Ключ `authz_ability.key` | `resource_type` | `write_tier` | `sensitivity` | `ai_forbidden` | `requires_mfa` | Назначение и параметры ABAC (`condition_cel`) |
| :--- | :--- | :---: | :--- | :---: | :---: | :--- |
| `org.profile.read` | `core_organization` | `0` | `internal` | `false` | `false` | Чтение реквизитов ЮЛ/ИП, КПП, ОКВЭД, учётной политики и открытых периодов (`crates/aifina-org`). |
| `org.session.switch` | `core_organization` | `0` | `internal` | `false` | `false` | Переключение активной организации сессии (`OrgId` `org_...`) внутри разрешённого списка членства `core_membership` с ротацией 8-GUC контекста `TenantTx`. |
| `org.profile.update` | `core_organization` | `2` | `internal` | `false` | `true` | Изменение настроек организации `org_setting`, учётной политики и обособленных КПП. |
| `org.direction.manage` | `ref_direction` | `2` | `internal` | `false` | `false` | Создание и архивация ЦФО, филиалов и точек учёта (`L3`). |
| `org.article.manage` | `ref_article` | `2` | `sensitive_article` | `false` | `false` | Управление статьями ДДС/БДР, включая установку флага `is_sensitive = true`. |
| `org.party.read` | `party_party` | `0` | `internal` | `false` | `false` | Чтение карточек контрагентов ЮЛ/ИП (`crates/aifina-parties`, `PartyId` `pty_...`), договоров и светофора ст. 54.1 НК РФ. |
| `org.party.upsert` | `party_party` | `2` | `internal` | `false` | `false` | Создание и актуализация контрагента и договоров (блокируется при `session.is_tainted`). |
| `org.party.bank_account.upsert` | `party_bank_account` | `2` | `commercial` | `false` | `true` | Добавление/смена БИК и р/сч контрагента (`allow_when_tainted_by_untrusted_data = false`; активирует защёлку `SOD-01` на первый платёж по новому IBAN). |
| `org.migration.execute` | `mode_migration_run` | `3` | `commercial` | `false` | `true` | Запуск импорта из 1С (`.afmig`, `crates/aifina-migration`), ввод начальных остатков счёта `000` и выгрузка `ModeMigration`. |
| `authz.role.read` | `authz_role` | `0` | `internal` | `false` | `false` | Просмотр матрицы ролей, персон, назначений `authz_user_role`, делегирований, `authz_approval`, `ws-ticket` и `DecisionTrace`. |
| `authz.persona.switch` | `TenantCtx` | `0` | `internal` | `false` | `false` | Переключение единственной Активной Персоны сессии (`|active_persona| = 1`) внутри назначенных пользователю ролей. |
| `authz.approval.decide` | `authz_approval` | `2` | `commercial` | `false` | `true` | Акцепт или отклонение запроса двухключевого контроля `DualControlObligation` вторым лицом (`actor != first_approver_id`). |
| `authz.role.clone_edit` | `authz_role` | `3` | `internal` | `false` | `true` | Клонирование системных ролей (`cloned_from_role_id`) и редактирование ABAC-условий `condition_cel` (Google CEL). |
| **`authz.role.grant`** | `authz_user_role` | `3` | `internal` | **`true`** | `true` | Назначение и отзыв ролей (статический `SoD` по объединению всех ролей субъекта в `org_id`), `authz_resource_grant`, `authz_delegation` (`max_depth = 1`) и режим `SoD`. |
| `pii.subject.read` | `pii_vault_subject` | `0` | `pii_subject` | `false` | `false` | Расшифровка операционных ПДн физлица (`DEK_OP`) с синхронной записью в `authz_read_audit`. |
| `pii.statutory_archive.read` | `pii_vault_subject` | `0` | `pii_subject` | `false` | `true` | Доступ к архивным карточкам `RESTRICTED_LEGAL_HOLD` (50/75 лет 125-ФЗ / 402-ФЗ) строго для отчётности ФНС/СФР под `auditRead`. |
| **`pii.subject.shred`** | `pii_vault_subject` | `3` | `pii_subject` | **`true`** | `true` | Необратимый крипто-шреддинг `DEK_subject` по истечении `max(retain_until)` с выпуском Акта РКН № 179. |
| `lic.envelope.read` | `lic_state` | `0` | `internal` | `false` | `false` | Чтение 5 фаз статуса `.axlic` (`crates/aifina-licensing`, `cp_account_entitlement`), слотов `Tariffler` и остатка кредитов `ControLLM`. |
| **`lic.envelope.override`** | `lic_state` | `3` | `internal` | **`true`** | `true` | Загрузка офлайн-конверта `.axlic`, перепривязка `RuntimeAuthority` `lineage_id` и подтверждение акта PITR-сверки. |

### 2.2 Главная книга и закрытие периодов (`ledger.*`)

| Ключ `authz_ability.key` | `resource_type` | `write_tier` | `sensitivity` | `ai_forbidden` | `requires_mfa` | Назначение и параметры ABAC (`condition_cel`) |
| :--- | :--- | :---: | :--- | :---: | :---: | :--- |
| `ledger.coa.read` | `fin_account` | `0` | `internal` | `false` | `false` | Чтение Плана счетов РСБУ 94н, забаланса `001..011`, управленческих счетов и измерений субконто. |
| `ledger.coa.manage` | `fin_account` | `2` | `internal` | `false` | `false` | Добавление пользовательских субсчетов в допустимых узлах Плана счетов (`TemporalRepository.supersede`). |
| `ledger.entry.read` | `fin_journal_entry` | `0` | `commercial` | `false` | `false` | Чтение проводок и карточек счетов (`book_code IN ('RSBU','MGMT','MGMT_ELIM')`; строки `is_sensitive` скрыты без `payroll.sensitive.read`). |
| `ledger.draft.stage` | `doc_draft_entry` | `1` | `commercial` | `false` | `false` | Создание черновика бухгалтерской справки или предпросмотра проводки без записи в ГК. |
| `ledger.entry.post` | `fin_journal_entry` | `2` | `commercial` | `false` | `false` | Проведение записи в Главную книгу в пределах ABAC-лимита `amount_minor <= limit` и открытого периода. |
| `ledger.entry.reverse` | `fin_journal_entry` | `2` | `commercial` | `false` | `false` | Нативное красное сторно (`is_red_storno = true`) в открытом периоде или инициация корректировки ПБУ 22/2010. |
| `ledger.month_close.run` | `fin_period_close` | `2` | `commercial` | `false` | `false` | Запуск идемпотентного графа `MonthCloseDAG` (`Stage 0..11`) и 36 проверок `AI Month-Close`. |
| `ledger.period.soft_close` | `fin_period_close` | `2` | `commercial` | `false` | `false` | Установка или временное приоткрытие статуса `SOFT_CLOSED` с обязательным `ReasonRequiredObligation` (`SOD-04`). |
| **`ledger.period.hard_seal`** | `fin_period_close` | `3` | `commercial` | **`true`** | `true` | Финальное запечатывание периода `HARD_CLOSED` и `BFO_APPROVED_SEALED` после утверждения БФО. |
| `ledger.holding.consolidate` | `grp_consolidation_run` | `2` | `commercial` | `false` | `false` | Сверка `ICMR` и расчёт элиминаций 5 классов ВГО в книге `MGMT_ELIM` (`INV-CONSOL-RSBU-IMMUTABLE`). |

### 2.3 Первичные документы и ЮЗЭДО / УКЭП (`doc.*`, `edo.*`)

| Ключ `authz_ability.key` | `resource_type` | `write_tier` | `sensitivity` | `ai_forbidden` | `requires_mfa` | Назначение и параметры ABAC (`condition_cel`) |
| :--- | :--- | :---: | :--- | :---: | :---: | :--- |
| `doc.primary.read` | `doc_primary_header` | `0` | `commercial` | `false` | `false` | Чтение Счетов `5.01`, УПД `5.03` (стр. `5б`), УКД `5.02`, ТОРГ-12, Актов, ЭТрН, ПКО/РКО, АО-1 и КС-2/КС-3. |
| `doc.primary.draft` | `doc_primary_header` | `1` | `commercial` | `false` | `false` | Создание черновиков первички (`crates/aifina-docs`), распознавание сканов `KnowKit Docling` и генерация печатных форм `Typst 0.15.1` (`crates/aifina-render`). |
| `doc.primary.post` | `doc_primary_header` | `2` | `commercial` | `false` | `false` | Проведение первичного документа по 3 датам ФСБУ 27/2021 (диспетчеризуется с проверкой под-прав `post_outgoing` / `post_incoming` и `amount_minor <= limit`). |
| `doc.primary.post_outgoing` | `doc_primary_header` | `2` | `commercial` | `false` | `false` | Утверждение и проведение исходящих отгрузок и счетов (АВ/реализация, `amount_minor <= limit`). |
| `doc.primary.post_incoming` | `doc_primary_header` | `2` | `commercial` | `false` | `false` | Приёмка и проведение входящей первички на затраты/склад (с гейтом стыка кварталов ФСБУ 27/2021). |
| `doc.archive.export_93nk` | `doc_attachment` | `2` | `commercial` | `false` | `false` | Сборка пакета истребуемых документов по ст. 93 НК РФ (`ON_DOCNPNO 5.03`, тома `<= 60 МБ` из `Vaulter`). |
| `edo.envelope.read` | `doc_edo_envelope` | `0` | `commercial` | `false` | `false` | Чтение входящих/исходящих конвертов Диадок/СБИС/ГИС ЭПД, статусов роуминга и протоколов проверки МЧД `003`. |
| `edo.envelope.stage_reply` | `doc_edo_envelope` | `1` | `commercial` | `false` | `false` | Подготовка ответного титула покупателя (`КодИтога 1/2`), УС `1999 / 2007 / 2999 / 3999` без наложения УКЭП. |
| `edo.mchd.manage` | `doc_mchd_registry` | `2` | `internal` | `false` | `true` | Регистрация и привязка машиночитаемых доверенностей `EMCHD_1` (`003`) в ЦПРР ФНС. |
| **`edo.document.sign_ukep`** | `doc_edo_signature` | `3` | `commercial` | **`true`** | `true` | Подписание ЮЗЭДО (УПД/УКД/ЭТрН/Актов сверки) ГОСТ УКЭП (`CryptoProvider`: КриптоПро `libcades`/DSS + `cryptoki >= 0.12.1`, `CAdES-BES -> CAdES-X Long Type 1`) и отправка оператору (`packs/ru/connector`). |

### 2.4 Банк и Казначейство (`bank.*`, `treasury.*`)

| Ключ `authz_ability.key` | `resource_type` | `write_tier` | `sensitivity` | `ai_forbidden` | `requires_mfa` | Назначение и параметры ABAC (`condition_cel`) |
| :--- | :--- | :---: | :--- | :---: | :---: | :--- |
| `bank.statement.read` | `imp_batch` | `0` | `commercial` | `false` | `false` | Чтение банковских выписок `51/52/55`, реестров эквайринга/СБП `57.03` и статусов OpenAPI-коннекторов. |
| `bank.statement.import_match` | `imp_row` | `1` | `commercial` | `false` | `false` | Импорт `1CClientBankExchange 1.03` / OpenAPI, автокатегоризация строк и сопоставление слипов эквайринга. |
| `bank.statement.post` | `fin_journal_entry` | `2` | `commercial` | `false` | `false` | Проведение разнесённой банковской выписки и комиссий эквайринга (НДС 22% / СБП без НДС) в ГК. |
| `bank.draft.create` | `bank_payment_order` | `1` | `commercial` | `false` | `false` | Формирование неподписанного черновика платёжного поручения (с валидацией Приказа Минфина № 58н и ИГК). |
| **`bank.draft.push_unsigned`** | `bank_payment_order` | `2` | `commercial` | **`true`** | `true` | Выгрузка неподписанного черновика `for-sign` во внешний ДБО банка через фильтр `DraftOnlyPayloadGuard` (строго с `HumanActorProof`, `Money Execution Ban`). |
| **`bank.draft.push_signed`** | `bank_payment_order` | `3` | `commercial` | **`true`** | `true` | Выгрузка пред-подписанного пакета/реестра (вкл. ЗП ЭОИ `3.7`) в банковский шлюз (`Money Execution Ban`). |
| **`bank.payment.sign_send`** | `bank_payment_order` | `3` | `commercial` | **`true`** | `true` | Подписание платёжного поручения и прямое инициирование списания денежных средств со счёта (`SOD-01`, `SOD-02`). |
| `treasury.calendar.read` | `trs_cash_forecast_snapshot` | `0` | `commercial` | `false` | `false` | Просмотр Платёжного календаря, свободного остатка `B_0`, Налоговой копилки и квантильного прогноза `P10/P50/P90`. |
| `treasury.payment_request.create` | `trs_payment_request` | `1` | `commercial` | `false` | `false` | Создание заявки на расходование ДС в рамках скоупа `direction_id` с проверкой лимита БДДС. |
| `treasury.payment_request.approve` | `trs_payment_request` | `2` | `commercial` | `false` | `true` | Акцепт заявки на оплату и включение в платёжный реестр дня (`SOD-01`, `SOD-02`, `dualControl` выше лимита). |
| `treasury.bdds_limit.manage` | `trs_bdds_limit` | `2` | `commercial` | `false` | `false` | Утверждение лимитов БДДС по ЦФО/статьям и графиков кредитов/лизинга `trs_financial_contract`. |

### 2.5 Налоги, ЕНС, ОС/НМА, Склад и Селлеры (`tax.*`, `assets.*`, `inventory.*`, `sellers.*`)

| Ключ `authz_ability.key` | `resource_type` | `write_tier` | `sensitivity` | `ai_forbidden` | `requires_mfa` | Назначение и параметры ABAC (`condition_cel`) |
| :--- | :--- | :---: | :--- | :---: | :---: | :--- |
| `tax.register.read` | `tax_event` | `0` | `commercial` | `false` | `false` | Чтение Книг покупок/продаж, КУДиР, регистров НУ ОСНО 25%, накопителей `tax_threshold_state` / `tax_payer_state` и сальдо ЕНС `68.90`. |
| `tax.calculation.run` | `tax_event` | `2` | `commercial` | `false` | `false` | Расчёт налогов в `crates/aifina-tax` + `packs/ru.wasm`, проверка КС ФНС (Google CEL `control_ratios.json`), сверка ЕНС и сборка XML-черновиков. |
| `tax.ens_notification.prepare` | `tax_obligation` | `1` | `commercial` | `false` | `false` | Подготовка черновика Уведомления ЕНС `КНД 1110355` (`25/28`, `3/5`, `34/13`) и ответа на Требование ФНС. |
| **`tax.declaration.sign_submit`** | `tax_obligation` | `3` | `commercial` | **`true`** | `true` | Подписание УКЭП и отправка налоговых деклараций, расчётов 6-НДФЛ/РСВ/ЕФС-1, БФО и Уведомлений ЕНС в ТКС (`TaxSubmissionPort`, `packs/ru/connector`). |
| `assets.card.read` | `fa_asset_revision` | `0` | `internal` | `false` | `false` | Чтение карточек ОС, НМА (ФСБУ 6/26/14) и договоров аренды ППА/ОА (ФСБУ 25/2018, `crates/aifina-assets`). |
| `assets.lifecycle.post` | `fa_asset_revision` | `2` | `commercial` | `false` | `false` | Принятие к учёту, модернизация, пересмотр СПИ/ликвидационной стоимости и выбытие ОС/НМА/ППА. |
| `inventory.stock.read` | `inv_stock_movement` | `0` | `internal` | `false` | `false` | Чтение складских остатков (`crates/aifina-stock`), партий `FIFO/AVCO`, дефицитов `inv_short_position` и кодов Честного ЗНАКа / РНПТ. |
| `inventory.movement.post` | `inv_stock_movement` | `2` | `commercial` | `false` | `false` | Проведение поступлений, перемещений, списаний ТМЦ (`М-15`, ТТК) и распределения опоздавших ТЗР. |
| `inventory.stocktake.record` | `inv_stocktake` | `1` | `internal` | `false` | `false` | Ввод фактических результатов инвентаризации склада по ФСБУ 28/2023 (`SOD-07`). |
| `inventory.stocktake.approve_writeoff` | `inv_stocktake` | `2` | `commercial` | `false` | `false` | Утверждение излишков и списания недостач со счёта `94` (`SOD-07`). |
| `sellers.report.read` | `mkt_settlement_report` | `0` | `commercial` | `false` | `false` | Просмотр отчётов комиссионеров WB, Ozon и Яндекс.Маркет (`configs/marketplaces`), дельты выплаты и очереди статформ ФТС ЕАЭС. |
| `sellers.report.ingest_stage` | `mkt_settlement_report` | `1` | `commercial` | `false` | `false` | Загрузка API/XLSX отчётов селлера через `crates/aifina-parser-sandbox` (`bwrap`/`sandbox-exec`/`JobObject`) + `calamine >= 0.39` с проверкой `BLAKE3`. |
| `sellers.report.post` | `mkt_settlement_report` | `2` | `commercial` | `false` | `false` | Проведение отчёта комиссионера (СПП ст. 162 НК, баллы Ozon, `КВО 26 / 01`, замок `reconciliation_delta_minor == 0`). |

### 2.6 Кадры, Зарплата, Отчётность, Studio, Плагины, Партнёры и ИИ (`hr.*`, `payroll.*`, `report.*`, `studio.*`, `plugin.*`, `partner.*`, `ai.*`)

| Ключ `authz_ability.key` | `resource_type` | `write_tier` | `sensitivity` | `ai_forbidden` | `requires_mfa` | Назначение и параметры ABAC (`condition_cel`) |
| :--- | :--- | :---: | :--- | :---: | :---: | :--- |
| `hr.employee.read` | `hr_employment` | `0` | `pii_subject` | `false` | `false` | Чтение штатного расписания, договоров `hr_employment` и табелей `pay_timesheet_t13` (под `AuditReadObligation`). |
| `hr.order.manage` | `hr_order` | `2` | `pii_subject` | `false` | `false` | Оформление кадровых приказов приёма/перевода/увольнения/отпуска и генерация очереди `hr_efs1_outbox`. |
| `payroll.summary.read` | `fin_journal_line` | `0` | `commercial` | `false` | `false` | Чтение обезличенного сводного оборота ФОТ (`SUMMARY`, `k >= 3` и доля топ-1 `<= 50%`) без раскрытия ФИО и окладов. |
| `payroll.sensitive.read` | `pay_gl_subledger_link` | `0` | `executive_payroll` | `false` | `true` | Пофамильное чтение ведомостей `Т-51/Т-54`, окладов и статей `is_sensitive = true` (строго под `authz_read_audit`; группа руководства требует `authz_resource_grant`). |
| `payroll.run.calculate` | `pay_calc_register` | `2` | `executive_payroll` | `false` | `false` | Расчёт зарплаты, авансов, среднего заработка ПП № 540, проактивных ЭЛН СЭДО СФР (`10110`), НДФЛ, взносов и удержаний ФССП (`SOD-03`). |
| `payroll.run.post` | `pay_calc_register` | `2` | `executive_payroll` | `false` | `true` | Утверждение расчётной ведомости, сводный постинг счёта `70` и формирование неподписанного реестра банка (`762-П`). |
| `report.statutory.read` | `rpt_definition_line` | `0` | `commercial` | `false` | `false` | Построение ОСВ, шахматки, анализа счёта и форм БФО ФСБУ 4/2023 (с учётом фильтра `is_sensitive`). |
| `report.mgmt.read` | `SemanticQuery` | `0` | `commercial` | `false` | `false` | Чтение управленческих отчётов СКД 2.0 (P&L, Cash Flow, Баланс `MGMT` / `MGMT_ELIM` в рамках `direction_scope`). |
| `report.export.download` | `SemanticQuery` | `0` | `commercial` | `false` | `false` | Выгрузка отчётов и реестров в потоковый `.xlsx` (`rust_xlsxwriter >= 0.105`) и `PDF/A` (`Typst 0.15.1`, с записью в `authz_read_audit` при `sensitivity != internal`). |
| `studio.package.read` | `studio_packages` | `0` | `internal` | `false` | `false` | Инспекция декларативных схем Управляемых форм 2.0 (`crates/aifina-studio`, `UiSchemaV2`), полей `cst_*` / `cst_module_link` и песочницы `OverlaySandbox`. |
| `studio.package.edit_sandbox` | `studio_revisions` | `1` | `internal` | `false` | `false` | Модификация форм, справочников `cst_*` и прогон тестов в изолированном контуре `is_sandbox = 1` (`SOD-09`). |
| `studio.package.publish_prod` | `studio_packages` | `3` | `internal` | `false` | `true` | Публикация ревизии `aifina-studio` в боевой контур организации через 4 гейта `PublishGatekeeper` (`SOD-09`). |
| `plugin.catalog.read` | `ext_plugin` | `0` | `internal` | `false` | `false` | Просмотр установленных конфигураций (`configs/*`) и модулей `RegHub` и их запрошенных `PluginCapability`. |
| `plugin.org.enable` | `ext_plugin_org` | `3` | `internal` | `false` | `true` | Активация/деактивация модуля `RegHub` в организации и управление песочницами `aifina-wasm-host` (`Wasmtime >= 49.0.3/51.x`, WASI 0.2) / `aifina-parser-sandbox` (`SOD-05`). |
| `partner.radar.read` | `cp_partner_client_radar` | `0` | `commercial` | `false` | `false` | Доступ сотрудника `L0` (`crates/aifina-partners`) к межбазовому «Радару 500 клиентов» строго в пределах назначенного пула `cp_partner_pool_assignment`. |
| `partner.pool.manage` | `cp_partner_pool_assignment` | `3` | `internal` | `false` | `true` | Управление штатом бухфирмы `cp_partner_staff`, пулами клиентов, сублицензиями `Tariffler` и `oklch` брендом (`crates/aifina-partners`). |
| `partner.engagement.handover` | `cp_partner_engagement` | `3` | `commercial` | `false` | `true` | Односторонний 1-клик разрыв договора бухобслуживания собственником `L1` с отзывом ИИ-грантов партнёра и переходом в `14d GRACE_FULL_ACCESS`. |
| `ai.copilot.query` | `agt_events` | `0` | `internal` | `false` | `false` | Обращение к `AI CFO Narrator`, правовому RAG `KnowKit R0/R1/R2` и эфемерному моделированию `What-If`. |
| `ai.proposal.review` | `agt_confirmation_tokens` | `2` | `commercial` | `false` | `false` | Подтверждение, правка (`edit_and_commit`) или отклонение предложений ИИ-агентов (в пределах собственных прав в `Pdp`). |
| `ai.autonomy.grant` | `agt_autonomy_grants` | `3` | `commercial` | `false` | `true` | Выдача и отзыв opt-in мандата `StandingAuthorization` для 9-гейтового автопилота `Tier 3` (кроме `ai_forbidden`). |
| `seams.finbridge.read` | `finbridge_quarantine` | `0` | `commercial` | `false` | `false` | Чтение карантина `finbridge_quarantine` (`crates/aifina-bridges`) и протоколов ежедневной сверки счёта `62` (`finbridge_acc62_recon`). |
| `seams.finbridge.manage` | `finbridge_quarantine` | `2` | `commercial` | `false` | `false` | Штатное перепроигрывание карантинных фактов `FinBridge` после обновления схемы или справочника. |

---

## 3. Исчерпывающий нормативный реестр `ai_forbidden = true` и 3-барьерный замок

Во исполнение закона ядра `Money Execution Ban` ([ADR-040](../../decisions/05-edo-ukep-archive-and-bank-treasury.md)) и инварианта `INV-ASSIST-1` ([ADR-063](../../decisions/09-studio-sdk-agentools-and-ai.md)) следующие **9 канонических привилегий** имеют неизменяемый аппаратно-программный флаг `ai_forbidden = true` (попытка зарегистрировать MCP-тул в `crates/aifina-api` / `rmcp` поверх любой из них блокируется при старте `aifina-server` и на Ступени 0 `ProgressiveDisclosureRouter`):

| № | Канонический ключ `authz_ability` | Защищаемый контур риска | Обязательный артефакт подтверждения человека |
| :-: | :--- | :--- | :--- |
| 1 | **`bank.payment.sign_send`** | Прямое подписание и исполнение списания безналичных средств со счетов `51/52/55`. | `HumanActorProof` + авторизация в ДБО банка (КЭП / SMS / биометрия). |
| 2 | **`bank.draft.push_signed`** | Проталкивание пред-подписанных платёжных поручений и зарплатных реестров ЭОИ `3.7` в банковский API. | Фильтр `DraftOnlyPayloadGuard` в `Proxyma` вырезает любые блоки `digestSignatures`. |
| 3 | **`bank.draft.push_unsigned`** | Внешний сетевой egress черновика платёжки `for-sign` во внешний шлюз банка (`BankConnectorPort::push_payment_order_draft`). | `HumanActorProof` (`<= 300s`, привязка к сумме и р/с) + `DraftOnlyPayloadGuard`. |
| 4 | **`tax.declaration.sign_submit`** | Юридически значимая подача налоговых деклараций, 6-НДФЛ, РСВ, ЕФС-1, БФО и Уведомлений ЕНС в ФНС/СФР/Росстат. | Откреплённая ГОСТ УКЭП физлица (`GostSignerPort` / `CryptoProvider` + живая проверка МЧД `003` с `TTL = 0`). |
| 5 | **`edo.document.sign_ukep`** | Подписание УПД `5.03`, УКД `5.02`, ЭТрН и ответов по ст. 93 НК РФ квалифицированной подписью в ЮЗЭДО. | Локальный вызов `cryptoki >= 0.12.1` / КриптоПро (`libcades` / Browser Plug-in в `apps/aifina-web`) / NFC / Госключ с вводом PIN вне памяти ИИ-контура. |
| 6 | **`ledger.period.hard_seal`** | Финальное необратимое запечатывание отчётного периода (`HARD_CLOSED` / `BFO_APPROVED_SEALED`). | `HumanActorProof` (WebAuthn / TOTP) Главного бухгалтера или Собственника. |
| 7 | **`pii.subject.shred`** | Необратимое уничтожение `DEK_subject` и слепых индексов в `pii_vault_*` с выпуском Акта РКН № 179. | Проверка `max(retain_until) < now` + `HumanActorProof` уполномоченного за ПДн. |
| 8 | **`authz.role.grant`** | Эскалация привилегий: выдача ролей, ресурсных грантов `authz_resource_grant`, делегирований и смена режима `SoD`. | `HumanActorProof` (MFA) Администратора организации / Собственника (`SOD-05`). |
| 9 | **`lic.envelope.override`** | Подмена конверта лицензии `.axlic`, перевыпуск `lineage_id` или снятие карантина `FENCED_RECONCILIATION_MODE`. | Подпись `PureEdDSA Ed25519` вендора + `HumanActorProof` Администратора инстанса. |

**Трёхбарьерное исполнение запрета:**
1. **Барьер 1 (`crates/aifina-authz` `Pdp` + `PdpCommitAuthorizer`):** проверка `if ability.ai_forbidden && (ctx.actor_kind == ActorKind::Ai || ctx.delegated_by_ai) { return Decision::deny(ProblemCode::AiForbidden); }` выполняется за `2 мкс` как при подготовке `Proposal`, так и повторно внутри транзакции `TX2` при `commit()`.
2. **Барьер 2 (Реестр `rmcp >= 3.12.1` + шлюз `Proxyma`):** Ступень 0 `ProgressiveDisclosureRouter` полностью исключает `ai_forbidden` из `tools/list` (модель даже не знает об их существовании), а сетевой прокси `Proxyma` на маршрутах банков блокирует URI автоподписания (`/sign`, `/execute`) и срезает криптоконтейнеры из JSON/XML.
3. **Барьер 3 (Внешний криптографический контур):** закрытые ключи ГОСТ УКЭП и банковских подписей физически отсутствуют на серверах `AiFina` и требуют локального аппаратного токена пользователя или подтверждения в приложении банка.

---

## 4. Матрица 8 канонических персон и согласование с `builtin_roles.rs`

Платформа поставляет **8 канонических бизнес-персон** ([ADR-012](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [ADR-053](../../decisions/08-skd2-ux-and-1c-migration.md)) поверх встроенных ролей `crates/aifina-authz/src/roles/builtin_roles.rs` (плюс техническая роль администратора доступа `builtin.org_admin` / `builtin.instance_admin`, выведенная из контура финансовых проводок по `SOD-05`):

| № | Каноническая персона | Код `ShellPersona` / роль `builtin_roles.rs` | Плотность DTCG и лимит `NAV-RAIL` | Разрешённые домены и ключевые полномочия | Жёсткие ограничения и ABAC-фильтры (`condition_cel`) |
| :-: | :--- | :--- | :--- | :--- | :--- |
| 1 | **`Owner / CEO`** | `owner` (`builtin.owner`) | `comfortable` (`44px`), `5` разделов (10-сек Кокпит) | Свободные деньги `B_0`, Налоговая копилка ЕНС, P&L `MGMT` и `MGMT_ELIM`, акцепт реестра платежей, `bank.payment.sign_send`, `edo.document.sign_ukep`, `payroll.sensitive.read` (под `auditRead`), `partner.engagement.handover`. | Бухгалтерские счета Дт/Кт скрыты из UI (переключаются сменой персоны); в `CONTROLLED_MATRIX` при совмещении шагов `SoD` срабатывает `ReasonRequiredObligation` + MFA. |
| 2 | **`CFO / FinDirector`** | `cfo` (`builtin.cfo`) | `compact` (`28px`), `6` разделов | `treasury.*` (БДДС, Платёжный календарь, прогноз `P10/P50/P90`, `payment_request.approve`), `ledger.holding.consolidate` (`MGMT` + `MGMT_ELIM`), `ledger.period.soft_close` (с `reason`), `report.mgmt.read`, `ai.copilot.query` (`What-If`). | Нет права `ledger.period.hard_seal` в `RSBU` и `tax.declaration.sign_submit` (если не выдана вторая роль Главбуха); доступ к окладам руководства только при явном `authz_resource_grant`. |
| 3 | **`Chief Accountant`** | `chief_accountant` (`builtin.chief_accountant`) | `compact` (`28px`), `7` разделов (`100%` клавиатура) | Полный контур `ledger.*` (`RSBU`, `MonthCloseDAG`, `hard_seal`), `tax.*` (вкл. `declaration.sign_submit` по МЧД `003`), `doc.*`, `edo.*` (`sign_ukep`), `assets.*`, `inventory.*`, `sellers.*`, `report.statutory.read`, `ai.autonomy.grant`. | В режиме `CONTROLLED_MATRIX` не может единолично одобрить созданную им самим заявку на платёж (`SOD-02`) и не управляет ролями `authz.role.grant` (`SOD-05`). |
| 4 | **`Accountant Primary / AP-AR`** | `primary_accountant` (`builtin.accountant`) | `compact` (`28px`), `5` разделов (`detail-split`) | `doc.primary.*` (Счета, УПД `5.03`, УКД `5.02`, АО-1), `edo.envelope.read / stage_reply`, `org.party.read / upsert`, сверка `60/62`, `ledger.entry.post` в пределах `amount_minor <= role_limit` (незаданный лимит = `deny`). | **Полное скрытие `is_sensitive = true`, счёта `70` пофамильно и `pii_vault_*`**; нет прав `bank.payment.sign_send`, `ledger.period.*` и `tax.declaration.sign_submit`. |
| 5 | **`Bank & Treasury Operator`** | `bank_treasury_operator` (`builtin.treasury_operator`) | `compact` (`28px`), `4` раздела | `bank.statement.*` (импорт, разбор выписок, эквайринг `57.03`), `bank.draft.create`, `bank.draft.push_unsigned` (`for-sign`), `treasury.calendar.read`, `treasury.payment_request.create`. | Физически лишён прав `bank.payment.sign_send`, `bank.draft.push_signed`, `org.party.bank_account.upsert` (`SOD-01`) и чтения пофамильного ФОТ (`is_sensitive`). |
| 6 | **`Payroll Specialist`** | `hr_payroll` (`builtin.payroll_specialist`) | `compact` (`28px`), `4` раздела | `hr.*`, `payroll.*` (табели, ПП № 540, СЭДО СФР, 5-ступенчатый НДФЛ, взносы, удержания ФССП, неподписанные реестры `762-П` / ЭОИ `3.7`), `pii.subject.read` (строго под `AuditReadObligation`). | **Скрыты коммерческая выручка `90`, маржа, контрагенты `60/62`, остатки на счетах `51/52` и `MGMT` P&L**; запрещена отправка реестра в банк (`SOD-03`). |
| 7 | **`Warehouse / Marketplace Manager`** | `warehouse_marketplace` (`builtin.warehouse_manager` + `direction_scope`) | `comfortable` / `touch`, `4` раздела | `inventory.stock.read`, `inventory.movement.post`, `inventory.stocktake.record`, `sellers.report.*` (WB/Ozon/ЯМ, Честный ЗНАК, РНПТ), `treasury.payment_request.create` (`created_by == subject.id`). | Строковый скоуп `direction_id IN subject.direction_scope`; нет доступа к Главной книге `RSBU`, банку, налогам, ФОТ и утверждению списаний недостач (`SOD-07`). |
| 8 | **`External Auditor Read-Only`** | `external_auditor` (`builtin.auditor`) | `compact` (`28px`), `4` раздела | Временный делегированный read-only доступ (`expires_at NOT NULL`, `<= 90` сут.): `ledger.coa.read`, `ledger.entry.read`, `doc.primary.read`, `tax.register.read`, `report.statutory.read`, чтение `sys_audit_record`. | **`0` пишущих способностей (`write_tier == 0` строго)**; все чтения чувствительных регистров и экспорты `.xlsx`/`.pdf` синхронно пишутся в `authz_read_audit`; `pii_vault_*` маскирован, если не выдан явный грант. |

> **Системная административная роль вне бизнес-персон учёта:** встроенная роль `builtin.org_admin` (и `builtin.instance_admin` для On-Prem/Desktop) открывает административную консоль (`authz.role.*`, `plugin.org.enable`, `studio.package.publish_prod`, `lic.envelope.*`), но по правилу `SOD-05` не содержит ни одной привилегии `ledger.entry.post`, `bank.*` или `payroll.sensitive.read`.

---

## 5. Закон единственной Активной Персоны (`|active_persona| = 1`) и протокол переключения `< 50 мс`

Если пользователю назначено несколько ролей в `authz_user_role` (например, `builtin.owner` + `builtin.chief_accountant` у директора малого ООО), его сессия никогда не объединяет несовместимые экраны в перегруженный «комбайн». Действует строгий инвариант:

`∀ session ∈ ActiveSessions : |session.activePersona| == 1 ∧ session.activePersona ∈ allowedPersonas(session.assignedRoles)`

Итоговая видимость любого элемента навигации, колонки грида или действия вычисляется детерминированной конъюнкцией:

`visibility(node) = entitlement_allow(Plane C) ∧ pdp_allow(subject, active_persona) ∧ persona_layout_mask(active_persona) ∧ axf_2d_budget(screen)`

```mermaid
sequenceDiagram
    autonumber
    participant UI as "Тонкий UI (Flutter apps/aifina-client / React apps/aifina-web)"
    participant API as "crates/aifina-api + crates/aifina-authz (TenantCtx + Pdp)"
    participant MCP as "ProgressiveDisclosureRouter (rmcp >= 3.12.1)"
    participant PG as "PostgreSQL 19 (aifina-store-pg TenantTx 8-GUC)"

    UI->>API: "POST /api/v1/personas/activate (targetPersona = chief_accountant)"
    API->>API: "Проверка targetPersona в allowed_personas + пересчёт Pdp::effective_abilities (2 мкс)"
    API->>MCP: "Пересчёт битовой маски Ступени 0 + обновление catalogMerkleRoot"
    API-->>UI: "200 OK (personaToken, effectiveAbilitiesMask, UiSchemaV2 compact, < 15 мс)"
    UI->>UI: "Локальная перестройка NAV-RAIL (5 -> 7 разделов), DTCG-токенов (44px -> 28px) и хоткеев (< 20 мс)"
    UI->>API: "Следующий запрос данных экрана (например, ОСВ RSBU)"
    API->>PG: "1-RTT пролог TenantTx: set_config('axioma.active_persona', 'chief_accountant', true) + 7 GUC"
    PG-->>UI: "Выборка под парой политик FORCE RLS + MandatorySecurityRewriter"
```

**Гарантии производительности переключения (`SLA < 50 мс` p99, `0` полной перезагрузки приложения):**
1. **Пересчёт PDP (`~2 мкс`):** `Snapshot` для `(org_id, user_id)` уже прогрет в памяти `crates/aifina-authz`; смена персоны накладывает предвычисленную битовую маску `persona_ability_filter[target_persona]` на множество разрешённых способностей субъекта (`effective_abilities = user_abilities ∩ persona_mask`, никогда не расширяя права сверх назначенных ролей!).
2. **Перестроение оболочки Управляемых форм 2.0 (`<= 20 мс`):** оба тонких рендерера (`apps/aifina-client` Native Flutter Desktop/Mobile и `apps/aifina-web` React 19 Web) реактивно перестраивают `UiSchemaV2` (`aifina-studio`) под новый `ShellPersona`, меняя DTCG-плотность (`comfortable` <-> `compact`) и горячие клавиши без сброса соединения и кэша справочников.
3. **Синхронизация ИИ-инструментов (`<= 1.5 мс`):** открытая панель ассистента получает новый `catalogMerkleRoot` и суженный под активную персону срез из `8–15` инструментов (например, при переключении Главбуха в персону `owner` пишущие бухгалтерские тулы `ledger_*` убираются из контекста LLM).
4. **Проброс в транзакционный пролог СУБД (`0` дополнительных RTT):** обновлённый код персоны передаётся четвёртым параметром в канонический 1-RTT пролог каждой последующей транзакции `TenantTx` (`crates/aifina-store-pg`, `sqlx 0.9`):
   `SET LOCAL statement_timeout = '15000ms'; SELECT set_config('axioma.tenant_id', $1, true), set_config('axioma.org_id', $2, true), set_config('axioma.actor_id', $3, true), set_config('axioma.active_persona', $4, true), set_config('axioma.visible_direction_ids', $5, true), set_config('axioma.read_sensitive', $6, true), set_config('axioma.sandbox', $7, true), set_config('axioma.placement_epoch', $8, true);`

---

## 6. Клонирование кастомных ролей, ABAC `condition_cel` (Google CEL) и инвалидация без TTL

1. **Строго позитивная модель прав (отказ от `deny-overrides`):**
   - В `crates/aifina-authz` отсутствуют отрицательные пользовательские правила (`Effect::Deny` зарезервирован только для системных инвариантов барьеров `ai_forbidden`, закрытых периодов, лицензий и `SoD`). Права складываются монотонно через объединение позитивных `authz_role_ability`, что гарантирует 100% прозрачность объяснения `Authz::explain(decision_ref)` (`CanonicalDecisionTrace`) и точное понижение предикатов в SQL (`RLS-allow >= PDP-allow`).
2. **Клонирование ролей (`authz_role.cloned_from_role_id`):**
   - Встроенные роли (`kind = 'builtin'`, `org_id IS NULL`) неизменяемы. Для тонкой настройки под регламент компании администратор вызывает `RoleRepository::clone_role(source_role_id, org_id, new_key, title)`, создавая тенантную запись в `authz_role` (`kind = 'custom'`, `org_id = current_org`, `cloned_from_role_id = source_role_id`) и копируя набор `authz_role_ability`.
   - При сохранении кастомной роли **и при выдаче любой дополнительной роли пользователю (`authz.role.grant`)** в режиме `CONTROLLED_MATRIX` синхронно запускается статический валидатор `authz_sod_rule` (`scope = 'role_assignment'`) **по объединению всех назначенных пользователю ролей в данной `org_id`** (`∪_{r ∈ assigned_roles(user, org_id)} abilities(r)`), а не только внутри одной роли или текущей активной персоны! Попытка разнести токсичную пару (например, `org.party.bank_account.upsert` и `bank.payment.sign_send`) по двум разным ролям одного и того же сотрудника детерминированно отклоняется с `HTTP 409 authz.sod_role_conflict`.
3. **Типизированные ABAC-ограничения на Google CEL (`authz_role_ability.condition_cel`, `cel-interpreter`):**
   - Каждая связка роли и привилегии может нести не-Тьюринг-полное side-effect-free выражение Google CEL (`cel-interpreter`, преемник `condition_axf`) над словарём типизированных атрибутов `crates/aifina-authz/src/abac/attr_dictionary.rs` (все ID — Prefixed ULID `org_01J...`, `usr_01J...`, `pty_01J...`, суммы — `i64` minor units):
     - суммовой потолок: `resource.amount_minor <= 50000000` (`500 000,00 ₽`; если для лимитируемой способности атрибут потолка не задан и не установлен явный строковый сентинел `'unlimited'`, предикат возвращает `false` — fail-closed!);
     - скоуп подразделения/ЦФО: `resource.direction_id in subject.direction_scope`;
     - авторство и статус: `resource.created_by == subject.id && resource.status == 'DRAFT'`;
     - ограничение книги учёта: `resource.book_code == 'MGMT'`.
4. **Транзакционная инвалидация `Snapshot` без TTL, глубина делегирования `max_depth = 1` и фоновые задачи `run_as`:**
   - Любая мутация таблиц `authz_role_ability`, `authz_user_role`, `authz_delegation` или `authz_resource_grant` в той же БД-транзакции атомарно инкрементирует строку в `authz_rules_version(org_id, subject_user_id, version + 1, bumped_at, cause)`. Движок `Pdp` (`crates/aifina-authz`) мгновенно пересобирает `Snapshot` при первом же обращении (`0 TTL`). Временное делегирование `authz_delegation` ограничено глубиной **`max_delegation_depth = 1`** (передоверие делегированных прав запрещено), а отложенные задания `DurableJobStorage` (`run_as`) повторно проверяют живой `Snapshot`, `staff_epoch` и `placement_epoch` непосредственно перед исполнением и в `TX2` коммита.
