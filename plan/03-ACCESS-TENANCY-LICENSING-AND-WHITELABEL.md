# 03. Мультиарендность, Доступ, PII Vault, Лицензирование и B2B2C БухАутсорсинг (White-Label)

> **Статус:** `Finalized Architecture (Session 2 — Locked in ADR-009..ADR-016)` — нормативная архитектура облачной топологии `Tiered PostgreSQL 19`, 4-уровневой тенантности (`L0..L3`), единого движка прав (`axioma_authz` + активная персона), крипто-шреддинга 152-ФЗ (`PII Vault`), трёхплоскостного лицензирования (`.axlic`), защиты от PITR split-brain (`RuntimeAuthority`) и консолидации Холдинга.
> **Связанные документы:** мастер-реестр [`DECISIONS.md`](DECISIONS.md), кластер [`decisions/02-tenancy-access-licensing-and-whitelabel.md`](decisions/02-tenancy-access-licensing-and-whitelabel.md), сквозные спецификации [`specs/S01`](specs/S01-database-schema-parity-and-rls-matrix.md), [`specs/S04`](specs/S04-access-personas-sod-and-3plane-licensing.md) и [`specs/S05`](specs/S05-formal-invariants-golden-tax-and-upstream-prs.md).

---

## 1. Четырёхуровневая иерархия владения (`L0..L3`) и топология `Tiered PostgreSQL 19` (`ADR-009 .. ADR-011`)

Чтобы одновременно обслуживать микро-ИП, многопрофильные холдинги (2–30 юрлиц с общей управленкой и раздельным РСБУ/НДС) и более `30 000` российских бухгалтерских фирм-аутсорсеров (`50–500` клиентских баз на фирму), зафиксирована **4-уровневая модель владения (`L0..L3`)**:

```mermaid
flowchart TB
    IDP["Global Identity Plane (H1-H4): единый identity_id человека (Собственник · Главбух · Аутсорсер в 500 базах)"]
    L0["Уровень L0: Partner Firm (cp_partner_firm) — White-Label домен · Оптовый пул Tariffler · Радар 500 клиентов · staff_epoch"]
    L1["Уровень L1: Client Account / Holding (cp_client_account) — Неотчуждаемый owner_identity_id · Периметр консолидации MGMT"]
    L2["Уровень L2: Legal Entity (core_organization) — Строгая единица РСБУ, НУ, Книг НДС, КУДиР, ЕНС и УКЭП (1 org = 1 ИНН)"]
    L3["Уровень L3: Подразделения (КПП) и ЦФО (ref_direction) — Аналитика P&L, НДФЛ обособок и строковый скоуп руководителей"]

    IDP --> L0 & L1
    L0 -->|"cp_partner_engagement (1-клик Handover)"| L1
    L1 --> L2 --> L3
```

