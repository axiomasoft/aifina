# 03. Мультиарендность, Доступ, PII Vault, Лицензирование и B2B2C БухАутсорсинг (White-Label)

> **Статус:** `Finalized Architecture (AiFina 2.0 Synchronized — Locked in ADR-009..ADR-016)` — нормативная архитектура облачной топологии `Tiered PostgreSQL 19` (`crates/aifina-store-pg`), 4-уровневой тенантности (`L0..L3`), единого Rust-движка прав (`crates/aifina-authz` + активная персона), крипто-шреддинга 152-ФЗ (`PII Vault` в `crates/aifina-org`), трёхплоскостного лицензирования (`.axlic` в `crates/aifina-licensing`), защиты от PITR split-brain (`RuntimeAuthority`) и B2B2C кабинета бухфирмы (`crates/aifina-partners`).
> **Связанные документы:** [`00-ARCHITECTURE-OVERRIDE.md`](00-ARCHITECTURE-OVERRIDE.md), [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md), мастер-реестр [`DECISIONS.md`](DECISIONS.md), кластер [`decisions/02-tenancy-access-licensing-and-whitelabel.md`](decisions/02-tenancy-access-licensing-and-whitelabel.md), сквозные спецификации [`specs/S01`](specs/S01-database-schema-parity-and-rls-matrix.md), [`specs/S04`](specs/S04-access-personas-sod-and-3plane-licensing.md) и [`specs/S05`](specs/S05-formal-invariants-golden-tax-and-upstream-prs.md).

---

## 1. Четырёхуровневая иерархия владения (`L0..L3`) и топология `Tiered PostgreSQL 19` (`ADR-009 .. ADR-011`)

Чтобы одновременно обслуживать микро-ИП, многопрофильные холдинги (2–30 юрлиц с общей управленкой и раздельным РСБУ/НДС) и более `30 000` российских бухгалтерских фирм-аутсорсеров (`50–500` клиентских баз на фирму), зафиксирована **4-уровневая модель владения (`L0..L3`)** с префиксными ULID (`ten_`, `org_`, `pty_`, `usr_`):

```mermaid
flowchart TB
    IDP["Global Identity Plane (H1-H4): единый identity_id человека (Собственник · Главбух · Аутсорсер в 500 базах)"]
    L0["Уровень L0: Partner Firm (cp_partner_firm) — White-Label домен · Оптовый пул Tariffler · Радар 500 клиентов · staff_epoch"]
    L1["Уровень L1: Client Account / Holding (cp_client_account, ten_...) — Неотчуждаемый owner_identity_id · Периметр консолидации MGMT"]
    L2["Уровень L2: Legal Entity (core_organization, org_...) — Строгая единица РСБУ, НУ, Книг НДС, КУДиР, ЕНС и УКЭП (1 org = 1 ИНН)"]
    L3["Уровень L3: Подразделения (КПП) и ЦФО (ref_direction) — Аналитика P&L, НДФЛ обособок и строковый скоуп руководителей"]

    IDP --> L0 & L1
    L0 -->|"cp_partner_engagement (1-клик Handover)"| L1
    L1 --> L2 --> L3
```

