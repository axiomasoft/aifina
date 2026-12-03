---
title: "R9 — Observability & Telemetry 2026: OpenTelemetry Dart, offline-first паттерны"
project: Axioma
type: research
status: verified-live
created: 2026-07-08
method: Perplexity LIVE (2 запроса) + adversarial-пасс
consumers: [12_Observability_SLO.md]
tags: [research, observability, opentelemetry, dart, otlp, offline-first, telemetry, support-bundle, 152-fz]
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/R9_observability_2026.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/R9_observability_2026.md"
archive_git_blob: 08e8628456664c71ca4d8d5fd2b9f30b6af8a242
---

# R9 — Observability & Telemetry 2026 (грунт для Фазы 12)

> **Метод.** Лёгкий verify-claims (F-12 директива: полный U-fanout не нужен — SLO/error-budget и
> offline-first-каноны зрелы; критичный внешний факт один — состояние Dart OTel 2026). 2 запроса
> Perplexity LIVE 2026-07-08 + adversarial-осмысление. Perplexity-гейт пройден (живой MCP).

## Q1 — Состояние OpenTelemetry Dart/Flutter 2026

**Вывод: официального OpenTelemetry Dart SDK НЕТ (mid-2026).**

- OTel-проект прямо отмечает: Dart — «последний из топ-15 языков без официально поддерживаемого OTel SDK».
- Dart & Flutter SIG-proposal на рассмотрении; есть donation-proposal на `dartastic_opentelemetry` (SDK) +
  `dartastic_opentelemetry_api` (Apache-2) — кандидат стать каноническим Dart SDK после принятия.
- **Dartastic** (`dartastic_opentelemetry`): traces ✓, metrics ✓, logs «coming»; экспортёры OTLP/gRPC +
  OTLP/HTTP + console + Zipkin; таргеты server/desktop/mobile/web-wasm; resource providers, samplers
  (AlwaysOn/Off/TraceIdRatio/ParentBased), W3C trace-context + baggage, batch processing.
- **Workiva** (`opentelemetry` pub 0.18.11, Feb 2026, Dart 3): traces = **Beta**, metrics = **Alpha**,
  logs = **Unimplemented**; CollectorExporter (OTLP-HTTP `/v1/traces`) + console; фокус на трейсы.
- **Логи OTel в Dart не реализованы** ни там, ни там → полагаться на собственный структурный лог-пайплайн,
  корреляция логов по trace_id/span_id (рекомендация самого OTel для языков с незрелыми log-SDK).
- **Нет** официальной Serverpod-OTel интеграции → ручной интерцептор (span вокруг endpoint + Postgres).
  Shelf — аналогично (извлечь traceparent из заголовков, server-span на запрос).

**Следствие для дизайна (D77/ADR-086/UV-8):** проводной формат = OTLP, но SDK **за адаптером**
`ObservabilitySink` — прямая зависимость от молодой либы = R-11-класс риск. Дефолт MVP — собственный
структурный лог + опц. OTLP-экспортёр там, где есть коллектор (cloud).

Источники: opentelemetry.io/blog/2026/dart-flutter-opentelemetry, github Workiva/opentelemetry-dart,
pub.dev opentelemetry_dart + dartastic_opentelemetry, github open-telemetry/community#2718.

## Q2 — Offline-first телеметрия: паттерны 2026

**Архитектура:** collect → local-store → export (offline = концерн экспортёра, не всего кода).

- **Структурный лог + correlation:** JSON-событие {ts, level, msg, fields}; trace_id/span_id (W3C
  traceparent); локальный operation-id per-команда/UI-действие когда трейса нет; сквозной propagation
  через HTTP/WS/gRPC-заголовки; стабильный псевдо-`installation_id` (не PII), не user-id.
- **Local store:** disk ring-buffer (сегменты+индекс) или встроенная SQLite; append-only + компакция;
  per-signal квоты (напр. logs 50MB/traces 30MB/metrics 10MB); evict-oldest; при заполнении дроп debug/info,
  держать error/crash дольше; локальный сэмплинг многочисленных событий; flush на shutdown/burst, не
  sync-on-event; на старте валидировать, при повреждении — архив+recreate (не блокировать app).
- **Store-and-forward:** фоновый воркер сканирует стор, batch (100–1000 событий / ≤256KB), gzip;
  exponential backoff + jitter; монотонный offset/sequence; **идемпотентность по event_id** (resend не двоит);
  metered-network hints; ручной «upload now».
- **Support bundle:** окно (напр. 24ч) логов/трейсов/метрик + config-метаданные (версия/OS/flags) + manifest
  (состав, схемы, время); только выбранные компоненты; **санитизация до записи в bundle**; один сжатый архив;
  **user-initiated** (Help/Diagnostics), summary состава, «персональных/документных данных нет».
- **Приватность/opt-in:** opt-in для неэссенциальных сигналов, crash/error — по юрисдикции; согласие локально +
  DO_NOT_TRACK; строгая схема upfront (какие поля, PII-возможность); НИ сырого ввода/контента документов/
  путей-с-именами/email/user-id — коды/флаги/анонимные id; **центральная санитизация до записи И до экспорта**
  (ловит library-generated); блэклист-паттерны + маскирование; one-click disable + purge стора; encrypt-at-rest
  для non-PII операционных данных; TLS + проверка сертификата на upload.
- **Перф/надёжность:** не блокировать main-thread на I/O телеметрии; in-memory queue + фоновый воркер; queue
  полна → дроп low-priority, не блок/креш; self-метрики (throughput/queue/drops/disk); телеметрия-сбой ≠
  корректность app.

**Следствие для дизайна:** прямой маппинг на 3 контура (D78/ADR-087) — standalone=ring-buffer+bundle,
local=LAN-агрегация, cloud=OTLP; 2-проходная санитизация (D80/INV-OBS-3); non-blocking hot-path (INV-OBS-2).

Источники: opentelemetry.io/docs/platforms/client-apps, dev.to observable-by-default OTel, oneuptime
(offline-capabilities / keep-PII-out-of-telemetry 2025-11..2026-01), telemetry-kit best-practices,
grafana/faro-web-sdk.

## Adversarial-пасс (failure-modes)

- **«Взять Dartastic напрямую — быстрее».** Ловушка: официального SDK нет, донат может не пройти/сдвинуться,
  logs не реализованы → критпуть на молодой либе. Митигация: `ObservabilitySink`-абстракция (INV-OBS-7).
- **«Логи — они и есть логи, один стор».** Ловушка: аудит durable/юр (≥5 лет) vs телеметрия disposable/evict —
  слить = потерять юр-запись или утечь PII. Митигация: разграничение классов (INV-OBS-5).
- **«Санитизация на записи достаточна».** Ловушка: сторонние пакеты логируют мимо схемы (library-generated) →
  PII утечёт на экспорте. Митигация: 2-й проход на экспорт (INV-OBS-3, SP-29).
- **«Телеметрия on по умолчанию — для качества».** Ловушка: standalone «как 1С файловая», постоянный поток без
  согласия = 152-ФЗ/приватностный риск. Митигация: opt-in + local consent + user-initiated bundle (INV-OBS-4).
