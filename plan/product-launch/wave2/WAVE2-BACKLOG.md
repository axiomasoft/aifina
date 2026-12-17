# Волна 2 · требования к девяти блокам продукта

[Очередь W2 и проверка входов из W1](INDEX.md) связывает каждое требование с работами и приёмкой. Для реализации использовать карточки из таблицы и подтвердить W1-M8c. Ниже сохранены исходные цели, варианты поставки, крайние случаи и ориентиры нагрузки. Для внешних тарифов, выплат и цен нужны решения владельца из [реестра](../owner-decisions.v1.json).

---

## Сводная карта 9 блоков Слоя 2

| Блок | Название | Источники (DR + ADR) | Контракты и целевые расширения (состояние см. в карточке) |
|---|---|---|---|
| [**W2-01**](W2-01.md) | Промышленное лицензирование 1С-масштаба, HA LAN Hub, HSM и B2B2C Бухфирма | `DR-01`, `DR-02`, `ADR-PL-01` | `HwProbePort`, `TlsTrustMode`, `slot_class`/`priority_tier`, `slotFundingSource`, `orgPaidThroughOverride`, `revrec_policy`, `peakConcurrentSeats30d` |
| [**W2-02**](W2-02.md) | Полнота «AiFina Предприятие», JS/TS WASM-тир, `promote/*`, `Shadow-Canary` и No-Code Studio | `DR-03`, `DR-04`, `ADR-PL-02` | `AxiomaIrBundle`, `PluginRuntime` trait, `storage_tier`, `Capability Registry`, `workflow_ref`, `costing_dirty_from_month`, `ext_quarantine_backlog` |
| [**W2-03**](W2-03.md) | Полная кросс-языковая унификация `paritone` v2 и Rust Write `Tariffler` / `ControLLM` | `DR-05`, `DR-06`, `ADR-PL-03` | `owner_runtime` + `GRANT`, `dialects[]`, `spec/v1/behavior/`, `Verify Raw Bytes`, `Idempotency-Key` + двойная подпись `v2=` |
| [**W2-04**](W2-04.md) | Мобильный iOS/Android кокпит, Windows Impeller Vulkan/Mica, Боевой Web УКЭП (MV3/LNA), SEP-1865 L3 и Полная миграция 1С | `DR-07..11`, `ADR-PL-04`, `ADR-PL-05` | `aifina_ui` (`naked_ui` изолирован + `AfLayoutClass`), `@themeply/flutter` (6 protected), `SigningBridgePort`, `AfWebViewSlot` (`UiLevel`), `MigrationSuspense` |
| [**W2-05**](W2-05.md) | Полный Hybrid Cloud ↔ Desktop Sync по реестру таблиц (`SQLite3MC ↔ PG19`) | `plan/deep-research-pass2/synthesized/02-cloud-desktop-sync.md` | `sync_class`, `row_version`, `PrefixedUlid` (0 AUTOINCREMENT), `CommandBus`, `axioma_ref_tombstone` |
| [**W2-06**](W2-06.md) | Air-Gap Local AI (`Qwen3.5`), Стриминг-PII, `agenthub` OCR, 5 автономных агентов и `Loqum` | `DR-12`, `DR-13`, `ADR-PL-06` | `PrivacyTier`, `LocalAiTransport`, `IngestPort`, `stt_ms`, схема 16 тулов и `UiDirectiveV1`, `Provenance` в PEP |
| [**W2-07**](W2-07.md) | Коммерческий `PubHub` MoR (`0% / 15%`), Smart Dual-Track, НПД-шлюз и Партнёрка-франчайзи | `DR-16`, `ADR-PL-07` | `PubHub` `deliveries`/`install_receipts`, журнал оснований 289-ФЗ, `reghub_capability_tokens`, `billium-rust` |
| [**W2-08**](W2-08.md) | Масштабирование `portal-kit` на `FlexCRM` (`flex1.ru`), `AiResto`, Filament 5 и White-Label | `DR-14`, `02-FLEXCRM-ADOPTION-SUMMARY.md`, `ADR-PL-07` | `ProductPortalProfile` SPI, `ZeroLaravelGate` (`composer.lock`), `S21`, `<aifina-deal-invoices>`, `prt_consent_artifacts` |
| [**W2-09**](W2-09.md) | 2-ярусное Облако (Shared Pod 600 SMB + Odyssey + `OnlineOrgMover`), Multi-Node, Forgejo и Astra ГОСТ | `DR-15`, `DR-17`, `ADR-PL-07`, `ADR-PL-08` | `org_placement` + `placement_epoch`, `SET LOCAL` lint, `prt_hosts`, `prt_domains`, 2 BuildKit секрета, `MANAGED_DEB`, `release-compatibility.json` |