### Двухъярусная физическая топология Cloud SaaS (`Tiered PG 19 Pods + Yandex Odyssey 1.3+`, `ADR-009`, `ADR-010`)
1. **Изолированный Control Plane (`aifina_cp` на PostgreSQL 19.0, обслуживается `aifina-server` / `aifina-licensing` / `aifina-partners`):** хранит реестр размещения `cp_org_placement_registry` (`placement_epoch`), партнёрскую иерархию `cp_partner_*`, межбазовый радар `cp_partner_client_radar` и анкеры записи `cp_runtime_authority_ledger` (`0` кросс-базовых SQL-запросов в БД `FlexCRM`).
2. **Ярус 1 — Shared PG 19 Pods (`aifina_pod_0001..N`):** плотные поды (`2 500–4 000` активных организаций или потолок `150 000 000` строк `fin_journal_line` на HA-пару) для массовых тарифов и клиентов бухфирм. Действует правило **Partner Affinity** (клиенты одной бухфирмы `L0` колоцируются в `1–2` пода по `affinity_bucket`), защита от шумных соседей (`PerOrgTokenBucket` `<= 4` параллельных OLTP-транзакций на `org_id`, `temp_file_limit = '256MB'`) и неблокирующее сжатие страниц после выселения через команду PG 19 **`REPACK (CONCURRENTLY)`**.
3. **Ярус 2 — Dedicated PG 19 DBs (`aifina_acc_<hex>`):** физически выделенные базы для тарифов `Pro`, `Holding` и `Enterprise` с индивидуальным per-tenant PITR. По правилу **Holding Affinity** все юрлица одного периметра холдинга `L1` и их виртуальная организация **`Elimination_Entity`** (`book_code = 'MGMT_ELIM'`, элиминация 5 классов ВГО полным снимком: асимметричный НДС `91.02.VGO_VAT`, валютный cut-off `000.IC_TRANSIT` против `91`, теневой партионный `URP` `grp_lot_group_cost` с защитой уценки ФСБУ 5 `min(c_ext_rem, NRV_rem)` и восходящий `Upstream NCI` по **ADR-016**, `configs/holding`) живут в одной БД `aifina_acc_<holding_hex>`, выполняя консолидацию за миллисекунды.
4. **Транзакционный пулинг `Yandex Odyssey 1.3+` и 1-RTT 8-GUC пролог `TenantTx` (`crates/aifina-store-pg`):** перед всеми подами и выделенными БД работает `Odyssey 1.3+` (`pool "transaction"`, `pool_reserve_prepared_statement yes`, клиент **`sqlx >= 0.9.1`** с `tls-rustls`, `#![forbid(unsafe_code)]`). Каждая транзакция в `TenantTx` начинается атомарным 1-RTT прологом (`SET LOCAL statement_timeout = '15000ms'`, 8 локальных переменных `set_config(..., true)`: `axioma.tenant_id`, `axioma.org_id`, `axioma.actor_id`, `axioma.active_persona`, `axioma.visible_direction_ids`, `axioma.read_sensitive`, `axioma.sandbox`, `axioma.placement_epoch` и на пишущих транзакциях — `pg_advisory_xact_lock_shared(hashtextextended('org:' || org_id, 0))`).
5. **Двухролевая генерация `FORCE RLS` (`axioma_app` + `axioma_ledger_guard`, `Premortem К4` & `OPUS-Z1-02/03`):** процедура `axioma.install_paired_force_rls(..., p_allow_in_sandbox)` включает `ENABLE + FORCE ROW LEVEL SECURITY` и создаёт две пары политик (`NOBYPASSRLS`): для `axioma_app` — `axg_tenant AS RESTRICTIVE` + `axg_scope_{select,insert,update,delete} AS PERMISSIVE` (симметричный `v_sens_predicate` на `SELECT/INSERT/UPDATE`, `InitPlan` `::TEXT[]` по направлениям и запрет боевой записи при `axioma.is_sandbox()`), а для владельца `SECURITY DEFINER` инвариантных триггеров **`axioma_ledger_guard`** — `axg_guard_tenant` + `axg_guard_scope FOR ALL` (100% видимость строк внутри активной `org_id` без межтенантного доступа). Все 14 мутационных сценариев `M01..M14` верифицируются в CI (`aifina-ci`).
6. **Бесшовный 4-секундный `OnlineOrgMover` и налоговая гигиена ст. 86 НК РФ (`OPUS-Z7-01..07`):** при росте организации (`>= 5 млн` строк `fin_journal_line`, `>= 15 ГБ` или `> 30 TPS`) оркестратор ведёт инкрементальный XOR-хеш таблиц, берёт эксклюзивный замок `org:` + `core_organization.write_fence_state = 'DRAINING_FREEZE'` (`axioma.assert_write_admission`) и выполняет CAS `placement_epoch -> N+1` в `aifina_cp` с вечным запечатыванием источника в `MOVED_READ_ONLY` (`1.5–4.0 с` удержания записи, `0` простоя чтения, буфер `cp_inbound_spool` для вебхуков). Для защиты от ложных технических признаков дробления по **ст. 86 НК РФ** запрещены общий облачный NAT-IP без МЧД 003 (`cp_partner_engagement.mchd_registry_guid`), сквозная межорганизационная нумерация (`sys_doc_sequence` на `org_id`) и пакетное подписание платёжек по разным ИНН (`sod.tax_hygiene.no_batch_cross_inn_sign`).

---

## 2. Единый PDP (`crates/aifina-authz`), 8 Активных Персон, `SoD` и `PII Vault` 152-ФЗ (`ADR-012`, `ADR-013`)