### Двухъярусная физическая топология Cloud SaaS (`Tiered PG 19 Pods + Yandex Odyssey 1.3+`, `ADR-009`, `ADR-010`)
1. **Изолированный Control Plane (`aifina_cp` на PostgreSQL 19.0):** хранит реестр размещения `cp_org_placement_registry` (`placement_epoch`), партнёрскую иерархию `cp_partner_*`, межбазовый радар `cp_partner_client_radar` и анкеры записи `cp_runtime_authority_ledger` (`0` кросс-базовых SQL-запросов в БД `FlexCRM`).
2. **Ярус 1 — Shared PG 19 Pods (`aifina_pod_0001..N`):** плотные поды (`2 500–4 000` активных организаций или потолок `150 000 000` строк `fin_journal_line` на HA-пару) для массовых тарифов и клиентов бухфирм. Действует правило **Partner Affinity** (клиенты одной бухфирмы `L0` колоцируются в `1–2` пода по `affinity_bucket`), защита от шумных соседей (`PerOrgTokenBucket` `<= 4` параллельных OLTP-транзакций на `org_id`, `temp_file_limit = '256MB'`) и неблокирующее сжатие страниц после выселения через команду PG 19 **`REPACK (CONCURRENTLY)`**.
3. **Ярус 2 — Dedicated PG 19 DBs (`aifina_acc_<hex>`):** физически выделенные базы для тарифов `Pro`, `Holding` и `Enterprise` с индивидуальным per-tenant PITR. По правилу **Holding Affinity** все юрлица одного периметра холдинга `L1` и их виртуальная организация **`Elimination_Entity`** (`book_code = 'MGMT_ELIM'`, элиминация 5 классов ВГО включая асимметричный НДС `91.02.VGO_VAT` и НПЗ FIFO по **ADR-016**) живут в одной БД `aifina_acc_<holding_hex>`, выполняя консолидацию за миллисекунды.
4. **Транзакционный пулинг `Yandex Odyssey 1.3+` и 1-RTT 8-GUC пролог:** перед всеми подами и выделенными БД работает `Odyssey 1.3+` (`pool "transaction"`, `pool_reserve_prepared_statement yes`, драйвер `postgres: ^3.5.19+`). Каждая транзакция в `Pool.runTx` начинается атомарным прологом (`SET LOCAL statement_timeout = '15000ms'` и 8 локальных переменных `set_config(..., true)`): `axioma.tenant_id`, `axioma.org_id`, `axioma.actor_id`, `axioma.active_persona`, `axioma.visible_direction_ids`, `axioma.read_sensitive`, `axioma.sandbox`, `axioma.placement_epoch` (контролируется статическим гейтом `bin/pooler_tx_lint.dart`).
5. **Парная генерация политик `FORCE RLS` (`Premortem К4`):** на всех тенантных таблицах компилятор `axioma_authz` (`rls_compiler.dart` + `renderRls`) включает `ENABLE + FORCE ROW LEVEL SECURITY` под бесправной ролью `axioma_app` (`NOSUPERUSER, NOBYPASSRLS`) и генерирует неразрывную пару: жёсткую рамку тенанта **`axg_tenant AS RESTRICTIVE`** и командные скоупы **`axg_scope_<cmd> AS PERMISSIVE`**, выдерживая инвариант `RLS-allow >= PDP-allow` в связке с компиляцией предикатов в `SemanticQuery` и CI-гейтом `rls_ci_diff`.
6. **Бесшовный 4-секундный `Online ModeMigration` и налоговая гигиена ст. 86 НК РФ:** при росте организации (`>= 5 млн` строк `fin_journal_line`, `>= 15 ГБ` или `> 30 TPS`) оркестратор фоново переливает снимок `ModeMigration` и догоняет `sys_migration_cdc_log`, переключая эпоху `placement_epoch -> N+1` с коротким окном удержания записи **`1.5–4.0 с`** (`SQLSTATE '55000'`) при `0` простоя чтения. Для защиты легальных групп от ложных технических признаков дробления бизнеса по **ст. 86 НК РФ** запрещены общий облачный NAT-IP для самостоятельных ИНН без зарегистрированной МЧД (`cp_partner_engagement.mchd_registry_guid`), сквозная межорганизационная нумерация (`sys_doc_sequence` изолирована на `org_id`) и пакетное подписание платёжек по разным ИНН в 1 клик (`sod.tax_hygiene.no_batch_cross_inn_sign`).

---

## 2. Единый PDP (`axioma_authz`), 8 Активных Персон, `SoD` и `PII Vault` 152-ФЗ (`ADR-012`, `ADR-013`)

Поверх верифицированного ядра `axioma_authz` (`can()` p99 = `2 мкс` AOT, транзакционная инвалидация снапшотов по `authz_rules_version` без TTL) действуют три продуктовых закона доступа и защиты данных:

1. **Закон единственной Активной Персоны сессии (`|active_persona| = 1`, `ADR-012`):**
   - переключатель в `TOP-BAR` мгновенно меняет активную персону в рамках назначенных ролей (`visibility = eligibility & PDP-allow & active_persona & AXF-budget`) и масштаб токенов DTCG (`comfortable 44px` <-> `compact 28px`):
     1. **`owner` (`builtin.owner` — Собственник / СЕО):** 5 разделов `NAV-RAIL`, 10-секундный кокпит свободных денег, резерва ЕНП, прибыли `MGMT` и согласования платежей без бухгалтерских счетов Дт/Кт.
     2. **`cfo` (Финдиректор / Казначей):** бюджеты ЦФО, платёжный календарь, консолидация группы (`MGMT` + `MGMT_ELIM`), `Soft Close` override с обязательным `reason`.
     3. **`chief_accountant` (`builtin.chief_accountant` — Главный бухгалтер):** 7 разделов `NAV-RAIL`, 100% клавиатурный режим, полный доступ к `RSBU` и НУ, `Hard Close`, УКЭП.
     4. **`primary_accountant` (`builtin.accountant` — Бухгалтер на первичке / Банке / Кассе):** разбор выписок, ЭДО/OCR и проведение в пределах ABAC-лимита **со строгим скрытием чувствительных статей (`ref_article.is_sensitive = true`) и счёта 70 ФОТ руководства** (включая выборки в `SemanticQuery` и плагинах!).
     5. **`hr_payroll` (Расчётчик зарплаты / Кадровик):** доступ к ЗУП-контуру и карточкам `pii_vault_*` с принудительной записью каждого чтения в `authz_read_audit` (`Obligation(auditRead)`), без доступа к коммерческому P&L.
     6. **`department_manager` (`builtin.employee` + `direction_scope` — Руководитель ЦФО / точки):** read-only бюджет своего `direction_id` и создание собственных заявок на оплату.
     7. **`external_auditor` (`builtin.auditor` — Внешний аудитор):** временный делегированный read-only доступ (`expires_at NOT NULL`), чтение ОСВ, первички и `sys_audit_record` под `auditRead`, `0` записи.
     8. **`org_admin` (`builtin.org_admin` / `builtin.instance_admin` — Администратор прав):** управление ролями `authz_role` и плагинами `ext_plugin_org` **строго без права `fin.entry.post`** (администратор прав не проводит финансовые операции).