---

## Подробное ТЗ по каждому блоку Слоя 2 (что именно делать и как)

<a id="w2-01"></a>

### [W2-01](W2-01.md) — Промышленное лицензирование 1С-масштаба, HA LAN Hub, HSM и B2B2C Бухфирма
- **B2B2C «AiFina Бухфирма» (`PartnerWholesalePool`):** оптовый пул L0/L1 (`4 900 ₽/мес` база + ступени 11–50 / 51–200 / 201+ орг), автоактивация системного override **`PartnerDefaultBridge`** на 14 календарных дней за 0 ₽ при дефолте бухфирмы L0 (сохраняет оплаченные `L1_SELFPAY` слоты!), консоль партнёра L0 и «Радар 500 клиентов», массовый биллинг L0+L1, партнёрские комиссии строго от `NET_NEW_MONEY`.
- **Учёт и налоги 2027 (ФСБУ 9/2025 + ст. 149 НК):** автовыгрузка проводок признания выручки (`POINT_IN_TIME`, `OVER_TIME_DAILY`, `CONSUMPTION_BURNDOWN`, `CONTRA_REVENUE`, SSP-аллокация), правовое заключение по переменным AI-токенам, роли `Light User`, 1-клик UI-мастер **`ModeMigration` Коробка ↔ Облако** с 72-часовым окном «одна запись — одно чтение» и автосверкой ОСВ, Postpaid/True-Up по `peakConcurrentSeats30d`.
- **Корпоративная защита и HA для LAN (50–500+ мест):**
  - **Hot-Standby LAN Hub:** PG19 streaming replication + `WAIT FOR LSN` + авто-failover пула лизов и переключение Flutter-клиентов по списку эндпоинтов.
  - **`axioma-hw-probe` (`<=250 LOC`):** Windows `\\.\VmGenerationCounter` (`IOCTL_VMGENCOUNTER_READ`), Linux 7.0+ `/dev/vmclock0` (`vm_generation_counter`, игнорируя `disruption_marker` чтобы не ломать vMotion), суточный Non-Orderly **`TPM 2.0 NV Counter`** (4.4% ресурса за 10 лет, проверка цепочки EK CA для отличия `swtpm`) + Apple SEP.
  - **100% Air-Gap Enterprise:** аппаратные **USB-токены PKCS#11** (Рутокен / JaCarta / HSM — закрытие криптографического предела ВМ-клонов в Air-Gap) + опциональная постквантовая ко-подпись **`ML-DSA-65`** (RFC 9881) + перенос `HubIdentityKey` внутрь HSM без переспаривания клиентов.
  - **Web-браузер в LAN:** паттерн **`*.plex.direct`** (`<hubid>.lan.aifina.ru` A-запись → RFC 1918 + публичный TLS через ACME DNS-01 с фоллбэком для роутеров с DNS-rebinding защитой) вместо установки Root CA в ОС/Firefox/iOS.
  - **Расширенные режимы мест:** `KioskPos` (`idle_reclaim_sec = 0`, исключён из LRU), приоритетное резервирование/вытеснение (`reserved_priority_seats`, `priority_tier >= 100`), `WTS_REMOTE_DISCONNECT` автосброс через 300с на Windows RDSH/Citrix, `BorrowSeat` (офлайн-роуминг), партиционирование `lic_seat_audit_log` по месяцам.

