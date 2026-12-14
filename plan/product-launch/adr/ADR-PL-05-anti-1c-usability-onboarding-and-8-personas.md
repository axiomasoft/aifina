# ADR-PL-05: Анти-1С Юзабилити, 10 живых Персон, 5-минутный Онбординг и Миграция 1С

> **Статус:** `ACCEPTED` (Синтез `DR-10 + DR-11`, арбитраж консилиума Gemini 4 Neon XHigh + GPT-6.3 Astra xH + Claude Opus 5.5)  
> **Закрывает развилки:** `DF-16`, `DF-17`, `DF-18`, `OQ-02`  
> **Связанные швы:** `DR-07 ↔ DR-08 ↔ DR-10`, `DR-02 ↔ DR-11`, `DR-13 ↔ DR-11`  
> **Целевые вехи:** Слой 1 (`W1-M4`, `W1-M5`) · Слой 2 (`W2-02`, `W2-04`)

---

## 1. Контекст и принятый вердикт

Живой `crates/aifina-studio/src/adapters/persona.rs` маршрутизирует только `2` из `10` существующих в `aifina-authz` ролей (`owner` и `chief_accountant`); `apps/aifina-client/lib/main.dart` хардкодит `orgId`; `MigrationWizardSlot.dart/.tsx` и `AfHitlApprovalDrawer` требуют ручной работы с сырым JSON.

### Принятые решения
1. **Единая система персон — 10 живых `PersonaId` (`DF-16`, Live Code Wins!):**
   - `persona.rs`, `AfPersonaShell`, `OnboardingChecklist` и `sys_onboarding_state` используют строго **10 живых `PersonaId`** из `crates/aifina-authz/src/persona_registry.rs`:
     - **8 бизнес-персон:** `owner`, `cfo`, `chief_accountant`, `primary_accountant`, `bank_treasury_operator`, `hr_payroll`, `warehouse_marketplace` (`direction_scoped: true`), `external_auditor` (`max_grant_days: 90`);
     - **2 админ-роли (`SOD-05`):** `org_admin` (живая плотность `Compact`!), `instance_admin`.
   - **Арбитраж `department_manager` (из `J2.2` и `DR-10`):** не плодить 11-й захардкоженный core-enum — оформляется как конфигурируемая роль «Предприятия» с отображением на поддерживаемую `PersonaId` (`warehouse_marketplace` / `cfo` с `direction_scope` по ЦФО).
   - **Соло-ИП:** сохраняется инвариант `|active_persona| = 1` + 1-клик `Task-Scoped Persona Elevation` (`owner → chief_accountant` с возвратом в кокпит и WORM-аудитом под `chief_accountant`).

2. **Информационная архитектура Анти-1С и Progressive Disclosure (`DF-16`, `DF-18`, `OQ-02`):**
   - **Навигация:** левый `NAV-RAIL` строго **4–7 основных пунктов** (`G+<key>`, + до 2 пользовательских Pinned, абс. макс. `<= 9`). Отраслевые домены `configs/enterprise` и `PubHub` не раздувают `NAV-RAIL` — подключаются через **Domain Switcher** (`Alt+1..8`, скрыт в Базовой) + верхние вкладки (`<= 5`, `depth <= 2`) + `Cmd+K`.
   - **Каскад без пирамид окон:** Master-Detail Split (`66% Canvas : 34% / 360px Inspector`) + Slide-Over Inspector Stack (LRU `<= 8`, `Space` Peek, `Enter` открыть, `Esc` Pop 1 шаг). Абсолютно **0 modal-on-modal** (`max_active_modals <= 1` только для `HumanActorProof` / Hard Close / re-auth).
   - **Ноутбук `1366×768`:** автосворачивание `NAV-RAIL` (`220→56px`) + правый слот строго **`Inspector XOR AI Chat` (`Alt+I ↔ Alt+A`)**, гарантировано `>= 20` строк @ `28px` в `AxDataGrid`.
   - **2-уровневый Progressive Disclosure (единая `UiSchemaV2` без дублирования форм):** **L1 Business Flow** (`<= 8` видимых полей шапки, 0 жаргона Дт/Кт для `owner`) + **L2 Pro & Enterprise Inspector** (4 вкладки: `Учёт`, `Связи`, `Предприятие`, `Файлы и аудит`, `Alt+I`).
   - **Ключевые ERP-паттерны:** бесстрашный WORM-мастер «Исправить документ» (`Shift+R` Было→Станет), человеческий `AfHitlApprovalDrawer` (0 сырого JSON, Split Queue 3 бакета, пересчёт влияния строго в Rust!), `INV-SEM-2` («Итого по доступным вам статьям (неполный итог)» при скрытии `is_sensitive` — запрет показа полного итога рядом с неполным), двойной кеймап (`Linear` + `1C-Classic`: `Ins/F2/F4/F9/Ctrl+Enter`), калькулятор `Alt+C` строго на `BigInt`/Rust (0 IEEE-754 float!).
   - **Формальный UX-гейт `G-01..G-10` в `CatalogGuard`:** `G-01` (<=8 полей L1), `G-02` (<=7 пунктов NAV-RAIL, 0 PubHub в корне), `G-03` (0 modal-on-modal), `G-04` (<=1 Primary CTA), `G-05` (все экраны доступны с клавиатуры), `G-06` (ошибки с действием выхода, не тупик), `G-07` (0 сырого JSON в UI), `G-08` (<=3 кликов до проводки/ОСВ), `G-09` (`>=20` строк @ `1366×768`), `G-10` (`LexicalMap` бан бух-жаргона для `owner` — словарь стоп-слов грузится из `packs/<iso>`!).

