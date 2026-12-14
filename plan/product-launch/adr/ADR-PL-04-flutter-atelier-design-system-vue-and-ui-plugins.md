# ADR-PL-04: Визуальная платформа (Flutter 3.50.3 `aifina_ui` + `naked_ui` + `@themeply/flutter`, `AxDataGrid`, ADR-оверрайд Vue 3.5, UI-плагины и УКЭП)

> **Статус:** `ACCEPTED` *(полный синтез `DR-07` + `DR-08` + `DR-09` — 0 открытых развилок!)*  
> **Закрывает развилки:** `DF-12`, `DF-13`, `DF-14`, `DF-15`, `C-03`, `OQ-03`  
> **Связанные швы:** `DR-03 ↔ DR-09`, `DR-07 ↔ DR-08 ↔ DR-10`, `DR-08 ↔ DR-12`  
> **Целевые вехи:** Слой 1 (`W1-M1` L0-sync, `W1-M4`, `W1-M5`, `W1-M6`) · Слой 2 (`W2-04`)

---

## 1. Контекст и принятый вердикт

В живом `HEAD` оба UI-клиента являются техническими скелетами (`apps/aifina-client/pubspec.yaml` заявляет `flutter >=3.47.0` и `material_ui: ^1.13.0`, `AfFormRenderer` интерактивно рисует лишь 3/12 компонентов `UiSchemaV2`, `apps/aifina-web` на React 19 имеет ~2.4k LOC и 0 CSS, `App.tsx:14` ломает Docker-контекст импортом `../../../crates/...`). Принятое на Этапе 1 решение `A2` (перевод Web на Vue 3.5 + Nuxt UI v4 + `Themeply`) требует формального ADR-оверрайда `AGENTS.md` (Law #3/#4) и `plan/00-ARCHITECTURE-OVERRIDE.md`. Исследование **`DR-07` (`7. Flutter UI и компилятор Themeply.docx`)** полностью закрыло развилки `DF-12` и `DF-13` с конкретным выбором Flutter 3.50.3 (`WidgetsApp.router` + инкапсулированное ядро `naked_ui: ^1.5.0` + собственный визуальный слой `aifina_ui`), компилятора `@themeply/flutter` и P0-предохранителя Windows Impeller→Skia.

### Принятые решения
1. **Формальный ADR-оверрайд `apps/aifina-web`: React 19 → Vue 3.5 + Nuxt UI v4 + `Themeply` (`C-03`):**
   - **Действие в `W1-M1` (до старта кодинга Web):** синхронно обновить `AGENTS.md` Law #3/#4 и `plan/00-ARCHITECTURE-OVERRIDE.md`, заменив React 19 на **Vue 3.5 (`3.5.44+`, НЕ Vue 3.6 Vapor RC) + TypeScript 5.9 (`strict`, `noUncheckedIndexedAccess`, 0 `any`, 0 `number` для денег) + Vite + Pinia 4 + Vue Router 5 + TanStack Vue Query v5 + `@nuxt/ui ^4.13.1` (`@nuxt/ui/vite`, `colorMode: false`, `experimental.componentDetection: true`) + Tailwind CSS v4 (`@theme inline`) + `@themeply/vue` + `@tanstack/vue-table ^9.2.4` + `@tanstack/vue-virtual ^3.13.48`**.
   - **Критические анти-коллизионные барьеры:** ESLint-запрет импорта `UTable` (который тянет `@tanstack/vue-table v8`), запрет глобальных pnpm `overrides`, `pnpm packageExtensions` для `peerDependencies.vue` у `@nuxt/ui`, CI `vue-tsc --noEmit` + проверка `0 B` `table-core v8` в бандле.
   - **Встраиваемый `<aifina-deal-invoices>` (шов для FlexCRM):** строго **Vanilla TS + Shadow DOM (`open`) + Constructible Stylesheets (`adoptedStyleSheets`)**, `<= 25 KiB gzipped` (цель `<= 10 KiB`), 0 Vue/Pinia/Nuxt UI runtime, токен только в заголовке `X-Sibling-Token`.
   - **Фикс `Containerfile.aifina-web` (`F6`):** перенос статических JSON-схем в `contracts/studio/` / `src/generated/schemas/` с CI-проверкой SHA-256 дрейфа.

2. **Полный рендерер `UiSchemaV2` (12/12 компонентов, 18 подтипов) + `AxDataGrid` (`DF-14`, `C-03`):**
   - **100% тонкие рендереры (0% бизнес-логики):** серверно-управляемые `GridSession` + `FormSession` (T0 Sync `<1ms` Kahn DAG, T1 Async с `AbortHandle`), строковый `formatMoneyMinor` без `Intl.NumberFormat`, 5-шаговый `PasteTsvRange` санитайзер, **Two-Level Epoch Fence** (`pendingFieldSeq` по `${rowUlid}:${colId}` + `FocusAnchor` — закрывает stale rollback после `Tab` при высоком RTT!).
   - **Flutter `AxDataGrid`:** `TableView.builder` (`two_dimensional_scrollables >=0.5.7 <0.6.0`), 3-оконный LRU по 80 строк (~0.36 MiB heap), `trailingPinnedRowCount`, `SelectionContainer.disabled` + `AxSelectionController`, `dragGuideX` ресайз (обход Flutter #145050).
   - **Vue `AxDataGrid`:** `@tanstack/vue-table ^9.2.4` + `@tanstack/vue-virtual ^3.13.48` + `useVirtualScaler` с **`CAP_PX = 10_000_000 px`** (обход потолка CSS Gecko 17.89M px!), `shallowRef`, `v-memo`, `effectScope(true)` + CI Playwright 3-Snapshot Leak Gate (0 Detached DOM, `<= +15 MiB` за 50 циклов).
   - **Плотность:** мгновенное переключение `44px` (`comfortable`) ↔ `28px` (`compact`, `Alt+D`) с сохранением верхней строки; 1px горизонтальные hairlines, `tabular-nums`, хоткеи строго на `KeyboardEvent.code`/`PhysicalKeyboardKey` (работают на русской раскладке).

3. **Фундамент Flutter 3.50.3 без Material (`DF-12` — `RESOLVED` по `DR-07`) и компилятор `@themeply/flutter` (`DF-13` — `RESOLVED`):**
   - **SDK-пол и удаление Material (`0%` `material_ui`/`cupertino_ui`):** поднять `apps/aifina-client/pubspec.yaml` до **`flutter: ">=3.50.3 <4.0.0"` / `sdk: ^3.14.0`** (чинит баг `gen-l10n #191072/#196475` в 3.50.2 и совместимость с `window_manager: ^0.7.2` без `material_ui`), полностью удалить `material_ui: ^1.13.0`, закрепить CI-гейт `dart pub deps --json` (`0` вхождений `material_ui`/`cupertino_ui`) + статический линт `analysis_options.yaml` на запрет импорта `material.dart`/`material_ui` и прямого импорта `naked_ui` вне `apps/aifina-client/packages/aifina_ui/lib/src/primitives/`.
   - **Выбор `DF-12` (Опция C — Гибрид):** чистый **`WidgetsApp.router`** + инкапсулированное headless-ядро **`naked_ui: ^1.5.0`** (BSD-3, единственная зависимость — `flutter`, 20 поведенческих групп: focus trap, roving focus, arrow nav, `NakedTextField` IME, `NakedMenu`/`Select`/`Combobox`/`Dialog`/`Popover`/`Toast`) + собственный визуальный слой **`apps/aifina-client/packages/aifina_ui`** в эстетике **AiFina Atelier («Claude × Apple × Linear × Mercury»)** + 4 сложных узла на `OverlayPortal.overlayChildLayoutBuilder` (`AfDatePicker`, `AfCommandPalette`, `AfSplitView`, `AfBottomSheet`). Резерв 1 при блокере в 6-часовом PoC Spike: чистые `Raw*` SDK-примитивы без изменения публичного API `Af*`.
   - **Обязательные 4 опоры без `MaterialApp` (`AfAppRoot`):** (1) `localizationsDelegates: [AppLocalizations.delegate, AfUiLocalizations.delegate, GlobalWidgetsLocalizations.delegate]` (`show GlobalWidgetsLocalizations`, нативно `ru/kk/ar` + RTL); (2) `ScrollNotificationObserver` выше корневых скроллеров; (3) `SelectableRegion` + `AfTextSelectionControls with TextSelectionHandleControls` + явный `editableTextState.showToolbar()` на ПКМ/long-press (`#151526`); (4) `hyphens: Hyphens.hidden` для ИНН/БИН/ИИК/счетов (Flutter 3.50) + локальный шрифтовой стек `['Inter Variable v4.1', 'Onest', 'JetBrains Mono NL', 'Noto Sans Arabic']` с парным `fontWeight + fontVariations` и Windows `+30 wght` при `dpr <= 1.5` (`#63043`), плюс `AfMetrics.hairline(context) = 1.0 / dpr` и `AfPixelSnap` (0 хардкода `Border.all(width: 1)`!).
   - **Windows Pre-Engine Render Gate (`windows/runner/main.cpp` — P0 Волны 1!):** из-за открытых регрессий Windows Impeller ANGLE (`#191860` старт 1.2–3.3 с, `#197444` 11 FPS на старых GPU в 4K, `#183495` нет Vulkan) ДО создания `FlutterViewController` проверять `GetSystemMetrics(SM_REMOTESESSION)` (RDP) || `ProbeDxgiSoftwareOrLegacyGpu()` || `ReadStartupWatchdogExceededMs(1200)` || `--skia` → `project.set_impeller_switch(flutter::ImpellerSwitch::Disabled)` + `--aifina-effect-tier=flat` (`AfEffectTier.flat` отключает `BackdropFilter`/saveLayer/шейдеры; 0 `BlendMode.softLight`/`screen`).
   - **Выбор `DF-13` (`@themeply/flutter` в `packages/themeon/packages/flutter`):** единый W3C DTCG 2025.10 `theme.resolver.json` (`mode: light|dark × density: comfortable 44px | compact 28px × contrast: standard|high`) → `themeply build --target vue,tailwind,flutter` генерирует `aifina_tokens.g.dart` + `aifina_protected_invariants.g.dart` (`0%` Material, `AfGamutColor` с парными `ColorSpace.displayP3` + `ColorSpace.sRGB`, `InheritedModel<AfThemeAspect>`, `AfAnimatedTheme` 150ms color lerp / 1-frame discrete density `< 50 ms`, `SpringDescription.withDurationAndBounce`, 0 Android `InkSplash` ripple).
   - **Палитра и 6 защищённых инвариантов (`AfProtectedInvariants`, единый версионированный набор + серверный Rust enforcement в `crates/aifina-api/src/routes/partner/theme.rs` & `aifina-partners` + клиентский замок Flutter & Vue):** Light Warm Parchment (`#FAF8F4` canvas / `#F3F0EB` sidebar / `#FFFFFF` surface / `#B74F27` terracotta accent / `#007CDF` cobalt focus ring), Dark Warm Obsidian (`#141211` canvas / `#0F0E0C` sidebar / `#1C1B18` surface / `#FA946C` accent); **6 неизменяемых токенов**, принудительно восстанавливаемых на сервере (Rust `OklchBrandCompiler` HTTP 422 + `@themeply/colors` APCA/WCAG remediation `#FFFF00 → #7A7A00` с подтверждённым квантованным `WCAG 4.5540 >= 4.50` — НЕ `#7B7B00`, дающий `4.4916 < 4.50`!) и офлайн на клиенте (`AfWhitelabelThemeConsumer` `< 0.5 ms` → `enforceProtectedInvariants(gamut)` + `applyBrandTokens.ts`): **`ax.color.accounting.red_storno`** (в DTCG 2025.10 использует `$root` для значения группы `#D40C1A` заливки бейджей, чтобы совместимо держать дочерний токен!), **`ax.color.accounting.red_storno.fg`** (`#FF9892` в Dark для цифр, WCAG `8.3310:1` / APCA `Lc -60.776`), **`ax.color.status.danger`**, **`ax.color.accounting.debit`**, **`ax.color.accounting.credit`**, **`ax.color.tax.urgent`**; 12 контрастных цветов организаций по хэшу ИНН (3px Accent Hairline); словарь иконок `ax:<name>` (`^ax:[a-z0-9_-]+$`).
   - **Гейт `Design Lock` (`aifina_ui_gallery` — `W1-M4a`):** автономное приложение с 5 эталонными экранами (1. Atelier Tokens & Surface Atlas + 20 компонентов + `#FFFF00`/`red_storno` тест; 2. Executive Atelier `comfortable 44px`; 3. Ledger Cockpit `compact 28px`; 4. Document & Form Workbench + IME RU/KK/AR + `Cmd/Ctrl+K`; 5. Degradation & Mobile Preview Matrix `full` vs `flat` + `390×844` + Frame HUD `< 8.3 ms` @ 120 FPS) и 5 бинарными критериями (0 `material_ui`, 100% golden 4 осей, switch `< 50 ms` на 200+ виджетах в `--profile`, APCA/WCAG + `red_storno` lock, sign-off владельца).

4. **Клиентская система UI-плагинов и песочница SEP-1865 (`DF-15`):**
   - **3 уровня:** L1 (90%, **Волна 1**) — подписанный `UiPluginContributionV1` + `UiSchemaV2` (`cas://sha256:...`, `ContributionRegistry`, `WhenClause`, `AxfBudgetEnforcer`, `HostSlotCatalog` fallback, синхронный Kill-Switch `< 50 ms` по `plg_module_epoch`); L2 — `skd_2_0` + `typst_pdf_v1`; L3 (`<= 10%`, **Волна 2** детализация, шов и базовый слот `AfWebViewSlot` сохраняются в W1!) — `af-app-bridge v1.1` SEP-1865: в Web строго **отдельный registrable domain `*.aifinausercontent.ru`** + `Document-Isolation-Policy: isolate-and-credentialless` + `Origin-Agent-Cluster: ?1` + double-iframe (`sandbox="allow-scripts"` без `allow-same-origin`) + `MessageChannel` (закрывает IEEE S&P 2026!); в Flutter `AfWebViewPoolManager` (`max_live=2..3`, `TrySuspendAsync`, Windows `OverlayOcclusionGuard`).
   - **Живая гармонизация:** разводим `extension_ulid` (`ext_01J...`, PK/URL) и `extension_slug` (`pubhub.vendor.pkg`); сохраняем `FORBIDDEN_BOUNDARY_KEYS` (`org_id`, `tenant_id`).
   - **Арбитраж `DR-09 vs DR-10`:** сторонние плагины PubHub **не** добавляют пункты в корневой `NAV-RAIL` (`nav.sidebar.after` закрыт для 3rd-party → только Domain Switcher «Расширения PubHub», `doc.*` слоты, L2-инспектор и `Cmd+K`).

5. **УКЭП и обход Chrome 2026 LNA (`OQ-03` — арбитраж Astra xH):**
   - Абстрактный **`SigningBridgePort`** (W1-M5: интерфейс + `mock_wave1` + SAS-модалка; **убираем custom URI `aifina://sign` из обязательной приёмки W1**, чтобы не конфликтовать с запретом `aifina://` на Desktop в `ADR-PL-07`!).
   - **Волна 2 (`W2-04`):** 3-уровневый боевой транспорт — (1) MV3-расширение с content-script `MessagePort` + 512 KiB чанкинг + `aifina-nm-proxy` → `aifina-launcher`; (2) `http://127.0.0.1:<port>` с `targetAddressSpace: 'loopback'` (**жёсткий запрет** вызова `navigator.permissions.query({ name: 'local-network-access' })` — роняет вкладку Chromium! Только `'loopback-network'` в `try/catch`); (3) Flutter FFI/PKCS#11 (`КриптоПро CSP 5.0 R3`, `Рутокен ЭЦП 3.0`, МЧД `EMCHD_1`), ОС-окно WYSIWYS с 4-значным SAS, клиентский `CAdES-BES` → серверный апгрейд `CAdES-A v3`.

### Отвергнутые альтернативы
- *Vue `defineCustomElement` для `<aifina-deal-invoices>`* (пробивает лимит `<= 25 KiB gzipped`).
- *AG Grid Enterprise / `trina_grid` / Nuxt UI `UTable`* (EULA, бан, нет скейлера >17.89M px).
- *Same-site `*.apps.aifina.ru` + `postMessage('*', ...)` для 3rd-party виджетов* (уязвимость IEEE S&P 2026 Same-Site Weakness).
- *«КриптоПро ЭЦП Browser Plug-in»* (удалён из CWS) и `http://localhost` (DNS/HSTS/IPv6/cookies).
- *`forui` / `shadcn_ui` / `fluent_ui`* (тянут `material_ui`), *`shadcn_flutter`* (`0.0.55`, bus factor 1), *`mix+remix`* (`build_runner` + дубль `Themeply`), *`macos_ui`* (Big Sur, >12 мес. без обновлений), *`moon_design`* (23 мес. заброшен), *Windows Mica/Acrylic на рабочей области в W1* (искажает калибровку Atelier и ломается в RDP).
- ***`Genkit Dart 1.0`* (`flutter.dev/blog/announcing-genkit-dart-1-0`):** сознательно отклонено как нарушение **L0 Law #3** (0% Dart-сервера и 0% AI/бизнес-логики во Flutter; вся AI-оркестрация, 152-ФЗ `PII Vault`, биллинг `ControLLM` и паритет с Vue 3.5 живут строго в Rust `aifina-app-mcp`/`aifina-cloud-mcp`). Из Genkit перенят только паттерн HITL-interrupts (усиленный серверным `approval_token`) и версионируемых шаблонов промптов на стороне Rust.
- **Новые возможности Flutter 3.50 (`stable-native-interop` + `A2UI 1.0`), закрывающие пробел `DR-07`:**
  1. **Stable Direct Native Interop (`ffigen` ObjC/C + `jnigen` Java/Kotlin, `flutter.dev/blog/stable-native-interop`):** вместо хрупкого стороннего `macos_window_utils` (риск конфликта `NSWindowDelegate` с `window_manager 0.7.2` на macOS 27) используем прямой zero-channel вызов `NSVisualEffectView` / `NSWindow` через стабильный `ffigen` Objective-C (в W1-M4); в W2-04 используем `ffigen`/`jnigen` (из background isolates) для нативных iOS Keychain/FaceID, Android Keystore и PKCS#11 без лишних MethodChannel-обёрток (при сохранении `flutter_rust_bridge` v2 для Rust-ядра).
  2. **`A2UI 1.0` (`flutter.dev/blog/a2ui-launch`):** НЕ заменяет детерминированный `UiSchemaV2` (100k `AxDataGrid`/формы проводки), но для **inline-виджетов ИИ-чата** (`W1-M7`) выравниваем схему inline-блоков с guardrails A2UI 1.0 (`allowedParents`/`allowedChildren` whitelist каталога, компактный Express-формат и детерминированный `callAgentFunction` поверх `UiDirectiveRegistry`), реализуя рендер на 0%-Material `aifina_ui` + Vue 3.5 (без втягивания базового Material-каталога `a2ui_flutter`!); в W2-06 оцениваем pure-Dart `a2ui_core` с кастомным каталогом `aifina_ui`.

---

## 2. Фиксированные контракты

```mermaid
flowchart LR
    TOK["Themeply DTCG 2025.10 (OKLCH + 6 protected invariants)"]
    TOK -->|"W1: @themeply/vue + tailwind"| VUE["apps/aifina-web (Vue 3.5 + Nuxt UI v4)"]
    TOK -->|"W1: @themeply/flutter"| FL["apps/aifina-client (Flutter 3.50.3 WidgetsApp + naked_ui + aifina_ui)"]
    RUST["aifina-studio (UiSchemaV2 + GridSession + FormSession)"] -->|"HTTPS/WS"| VUE
    RUST -->|"FRB v2 / HTTPS/WS"| FL
    VUE -->|"Shadow DOM <=25KiB"| EMB["aifina-deal-invoices (Vanilla TS)"]
    VUE & FL -->|"UiDirectiveRegistry + ACK"| MCP["Local App MCP (ADR-PL-06)"]
```

- **Навигационный и директивный контракт (`DR-08 ↔ DR-12`):** каждый из 12 узлов `UiSchemaV2` регистрирует `uiElementId` (`data-ui-element-id` в Vue; `FocusNode` + `GlobalObjectKey` в Flutter), ячейки грида — `${rowUlid}:${colId}`; рендерер реализует отмену директив, ACK-подтверждение и сопоставление активной `FormSession` с результатом директивы.
- **Контракт `SigningBridgePort`:** `probeCapabilities()`, `listCertificates()`, `signIntent(SigningIntentEnvelope, certThumbprint)` — в `W1-M5` подключён `mock_wave1` с проверкой `SigningIntentEnvelope` (Ed25519 + TTL 120s + 4-значный SAS + строковый `amountMinor`).

---

## 3. Критичные edge cases (детерминированные решения)
1. **Ввод `12500,50 → Tab → 3 → Enter` при RTT 150 ms:** `pendingFieldSeq["row_01J:price"]=2` подавляет запоздавший `ack=1` даже после ухода фокуса по `Tab`, при этом пересчитанные `sum`/`vat`/подвал применяются мгновенно.
2. **Числа `> 2^53 - 1` (`9007199254740993`):** ES2026 `JSON.parse` reviver в dev/CI бросает `ContractViolationError` при `typeof val === 'number'` на денежных полях; `formatMoneyMinor` работает строго со строками.
3. **8-часовая смена в Vue 3.5 (400 открытий 100k гридов):** `effectScope(true)` на вкладку, `onWatcherCleanup`, `gcTime: 180_000`, закрытие `GridSession` на `pagehide` через **`fetch(..., { keepalive: true, headers: { 'X-Axioma-CSRF': ... } })`** + серверный TTL (НЕ `sendBeacon`, т.к. `sendBeacon` не передаёт `X-Axioma-CSRF`!), CI Playwright Leak Gate.
4. **Конфликт 5 плагинов за кнопки тулбара:** `per_ext_inline_cap = 1`, сортировка по `trust_tier` (`first_party > verified > community`), переполнение в «Ещё ⋯».
5. **Устаревший `target_slot` при апгрейде ядра:** `HostSlotCatalog` маршрутизирует по `alias_to` или в `doc.common.extra_attributes` (0 крашей).

---

## 4. Разделение Слой 1 (Волна 1 MVP) vs Слой 2 (Волна 2)

| Слой 1 — Волна 1 MVP (`W1-M4`, `W1-M5`, `W1-M6`) | Слой 2 — Волна 2 (`W2-04`, детализируется после W1) | Шов, удерживаемый открытым в W1 |
|---|---|---|
| Обновление `AGENTS.md`/`00-ARCHITECTURE-OVERRIDE.md` (Vue 3.5 + Flutter `>=3.50.3`); `@themeply/flutter` в `packages/themeon`; `aifina_ui` (20 компонентов поверх инкапсулированного `naked_ui: ^1.5.0` + `WidgetsApp.router`, `0%` `material_ui`, C++ Pre-Engine Render Gate Impeller→Skia); гейт `Design Lock` (`aifina_ui_gallery`, 5 экранов) | Мобильный iOS/Android кокпит (`AfLayoutClass.compact 390×844`, `AfBottomSheet`, `AfTapTarget 44dp`, FaceID, камера, `Loqum`), ось `contrast: high` (WCAG AAA), миграция Windows на Impeller Vulkan (после `#183495`/`#191860`), опц. Win32 Mica, White-Label редактор тем | `aifina_ui` (`naked_ui` изолирован в `src/primitives/`), `AfLayoutClass` + `AfAdaptiveOverlay`, DTCG 2025.10 + `AfProtectedInvariants` (6 ключей) |
| Полный `AfFormRenderer` (12/12) + `AxDataGrid` (`two_dimensional_scrollables >=0.5.7` / `@tanstack/vue-table v9 + CAP_PX=10M`) + Two-Level Epoch Fence + Vue 3.5 оболочка для всех экранов `J1..J5` + Vanilla TS `<aifina-deal-invoices>` | Полное покрытие всех вторичных экранов отраслевых конфигов, расширенный `Inspector Stack` / все варианты Inbox, macOS Trackpad `scale > 1` тонкая доводка | Единый JSON-контракт `UiSchemaV2`, `FormDeltaPatch`, `UiDirectiveRegistry` |
| UI-плагины **Уровень 1** (`UiPluginContributionV1` + `UiSchemaV2` + `CatalogGuard` + Kill-Switch) и базовый L2 (`typst_pdf_v1`); контракт `SigningBridgePort` (`mock_wave1`) | UI-плагины **Уровень 3** SEP-1865 (`*.aifinausercontent.ru` + DIP + `AfWebViewPoolManager` + `OverlayOcclusionGuard`), боевой Web УКЭП (MV3 + `aifina-nm-proxy` + `127.0.0.1` LNA + КриптоПро/Рутокен + серверный `CAdES-A v3`) | `UiLevel` enum, `AfWebViewSlot`, `SigningBridgePort`, `extension_ulid` vs `extension_slug` |

---

## 5. `[UNKNOWN / NEEDS EMPIRICAL TEST]` (1-часовые PoC)
1. **Сосуществование `@nuxt/ui@4.13.1` (`table v8`) и `@tanstack/vue-table@9.2+` под pnpm + `vue-tsc` (TS 5.9):** подтвердить 0 коллизий `.d.ts` и `0 B` `table-core v8` в prod-бандле (`W1-M5`).
2. **Flutter 3.50.3 `two_dimensional_scrollables ^0.5.8` (зафиксировать точный lockfile после `flutter pub get`) с `trailingPinnedRowCount` + 250k строк:** подтвердить `p99 <= 10 ms` и 0 конфликтов с `SelectionContainer.disabled` (`W1-M4`).
3. **6-часовой PoC Spike Gate `DR-07` (первая физическая операция `W1-M4a`):** (a) `dart pub deps --json` + AST-проверка импортов `naked_ui-1.5.0` = 0 `material_ui`/`cupertino_ui`; (b) IME RU/KK (`Ә, Ғ, Қ, Ң, Ө, Ұ, Ү, Һ, І` + проверка глифов Inter v4.1 → Onest fallback) / AR RTL + `AfContextMenu` без `MaterialApp`; (c) Windows Impeller vs Skia (`firstFrameRasterized`, 125%/150% DPI `AfPixelSnap`); (d) macOS VoiceOver AXTree (`#187198`) + `window_manager 0.7.2` + прямой `ffigen` ObjC vibrancy на главном потоке AppKit (0 `macos_window_utils`!).
4. **Яндекс.Браузер Native Messaging + `telosnex_inappwebview_windows` C++ хуки (`W2-04`):** проверка перед стартом боевого Web УКЭП и L3 WebView pool.
