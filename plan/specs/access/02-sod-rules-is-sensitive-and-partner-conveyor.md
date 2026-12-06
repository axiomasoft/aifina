# 02. Правила разделения обязанностей `SoD`, Полевая защита `is_sensitive` и B2B2C-Конвейер Бухфирмы

> **Родительский хаб:** [S04 Безопасность, персоны, SoD и лицензирование](../S04-access-personas-sod-and-3plane-licensing.md)
> **Архитектура AiFina 2.0:** [00-ARCHITECTURE-OVERRIDE.md](../../00-ARCHITECTURE-OVERRIDE.md), [v2/01 Rust ERP SDK & Pins](../v2/01-rust-erp-sdk-structure-naming-and-pins.md), [v2/03 Studio & 3-Level SDK](../v2/03-studio-managed-forms-and-3level-sdk.md).
> **Базовые решения:** [DECISIONS.md](../../DECISIONS.md), [ADR-010..ADR-013](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [ADR-037, ADR-040](../../decisions/05-edo-ukep-archive-and-bank-treasury.md), [ADR-051](../../decisions/07-payroll-hr-zup-and-ndfl.md), [ADR-052](../../decisions/08-skd2-ux-and-1c-migration.md), [ADR-060, ADR-065](../../decisions/09-studio-sdk-agentools-and-ai.md).

---

## 1. Адаптивная матрица разделения обязанностей (`authz_sod_rule` и `authz_approval`)

Движок разделения полномочий опирается на физические таблицы `authz_sod_rule` (`ability_a_id`, `ability_b_id`, `severity`, `scope`, `rationale`, `source`) и `authz_approval` (`ApprovalRepository`: `resource_type`, `resource_id`, `ability_id`, `first_approver_id`, `first_approved_at`, `required_count`, `status`, `reason`) в Rust-крейте **`crates/aifina-authz`** (`#![forbid(unsafe_code)]`, Edition 2024, Prefixed ULID `org_01J...` / `usr_01J...` / `pty_01J...`, 8-GUC `TenantTx`).

### 1.1 Два режима казначейско-учётного контроля: `SOLO_FASTTRACK` vs `CONTROLLED_MATRIX`

Настройка организации `org_setting(key = 'authz.governance_mode')` определяет режим исполнения `SoD` ([ADR-012](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [ADR-040](../../decisions/05-edo-ukep-archive-and-bank-treasury.md)):

| Параметр сравнения | Режим `SOLO_FASTTRACK` (`sod_enforcement = 'advisory'`) | Режим `CONTROLLED_MATRIX` (`sod_enforcement = 'strict'`) |
| :--- | :--- | :--- |
| **Целевой сегмент и дефолт** | Дефолт для `standalone_solo` и облачных ИП / микро-ООО со штатом 1–3 человека, где генеральный директор = главный бухгалтер. | Дефолт для `smb_team` (`>= 2` учётных ролей), `corp_holding`, `partner_b2b2c` и `onprem_enterprise`. |
| **Статический `SoD` (`scope = 'role_assignment'`)** | Выдаёт предупреждение `advisory_warn` при настройке ролей и назначении `authz_user_role` без блокировки. | Вычисляется по **объединению всех назначенных пользователю ролей в `org_id`** (`∪ abilities(assignedRoles(user, org_id))`, а не только активной персоны!): возвращает `HTTP 409 authz.sod_role_conflict` при сохранении кастомной роли или `authz.role.grant`. |
| **Динамический `SoD` (`scope = 'resource_lifecycle'`)** | Разрешает одному лицу выполнить оба шага цепочки с **обязательной синхронной записью** в `sys_audit_record` (`action = 'authz.sod.advisory_bypass'`, `principal_id`, `object_id`, `reason`, `correlation_id`). | Сравнивает не технический `actor_id`, а конечного субъекта-человека **`principal_id = coalesce(on_behalf_of, initiator_user_id, actor_id)`** (исключая «отмывание» `SoD` через ИИ-ассистента, делегирование или сервисный воркер!): при `principal_id == prev_step_principal_id` возвращает **`HTTP 403 aifina.auth.sod_conflict`** либо требует `DualControlObligation` (`HTTP 428`). |
| **Двухключевой акцепт (`DualControlObligation`)** | Отключён: кнопка «В оплату» сразу переводит заявку `trs_payment_request` в `SCHEDULED` и создаёт черновик платёжки. | Включён в `authz_approval` (`required_count = 2`, жёсткий инвариант `second_approver_id != first_approver_id`); при зависании `> 24 ч` срабатывает автоэскалация заместителю `deputy_escalate_at`. |
| **Исключение для `builtin.owner` (Break-Glass)** | Штатный режим работы единственного руководителя. | Собственник (`builtin.owner`) может переопределить операционный блок только через процедуру Break-Glass: `ReasonRequiredObligation` (текстовое основание `>= 15` симв.) + свежее `HumanActorProof` (MFA) + критическое событие в `sys_audit_record`. |
| **Налоговая гигиена ст. 86 НК РФ (`SOD-08`)** | **Строгий `block` (неотключаемо даже в `SOLO_FASTTRACK`!)** | **Строгий `block` (неотключаемо!)** |

### 1.2 Полный нормативный каталог правил `authz_sod_rule` (`SOD-01 .. SOD-10`)

| Код правила | `ability_a` (Инициация / Реквизиты) | `ability_b` (Акцепт / Исполнение) | `scope` | Поведение в `CONTROLLED_MATRIX` (`strict`) | Поведение в `SOLO_FASTTRACK` (`advisory`) | Защищаемый вектор угрозы / НПА |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`SOD-01`** | `org.party.upsert` или `org.party.bank_account.upsert` (ввод/смена IBAN/БИК) | `treasury.payment_request.approve` или `bank.payment.sign_send` (первый платёж на новый IBAN) | `resource_lifecycle` (бессрочная защёлка `UNVERIFIED_FIRST_PAYMENT` на `party_bank_account`) | `HTTP 403 sod_violation` + `dualControl`: **первый платёж на новый/изменённый р/сч** не может быть одобрен/подписан тем же `principal_id`, что внёс реквизиты (не истекает через 72 ч!). | Баннер смены р/сч (`BEC Alert`) + обязательная запись `advisory_bypass` в `sys_audit_record`. | Защита от подмены БИК/р/сч фиктивного поставщика с выжиданием таймера перед оплатой (`BEC`-фрод, [ADR-037](../../decisions/05-edo-ukep-archive-and-bank-treasury.md)). |
| **`SOD-02`** | `treasury.payment_request.create` или `bank.draft.create` | `treasury.payment_request.approve` или `bank.payment.sign_send` | `resource_lifecycle` (один `request_id` / `order_id`) | `HTTP 403 sod_violation` (`author_id != approver_id`) + проверка лимита `trs_bdds_limit`. | Прямой перевод в `SCHEDULED` со следом `advisory_bypass` в `sys_audit_record`. | Классический принцип «четырёх глаз» казначейства ([ADR-040](../../decisions/05-edo-ukep-archive-and-bank-treasury.md)). |
| **`SOD-03`** | `payroll.run.calculate` или `payroll.run.post` | `bank.draft.push_signed` или `bank.payment.sign_send` (реестр ЗП ЭОИ `3.7`) | `resource_lifecycle` (`pay_run_id`) | `HTTP 403 sod_violation`: расчётчик ЗП физически не может подписать и отправить зарплатный реестр в банк. | Разрешено с MFA и записью `advisory_bypass` в `sys_audit_record`. | Защита от «мёртвых душ» и несанкционированного завышения выплат ([ADR-051](../../decisions/07-payroll-hr-zup-and-ndfl.md)). |
| **`SOD-04`** | `ledger.entry.reverse` (инициация сторно / правки в закрытом периоде) | `ledger.period.soft_close` (временное открытие `SOFT_CLOSED`) | `resource_lifecycle` (`period_key`) | `HTTP 403 sod_violation`: инициатор сторно не может сам снять замок `SOFT_CLOSED` (требуется акцепт `cfo` / `owner` с `reason`). | Требует `ReasonRequiredObligation` + след `advisory_bypass` в `sys_audit_record`. | Целостность закрытых периодов ПБУ 22/2010 и защита сданного баланса. |
| **`SOD-05`** | `authz.role.grant`, `authz.role.clone_edit`, `plugin.org.enable` | `ledger.entry.post`, `bank.payment.sign_send`, `bank.draft.push_signed` | `role_assignment` & `transaction` | `HTTP 409` для `builtin.org_admin` и кастомных ролей: администратор прав и плагинов не проводит деньги. | Допустимо только для встроенной роли `builtin.owner` со следом в `sys_audit_record`. | Защита от тихой самовыдачи финансовых прав администратором ИТ. |
| **`SOD-06`** | `doc.primary.post_incoming` или `inventory.movement.post` | `treasury.payment_request.approve` (свыше порога `three_way_match_limit`) | `resource_lifecycle` (`doc_id`) | `HTTP 403 sod_violation` (3-Way Match: кладовщик/оператор приёмки не утверждает оплату поставщику). | Предупреждение + след `advisory_bypass` в `sys_audit_record`. | Предотвращение оплаты фиктивных поставок без реального оприходования ТМЦ. |
| **`SOD-07`** | `inventory.stocktake.record` (ввод описи ИНВ-3) | `inventory.stocktake.approve_writeoff` (списание недостач со сч. `94`) | `resource_lifecycle` (`stocktake_id`) | `HTTP 403 sod_violation`: материально ответственное лицо не утверждает списание собственных недостач. | Разрешено со следом `advisory_bypass` в `sys_audit_record`. | Контроль инвентаризации по ФСБУ 28/2023. |
| **`SOD-08`** | Пакетный выбор платёжек / деклараций `org_id_1` (`ИНН_1`) | Одновременная подпись в одном батче с `org_id_2` (`ИНН_2 != ИНН_1`) | `batch_execution` (`sod.tax_hygiene.no_batch_cross_inn_sign`) | **`HTTP 403 aifina.auth.tax_hygiene_cross_inn_ban` (жёсткий блок!)** | **`HTTP 403 aifina.auth.tax_hygiene_cross_inn_ban` (жёсткий блок!)** | Налоговая гигиена **ст. 86 НК РФ** против генерации технических признаков дробления бизнеса ([ADR-010](../../decisions/02-tenancy-access-licensing-and-whitelabel.md)). |
| **`SOD-09`** | `studio.package.edit_sandbox` (автор ревизии `aifina-studio` YAML / WASM-хука `aifina:docs@1.0`) | `studio.package.publish_prod` (публикация в прод) | `resource_lifecycle` (`revision_id`) | `HTTP 403 sod_violation` + `dualControl` ревью перед выкатом ревизии `Studio` в боевой контур. | Разрешено после прохождения 4 автоматических гейтов `PublishGatekeeper` + аудит. | Защита боевой учётной логики от бесконтрольных правок внедренца. |
| **`SOD-10`** | Инициация досрочного снятия `LITIGATION_HOLD` в `pii_vault_retention_hold` | `pii.subject.shred` (физический крипто-шреддинг `DEK_subject`) | `resource_lifecycle` (`subject_id`, `pty_...`) | `HTTP 403 sod_violation` + `dualControl` двух уполномоченных лиц (при отсутствии императивных замков НК РФ / 125-ФЗ). | Императивные сроки 5/6/50 лет блокируются всегда; для снятия судебного холда — MFA + аудит. | Защита архива 402-ФЗ / 125-ФЗ от умышленного уничтожения доказательств. |

```mermaid
stateDiagram-v2
    [*] --> CheckMode: "Вызов команды с парой в authz_sod_rule"
    CheckMode --> Block86NK: "Правило SOD-08 (кросс-ИНН пакетная подпись)"
    Block86NK --> [*]: "HTTP 403 aifina.auth.tax_hygiene_cross_inn_ban (во всех режимах)"

    CheckMode --> AdvisoryPath: "Режим SOLO_FASTTRACK (advisory)"
    AdvisoryPath --> WriteSysAudit: "INSERT INTO sys_audit_record (advisory_bypass) в той же TX"
    WriteSysAudit --> [*]: "Исполнение команды + UI-индикатор совмещения ролей"

    CheckMode --> StrictPath: "Режим CONTROLLED_MATRIX (strict)"
    StrictPath --> Deny403: "Тот же actor_id без права Break-Glass"
    Deny403 --> [*]: "HTTP 403 aifina.auth.sod_conflict + DecisionTrace"
    StrictPath --> DualControlWait: "Требуется второй акцепт в authz_approval"
    DualControlWait --> ApprovedCommit: "Второй подписант != first_approver_id (или эскалация 24ч)"
    ApprovedCommit --> [*]: "Атомарная фиксация команды и authz_approval"
```

### 1.3 Глубина делегирования `max_delegation_depth = 1` и живая перепроверка фоновых заданий `run_as`

1. **Запрет транзитивного передоверия (`max_delegation_depth = 1`):** запись в `authz_delegation (from_user_id, to_user_id, ability_id, expires_at)` проверяется триггером и `Pdp`: делегировать можно только собственные прямые полномочия ролей субъекта (`re_delegable = false`), а при вычислении динамического `SoD` сохраняется связка с обоими участниками (`actor_id` и `from_user_id`), не позволяя обойти `SOD-01..SOD-10` взаимным делегированием.
2. **Повторная валидация отложенных задач `DurableJobStorage` (`run_as`):** фоновые регламентные и пакетные задачи (`MonthCloseDAG`, импорт выписок, рассылка актов) никогда не исполняются по «замороженному» слепку прав момента постановки в очередь — перед стартом воркера и повторно внутри `TX2` коммита проверяются живой `Snapshot` субъекта `run_as_principal_id`, актуальность `cp_partner_firm.staff_epoch`, `engagement_epoch` и `core_organization.placement_epoch`.

---

## 2. Полевая защита зарплатной и коммерческой тайны (`FLS`), `k >= 3` и синхронный `AuditRead`

### 2.1 Архитектура защиты счёта `70` и чувствительных статей (`ref_article.is_sensitive = true`)

В типовых учётных системах линейный бухгалтер на участке банка или первички видит в ОСВ оклады руководства или вычисляет их вычитанием известных зарплат из итога малочисленного отдела. В `AiFina 2.0` эта уязвимость закрыта на четырёх уровнях ([ADR-012](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [ADR-051](../../decisions/07-payroll-hr-zup-and-ndfl.md), [ADR-060](../../decisions/09-studio-sdk-agentools-and-ai.md)):

1. **Сводный постинг счёта `70`, двойной барьер `k >= 3` + доминирование `<= 50%` и годовая «липкость» маршрута:**
   - Таблица `fin_journal_line` никогда не содержит ФИО сотрудников (`INV-PII-ZERO-LEDGER`), а проводки зарплаты из конфигурации `configs/payroll` публикуются в режиме `SUMMARY` (`party_id = NULL` на счёте `70`).
   - Сводная проводка по подразделению `(direction_id, cost_account)` допускается **только при одновременном выполнении двух условий**: число уникальных получателей за месяц **`k >= 3` И доля максимального начисления одного лица `max_i(gross_i) / sum(gross) <= 50%`** (`p%-dominance rule`, блокирующее вычисление оклада директора на фоне двух стажёров). При нарушении любого из условий (либо `is_executive_secret = true`) проводка агрегируется на общехозяйственный счёт `26` уровня всей организации (`direction_id = NULL`) с **липкой фиксацией маршрута до `31 декабря` текущего года** (чтобы приём/увольнение одного человека в соседнем месяце `2 <-> 3` не раскрыл его оклад разностью двух ОСВ!).
   - Пофамильная расшифровка хранится исключительно в защищённом субконтуре `pay_gl_subledger_link` и `pay_calc_register` (`sensitivity = 'executive_payroll'`), куда доступ по группе топ-менеджмента требует одновременного наличия привилегии `payroll.sensitive.read` и явного ресурсного гранта в `authz_resource_grant`.
2. **Сквозное наследование `is_sensitive_entry`, двухногая фильтрация в `MandatorySecurityRewriter` и паритет `OverlaySandbox` (`INV-SEM-2`):**
   - Статьи ДДС/БДР в `ref_article` и проводки ФОТ несут признак `is_sensitive_entry = true`, который триггером целостности `ERR_SENSITIVE_ASYMMETRY` **обязательно проставляется на всю шапку проводки и все корреспондирующие затратные ноги (`20 / 25 / 26 / 44 / 91`)**.
   - Компилятор `MandatorySecurityRewriter` в `crates/aifina-analytics` / `crates/aifina-store-pg` / `crates/aifina-store-sqlite` (включая запросы внутри песочницы **`OverlaySandbox` (`is_sandbox = 1`)** и моделирования **`What-If`**, где действуют идентичные боевым парные политики `FORCE RLS` и SQL-переписчик!) при отсутствии у текущей активной персоны права `payroll.sensitive.read` врезает предикат `(is_sensitive_entry = FALSE)` во все базовые выборки и CTE **по всей проводке `fin_journal_entry` целиком** до выполнения `GROUP BY`. Линейный бухгалтер не видит ни оборот по счёту `70`/`75`, ни зеркальный чувствительный оборот на счетах `20/26/44/84/91`.
   - По инварианту **`INV-SEM-2`** ([ADR-052](../../decisions/08-skd2-ux-and-1c-migration.md)) аналитическое ядро никогда не выдаёт усечённую сумму под видом полного бухгалтерского итога: если в запрошенном диапазоне присутствовали отфильтрованные чувствительные проводки, `SemanticResult` возвращает явный мета-флаг `ReportingObligations { masked_sensitive_rows: true }` (в тонких UI `apps/aifina-client` и `apps/aifina-web` отображается бейдж «Скрыты защищённые статьи по правам персоны»), а прямой drill-down в закрытый узел отклоняется детерминированным `SemanticReject("ERR_SENSITIVE_SCOPE_DENIED")`.

### 2.2 Синхронное обязательство `AuditReadObligation` (инвариант `Δ1`)

Любое обращение к ресурсам с `sensitivity IN ('pii_subject', 'executive_payroll')` или делегированное чтение внешним аудитором (`builtin.auditor`) порождает в `Pdp::can()` обязательство `AuditReadObligation`:

- Фасад `TenantTx` / `AuthorizedDataAccess` (`crates/aifina-store-pg/src/tenancy/tenant_tx.rs` и `crates/aifina-store-sqlite`) открывает транзакцию чтения/выборки с 8-GUC прологом и **до передачи первой строки вызывающему коду в рамках той же самой ACID-транзакции** выполняет вставку в физическую таблицу `authz_read_audit`:
  - `id` (`PrefixedUlid`), `created_at_ms` (`i64`), `org_id` (`OrgId` `org_...`), `user_id` (`ActorId` `usr_...`), `actor_kind`, `initiator_user_id`, `resource_type`, `resource_id`, `sensitivity`, `occurred_at_ms`, `channel` (`'flutter_ui' | 'web_ui' | 'rest_export' | 'mcp_tool'`), `count` (число прочитанных субъектов/строк).
- **Fail-Closed гарантия `Δ1`:** если запись в `authz_read_audit` завершилась ошибкой (переполнение квоты диска, сбой коннекта или нарушение ограничения БД), транзакция немедленно откатывается, и вызывающий код получает `ProblemDetails` с **нулём раскрытых байт**.

### 2.3 Потоковое маскирование `PiiScrubber` для облачных LLM и MCP

Перед передачей любого текстового фрагмента, назначения платежа или результата `SemanticQuery` во внешний облачный провайдер LLM (через `ModelTransport` в `crates/aifina-authz` / `crates/aifina-api` (`rmcp >= 3.12.1`), [ADR-065](../../decisions/09-studio-sdk-agentools-and-ai.md)):
1. Потоковый фильтр `PiiScrubber` (`< 0.4 мс` на 4 КБ, автомат Ахо–Корасик по локальному кэшу известных ФИО сессии + математическая проверка контрольных сумм 12-значного ИНН ФЛ, СНИЛС `mod 101`, серий паспортов РФ, номеров карт по алгоритму Луна и 20-значных лицевых счетов физлиц `40817*` / `40820*`) заменяет все вхождения ПДн на обратимые сессионные токены `[[PERSON_01]]`, `[[INN_FL_01]]`, `[[SNILS_01]]`, `[[ACCOUNT_FL_01]]`.
2. Обратная подстановка реальных значений из in-memory таблицы сессии выполняется внутри хоста `AiFina` локально перед вычислением `ArgumentsFingerprint` и вызовом `ConfirmationService.prepare()`, поэтому облачная модель никогда не получает реальные ПДн, а локальный Air-Gap контур (`addon:local_ai_airgap`) работает без выхода пакетов за пределы сервера заказчика.
3. Индивидуальные зарплатные показатели (`count < 3`) жёстко блокируются для сериализации в `MCP` даже при наличии у пользователя права `payroll.sensitive.read` (для работы ИИ с ФОТ передаются только агрегаты подразделений с `COUNT(DISTINCT person_id) >= 3`).

---

## 3. B2B2C-конвейер бухфирмы-аутсорсера (`L0 Partner Firm`, `crates/aifina-partners`), `< 1 с` отзыв и `Client Handover`

В модели 4-уровневой тенантности (`L0 Partner Firm -> L1 Client Account -> L2 Organization -> L3 Branch/CFD`, [ADR-011](../../decisions/02-tenancy-access-licensing-and-whitelabel.md)) платформенный крейт **`crates/aifina-partners`** (Уровень 7 DAG) позволяет обслуживающей бухгалтерской фирме вести `50–500+` клиентских ИНН без копирования своих сотрудников в локальные таблицы `authz_user_role` каждой клиентской базы.

### 3.1 Четыре специализированных участка конвейера и привязка к пулам клиентов

В базе Control Plane `aifina_cp` сотрудники штата бухфирмы (`cp_partner_staff`) распределяются на пулы обслуживаемых организаций (`cp_partner_pool_assignment`: фильтры по группе клиентов, налоговому режиму `ОСНО / УСН 22% / УСН 5-7% / Селлеры` или конкретному списку `org_id`) строго по **4 специализированным участкам**:

| № | Участок конвейера `L0` | Код назначения в `cp_partner_pool_assignment` | Проецируемая персона и привилегии в клиентских базах пула | Аппаратные барьеры изоляции внутри конвейера |
| :-: | :--- | :--- | :--- | :--- |
| 1 | **Банк-оператор** | `BANK_OPERATOR` | Персона `bank_treasury_operator`: импорт и разнесение выписок `51/52`, сверка эквайринга/СБП `57.03`, создание неподписанных черновиков `for-sign` и платёжек ЕНП. | Полностью закрыты подпись/отправка платежей (`bank.payment.sign_send`), смена р/сч контрагентов (`SOD-01`), ЗУП, `pii_vault_*` и статьи `is_sensitive`. |
| 2 | **Участок первички / ЭДО** | `PRIMARY_DOCS_OPERATOR` | Персона `primary_accountant`: разбор очереди входящих УПД `5.03` / УКД `5.02` и сканов `KnowKit OCR`, оприходование ТМЦ/услуг, отчёты селлеров WB/Ozon/ЯМ, сверка счетов `60/62`. | Закрыты банк на списание, расчёт зарплаты, `pii_vault_*`, оклады руководства, закрытие периода и подача налоговых деклараций. |
| 3 | **Расчётчик ЗП** | `PAYROLL_SPECIALIST` | Персона `hr_payroll`: кадровые приказы `ЕФС-1`, табели, средний заработок ПП № 540, проактивные ЭЛН СЭДО СФР, 5-ступенчатый НДФЛ, РСВ и `pii_vault_*` (каждое чтение пишет в `authz_read_audit` клиентской БД). | Закрыты коммерческая выручка `90`, закупки `60`, маржинальность бизнеса клиента, остатки на расчётных счетах `51/52` и отправка реестров в банк (`SOD-03`). |
| 4 | **Главбух-куратор** | `LEAD_ACCOUNTANT` (и подуровень `TAX_REVIEWER`) | Персона `chief_accountant`: межбазовый «Радар 500 клиентов» (`cp_partner_client_radar`, `p95 < 80 мс`), 36 проверок `AI Month-Close`, сверка ЕНС `25/28`, подписание деклараций и ответов ФНС по **МЧД 003** уполномоченной бухгалтерии, `Hard Seal`. | Запрещена единоличная отправка банковских платежей клиента (`bank.payment.sign_send`), запрещено пакетное подписание по разным ИНН (`SOD-08`), нет права отчуждения `owner_identity_id`. |

> **Налоговая гигиена ст. 86 НК РФ на шлюзе бухфирмы:** отправка налоговой отчётности или документов ЭДО клиента через контур `L0` (`packs/ru/connector`, сжатый парсер МЧД `003` `<= 250 LOC` поверх `quick-xml >= 0.41` + `libxml2` в `aifina-parser-sandbox`) технически блокируется шлюзом, если в активном договоре `cp_partner_engagement.mchd_registry_guid` отсутствует прошедшая 7-шаговую проверку в ЦПРР ФНС (`TTL = 0` для `ACTIVE`) машиночитаемая доверенность **МЧД 003** уполномоченного представителя.

### 3.2 Протокол каскадного отзыва доступа уволенного бухгалтера за `< 1 с` (`INV-PARTNER-REVOKE-1S`)

Когда сотрудник бухфирмы увольняется, обход 500 физических клиентских БД для удаления прав и выданных им делегирований недопустим. Реализован мгновенный двухуровневый механизм инвалидации по эпохе:

```mermaid
sequenceDiagram
    autonumber
    participant HR as "Руководитель бухфирмы L0"
    participant CP as "Control Plane PG 19 (aifina_cp + crates/aifina-partners)"
    participant Pods as "Все узлы crates/aifina-server (PartnerStaffEpochCache)"
    participant WS as "Активные WebSocket / SSE сессии (aifina-api)"
    participant PDP as "crates/aifina-authz Pdp::can() (500 клиентских баз)"

    HR->>CP: "POST /api/v1/partner/staff/{staffId}/revoke-instant"
    CP->>CP: "TX: cp_partner_staff.status = 'TERMINATED' + cp_partner_firm.staff_epoch = E + 1"
    CP-->>Pods: "Push-сигнал инвалидации эпохи E + 1 (гарантированная доставка <= 500 мс)"
    Pods->>WS: "Принудительное закрытие всех WS/SSE и сброс токенов уволенного сотрудника"
    Note over Pods,PDP: "Младший бухгалтер вызывает команду по старому authz_delegation от уволенного куратора"
    PDP->>Pods: "Проверка делеганта from_user_id в локальном PartnerStaffEpochCache (0 SQL к подам!)"
    Pods-->>PDP: "status == TERMINATED -> синхронный Effect::Deny (< 2 мкс, суммарно < 1 с от клика)"
```

1. **Атомарный сдвиг эпохи в `aifina_cp`:** в одной транзакции Control Plane ставится `cp_partner_staff.status = 'TERMINATED'` и увеличивается монотонный счётчик `cp_partner_firm.staff_epoch = staff_epoch + 1`.
2. **Распространение `< 500 мс`:** все реплики `crates/aifina-server` держат в RAM компактный `PartnerStaffEpochCache` с push-подпиской и жёстким потолком свежести `max_staleness = 500 мс`, мгновенно обрывая открытые соединения сотрудника.
3. **Транзитивное гашение делегирований, висящих токенов `agt_confirmation_tokens` и проверка в `TX2`:** при отзыве сотрудника инкремент `staff_epoch` также аннулирует все неисполненные `agt_confirmation_tokens` и первые подписи в `authz_approval`, созданные этим сотрудником, а `PdpCommitAuthorizer` (`crates/aifina-authz`) перепроверяет `staff_epoch` непосредственно внутри `TX2` коммита (прерывая уже открытую транзакцию уволенного оператора). Если уволенный Главбух-куратор ранее выдал внутри 300 клиентских баз временные записи `authz_delegation(from_user_id = curator_id, to_user_id = junior_id)`, движок `crates/aifina-authz` при каждом вызове `Pdp::can()` сверяет статус `from_user_id` в `PartnerStaffEpochCache` и мгновенно блокирует все 300 делегирований за **`< 1 с`** с `0` SQL к подам Data Plane.

### 3.3 Протокол одностороннего 1-клик `Client Handover` (`14d GRACE_FULL_ACCESS`, `INV-PARTNER-HANDOVER`)

Чтобы исключить рыночный антипаттерн «захвата базы в заложники» бухфирмой-плательщиком при конфликтном расставании, неотчуждаемый владелец клиентского аккаунта `L1` (`cp_client_account.owner_identity_id` либо генеральный директор организации по квалифицированному сертификату УКЭП ЕГРЮЛ) обладает безусловным правом одностороннего разрыва (`partner.engagement.handover`):

1. **Мгновенная отсечка аутсорсера и очистка производных мандатов (`< 1 с`):** вызов `POST /api/v1/partner/clients/{clientOrgId}/handover` атомарно переводит `cp_partner_engagement` в статус `TERMINATED`, инкрементирует `engagement_epoch + 1`, **отзывает все выданные сотрудниками бухфирмы мандаты ИИ-автопилота `agt_autonomy_grants` и висящие токены подтверждения `agt_confirmation_tokens`**, создаёт критическое уведомление собственнику **`MCHD_REVOKE_PENDING`** с предзаполненным заявлением на отзыв МЧД бухфирмы в ЦПРР ФНС и блокирует доступ сессий `L0` к ревизиям `FileRevision` клиента в `Vaulter` (`FileCustodyPort` проверяет владение `org_id` на каждом Claim-Check).
2. **Освобождение оптового слота партнёра:** спонсируемый бухфирмой слот `app:accounting` (`funding_mode = 'direct'`) немедленно возвращается в свободный оптовый пул `L0` в `Tariffler`.
3. **Бесшовный переходный период `14d GRACE_FULL_ACCESS`:** для организации клиента автоматически выпускается переходная ревизия `funding_mode = 'self_pay'` со статусом **`GRACE_FULL_ACCESS` (`14 календарных дней полной работы на чтение и запись`)**. В течение этих 14 дней бизнес без единой секунды простоя продолжает выставлять счета, проводить банк, сдавать отчётность, может привязать собственную корпоративную карту в `Billium`, подключить новую бухфирму `L0` или выгрузить полный архив базы со 100% сохранением всей истории проводок и неизменяемого следа `sys_audit_record`.