3. **5-минутный онбординг, Демо-песочница и миграция из 1С (`DF-17`):**
   - Удаляем захардкоженный `orgId` из `apps/aifina-client/lib/main.dart` → `AppLaunchGate` → **Экран 0** (0 обязательной регистрации/карты/интернета, 4 равноправные ветки):
     1. **«Начать с компанией» (`< 3 мин`):** ИНН (lookup с таймаутом `2,500 ms` + офлайн-фоллбэк, правила ИНН/СНР/порогов РФ строго в `packs/ru/atcp/onboarding_presets.json`, **0 хардкода РФ в ядре!**) → налоги и роль с **обязательным юридическим sign-off** (`tax_confirmed_at`/`tax_confirmed_by`, т.к. данные ФНС отстают на 24–55 дней и не содержат СНР ИП!) → банковская выписка или равноправная кнопка «Пропустить».
     2. **«Перенести базу из 1С»:** замена raw-JSON заглушек `MigrationWizardSlot.dart/.tsx` на 3-шаговый мастер поверх `aifina-migration` (`quick-xml` streaming + `StreamSink` + `CancellationToken` + `mig_3gate_recon` + Акт сверки PDF + откат до первого рабочего документа).
        - **Арбитраж Gate 1 & `000.*` (Opus 5.5 + Astra xH):** сохраняем живую нумерацию Gate 1/2/3 и реальные исключения в `crates/aifina-migration/src/mig_3gate_recon.rs:153-164` (`BRIDGE_ACCOUNT_CODE`, `000.LEGACY_1C`). Запрещаем автоматически считать миграцию успешной при переносе расхождения! В ядре вводится абстрактная роль **`MigrationSuspense`** (маппинг на конкретный счёт плана счетов, напр. `76.*`, живёт строго в **`packs/ru`** — 0 российских номеров счетов в core!), расхождение сохраняется как отдельное проверяемое доказательство с жёстким блокером закрытия периода до полной сверки! На JSON-проводе суммы дельт строго `WireMoney { minor: string, currency }`.
     3. **«Подключиться к команде» (30 с):** LAN Hub / Cloud OIDC → обход настройки компании/налогов → экран приветствия роли + 3-шаговый чеклист сотрудника.
     4. **«Демо-компания» (`< 3 с`, без регистрации):** изолированный `sandbox/demo_gorizont.sqlite3mc` (`packs/ru`, невалидный ИНН `7700000000`, янтарный бейдж `ДЕМО-РЕЖИМ`, водяной знак, блокировка банка/ЭДО/ФНС в Rust, защита `demo_dirty_ops_cnt`, на PG19 — `is_demo = TRUE` отсекается RLS и не расходует квоту лицензий).
   - **Пост-онбординг строго Pull-Only:** 0 автозапускаемых туров/попапов; сворачиваемый `OnboardingChecklist` (закрывается доменными событиями ядра), Actionable Empty States, кнопка `?` (`ContextualHelpCard` на 5 строк + мост в Cloud Knowledge MCP + офлайн `packs/ru/screen_help_offline.json`).