<a id="w2-02"></a>

### [W2-02](W2-02.md) — Полнота «AiFina Предприятие», JS/TS WASM-тир, `promote/*`, `Shadow-Canary` и No-Code Studio
- **Полный функционал `configs/enterprise`:**
  - `ent_price_list` + битемпоральный `InfoRegisterDef` `ent_reg_item_price` + `ent_price_set` + CEL-матрицы скидок;
  - Бюджетирование и Казначейство (`ent_payment_req`, `ent_budget_doc`, `ent_acc_budget_exec`, платёжный календарь, жёсткий лимитный контроль, БДР/БДДС, аллокации накладных);
  - Полноценный BPM DAG-движок **`WorkflowDef`** (параллельные ветки, SLA-эскалации), версионирование допсоглашений договоров, пени/SLA, заказ поставщику + MRP-лайт, полноценный ПВХ (`CharacteristicTypeDef`);
  - Подключение `optional_capabilities` к `configs/holding`, `configs/construction`, `configs/marketplaces`.
- **3-фазный онлайн-промоушен `promote/*` (`cst_record → plg_<short>_<uid8>`):** авто-триггер при `>= 100k` строк или `p95 > 50 ms`: Expand+DualWrite → Version-Guarded Backfill (`ON CONFLICT ... WHERE row_version < excluded.row_version`) → 1% Shadow-Read → Cutover → очистка + безопасный `REPACK (CONCURRENTLY)` (проверка `pg_stat_activity` + диск `>= 2.2x`).
- **Clean Core Automation:** автоматический **`Shadow-Canary`** (прогон golden-фикстур при обновлении `Core vN → vN+1` и `.atcp` с `breaking_assumptions[]`), UI-оркестратор `aifina ext reconcile`, публичный каталог контрактов C0/C1/C2.
- **JS/TS WASM-тир (после отдельного ADR):** выбор между `Javy + stdio-адаптер` vs `jco componentize` (StarlingMonkey, WIT-native); проверка float-ban на ABI хоста (строковые деньги, `BigInt`, детерминированные стабы `Date.now`/`Math.random`); изолированная серверная пересборка внутри `aifina-parser-sandbox` (`--network=none`, вендорный allowlist, отключённые `tsconfig` `extends`/`plugins`, SBOM CycloneDX).
- **Studio & DX масштаб:** визуальный drag-and-drop редактор `aifina-studio` поверх `UiSchemaV2`, `AgentBench-Full` (24 задачи всего, 16 новых `AB-09..24` + Eval Flywheel), `aifina repro export --scrub-pii` (правила из `packs/<iso>`), OEM `UniFFI` / `Kiota`, WASI 0.3, TUI-профайлер Fuel/RAM, двухуровневая сертификация `Auto-Verified` / `Accounting-Audited`.

<a id="w2-03"></a>

