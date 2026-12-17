# Мастер-план: AiFina до рабочей версии, Облачный портал, «Предприятие» и Экосистема Axioma (2 слоя)

> **Дата финализации Этапа 2:** 2026-12-14 (полный синтез всех **17 отчётов Deep Research `DR-01..17`** включая `DR-07` Flutter UI & `Themeply` + консилиум **Gemini 4 Neon XHigh + GPT-6.3 Astra xH + Claude Opus 5.5 High** + боевой конвейер исполнения Волны 1 по 5 ретроспективам PASS-2).  
> **Визуальный атлас, диаграммы, карта пакетов и полная выжимка консилиума:** [`07-CONSILIUM-SYNTHESIS-AND-ECOSYSTEM-MAP.md`](07-CONSILIUM-SYNTHESIS-AND-ECOSYSTEM-MAP.md)  
> **Все 8 нормативных ADR:** [`adr/ADR-PL-01..08`](adr/) · **Слой 1 (исполнимые вехи):** [`wave1/INDEX.md`](wave1/INDEX.md) · **Слой 2** [Очередь и карточки](wave2/INDEX.md) · [`wave2/WAVE2-BACKLOG.md`](wave2/WAVE2-BACKLOG.md)

---

## 1. Железный закон двух слоёв

1. **Слой 1 — Лёгкий сквозной рабочий MVP (`wave1/W1-M1..W1-M8`):**
   - Цель — быстро собрать весь программный комплекс (Портал + Биллинг + LAN Hub + Desktop Flutter + Web Vue 3.5 + Предприятие + Встроенный ИИ-агент + MVP PubHub), **протестировать и утвердить все живые контракты** на 5 эталонных маршрутах **`J1..J5`** (включая 5 отказов потери ответа после фиксации и PITR-восстановление) и **вскрыть все реальные сложности до глубокой детализации**.
   - Строго **8 компактных вех** в 3-трековом параллельном графе (`W1-M1` → `[M2→M3 | M4→M5 | M6]` → `M7` → `M8`) с ранними контрольными точками после `M3`, `M5`, `M6`.
   - Заложены **все 12 несущих швов** (Identity, Authority, Events, Money, License, Schema Evolution, Offline, Execution, Migration, Plugins, AI, Recovery), чтобы в Слое 2 ничего не переписывать.
2. **Слой 2 — [Очередь W2-01…W2-09](wave2/INDEX.md):**
   - Подробно фиксирует **ЧТО и КАК** нужно достроить (все P1/P2 кейсы, слепые зоны, масштабирование до 600 SMB на 1 сервере, полный Rust Write `Tariffler`, JS/TS WASM-тир, мобильный клиент, боевой Web УКЭП MV3/LNA, SEP-1865 L3, Air-Gap AI + OCR, платный MoR `PubHub`, подключение `FlexCRM` и `AiResto`), чтобы не потерять ни одной мысли.
   - Перед реализацией подтвердить W1-M8c по J1–J5 и проверить зависимости выбранного среза.
3. **Заморозка `~/projects/flexcrm`:** до зелёного `W1-M8` ровно **0 коммитов** в `flexcrm`; все переносимые контракты фиксируются в [`02-FLEXCRM-ADOPTION-SUMMARY.md`](02-FLEXCRM-ADOPTION-SUMMARY.md).

---

## 2. Итоговые архитектурные решения (`ADR-PL-01 .. ADR-PL-08`)