### Отвергнутые альтернативы
- *Две отдельные формы под 1С и под новичков* (двойная поддержка).
- *Выдуманные `PersonaId` (`enterprise_admin`, `sales_manager`, `warehouse_keeper`)* (ломают живой `aifina-authz`).
- *Парковка расхождения 1С на `000.ПЕРЕХОД` с авто-зелёным Gate 1* (нарушает `INV-MIG-3` и скрывает ошибки переноса).
- *Автозапускаемые tooltip-туры Intro.js/Shepherd* (пропускаются 70% пользователей).
- *`UUIDv7` и отсутствие `FORCE RLS` в `sys_onboarding_state`* (нарушение L0 #2 и #4).

---

## 2. Фиксированные контракты

```mermaid
flowchart TB
    START["AppLaunchGate (0 hardcoded orgId)"] --> B1["1. New Company (<3m: INN + Tax Sign-Off + Bank/Skip)"]
    START --> B2["2. Import 1C (3-Step Wizard: .afmig / mig_3gate_recon)"]
    START --> B3["3. Join Team (30s: LAN Hub / OIDC -> Role Welcome)"]
    START --> B4["4. Demo Sandbox (<3s: Isolated demo_gorizont.sqlite3mc)"]
    B1 & B2 & B3 & B4 --> SHELL["AfPersonaShell (10 live PersonaId, NAV 4..7, 1366x768 XOR)"]
    SHELL --> CHECK["Pull-Only Checklist + ? ContextualHelpCard (Cloud/Offline)"]
```

- **Dual-DB DDL `sys_onboarding_state` (исправлено по L0 #2/#4):** `onboarding_id TEXT PRIMARY KEY` (`onb_01J...`), `tenant_id TEXT NOT NULL` (`ten_01J...`), `org_id TEXT` (`org_01J...`), `actor_id TEXT NOT NULL` (`act_01J...`), `persona_id TEXT NOT NULL` (CHECK по 10 живым `PersonaId`), `branch`, `tax_confirmed_at`, `tax_confirmed_by`, `egrul_enrichment_pending`, `demo_dirty_ops_cnt`, `demo_archived_at`, `checklist_state ('expanded'|'collapsed'|'dismissed')`, `sync_class = 'LOCAL_ONLY'` + PG19 Paired **`FORCE RLS` на `axioma.tenant_id`**.
- **Контракт `packs/ru/atcp/onboarding_presets.json`:** содержит все налоговые режимы РФ, пороги, правила валидации ИНН и `LexicalMap` стоп-слова (0 страновых констант в Rust-ядре).

---

## 3. Критичные edge cases (детерминированные решения)
1. **Первый запуск Desktop полностью офлайн:** таймаут lookup `2,500 ms` → локальная проверка КС из `packs/ru`, флаг `egrul_enrichment_pending = 1`, локальный демо-снапшот и `screen_help_offline.json`; при появлении сети дозаполняет только пустые поля.
2. **Расхождение миграции 1С (напр. `14 320,50 ₽`):** запрещено молча гасить Gate 1; разница фиксируется в доказательстве расхождения на абстрактной роли `MigrationSuspense` (маппинг в `packs/ru`) с блокером закрытия периода до разбора.
3. **Обрыв сети на 50-строчной форме или истечение OIDC 401 (WCAG 2.2.5):** черновик сохраняется через Rust `aifina-store-sqlite` (Desktop) или зашифрованный IndexedDB (Web) с `Idempotency-Key`; при `401` маршрут не сбрасывается — 1 модалка re-auth возвращает фокус в ту же ячейку без авто-отправки.
4. **Попытка новичка удалить проведённый документ закрытого квартала (`G-06`):** вместо тупика «Запрещено» — понятный экран с 2 кнопками («Оформить исправление в текущем периоде» / «Запрос Главбуху»).
5. **Ввод реальных документов в Демо-песочнице:** при `demo_dirty_ops_cnt >= 3` диалог выхода предлагает перенести только созданных пользователем контрагентов и черновики с подменой продавца.

---

## 4. Разделение Слой 1 (Волна 1 MVP) vs Слой 2 (Волна 2)

| Слой 1 — Волна 1 MVP (`W1-M4`, `W1-M5`) | Слой 2 — Волна 2 (`W2-02`, `W2-04`, детализируется после W1) | Шов, удерживаемый открытым в W1 |
|---|---|---|
| `persona.rs` все 10 живых `PersonaId` + роль-маппинг для `department_manager`; `AfPersonaShell` (NAV 4..7, `1366×768` XOR); `CatalogGuard` `G-01..G-10`; L1/L2 Progressive Disclosure; WORM-мастер `Shift+R`; человеческий HITL | Глубокие экраны всех вторичных персон (`hr_payroll`, `external_auditor`, `warehouse_marketplace`), СКД 2.0 Pro-конструктор (Ступень 3), Мульти-клиентский радар 500 фирм, все варианты Accounting Inbox & Rules Center | `PersonaNavSpec`, `disclosure_level: L1|L2`, `lexical_key`, `INV-SEM-2` метаданные |
| `AppLaunchGate` (0 hardcoded `orgId`), 4 ветки онбординга, `packs/ru/atcp/onboarding_presets.json`, Демо «Горизонт», базовый 3-шаговый мастер 1С (потоковый импорт + Gate 1/2/3 + базовые расхождения), Pull-Only чеклист + `?` | Разбор всех 10 классов аномалий 1С, пакетная миграция 50+ баз, дельта-довыгрузка, перенос 1С:ЗУП 3.1, 6 отраслевых демо-снапшотов, региональные ставки по ОКТМО, когортная аналитика воронки | `sys_onboarding_state` (ULID + RLS), `MigrationSuspense` роль в ядре, `packs/ru/screen_help_offline.json` |

---

## 5. `[UNKNOWN / NEEDS EMPIRICAL TEST]` (1-часовые PoC)
1. **Коридорный тест `UX-T1..T5` (5 бухгалтеров + 5 ИП на `aifina_ui_gallery`):** проверить понятность WORM `Shift+R`, `Inspector XOR AI Chat` на `1366×768`, бейдж `ДЕМО-РЕЖИМ` и Ветку 1 (`<= 180 с`) перед заморозкой `W1-M4`.
2. **Потоковый бенчмарк `quick-xml` + `SQLite3MC` на 2 GiB дампе 1С:БП 3.0 (`W2-04` / финал `W1-M4`):** подтвердить `30–60 MiB/s` и отмену `<= 250 ms`.