### [W2-03](W2-03.md) — Полная кросс-языковая унификация `paritone` v2 и Rust Write `Tariffler` / `ControLLM`
- **Полноценный двуязычный `Tariffler` (Rust Write SDK / Quota Lease Engine):** реализация Rust Write SDK поверх единого `paritone-migrations.v1` и `spec/v1/behavior/` для автономных Rust-инсталляций (без PHP-портала) и нагрузок `> 500 write ops/s` / `p99 < 15 ms`; контролируемая передача владения `owner_runtime` через строку `ax_writer_epoch` (`SELECT ... FOR UPDATE` + триггер `current_setting('axioma.writer_epoch', true)`); PG19 behavioral conformance suite (`Wire + Schema + Behavior parity`).
- **Эволюция `paritone` v2:**
  - Физическое выделение `axioma-paritone` (с опциональными Cargo-фичами `sqlx`/`rusqlite` внутри него, выключенными в `aifina-ports` — решает Rust orphan rule!) после заморозки golden-хэшей;
  - Расширение векторов до `665+` + ночной дифференциальный `proptest` фаззинг (10 000 входов через PHP+Rust адаптеры) + N-1 `diff-n1` CI-матрица;
  - 7-й примитив `OutboxEventEnvelope` (CloudEvents 1.0.2 + Standard Webhooks v1a), `IdempotencyRecoveryClient` + `ax_idempotency_keys` middleware, `axiomasoft/paritone-laravel`, UDS-транспорт PHP 8.5+ (`curl_share_init_persistent([CURL_LOCK_DATA_CONNECT])`);
  - Универсальный SQLite 12-step rebuild runner (в Rust), полный `non_tx_split` SQL-лексер + автоматический сброс `INVALID` индексов `CONCURRENTLY`, 4-уровневый детектор Odyssey/PgBouncer, кастомные правила `squawk-syntax` (`axioma-require-force-rls`, `axioma-secdef-search-path`, `axioma-owned-prefix`, `axioma-no-btree-gist-inet`).
- **Выравнивание остальных 4 пакетов:**
  - `Billium`: выделение pure-PHP `axiomasoft/billium-client-php` (0 Laravel, UDS) для `FlexCRM`, перевод startup-мигратора на `axioma-paritone-migrate`, реорганизация подпакетов (с таблицей `legacy_version → new_version`, только при необходимости);
  - `ControLLM`: запуск горячего Rust-демона **`controllm-proxy-rust`** (Паттерн 1, OpenAPI 3.2 SSE) при триггере `> 20` параллельных SSE-стримов / PHP 8.6 ZTS `CLOCK_BOOTTIME` / Air-Gap Local AI;
  - `Tenant` & `AzGuard`: перевод миграций `azguard` (`pg19/` + `sqlite354/`), `tenant` и `controllm` на `paritone-migrations.v1`; оптимистичная блокировка `tenant_binding.binding_version` между `tenant-postgres` и `OnlineOrgMover`; при триггере SoD/`HumanActorProof` в PHP-порталах — UDS PDP `axioma-authz` (`/authz/batch-explain`); подключение `agentools` (+ Dart-адаптер) к `paritone-conformance`.

<a id="w2-04"></a>

### [W2-04](W2-04.md) — Мобильный iOS/Android кокпит, Windows Vulkan/Mica, Боевой Web УКЭП, SEP-1865 L3 и Полная миграция 1С
- **Развитие Flutter Atelier (`DR-07` Wave 2):** активация мобильных режимов `AfLayoutClass.compact` (`390×844` iOS 27 / Android 16) и `medium` (`640–1023dp`) с `MediaQueryData.displayCornerRadii`, `AfBottomSheet`, `AfBottomNavBar`, swipe-действиями, `AfTapTarget` (44×44dp), ось `contrast: high` (WCAG AAA / APCA) в `@themeply/flutter` + CI-дифф паритета Dart vs Vue CSS, миграция Windows на Impeller Vulkan (после закрытия `#183495`/`#191860`), опц. Win32 Mica для titlebar, живой White-Label предпросмотр для партнёров-бухфирм, RTL golden-матрица (арабский).
- **Мобильный клиент Flutter (iOS / Android `390×844`):** кокпит собственника, согласование платежей с FaceID/TouchID, сканирование первички камерой, голосовой ввод `Loqum`, адаптация NAV-RAIL в bottom navigation & sheets.
- **Боевой Web УКЭП с обходом Chrome 2026 LNA (`OQ-03`):**
  - MV3-расширение `AiFina Signing Bridge` (content-script `MessagePort`, CWS + Edge + AMO + корпоративный CRX/XPI) + симметричный 512 KiB чанкинг + `aifina-nm-proxy` → `aifina-launcher`;
  - LNA fallback `http://127.0.0.1:<port>` (`targetAddressSpace: 'loopback'`, проверка только `'loopback-network'` в `try/catch`, запрет `'local-network-access'`);
  - ОС-окно WYSIWYS (независимый ре-парсинг суммы/ИНН/ГОСТ-хеша + 4-значный SAS) + Flutter FFI/PKCS#11 (`КриптоПро CSP 5.0 R3`, `Рутокен ЭЦП 3.0`, `ViPNet`, МЧД `EMCHD_1`), выпуск `CAdES-BES` на клиенте → централизованный серверный апгрейд `CAdES-X Long Type 1` / `CAdES-A v3` (TSP/OCSP).