2. **Адаптивное разделение полномочий (`SoD`):** правила в `authz_sod_rule` и согласование «четырёх глаз» в `authz_approval` (`dualControl`) работают в режиме `strict` (`block` для многопользовательских компаний в Cloud, кроме `builtin.owner` -> `warn`) и в честном режиме `advisory` (`warn`-баннер с записью в аудит без блокировки работы для одиночного ИП и микро-бизнеса).
3. **Крипто-шреддинг персональных данных 152-ФЗ (`PII Vault`, `ADR-013`):**
   - по закону **`INV-PII-ZERO-LEDGER`** в неизменяемых таблицах `fin_journal_entry`, `fin_journal_line`, `tax_*` и `sys_audit_record` хранятся исключительно суррогатные ключи `subject_ulid` (`party_id`);
   - сырые ФИО, паспорта, СНИЛС, телефоны и адреса изолированы в 5 таблицах **`pii_vault_org_kek`, `pii_vault_subject`, `pii_vault_blind_index`, `pii_vault_retention_hold`, `pii_destruction_act`** с индивидуальным ключом `DEK_subject` (`XChaCha20-Poly1305`) на каждого человека и точным поиском по слепым индексам `HMAC-SHA256`;
   - матрица `pii_vault_retention_hold` соблюдает законные сроки хранения РФ (`30 дней` по отклонённым кандидатам, `5 лет` по первичке НК РФ / 402-ФЗ, `6 лет` по карточкам взносов, `50/75 лет` по лицевым счетам 125-ФЗ с переводом в `RETENTION_LOCKED` при досрочном отзыве согласия), а по их истечении стирает `DEK_subject` и слепые индексы с выпуском подписанного **Акта об уничтожении ПДн по Приказу РКН № 179** (хранение акта `>= 3 лет`) без малейшего нарушения целостности и баланса `SUM(Dr) == SUM(Cr)` Главной книги.

---

## 3. Единый конверт лицензирования `AxiomaEntitlementEnvelope v1` (`.axlic`) и `RuntimeAuthority` (`ADR-014`, `ADR-015`)

### Трёхплоскостное лицензирование (`PureEdDSA Ed25519 + Rfc8785Jcs`, `ADR-014`)
Все три контура используют единый конверт **`AxiomaEntitlementEnvelope v1` (`.axlic`, монотонная ревизия `envelopeSeq` + `tarifflerPolicyEpoch`)**, единолично компилируемый и подписываемый сервисом **`apps/control-plane` (`AxlicIssuerService`)** на основе подписанного среза Плоскости C из `Tariffler`, поверх `Ed25519LicenseVerifier`, `OfflineLease` и `EntitlementStateMachine` из `axioma_core`:

| Плоскость конверта `.axlic` | Область ответственности | Cloud SaaS | Standalone / On-Prem (вкл. Air-Gap) | Поведение при истечении / даунгрейде (`INV-BILL-2`) |
|---|---|---|---|---|
| **Плоскость A: `plane_a_instance`** | Право работы экземпляра, `monotonic_clock_anchor` и привязка железа | Встроена в активный облачный аккаунт | Офлайн-токен `.axlic` (perpetual или lease) с толерантным вектором **`K-of-N = 3/5`** HMAC-признаков железа | `VALID -> GRACE (14 дн.) -> READ_ONLY` (при `< 3/5` железа — `DRIFT_READ_ONLY`); `TAMPER_FAIL_CLOSED` только при взломе подписи |
| **Плоскость B: `plane_b_regcontent`** | Подписка на каналы обновлений законов, форм и КС `.atcp` (аналог 1С:ИТС) | Включена во все активные тарифы | Годовая подписка per `(jurisdiction, channel)` с поддержкой ручного импорта `.atcp` с флешки | Закон **`INV-REGC-9`**: скачивание будущих релизов останавливается с честным баннером устаревания, но установленные правила работают вечно |
| **Плоскость C: `plane_c_tariffler`** | Слоты `slot='app:accounting'`, модули `conf:*`, квоты `A..D` и AI-кредиты | Центральный `Tariffler` (`trf_assignment_revisions`) + `Billium` + `ControLLM` | Срез ревизии и публичный ключ локального ИИ `airgap_local_ai_ed25519_pub` внутри `.axlic` | Никакие данные не удаляются: сверхлимитные `org_id` переходят в `READ_ONLY_OVER_QUOTA` с правом чтения, экспорта и консолидации прошлых лет |