В чистом Rust-крейте **`crates/aifina-authz`** (`#![forbid(unsafe_code)]`, транзакционная инвалидация снапшотов по `authz_rules_version` без TTL, `Boundary-Free Payload Law`) действуют три продуктовых закона доступа и защиты данных:

1. **Закон единственной Активной Персоны сессии (`|active_persona| = 1`, `ADR-012`):**
   - переключатель в `TOP-BAR` мгновенно меняет активную персону в рамках назначенных ролей (`visibility = eligibility & PDP-allow & active_persona & AXF-budget`) и масштаб токенов DTCG (`comfortable 44px` <-> `compact 28px`) в обоих тонких клиентах (`apps/aifina-client` Flutter Native и `apps/aifina-web` React 19):
     1. **`owner` (`builtin.owner` — Собственник / СЕО):** 5 разделов `NAV-RAIL`, 10-секундный кокпит свободных денег, резерва ЕНП, прибыли `MGMT` и согласования платежей без бухгалтерских счетов Дт/Кт.
     2. **`cfo` (Финдиректор / Казначей):** бюджеты ЦФО, платёжный календарь, консолидация группы (`MGMT` + `MGMT_ELIM`), `Soft Close` override с обязательным `reason`.
     3. **`chief_accountant` (`builtin.chief_accountant` — Главный бухгалтер):** 7 разделов `NAV-RAIL`, 100% клавиатурный режим, полный доступ к `RSBU` и НУ, `Hard Close`, УКЭП (`HumanActorProof`).
     4. **`primary_accountant` (`builtin.accountant` — Бухгалтер на первичке / Банке / Кассе):** разбор выписок, ЭДО/OCR и проведение в пределах ABAC-лимита **со строгим скрытием чувствительных статей (`ref_article.is_sensitive = true`) и счёта 70 ФОТ руководства** (включая выборки в `SemanticQuery` и плагинах!).
     5. **`hr_payroll` (Расчётчик зарплаты / Кадровик):** доступ к ЗУП-контуру и карточкам `pii_vault_*` с принудительной записью каждого чтения в `authz_read_audit` (`Obligation(auditRead)`), без доступа к коммерческому P&L.
     6. **`department_manager` (`builtin.employee` + `direction_scope` — Руководитель ЦФО / точки):** read-only бюджет своего `direction_id` и создание собственных заявок на оплату.
     7. **`external_auditor` (`builtin.auditor` — Внешний аудитор):** временный делегированный read-only доступ (`expires_at NOT NULL`), чтение ОСВ, первички и `sys_audit_record` под `auditRead`, `0` записи.
     8. **`org_admin` (`builtin.org_admin` / `builtin.instance_admin` — Администратор прав):** управление ролями `authz_role` и плагинами `ext_plugin_org` **строго без права `fin.entry.post`** (администратор прав не проводит финансовые операции).
2. **Статическое и динамическое разделение полномочий (`SoD`), `HumanActorProof` и статистическая защита `is_sensitive` (`OPUS-Z5-19..21`):**
   - статический `SoD` проверяется по объединению всех назначенных ролей `U abilities(user)`;
   - динамический `SoD` (`authz_approval`) — по реальному человеку **`principal_id = coalesce(on_behalf_of, initiator_user_id, actor_id)`** с правилом **`SOD-01`** на первый платёж на новый IBAN (`strict` для многопользовательских компаний, `advisory` для одиночного ИП);
   - все внешние юридические и банковские действия (`submit_signed_container`, `push_payment_order_draft`, `send_signed_upd`, `revoke_mchd`) требуют **`HumanActorProof`** (`ai_forbidden = true`, `0` авто-списаний в кодовой базе);
   - сводные строки зарплаты `is_sensitive` защищены порогом **`k >= 3` сотрудников + доминированием `<= 50%`** с применением `MandatorySecurityRewriter` в `OverlaySandbox`.