- **UI-плагины Уровень 3 (SEP-1865 `af-app-bridge v1.1`):**
  - Web: выделенный registrable domain **`*.aifinausercontent.ru`** + `Document-Isolation-Policy: isolate-and-credentialless` + `Origin-Agent-Cluster: ?1` + double-iframe (`sandbox="allow-scripts"` без `allow-same-origin`) + `MessageChannel` (защита от IEEE S&P 2026);
  - Flutter: `AfWebViewPoolManager` (`max_live=2..3`, `LeaseToken`, `CoreWebView2Environment` + `TrySuspendAsync` + Windows `OverlayOcclusionGuard` против HWND Z-order, macOS `WKWebsiteDataStore.nonPersistent` + weak-прокси + `removeData`, Linux WPE WebKit 2.54.3+ memory pressure), 76 `McpUiStyleVariableKey` + sRGB gamut mapping + `@aifina/ext-ui-css <= 8 KiB`, 6-сек `ping` watchdog, WCAG 2.1.2 клавиатурные стражи.
- **Глубокий ERP UX и масштаб миграции 1С:**
  - Полный 8-узловой Slide-Over Inspector Stack + граф связей `Alt+G`, Accounting Inbox Zero + Rules Center, многоячеечный калькулятор `Alt+C` с лентой, СКД 2.0 Ступень 3 (drag-and-drop Pro-конструктор), глубокие экраны всех 10 персон, Мульти-клиентский радар 500 фирм;
  - Мастер 1С: автоматический разбор всех 10 классов аномалий (`ANOM_01..ANOM_10`, вкл. переходящие авансы `20/120 → 22/122` по дате основания), пакетная миграция 50+ баз, дельта-довыгрузка, перенос 1С:ЗУП 3.1, 6 отраслевых демо-снапшотов, региональные ставки УСН по ОКТМО.

<a id="w2-05"></a>

### [W2-05](W2-05.md) — Полный Hybrid Cloud ↔ Desktop Sync по реестру таблиц (`SQLite3MC ↔ PG19`)
- Реализация 2-зонной двусторонней синхронизации по ранее синтезированному плану [`plan/deep-research-pass2/synthesized/02-cloud-desktop-sync.md`](../../deep-research-pass2/synthesized/02-cloud-desktop-sync.md): Command Outbox + пер-тенантный Delta-Pull, оффлайн-проведение `PROVISIONAL → SEALED`, UI разрешения конфликтов, быстрый Initial Sync, шифрованная синхронизация `actor_private_sync` для `ai_chat_*`.

<a id="w2-06"></a>

