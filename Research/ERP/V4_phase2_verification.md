---
title: "V4 — Адверсариальная верификация исследований фазы 2 (A1–A4)"
project: AxiomaErpSdk
type: verification
phase: 2
date: 2026-07-07
status: done
tags: [axioma, research, verification, factcheck, dart, serverpod, marketplace]
related: [A1_dart_distribution, A2_marketplace_precedents, A3_declarative_ui, A4_cloud_api, V2_tech_verification]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/V4_phase2_verification.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/V4_phase2_verification.md"
archive_git_blob: 04b764c4dfe5da2013b4a05927a52f2fd7bb38c5
---

# V4. Адверсариальный фактчекинг A1–A4

> Метод: 14 нагрузочных утверждений, на которых стоит архитектура, каждое пытались **опровергнуть** свежими источниками (perplexity-web, 14 запросов, 2026-07-07). Дефолт при неуверенности — UNVERIFIED.
> Итог: 10 CONFIRMED, 1 REFUTED (Forge rev-share устарел), 2 CORRECTED (dart_eval perf, OnePub-токены), 1 разрешённое расхождение (Stac 1.5.0) + 1 новое UNVERIFIED (версия flutter_duit). Все правки внесены в A1–A4 с пометкой `[corrected V4]`.
> Отдельно: первый прогон perplexity **ложно опроверг** `managedMigration: false` — прицельная перепроверка по docs.serverpod.dev подтвердила флаг. Урок: одиночному синтез-ответу не верить в обе стороны.

## Таблица верификации