3. **6-табличный крипто-шреддинг персональных данных 152-ФЗ (`PII Vault` в `crates/aifina-org`, `ADR-013` & `0003.sql`):**
   - по закону **`INV-PII-ZERO-LEDGER`** в неизменяемых таблицах `fin_journal_entry`, `fin_journal_line`, `tax_*` и `sys_audit_record` хранятся исключительно суррогатные префиксные ULID (`pty_01J...`);
   - сырые ПДн изолированы в **6 таблицах `pii_vault_subject`, `pii_vault_retention_hold`, `pii_vault_key` (`CORE_STATUTORY_DEK` / `OPT_OPERATIONAL_DEK`), `pii_vault_cipher` (`XChaCha20-Poly1305`), `pii_vault_blind_index` (`HMAC-SHA256`), `pii_vault_destruction_act`** (с внешними ключами корзин `KEK_org_ret_<YYYYQn>` вне бэкапов БД — `OPUS-Z7-10`);
   - `pii_vault_retention_hold` поддерживает как срочные, так и **бессрочные событийные удержания** (`NK283_LOSS_CARRYFORWARD` по ст. 283 НК РФ, `FIXED_ASSET_5Y_POST_EXIT` 5 лет после выбытия ОС, `TAX_AUDIT_ART89_93_HOLD` при проверке ст. 89/93 НК РФ) с монотонным полом `effective_retain_until`, терминальным статусом ключа `DESTROYED` и триггерной проверкой полноты `CRYPTO_SHREDDED` (все DEK `DESTROYED`, шифротексты `NULL`, `0` строк `blind_index` и WORM **Акт РКН № 179** `>= 3 лет` — `OPUS-Z1-16, Z7-11/12`).

---

## 3. Единый конверт лицензирования `AxiomaEntitlementEnvelope v1` (`.axlic`) и `RuntimeAuthority` (`ADR-014`, `ADR-015`)

### Трёхплоскостное лицензирование и 5-состоянийный жизненный цикл (`PureEdDSA Ed25519 + RFC 8785 JCS`, `crates/aifina-licensing`)
Все три контура используют единый конверт **`AxiomaEntitlementEnvelope v1` (`.axlic`, аккаунтный монотонный `envelopeSeq` в `cp_account_entitlement` + `tarifflerPolicyEpoch`, `axioma-entitlement-envelope.v1.schema.json`)**, выпускаемый сервисом `AxlicIssuerService` (`crates/aifina-licensing` поверх `aifina_cp`) и реализующий единый 5-состоянийный цикл **`ACTIVE (VALID) -> GRACE_FULL -> LEGACY_STATUTORY_COMPLETION -> EXPIRED_READ_EXPORT_ONLY -> READ_ONLY_DETERMINISTIC`** (+ `TAMPER_FAIL_CLOSED`):

| Плоскость конверта `.axlic` | Область ответственности | Cloud SaaS | Standalone / On-Prem (вкл. Air-Gap) | Поведение при истечении / даунгрейде (`INV-BILL-2`) |
|---|---|---|---|---|
| **Плоскость A: `planeAInstance`** | Право работы экземпляра, **`paidThroughPeriod`**, `monotonicClockAnchorEpochSec` и привязка железа | Встроена в активный облачный аккаунт | Офлайн-токен `.axlic` с кворумом **`K-of-N = 3/5`** отпечатков железа | `ACTIVE -> GRACE_FULL (14 дн.) -> LEGACY_STATUTORY_COMPLETION (<= paidThroughPeriod) -> READ_ONLY_DETERMINISTIC` |
| **Плоскость B: `planeBRegcontent`** | Подписка на каналы обновлений законов, форм и КС `.atcp` (аналог 1С:ИТС) | Включена во все активные тарифы | Годовая подписка per `(jurisdiction, channel)` с поддержкой ручного импорта `.atcp` | Закон **`INV-REGC-9`**: скачивание будущих релизов останавливается, но установленные правила работают вечно |
| **Плоскость C: `planeCTariffler`** | Слоты `app:accounting`, `conf:*`, **`slotPaidThrough`**, квоты и AI-кредиты `ControLLM` | `Tariffler` + `Billium` + двухфазный **`ControLLM` (`RESERVE -> SETTLE \| EXPIRE_RELEASE`)** | Срез ревизии, `slotPaidThrough` и `airgapLocalAiEd25519Pub` внутри `.axlic` | Отключённые слоты закрывают периоды `<= slotPaidThrough` (`LEGACY_STATUTORY_COMPLETION`); `maxActiveOrgs` берёт `FOR UPDATE` + `quota_rank` |