### [W2-06](W2-06.md) — Air-Gap Local AI (`Qwen3.5`), Стриминг-PII, `agenthub` OCR, 5 автономных агентов и `Loqum`
- **Air-Gap Local AI (`addon:local_ai_airgap`, `TIER_A_AIRGAP`):** локальный демон `aifina-airgap-ai` на `/run/aifina/llm.sock` (Qwen3.5 4B/9B/35B-A3B Apache 2.0 + Qwen3-Embedding), `AxiomaOfflineLeaseToken` (грейс 7д), локальные `.atcp` (`KnowKit`) с дешифровкой `DEK_rag` по Шамиру 3/5.
- **Облачный стек ИИ и комплаенс:** полный `aifina-cloud-mcp` (3 тула `knowledge.*`, Tantivy + Qdrant SQ + RRF `< 80 ms`, Valkey кэш), failover Yandex ↔ Cloud.ru + opt-in `TIER_C_FOREIGN_ZDR_SCRUBBED` (без ПДн/ИП без ст. 12), стриминговый 24B `Stream Unscrubber` + морфология падежей, калибровка `alpha_bps` (ночная сверка без доначислений), лимиты расходов на юзера/команду.
- **Безопасный OCR через `agenthub-ingest` (`IngestPort`):** Pre-Ingestion Gate (лимиты `<=25 MB`, ZIP/XXE/XFA/symlink фильтр) + единая модель песочницы (**Cloud Docker**: in-process Landlock + seccomp `--network=none`; **Linux Desktop**: `aifina-bwrap-shim` + AppArmor; **Win/macOS**: AppContainer / App Sandbox) + Hidden-Text Diff Guard + Q-LLM (`tools: []`) + `SETTLE(actual_ocr_pages)`.
- **Автономность и MCP-экосистема:** покрытие всех 16 схем обработчиками `aifina-app-mcp` + `LegacyToolBridge`, 8 `UiDirectiveV1`, SEP-1865 `ui://` виджеты для внешних хостов (Claude Desktop / ChatGPT), 5 автономных фоновых агентов (9-гейтовый автопилот выписок, Ревизор `MC-01..MC-36`, What-If CFO, KnowKit RAG, Радар 54.1) с дневными суб-лимитами `CreditLeaseToken`, голосовой ввод `Loqum` (`stt_ms`).

<a id="w2-07"></a>

### [W2-07](W2-07.md) — Коммерческий `PubHub` MoR (`0% / 15%`), Smart Dual-Track, НПД-шлюз и Партнёрка-франчайзи
- **Выделение `axioma-mor-core` (`i64`, `RoundingMode::HalfUp`, 0 float)** и перенос 7 коммерческих таблиц из `aifina-reghub` в `PubHub` + `billium-rust` (сохранение в `aifina-reghub` 3+1 таблиц и отдельного журнала доставки `reghub_delivery`: `reghub_org_installation`, `plg_module_epoch`, `work_step_log`, `reghub_capability_tokens`).
- **Поток 1 (продажи PubHub, 0% до 1 млн ₽ / 15% свыше, порог агрегируется по `legal_beneficiary_group_id` + KYC):** **Smart Dual-Track** — Сублицензия MoR (ст. 1238 ГК РФ, 0% НДС для реестрового ПО и B2B НДС-вендоров) + Агентский договор (гл. 52 ГК РФ, ФФД 1.2 теги `1222=6`, `1225`, `1226`, `1199` для внереестровых модулей не-НДС вендоров); пасс-тру эквайринга (2.44%) в 0% тире; LIFO-откат слоёв при частичном/полном возврате; holdback T+30 (10%) + выплата T+14; `NpdReceiptHoldbackReconciler` (шлюз ФНС НПД, 45% holdback при аннулировании чека за 5 мин).
- **Поток 2 (партнёрка/франчайзи):** `billium_partner_attribution` (окно 90д, антифрод самореферала), **программный запрет НПД в агентской рефералке** (пп. 5 п. 2 ст. 4 422-ФЗ — только ООО/ИП; для НПД отдельный рекламный договор гл. 39 ГК + ЕРИР), соответствие реестру ПЦП (289-ФЗ / ст. 14.69 КоАП РФ).

<a id="w2-08"></a>