| ADR | Область | Ключевой вердикт Этапа 2 (с учётом Консилиума) |
|---|---|---|
| [`ADR-PL-01`](adr/ADR-PL-01-licensing-1c-tariffs-and-lan-seats.md) | Тарифы 1С, `C-01`, LAN Seats & Анти-клонирование | 30д Триал + вечная Демо; 4 редакции (0 СЛК, 0 лимитов CPU); 3-шаговый `QuoteSnapshot` в `billium-rust`; `SeatLeasePort` в `CommandBus` (`count(write_admitted) <= cap`, `TTL 150s / hb 35±5s`, `MatchedPath` bypass); автономный LAN Hub (Portable PG19 под `NT SERVICE\AiFinaHubPg` + SPKI-пиннинг `HubTlsBinding` + идемпотентный Ratchet `RATCHET_REWIND` vs `FORK_CLONE_DETECTED`) |
| [`ADR-PL-02`](adr/ADR-PL-02-enterprise-config-and-vibe-sdk.md) | «AiFina Предприятие» и AI/Vibe SDK | 4-слойная граница + Hub-and-Spoke `configs/enterprise` (живой IR `axioma.ir.bundle.v2`, `csg_`, удаление `catering/posting.rs`); единый WIT ABI `aifina:docs/doc-posting-hook@1.0.0` (W1: YAML+CEL + Rust `wasm32-wasip2`; W2: JS/TS ADR `Javy` vs `jco`); SQLite `SQLITE_DENY` + non-DETERMINISTIC UDF; однопроцессный `aifina dev <5с`, `SKILL.md`, 0 mutation testing |
| [`ADR-PL-03`](adr/ADR-PL-03-paritone-php-rust-standard.md) | `axiomasoft/paritone` и двуязычный `Tariffler` | Новый Layer-0 мета-пакет (0 Laravel, `forbid(unsafe_code)`): `identifier-registry.v1` (`ten_` vs `acc_`!), `paritone-migrations.v1` (`schema_namespace` в PK, единая SQL `ax_schema_fingerprint()` на `pg_get_functiondef()`, PHP PG19-only / Rust PG19+SQLite3MC), 3-уровневый conformance (`Wire+Schema+Behavior`); двуязычный **`Tariffler`** (W1 PHP Write + Rust Read/Verify + behavioral parity → W2 Rust Write SDK через `owner_runtime`/`GRANT`/`ax_writer_epoch`); **`billium-rust` в режиме `legacy_adopt`** (43 SQL не ломаются!) |
| [`ADR-PL-04`](adr/ADR-PL-04-flutter-atelier-design-system-vue-and-ui-plugins.md) | Flutter 3.50.3 `aifina_ui` (`DR-07`), `@themeply/flutter`, Vue 3.5, `AxDataGrid`, UI-плагины | Формальный ADR-оверрайд `apps/aifina-web`: React 19 → **Vue 3.5 + Nuxt UI v4 + `Themeply`** + Vanilla TS `<aifina-deal-invoices> <= 25 KiB`; Flutter `>=3.50.3` `WidgetsApp.router` + инкапсулированный `naked_ui: ^1.5.0` + `aifina_ui` (`0%` `material_ui`) + `@themeply/flutter` (P3/sRGB, 6 защищённых токенов) + Windows C++ Skia Gate + `Design Lock`; 12/12 `UiSchemaV2` + `AxDataGrid` (`CAP_PX=10M`, Two-Level Epoch Fence); W1 UI-плагины L1 + `SigningBridgePort` (`mock_wave1`, без `aifina://`); W2 L3 SEP-1865 `*.aifinausercontent.ru` + боевой УКЭП MV3/LNA |
| [`ADR-PL-05`](adr/ADR-PL-05-anti-1c-usability-onboarding-and-8-personas.md) | Анти-1С UX, 10 Персон, Онбординг и 1С-мастер | Строго **10 живых `PersonaId`** (`HEAD`) + роль-маппинг для `department_manager`; NAV-RAIL 4..7, `1366×768` `Inspector XOR AI Chat`, `G-01..G-10`, WORM `Shift+R`, человеческий HITL; 4-ветковый онбординг (`AppLaunchGate`, `packs/ru/atcp/onboarding_presets.json`, Демо «Горизонт», 3-шаговый 1С-мастер + абстрактная роль `MigrationSuspense` без авто-зелёного Gate 1) |
| [`ADR-PL-06`](adr/ADR-PL-06-in-app-ai-agent-and-dual-mcp.md) | Dual-MCP ИИ-агент, XPIA/152-ФЗ и `ControLLM` | `aifina-app-mcp` (схема 16 / W1 6–8 активных, **серверный одноразовый `approval_token` с `403` без него!**, NFKC `ZeroRawNumberValidator` + `WireMoney`, `axioma.*` RLS); `aifina-cloud-mcp` (`knowledge.search`, Zero-PII Gate, Ed25519 pin); физически отделённый `PII Vault` (Приказ № 140, `(conversation_id, [[PERSON_01]])`, W1 non-streaming), монотонный Taint, ролевой бан счёта 70; единый бюджет ИИ (`HELD→DISPATCHING→SETTLED/PENDING_RECONCILIATION`, `i64`/`i128`, фикс `addon:ai_autopilot` и 31 дек→1 янв) |
| [`ADR-PL-07`](adr/ADR-PL-07-portal-kit-ecosystem-factory-and-oidc-sso.md) | `portal-kit`, Cloud Provisioning, OIDC SSO и `PubHub` | 4 пакета (`core` + `oidc` 0 Laravel по транзитивному `composer.lock`, `laravel`, Vue `ui`); матрица владения 21 таблицы `aifina_cp` + 26-парам. CAS `p_x =>`; строгий порядок саги `PLACEMENT→ENTITLEMENT→ADMITTED→READY`; W1 Dedicated Cloud Stack + Caddy wildcard + `pgBackRest` PITR E2E + `(gen, ctr)` epoch + direct `LISTEN` + BFF + Loopback PKCE + `PubHub` MVP; W2 Shared Pod 600 SMB + Odyssey + `OnlineOrgMover` + Filament + MoR |
| [`ADR-PL-08`](adr/ADR-PL-08-desktop-installers-lan-hub-and-multirepo-ci.md) | Wave-0, Desktop, LAN Hub и Multi-Repo CI | **Wave-0 P0:** Apple `OU=G2` (до `2027-02-01`), Wasmtime LTS (до `2027-01-20`), `sqlite3mc 2.8.0` + 2.7.1 compat fixture, `AGENTS.md` sync; `0` `../` путей; сохранение hardening `Containerfile.aifina-server` (`1.99.1`, `distroless`, `AIFINA_BIND_ADDR`, `--healthcheck`); `Inno 6.4.3` / `.dmg` / `.deb` AppArmor + `release-compatibility.json` + `VACUUM INTO` + `StorageSafetyGate` |