### Внешний криптографический анкер `RuntimeAuthority` против Split-Brain (`ADR-015`)
Для предотвращения повторной отправки уже исполненных платёжек в банк, чеков 54-ФЗ и пакетов ЭДО после PITR-восстановления БД или копирования файла `.aifina` на флешке расширен живой механизм `axioma_data.RuntimeAuthority` (`sync_authority` + `sys_runtime_lineage`):
- в **Cloud SaaS** монотонный счётчик `expected_writer_epoch` и `high_water_effect_seq` хранится вне подов в таблице `cp_runtime_authority_ledger` (`aifina_cp`) и выдаёт краткоживущий `RuntimeAuthorityToken v1` (`TTL = 180 с`);
- в **On-Prem / Standalone** анкер хранится в системном сейфе ОС (`DPAPI` / `Keychain` / `libsecret`) и подписанном файле `seal.jcs`;
- при обнаружении отката БД или развороте комплекта восстановления `.aifina-backup` на новом ПК ядро блокирует старт внешних воркеров (`CLONED_INSTANCE_READ_ONLY -> FENCED_RECONCILIATION_MODE`), сверяет карантин исходящих очередей с Банком/ЭДО/ТКС по неизменяемому ключу идемпотентности на базе `origin_lineage_id` (`SENT_EXTERNAL_RECONCILED`), а прежний ПК при появлении в сети переводит в `READ_ONLY` ответом `409 WRITER_SUPERSEDED_BY_RECOVERY`.

---

## 4. Канал-мультипликатор: B2B2C Мультибухгалтерия и White-Label (`partner-whitelabel`, `ADR-011`)

1. **Межбазовый «Радар 500 клиентов» (`cp_partner_client_radar`, SLA `p95 < 80 мс`):**
   - обновляется асинхронными коалесцированными Outbox-сигналами `org.radar.signal.v1` из клиентских БД без единого fan-out SQL-запроса при открытии экрана;
   - на одном экране показывает ведущему бухгалтеру состояние всех `50–500` обслуживаемых ИНН: неразнесённый банк и живое сальдо ЕНС, входящие ЭДО/OCR и запросы документов клиенту, статусы уведомлений НДФЛ (к 25 и 3/5 числу), матрицу отчётности 25/28, обратный отсчёт 6 рабочих дней по Требованиям ФНС (п. 3 ст. 80 НК РФ), приближение к порогу УСН **20 млн руб.** (`usn_20m_threshold_bp`), светофор `preclose_light` и счётчик операций `mtd_uho_count`.
2. **Конвейер 4 участков и каскадный отзыв доступа за `< 1 с`:**
   - сотрудники бухфирмы распределяются по пулам клиентов в ролях `PRIMARY_OPERATOR`, `PAYROLL_SPECIALIST`, `TAX_REVIEWER` и `LEAD_ACCOUNTANT` с поддержкой 3 режимов коворкинга с директором клиента (`COLLABORATIVE`, `DIRECTOR_READONLY`, `OUTSOURCER_ONLY`);
   - увольнение сотрудника в кабинете `L0` инкрементирует `cp_partner_firm.staff_epoch`, за `< 1 с` инвалидируя его сессии и все выданные им временные `authz_delegation` сразу во всех 500 базах через in-memory `PartnerStaffEpochCache`.
3. **Суверенитет клиента над базой (`INV-PARTNER-HANDOVER`) и защищённый `oklch` White-Label:**
   - владелец бизнеса `L1` в любой момент открепляет бухфирму **в 1 клик в одностороннем порядке** (без риска удержания базы плательщиком-аутсорсером) и получает **14 дней полной работы `GRACE_RW`** для перехода на самостоятельную оплату или к новой бухфирме;
   - партнёрский бренд и кастомный домен компилируются по стандарту **DTCG 2025.10** в пространстве `oklch` с проверкой контраста WCAG AA и применением слоя `axioma_protected_invariants` **последним** в `resolutionOrder`, благодаря чему фирменная тема бухфирмы никогда не способна затереть цвет красного сторно (`color.accounting.storno`) или критических налоговых предупреждений.