### [W2-08](W2-08.md) — Масштабирование `portal-kit` на `FlexCRM`, `AiResto`, Filament 5 и White-Label
- До коммерческого пилота проверить профиль AiFina, согласовать цену B3 и выбор промышленного PSP по B5. До этого использовать Test PSP.
- Подключение **`FlexCRM` (`flex1.ru`)**: реализация `FlexCrmProfile` (`acc_<16hex>`) + `flexcrm/central-bridge` (`WireKernel`/`IntentWorker`) поверх `portal-kit-core` + `portal-kit-oidc` (0 Laravel!) + `billium-client-php` + `PubHub` канал `flexcrm` + встраивание `<aifina-deal-invoices>` и `aifina.federation.*` в карточку сделки FlexCRM.
- Сборка портала **`AiResto`** (`AiRestoProfile`, `DeliveryMode::VenueFleet`, per-venue POS лицензии, кросс-бандл с AiFina).
- **Filament 5** внутренняя админка оператора в `portal-kit-laravel`, `WebAuthn`/Passkeys (`web-auth/webauthn-lib`), OpenID **SSF 1.0 / CAEP 1.0** push-отзыв, кросс-продуктовый App Switcher, White-Label порталы бухфирм (`SupportsWhiteLabelPortal`), опциональный навигационный хаб `my.axioma.ru` (без слияния БД ПДн!).

<a id="w2-09"></a>

### [W2-09](W2-09.md) — 2-ярусное Облако (Shared Pod 600 SMB + Odyssey + `OnlineOrgMover`), Multi-Node, Forgejo и Astra ГОСТ
- **Промышленный 2-ярусный гибрид на 64 GiB сервере (~69–91 ₽/SMB/мес):**
  - Ярус 1 `shared_pod`: `aifina_shared_pod_01` (PG19 Paired `FORCE RLS`, `shared_buffers=16GB`, 6 реплик `aifina-server` с изоляцией сбойных орг при старте, `Wasmtime` `PoolingAllocationConfig`, `PerOrgTokenBucket`) + **Yandex Odyssey `1.5.2+`** с 2 пулами (OLTP `pool_size=36`, СКД-отчёты `pool_size=4`, `temp_file_limit='256MB'`, `REVOKE TEMP FROM PUBLIC`);
  - Ярус 2 `dedicated_stack`: пре-прогретый пул `prt_db_pool` (`STRATEGY=WAL_LOG`, выдача `<5ms` через `SKIP LOCKED` + `ALTER DATABASE RENAME`);
  - 4-секундная миграция Ярус 1 ↔ Ярус 2 через **`OnlineOrgMover`** (PG19 динамический `effective_wal_level=logical`) + единый edge-роутер за Caddy (без reload Caddy на каждую организацию!) + On-Demand TLS кастомных доменов (`tls-ask` in-memory HashSet).
- **Multi-Node & Observability:** масштабирование на `2..N` узлов по `prt_hosts` + kernel WireGuard + HA Caddy cert storage (Redis/S3) + автозаказ узлов + отдельный VPS для VictoriaMetrics/Alertmanager/GlitchTip + вынос клиентских инстансов на `*.aifina.cloud` + `backup-standby=y`.
- **Суверенная дистрибуция и Enterprise ОС:** self-hosted **Forgejo `>= 16.0.4`** (Cargo sparse + Composer + npm + OCI) + `cargo vendor --locked` Air-Gap bundles; **`WiX v5.0.2 .msi`** (GPO + Office LAN Hub инсталлятор с встроенным TUF-зеркалом `/tuf/*` и HTTP 426); **Astra Linux SE 1.7/1.8** ГОСТ `bsign -s -E` в CI + `.rpm` (RED OS / ALT); **macOS App Sandbox Helper** (замена deprecated `sandbox-exec` на macOS 27+) и отказ от `x86_64`; боевые HSM-ключи подписи `.atcp`/`.axlic`; [переход Wasmtime на 48.x LTS](../../decisions/ADR-wasmtime-lts-transition.md); закрытие оставшихся `DEV-HARDENED` пунктов `PASS2-EXECUTION-QUEUE.md`.