---

## 3. Порядок запуска Слоя 1 (`W1-M1 .. W1-M8`)

Полный граф зависимостей, ранние чекпоинты, 5 тестов потери ответа и Write Set каждой вехи вынесены в [`wave1/INDEX.md`](wave1/INDEX.md):
1. **[`W1-M1`](wave1/W1-M1.md)** — Wave-0 Hygiene (`OU=G2`, Wasmtime LTS, `sqlite3mc 2.8.0`, `AGENTS.md` Vue sync), `erp-sdk` v2, Multi-Repo CI/OCI, **`paritone`**, **`Tariffler`** (37 таблиц PG19 + behavioral parity), **`billium-rust`** (`legacy_adopt`).
2. **Три параллельных трека после `W1-M1`:**
   - *Трек 1:* **[`W1-M2`](wave1/W1-M2.md)** (`portal-kit` + Dedicated Cloud + OIDC SSO + PITR E2E) → **[`W1-M3`](wave1/W1-M3.md)** (Тарифы 1С + `C-01` `SeatLeasePort` + Автономный LAN Hub) → **Чекпоинт A**.
   - *Трек 2:* **[`W1-M4`](wave1/W1-M4.md)** (`@themeply/flutter` + Flutter 3.50.3 `naked_ui`/`aifina_ui` + `Design Lock` + 12/12 `UiSchemaV2` + 10 персон + Онбординг/1С + инсталляторы 3 ОС) → **[`W1-M5`](wave1/W1-M5.md)** (Vue 3.5 Web + `AxDataGrid` + `<aifina-deal-invoices>` + `SigningBridgePort`) → **Чекпоинт B**.
   - *Трек 3:* **[`W1-M6`](wave1/W1-M6.md)** (`configs/enterprise` вертикаль + Rust WIT WASM + UI L1 + `aifina dev` + «Туризм») → **Чекпоинт C**.
3. **Схождение и финал Слоя 1:** **[`W1-M7`](wave1/W1-M7.md)** (Мульти-чат + Dual-MCP + `approval_token` + отделённый `PII Vault` + единый бюджет `ControLLM`) → **[`W1-M8`](wave1/W1-M8.md)** (MVP `PubHub` + полный прогон `J1..J5` + 5 Lost-Response + PITR + актуализация `02-FLEXCRM-ADOPTION-SUMMARY.md`).

---

## 4. Слой 2 (`W2-01 .. W2-09`) — [очередь реализации после приёмки W1-M8c](wave2/INDEX.md)

Полное ТЗ со всеми деталями, краевыми кейсами и PoC хранится в [`wave2/WAVE2-BACKLOG.md`](wave2/WAVE2-BACKLOG.md) и покрывает:
`W2-01` (B2B2C Бухфирма, HA LAN Hub, TPM/VMClock, USB HSM, `*.plex.direct`), `W2-02` (полное «Предприятие», BPM, бюджеты, JS/TS WASM ADR, `promote/*`, `Shadow-Canary`, No-Code Studio), `W2-03` (полный Rust Write `Tariffler`, `paritone` v2, `billium-client-php`, `controllm-proxy-rust`), `W2-04` (Mobile iOS/Android `AfLayoutClass.compact`, Windows Impeller Vulkan/Mica, боевой Web УКЭП MV3/LNA, SEP-1865 L3, 10 аномалий 1С), `W2-05` (Hybrid Sync по фактическому реестру таблиц), `W2-06` (Air-Gap AI `Qwen3.5`, OCR `agenthub`, стриминг-PII, 5 автономных агентов, `Loqum`), `W2-07` (платный MoR `PubHub` `0%/15%`, НПД, партнёрка), `W2-08` (`FlexCRM`, `AiResto`, Filament 5, White-Label), `W2-09` (2-ярусное Облако 600 SMB + Odyssey + `OnlineOrgMover`, Multi-Node, Forgejo, Astra ГОСТ).

---

## 5. Стартовая инструкция

Для запуска исполнения Слоя 1 скопируйте промпт из [`WAVE1-EXECUTION-PROMPT.md`](WAVE1-EXECUTION-PROMPT.md) (ультра-тонкий `Supervisor-Orchestrator` на `Gemini 4 Neon Low` + ростер **24 логических слайсов / 32 физических операций** в [`WAVE1-ORCHESTRATOR-AND-ROSTER.md`](WAVE1-ORCHESTRATOR-AND-ROSTER.md) + `plan/supervisor-kit/`) после фиксации `PLAN_SHA` в Git, синхронизации `erp-sdk` v2 (и `main`/`master` в `billium-rust`/`controllm`) и сверки [`owner-decisions.v1.json`](owner-decisions.v1.json) (`B1..B7`).
