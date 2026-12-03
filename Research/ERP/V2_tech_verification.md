---
title: "V2 — Адверсариальная верификация технических утверждений R2/R3/R6"
project: AxiomaErpSdk
type: verification
date: 2026-07-07
status: done
tags: [axioma, verification, postgres, sqlite, drift, serverpod, dart, litestream, odoo]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/V2_tech_verification.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/V2_tech_verification.md"
archive_git_blob: c7b832b3e0ff687448db0fec4e95a6f5cb495e2d
---

# V2 — Верификация технических утверждений R2 / R3 / R6

> Адверсариальный фактчек: каждое утверждение пытались ОПРОВЕРГНУТЬ через perplexity-web (10 запросов, 2026-07-07).
> Вердикты: ✅ ПОДТВЕРЖДЕНО / ⚠️ ЧАСТИЧНО (устарело/неточно, исправлено в отчёте) / ❌ ОПРОВЕРГНУТО (исправлено) / 🟡 PLAUSIBLE (прямого подтверждения нет, оставлено с пометкой).

| # | Утверждение (отчёт) | Вердикт | Что показала проверка | Действие |
|:--|:---|:---|:---|:---|
| 1 | PG18 нативно даёт темпоральные PK/UNIQUE `WITHOUT OVERLAPS` и темпоральные FK с `PERIOD`; в PG17 их нет (R2 §1.1) | ✅ ПОДТВЕРЖДЕНО | Фичи вошли в релиз PG18 (сентябрь 2025), не реверчены; работают через GiST/range. Источники: lord.technology, xata.io | — |
| 2 | Ни одна версия PG не имеет system-versioned tables и `PERIOD FOR` с автосплитом строк (R2 §1.1) | ✅ ПОДТВЕРЖДЕНО | И после PG18 system versioning — только расширения (`periods`, `temporal_tables`) или триггеры; автосплита application-time нет | — |
| 3 | SQLite: нет range-типов, exclusion constraints, темпоральных фич; non-overlap только приложением/триггером (R2 §1.1/1.3, R3 §7 `[UNVERIFIED]`) | ✅ ПОДТВЕРЖДЕНО | В 3.45–3.51 ничего темпорального не добавлено; тип-система и набор constraints прежние. `[UNVERIFIED]` в R3 снят | R3 обновлён (пометка verified) |
| 4 | WAL не работает на сетевых ФС: wal-index в shared memory, «all readers on the same machine»; NFS/SMB-локи ненадёжны → порча БД (R6 §3.2) | ✅ ПОДТВЕРЖДЕНО | Официальная позиция sqlite.org неизменна. Нюанс: WAL без shm возможен при `locking_mode=EXCLUSIVE`, но только один процесс — вывода не меняет | — |
| 5 | Odoo `account.tax` НЕ имеет validity dates; смена ставки = новый налог + архивация старого; с 18.3 tax mapping перенесён с fiscal position lines на сами налоги (R2 §3, R3 §1) | ✅ ПОДТВЕРЖДЕНО | Полей valid_from/to в модели нет; официальный гайд: «не редактируй, создай новый + архивируй»; перенос маппинга в 18.3 подтверждён форумом Odoo | — |
| 6 | Tryton: date range прямо на Tax + start/end на строках Tax Rule, через `ActivePeriodMixin`/`PeriodMixin` (R2 §3, R3 §3) | ✅ ПОДТВЕРЖДЕНО | docs.tryton.org: «date range can be used to restrict when a tax applies»; строки правил матчатся в т.ч. по датам | — |
| 7 | `drift_postgres` — статус **alpha**, зависит от preview-API `postgres` (R2 §1.4, §7.3) | ❌ ОПРОВЕРГНУТО (устарело) | Alpha — это 0.1.0 (история). С 1.0 — стабильная линия; текущая 1.3.x (1.3.1, обновлялся 2026). Docs: «API unlikely to break», но слой моложе SQLite, покрытие PG-операторов частичное, миграции рекомендуют вести внешними инструментами (`enableMigrations: false`). Формулировка R6 «production-capable, SQLite-first» — корректная | R2 исправлен (3 места) |
| 8 | rfw жив: 1.0.31, релизы в 2026, но нишевый (R6 TL;DR-4, §1.2) | ⚠️ ЧАСТИЧНО | Жив и поддерживается flutter.dev — да; но 1.0.31 уже не последняя: актуальна линия 1.1.x (1.1.3, март 2026). «Нишевость» не опровергнута | R6 исправлен (версия) |
| 9 | Serverpod 3.0 «Industrial» — GA ~8 дек 2025, Relic web server, переписанный auth; сейчас линия 3.3–3.4 (R6 TL;DR-8, §4.1) | ✅ ПОДТВЕРЖДЕНО (уточнение) | Релиз 8 дек 2025, Relic и модульный auth (serverpod_auth_core/idp) подтверждены. Актуальная линия на середину 2026 — **3.4** (3.4.10) | R6 уточнён (3.4) |
| 10 | Dart AOT: `dart:mirrors` недоступен; динамической загрузки кода в работающий AOT-образ нет; «dynamic modules» — без публичного API; `Isolate.spawnUri`+AOT-снапшот = новая isolate group, **не работает на iOS** (R6 §1.1, §1.2) | ✅ ПОДТВЕРЖДЕНО | Позиция VM-команды (sdk#50406 и дубликаты): modular AOT «не в планах»; supported-путь — JIT или отдельные isolates; iOS блокирует исполнение памяти вне загруженного образа; Android — Play-политики против скачиваемого исполняемого кода | — |
| 11 | `Isolate.spawnUri` не поддержан во Flutter (R6 TL;DR-3, §1.2d) | 🟡 PLAUSIBLE | Прямого цитируемого подтверждения в проверке не нашлось; косвенно подтверждено («Flutter apps are not designed or supported for dynamic AOT loading»). Согласуется с известным UnsupportedError во Flutter-embedder. Оставлено, менять не требуется | — |
| 12 | Litestream v0.5: LTX-формат, иерархическая компакция, релиз сент–окт 2025, активно развивается (R2/R6) | ✅ ПОДТВЕРЖДЕНО | v0.5.0 — 1 окт 2025 (Fly.io); LTX + 3-уровневая компакция, PITR из ~дюжины файлов; NATS-бэкенд, без CGO; активная поддержка в 2026 | — |
| 13 | pgloader жив, но заморожен: последний релиз 2022 (R6 §3.3) | ✅ ПОДТВЕРЖДЕНО | Последний тег 3.6.9 от 24 окт 2022; новых релизов 2023–2026 нет | — |
| 14 | dart_eval жив (0.8.x), но **10–50x медленнее AOT** (R6 §1.2 f+) | ⚠️ ЧАСТИЧНО | Живость подтверждена (0.8.5, релизы 2026). Но бенчмарк автора: **10–20x** медленнее Dart; «50x» источником не подтверждается | R6 исправлен (10–20x, по бенчмарку автора) |
| 15 | Пакет `cel` (Dart): 0.5.3, не обновлялся ~2 года, живость проверить перед пином (R2 §4.1, §7.3) | ✅ ПОДТВЕРЖДЕНО | 0.5.3 — последняя, все 0.5.x загружены ~2 года назад; фактически dormant. Риск-пометка R2 «оценить перед пином, fallback — свой mini-evaluator» — адекватна | — |
| 16 | Melos 8 построен вокруг нативных pub workspaces (Dart 3.6+) (R6 §2.1) | ✅ ПОДТВЕРЖДЕНО (нюанс) | Pub workspaces — с Dart 3.6; Melos использует нативную резолюцию. Нюанс: migration-гайд Melos рекомендует Dart ≥3.9 для надёжной работы workspaces | — |

## Итоговая оценка отчётов

- **R2**: одна фактическая ошибка (устаревший статус drift_postgres — alpha → stable 1.3.x), исправлена; остальной костяк (PG17/18-темпоральность, SQLite-ограничения, Odoo/Tryton-механика, статус `cel`) подтверждён.
- **R3**: опровержений нет; `[UNVERIFIED]` про exclusion constraints в SQLite переведён в verified. Утверждения про ERPNext-боли (§2.3) — анекдотические (форумы/issues), не перепроверялись пословно: используются как «уроки», не как факты о версиях.
- **R6**: три уточнения (rfw 1.1.3 вместо 1.0.31; Serverpod линия 3.4; dart_eval 10–20x вместо 10–50x), архитектурные выводы (AOT-ограничения, WAL/сеть, Litestream, pgloader, Melos) подтверждены полностью.
- **Ни одно исправление не меняет проектных решений**: compile-time-first плагины, common-denominator SQL, repository-слой темпоральности, ETL вместо pgloader — все остаются в силе; статус drift_postgres даже *улучшает* позицию PG-пути (стабильнее, чем предполагал R2).

## Запросы верификации (perplexity-web, 2026-07-07)

1. PG18 temporal WITHOUT OVERLAPS / PERIOD FK / system versioning
2. Odoo 18 account.tax validity dates + 18.3 fiscal position mapping
3. drift_postgres maturity 2026
4. rfw статус/версии 2026
5. Serverpod 3.0 Industrial / текущая линия
6. Dart AOT dynamic loading / spawnUri / dynamic modules
7. Litestream v0.5 LTX + pgloader статус
8. Tryton tax date range
9. dart_eval версии/производительность + cel статус
10. SQLite range/exclusion/WAL-network + Melos 8 pub workspaces