### Внешний криптографический анкер `RuntimeAuthority` и защита нумераторов на DR (`ADR-015`)
Для предотвращения повторной отправки уже исполненных платёжек в банк, чеков 54-ФЗ и пакетов ЭДО после PITR-восстановления БД или копирования файла `.aifina` на флешке реализован криптографический анкер (`sync_authority` + `sys_runtime_lineage`):
- в **Cloud SaaS (`crates/aifina-store-pg`)** монотонный счётчик `expected_writer_epoch` и история размещения `cp_org_placement_history` хранятся в `aifina_cp` (`RuntimeAuthorityToken v1`, `TTL = 180 с`), а воркеры фиксируют намерение `DISPATCHING` отдельным коммитом до внешнего вызова (`OPUS-Z7-04/05`);
- в **On-Prem / Standalone (`crates/aifina-store-sqlite`)** `LocalAuthorityAnchor` хранится в системном сейфе ОС (`DPAPI` / `Keychain` / `libsecret`) и подписанном файле `seal.jcs`;
- при обнаружении отката БД или развороте `.aifina-backup` на новом ПК ядро открывает базу в `CLONED_INSTANCE_READ_ONLY -> FENCED_RECONCILIATION_MODE`, сверяет внешние квитанции по `origin_lineage_id` (`SENT_EXTERNAL_RECONCILED`), поднимает сквозные нумераторы **`sys_doc_sequence := GREATEST(local_seq, max_external_number_seen, high_water_doc_number)`** из `external-receipts-ledger.jcs.json` (`OPUS-Z7-06`), а старую машину блокирует ответом `409 WRITER_SUPERSEDED_BY_RECOVERY`.

---

## 4. Канал-мультипликатор: B2B2C Мультибухгалтерия и White-Label (`crates/aifina-partners`, `ADR-011`)

1. **Межбазовый «Радар 500 клиентов» (`cp_partner_client_radar`, SLA `p95 < 80 мс`):**
   - обновляется асинхронными коалесцированными Outbox-сигналами `org.radar.signal.v1` из клиентских БД без единого fan-out SQL-запроса при открытии экрана;
   - на одном экране показывает ведущему бухгалтеру состояние всех `50–500` обслуживаемых ИНН: неразнесённый банк и живое сальдо ЕНС, входящие ЭДО/OCR и запросы документов клиенту, статусы уведомлений НДФЛ (к 25 и 3/5 числу), матрицу отчётности 25/28, обратный отсчёт 6 рабочих дней по Требованиям ФНС (п. 3 ст. 80 НК РФ), приближение к порогу УСН **20 млн руб.** (`usn_20m_threshold_bp`), светофор `preclose_light` и счётчик операций `mtd_uho_count`.
2. **Конвейер 4 участков и каскадный отзыв доступа за `< 1 с`:**
   - сотрудники бухфирмы распределяются по пулам клиентов в ролях `PRIMARY_OPERATOR`, `PAYROLL_SPECIALIST`, `TAX_REVIEWER` и `LEAD_ACCOUNTANT` с поддержкой 3 режимов коворкинга с директором клиента (`COLLABORATIVE`, `DIRECTOR_READONLY`, `OUTSOURCER_ONLY`);
   - увольнение сотрудника в кабинете `L0` инкрементирует `cp_partner_firm.staff_epoch`, за `< 1 с` инвалидируя его сессии и все выданные им временные `authz_delegation` сразу во всех 500 базах через in-memory `PartnerStaffEpochCache`.
3. **Суверенитет клиента над базой (`INV-PARTNER-HANDOVER`) и защищённый `oklch` White-Label (`OPUS-Z5-22`):**
   - владелец бизнеса `L1` в любой момент открепляет бухфирму **в 1 клик в одностороннем порядке** (`engagement_epoch + 1`, автоматический отзыв `agt_autonomy_grants` куратора и токенов подтверждения в полёте, постановка обязательной задачи отзыва доверенности **`MCHD_REVOKE_PENDING`**) и получает **14 дней полной работы `GRACE_RW`** для перехода на самостоятельную оплату или к новой бухфирме;
   - партнёрский бренд и кастомный домен компилируются по стандарту **DTCG 2025.10** в пространстве `oklch` с проверкой контраста WCAG AA и применением слоя `axioma_protected_invariants` **последним** в `resolutionOrder`, благодаря чему фирменная тема бухфирмы никогда не способна затереть цвет красного сторно (`color.accounting.storno`) или критических налоговых предупреждений.