| # | Утверждение (файл) | Вердикт | Правка | Источник |
|:--|:---|:---|:---|:---|
| 1 | **unpub слабо поддерживается / legacy** (A1 §1.1) | ✅ CONFIRMED | Не требуется. «Effectively unmaintained»: нет релизов/активности 2025–2026; форк-и-владение — реалистичный сценарий | github.com/pd4d10/unpub; reddit r/FlutterDev |
| 2 | **OnePub: активен; токены «истекают через 30 дней»; Pro ≤5 членов/≤25 пакетов/≤10 МБ** (A1 §1.1) | ⚠️ CORRECTED | Токены — **rolling TTL**: каждое использование продлевает на 30 дней (не жёсткое истечение). Лимит 25 пакетов подтверждён для **free**-тира; точные лимиты Pro не подтверждены → [UNVERIFIED]. Вывод «не primary из-за санкционного риска» не меняется | docs.onepub.dev/workflows/token-management; onepub.dev/Pricing |
| 3 | **dart_apitool зрел и активен: extract/diff/breaking-классификация/CI-гейт** (A1 §3.3) | ✅ CONFIRMED | Не требуется. Подтверждены `--version-check-mode`, `--ignore-requiredness`, workspaces-поддержка, готовый GH Actions workflow | github.com/bmw-tech/dart_apitool; pub.dev |
| 4 | **Dart source-centric: бинарной дистрибуции пакетов нет; `--obfuscate` только при компиляции приложения** (A1 §2.1 — фундамент contract-first) | ✅ CONFIRMED | Не требуется. Проверено по changelog Dart до 3.12 (май 2026): native assets/dart2wasm/pub workspaces добавлены, «binary-only package» — нет. Обфускация — только у compiled outputs | dart.dev/resources/whats-new; dart.dev changelog 3.4–3.12 |
| 5 | **Private pub auth: `dart pub token add` / `PUB_HOSTED_URL` / `publish_to` — официально с Dart 2.15** (A1 §1.2) | ✅ CONFIRMED | Не требуется. Плюс: opaque-токены с 2.15.0 — ещё и security-фикс (до этого утекал pub.dev OAuth-токен) | dart.dev/tools/pub/cmd/pub-token; GHSA-r32f-vhjp-qhj7 |
| 6 | **Melos 7: pub workspaces обязательны, конфиг в root pubspec (`melos:`), melos.yaml упразднён, Dart ≥3.6, `resolution: workspace`** (A1 §4.1) | ✅ CONFIRMED | Не требуется | melos docs / migration guide |
| 7 | **rfw: жив, линия 1.1.x, «эксперимент», нет продакшн-кейсов** (A3 §2.1) | ⚠️ CORRECTED (нюанс) | 1.1.3 (релизы до мая 2026), maintenance «Good». README теперь позиционирует пакет как **«relatively stable»** с best-effort обратной совместимостью — формулировка «эксперимент» смягчена апстримом. Вывод «не брать как ядро» не меняется (по-прежнему нет публичных продакшн-кейсов, нет backend-тулинга) | pub.dev/packages/rfw; fluttergems.dev |
| 8 | **Stac latest ~1.2.0 [было UNVERIFIED 1.2 vs 1.5]** (A3 §2.1) | ✅ RESOLVED | Расхождение разрешено: **latest 1.5.0** (май–июнь 2026, publisher stac.dev), активен. Исправлено в таблице и футере A3 | pub.dev/packages/stac; fluttergems |
| 9 | **flutter_duit 4.4.1** (A3 §2.1) | ❓ UNVERIFIED | Свежая выдача даёт latest **4.3.0** (релиз за пару дней до проверки) против 4.4.1 в A3 — расхождение не разрешено. Пакет активен (это подтверждено). Пометка [UNVERIFIED] в A3; для выводов некритично — Duit не в ядре | pub.dev/packages/flutter_duit/versions |
| 10 | **dart_eval: 0.8.x активен; permission-система fs/network/process default-deny; isolates нет; «10–20x медленнее»** (A4 §4.1, §4.3) | ⚠️ CORRECTED | Всё подтверждено, кроме цифры производительности: README даёт **10–50x медленнее AOT** (~10x на простых циклах, уровень Ruby). «10–20x» (из V2) занижает худший случай — исправлено в трёх местах A4. Ниша «формулы/правила, не hot-path» остаётся верной, аргумент даже усилен | pub.dev/packages/dart_eval/changelog; README (permissions, feature table: Isolates ❌) |
| 11 | **hetu_script dormant (0.4.2+1, ~3 года)** (A4 §4.3) | ✅ CONFIRMED | Не требуется. Последние релизы pub.dev ~2022–2023, экосистемные пакеты тоже; исключение из рассмотрения корректно | pub.dev/publishers/hetu.dev |
| 12 | **Serverpod: миграции только с `--apply-migrations`; per-table `managedMigration: false` — официальный опт-аут** (A4 §1.4 — фундамент ADR «Drift владеет схемой») | ✅ CONFIRMED | Не требуется. **Внимание**: первый generic-запрос ложно опроверг существование флага; прицельная проверка нашла его в docs 3.3 (Models keyword + Migrations: «selectively opt out per table basis»). Нюанс docs: repair-миграции пытаются удалять таблицы вне системы миграций — при выполнении repair внешние таблицы требуют ручной правки SQL (согласуется с рекомендацией A4 изолировать внутренние таблицы Serverpod) | docs.serverpod.dev/3.3.0/concepts/database/migrations; /concepts/models |
| 13 | **Serverpod future calls: exactly-once, без auto-retry, отключены в serverless** (A4 §1.3) | ✅ CONFIRMED | Не требуется. Дословные цитаты docs: «execution failures are not handled automatically», «not enabled when running in serverless mode» | docs.serverpod.dev/concepts/scheduling |
| 14 | **Shopify-модель: checkout.liquid off 13.08.2024 (чекаут) / 28.08.2025 (thank you/order status); Scripts до 30.06.2026; Functions: WASM ≤256 КБ, ≤11M инструкций, без сети, детерминизм** (A2 §1) | ✅ CONFIRMED | Не требуется. Все даты и лимиты сошлись; заметка: сегодня (июль 2026) Scripts уже неделю как мертвы — прецедент «жёсткой» миграции завершён | shopify changelog; shopify.dev docs; loyaltylion |
| 15 | **dart2wasm не исполняется в wasmtime/wasmer; WASI-таргета нет (issue #53884 open)** (A4 §4.1 — обоснование «WASM = R&D-трек») | ✅ CONFIRMED | Не требуется. dart.dev прямо: output «doesn't support execution in standard Wasm runtimes», WASM-компиляция всё ещё «preview»; package:wasm (хостинг чужих WASI-модулей) — discontinued. Триггер пересмотра из A4 остаётся валидным | dart.dev/web/wasm; dart-lang/sdk#53884; dart-archive/wasm |
| 16 | **Shopify rev-share: 0% до $1M lifetime, дальше 15%** (A2 TL;DR 6, §1.3) | ✅ CONFIRMED | Не требуется (нюанс: lifetime-счётчик с 01.01.2025, агрегируется per-partner, не per-app) | shopify.dev/docs/apps/launch/distribution/revenue-share |
| 17 | **Atlassian Forge «84/16; 100% до $1M с 2026»** (A2 TL;DR 6, §7, §8) | ❌ REFUTED (частично, устарело) | «100% до $1M lifetime с 2026» — верно (Forge-only, per-partner, статус «incentive»). Но «84/16» — устаревший снапшот: 15% → **16% с 01.01.2026 → 17% с 01.07.2026** (Connect: 20%→25%). На дату проверки действует 83/17. Исправлено в трёх местах A2. На вывод «целевой коридор RegHub 15–20%» не влияет — даже укрепляет верхнюю границу | atlassian.com/blog/development/updates-to-marketplace-revenue-share-2026 |
| 18 | **Standard Webhooks: приняли OpenAI, Anthropic, Google Gemini; Supabase/Kong в TSC** (A4 §3.1) | ✅ CONFIRMED (с нюансом) | Адопция подтверждена: OpenAI — 2025; Anthropic и Google Gemini — май 2026; Supabase/Kong — члены TSC. Нюанс: конкретные номера «v1.0.1/1.0.2 начала 2026» не подтверждены — спека живёт как versioned draft в main-ветке; рекомендация «принять как есть» остаётся | linkedin (T. Hacohen, 2026-05); thenewstack.io; github standard-webhooks |
| 19 | **reactive_forms 18.2.x активен (движок форм под AXF); flutter_form_builder «Call for Maintainers»** (A3 §1.1) | ✅ CONFIRMED | Не требуется. reactive_forms 18.2.2, Dart ^3.7 / Flutter ≥3.29, активные релизы 2026; «Call for Maintainers» в актуальном README flutter_form_builder — риск сопровождения реален | pub.dev/packages/reactive_forms; github flutter-form-builder-ecosystem |

## Внесённые правки в A1–A4

| Файл | Место | Правка |
|:---|:---|:---|
| A1 | §1.1 таблица, строка OnePub | Токены: rolling TTL 30 дней (авто-продление); лимиты Pro → [UNVERIFIED], 25 пакетов — free-тир |
| A2 | TL;DR п.6; §7; §8 таблица (строка Forge) | Forge rev-share: 84/16 → «100% до $1M lifetime; сверх — 16% с 01.01.2026, 17% с 01.07.2026» |
| A3 | §2.1 таблица (rfw, Stac, Duit); футер-примечание | rfw 1.1.3 «relatively stable» (не «эксперимент»); Stac = 1.5.0 (расхождение закрыто); flutter_duit версия → [UNVERIFIED] |
| A4 | Преамбула; §4.1 таблица; §4.3 | dart_eval: 10–20x → 10–50x медленнее AOT (~10x на простых циклах) |

## Что верификация НЕ поколебала (несущие стены целы)

1. **Contract-first дистрибуция SDK (A1 §2)** — фундамент «Dart = source-centric, бинарной дистрибуции нет» подтверждён по состоянию на Dart 3.12 (май 2026). Вариант (d) остаётся единственным техническим (не юридическим) способом закрыть ядро.
2. **«Drift владеет схемой» на Serverpod (A4 §1.4)** — `managedMigration: false` + `--apply-migrations` подтверждены официальной документацией; ADR «один владелец схемы» можно фиксировать. Добавочный нюанс: осторожность с repair-миграциями.
3. **Трёхтиповая модель серверных расширений (A4 §4.4)** — dart_eval-ниша сузилась количественно (10–50x), но качественно не изменилась; WASM-трек корректно оставлен в R&D (dart2wasm вне браузера всё ещё не работает).
4. **Прецедентная база маркетплейса (A2)** — Shopify-модель (даты, лимиты Functions, rev-share) подтверждена полностью; единственная фактическая ошибка — устаревший снапшот ставки Atlassian, не влияющий на коридор комиссии RegHub 15–20%.
5. **AXF-стек (A3)** — reactive_forms как движок подтверждён (18.2.2, активен); решение «свой формат, SDUI-пакеты не в ядре» устойчиво: Stac/Duit активны, но остаются виджет-уровневыми и молодыми.

> Методологическая находка прогона: generic-запрос к perplexity дал уверенное ложное опровержение документированной фичи (`managedMigration`). Для V-серии закрепить правило: опровержение принимается только после прицельного запроса по первоисточнику.
