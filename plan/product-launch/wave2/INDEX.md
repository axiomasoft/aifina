# Волна 2 · очередь работ

Исходная база приёмки AiFina `11066cb222fb41f2b0c4d419e3f49eb90fdaa6af`, ERP SDK `4f8a044b08d43077ac7f4514da4ce864873b2046`. [Требования](WAVE2-BACKLOG.md) сохраняют полный объём, включая крайние случаи и целевые показатели. Девять карточек разбиты на 56 задач с условиями начала и проверяемым результатом. Разработка функций W2 и приёмка W1 учитываются раздельно.

## Допуск и предрейсовая проверка

Формальный допуск W1 остаётся открытым, поэтому функциональные срезы Wave 2 не следует считать принятыми по результатам локальных проверок. Перед первым изменением выполнить полный профиль, который не требует искусственных `P0..P12` переменных:

```bash
tools/bin/aifina-gate.sh full --profile=wave1
```

Профиль выполняет anti-decay проверки, Rust workspace lint, `cargo deny`, клиентские проверки, `vue-tsc`, тесты веб-приложения и `test-zero-skip --suite=all`. Он не запускает mutation testing. После этого §5c W1 отдельно выполняет web build, conformance внешнего Paritone, Portal Kit, Tariffler, golden journeys и fingerprint FlexCRM. Если профиль не может быть запущен из-за отсутствия toolchain или checkout, состояние остаётся `BLOCKED` с причиной и командой, а не заменяется ручным утверждением.

Внешние ревизии и фактические checkout-ы собраны в [WAVE2-DEPENDENCY-MANIFEST.md](WAVE2-DEPENDENCY-MANIFEST.md). Для `BLOCKED` входов запрещены заглушки и частичное подключение адаптеров.

### Допуск по внешним входам

- Перед первым изменением повторить проверку SHA из `WAVE2-DEPENDENCY-MANIFEST.md`. В работу допускаются только срезы, у которых все внешние входы имеют статус `READY`.
- `03a` разрешён только как read-only инвентаризация до появления Paritone. Его результат не открывает запись в `03b..03f` и не заменяет conformance receipt.
- Срезы, зависящие от Tariffler, ControLLM, Paritone, Billium Rust, Portal Kit, PubHub или Themeon, остаются в DAG как `BLOCKED`. Оркестратор пропускает их до сверки SHA, lock-файла и Wire/Schema/Behavior receipt.
- `09a` выполняется отдельным окном после принятия ADR по JS/WASM. Его нельзя совмещать с функциональными изменениями и обновлением `Cargo.lock` вне этого окна.

## Исполнитель Wave 2

- Оркестратор остаётся на `agy/gemini-4-neon-low` и работает в режиме коротких статусов.
- Штатный Stage 1 исполнитель — `agy/gemini-helium-high`. Для небольших некритичных срезов допускается `agy/gemini-helium-medium`.
- `gemini-helium-xhigh` не входит в обычный ростер и требует канарейки, решения супервизора и `run-slice.sh --allow-helium-xhigh`.
- PG19, FORCE RLS, криптография, C-FFI, WASM, конкурентность, песочницы и релизные гейты выполняет `agy/gemini-4-neon-high`.
- Stage 2 для Helium и Neon выполняет независимый `codex/gpt-6.3-astra` в read-only окружении.
- Если в карточке есть `Slice Manifest`, назначение конкретной строки имеет приоритет над карточным default. Neon остаётся на критичных срезах даже при Helium в карточке.
- Упоминания React/TSX в старых материалах не меняют оверрайд. Новые веб-изменения выполняются в Vue 3.5/TypeScript 5.9.
- До серийного запуска провести три канареечных среза разных классов — pure-domain Rust, схемный/адаптерный срез и renderer/config или migration с готовыми входами. Два последовательных R1-отказа по причине модели переводят обычные срезы на Neon High до отдельной записи в `PROGRESS.md`.
- Для запуска использовать `plan/supervisor-kit/run-slice.sh --executor helium-high` и scoped `tools/bin/card-gate.sh`. Полный workspace gate остаётся проверкой Phase GREEN.

## Вход из первой волны

В [отчёте W1-M8c](../wave1/LAYER1-GREEN-REPORT.md) зафиксированы локальные результаты, границы проверки и входы девяти блоков. Цель [golden_journeys_e2e](../../../crates/aifina-api/tests/golden_journeys_e2e.rs) связывает сценарии с исполняемыми тестами и [12 контрактами](../seams.v1.json). Формальный допуск по [W1-M8 §6c](../wave1/W1-M8.md) остаётся открытым. До переноса сверять [SHA и доступность пакетов](../02-FLEXCRM-ADOPTION-SUMMARY.md) и результаты на тех же ревизиях.

| Маршрут | Опорные цели | Инвариант для следующей волны |
|---|---|---|
| J1 | `slot_ab_autoupdate_and_rollback`, `opening_restart`, `licensing_and_lan_hub`, Portal Kit LicensingTest | После потери ответа и перезапуска остаётся одна активация |
| J2 | `seat_lease_admission_and_inv_bill2`, `licensing_and_lan_hub`, `enterprise_vertical_dual_db` | Занято одно место, старая аренда отвергается. Повтор документа не расходует второй резерв |
| J3 | `provisioning_saga_and_pitr`, `oidc_bff_and_stepup`, `cp_entitlement_cas` | Повтор заказа не создаёт вторую БД. Старый писатель не допускается после PITR |
| J4 | `dual_mcp_security_and_j4`, `approval_restart`, `ai_budget_and_chat_rls`, `provisioning_saga_and_pitr` | Тариф и период RESERVE сохраняются, SETTLE учитывается один раз |
| J5 | `reghub_pubhub_install_and_revoke`, `golden_journeys_e2e`, PubHub publication | Подтверждение относится к конкретной доставке. После отзыва сохраняются данные и закрыта запись |

## Порядок и параллелизм

Сначала после допуска W1 выполнить **05a** (инвентаризация схемы). **03a** вести только как read-only инвентаризацию до готовности Paritone, а **04a** открыть после готовности Themeon. **09a** вынести в отдельное окно смены пинов до срока из [ADR перехода Wasmtime](../../decisions/ADR-wasmtime-lts-transition.md). На время смены пинов не совмещать изменения Cargo.lock, WIT и AOT. Дальше брать любой срез с готовыми входами. Номер блока не задаёт порядок исполнения.

| Карточка | Первый результат | Основная зависимость следующего шага |
|---|---|---|
| [W2-01](W2-01.md) | Удержание и передача места | HA до переключения кластера, условия партнёров из 03 |
| [W2-02](W2-02.md) | Цены и скидки на действующем пакете | Схема из 05a, рантайм из 09a для JS |
| [W2-03](W2-03.md) | Совместимость v1 и v2 | Смена владельца только после сверки двух реализаций |
| [W2-04](W2-04.md) | Мобильная навигация | Подпись и миграция проверяются отдельно от макета |
| [W2-05](W2-05.md) | Фактический реестр классов синхронизации | Серверный курсор до начального снимка и повторов |
| [W2-06](W2-06.md) | Совпадение каталога с обработчиками | Учёт расходов до агентов и голоса |
| [W2-07](W2-07.md) | Сверка расчётных слоёв | B6 и владелец расчётов до реальных выплат |
| [W2-08](W2-08.md) | Проверка профиля и изоляции портала | B5 и B3 для коммерческого пилота, J1–J5 до записи в FlexCRM |
| [W2-09](W2-09.md) | Совместимый комплект SDK и хоста | Устойчивый курсор и единый писатель до переноса организаций |

Длинная цепочка до переноса организаций идёт через 03a → 03b → 03c и 03d → 03f → 09d → 09e → 09g. К началу 09d должны быть готовы также 09c и 05c. Пока внешние пакеты недоступны, внутри AiFina можно вести инвентаризацию 05a, сверку инструментов 06a и подготовку 04a. Изменения зависимостей 03b и 09a ставить в разные окна.

## Пакеты первых срезов

Эти четыре пакета являются опорными стартовыми операциями из текущей очереди. Другие независимые срезы можно открыть после них или по отдельному решению. У каждого пакета заранее задана граница, поэтому исполнитель не расширяет её по ходу работы.

| Срез | Pattern и состояние | Locked write-set | Уникальный gate |
|---|---|---|---|
| 03a | `P4 External`, `BLOCKED` до готового Paritone checkout | `WAVE2-DEPENDENCY-MANIFEST.md`, внешний `packages/paritone` и его conformance fixtures. AiFina core не менять | `paritone-conformance run --pg19` на зафиксированном SHA, затем receipt Wire/Schema/Behavior |
| 05a | `P1 Horizontal`, допускается после W1 admission | `crates/aifina-schema-gen/src/rls_manifest/`, `crates/aifina-schema-gen/tests/schema_gen_parity.rs`. Generated migrations не менять, если parity не требует новой миграции | `tools/bin/card-gate.sh -p aifina-schema-gen --base "$SLICE_BASE" --max-added-loc 1100` плюс `cargo run --locked -p aifina-schema-gen -- --check` |
| 04a | `P2 Vertical`, допускается после W1 admission и Flutter toolchain | `apps/aifina-client/lib/src/{routes,cockpit,shell,ui_schema}/`, `apps/aifina-client/packages/aifina_ui/lib/src/atelier.dart`, связанные `test/goldens/`. Rust core не менять | `tools/bin/card-gate.sh` не заменяет `(cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test)` |
| 09a | `P4 External`, отдельное окно pin transition | `Cargo.toml`, `Cargo.lock`, ERP SDK lock/WIT/AOT manifests и ADR evidence. Не менять функциональный код W2 | `cargo test --locked -p aifina-wasm-host --test spawn_blocking_and_dual_engine_test` плюс холодная и прогретая проверка на обеих ревизиях |

- Строка карточки определяет одну проверяемую поставку. Вход `—` означает отсутствие предшественника внутри W2. Буквы относятся к текущему блоку, `05b` означает срез b блока 05. Условные возможности подключать только при выполнении указанного условия. До готовности следующего среза не публиковать его маршрут или кнопку.
- Одновременно один писатель на файл, набор миграций, реестр прав или lock-файл. Сначала контракт поставщика и его тесты, затем зафиксированная ревизия у потребителя. Разным репозиториям назначать отдельные операции и проверки. В текущем окружении отсутствуют соседние `paritone`, `billium-rust`, `portal-kit`, `pubhub` и `themeon`. Перед соответствующей операцией проверить её checkout, SHA и локальные команды. Не создавать пустые репозитории. Это не мешает независимым операциям.
- [Решения владельца](../owner-decisions.v1.json) применять по месту. B1/B2/B4/B7 сохраняют исходные значения. B3 относится к ценам пилота, B5 к промышленному PSP, B6 к комиссии и удержаниям. Примеры сумм и процентов в требованиях пригодны для тестов. Коммерческую конфигурацию фиксировать отдельно.

## JIT-контракт среза

До начала каждого среза исполнитель добавляет в рабочую квитанцию пять полей и сверяет их с текущим `HEAD`:

| Поле | Что фиксируется |
|---|---|
| Pattern | `P1 Horizontal`, `P2 Vertical`, `P3 Migration` или `P4 External` из §2 и обоснование выбора |
| Inputs | Точный SHA AiFina и каждого внешнего checkout, включая lock-файлы и версию toolchain |
| Reads | Минимальный список исходников, ADR, схем и тестов, прочитанных до правки |
| Locked write-set | Файлы и каталоги, которые разрешено менять в этом срезе. Будущие срезы и generated-файлы не входят без явного перечисления |
| Gate | Полная команда §5 с `SLICE_BASE`, пакетами, `--base`, бюджетом LOC и уникальными проверками среза |

Квитанция также перечисляет отложенные проверки с маркером `[PASS-2]`, платформенные ограничения и условные возможности. Если поле нельзя заполнить по живому коду, срез переводится в `BLOCKED` до уточнения. Общие `fmt`, `clippy` и package tests принадлежат `card-gate`. В §5 карточки остаются только проверки, которые не дублируют этот gate. Targeted integration test можно запускать отдельно только для короткого доказательства конкретного пункта, второй package-wide прогон не нужен.

## Обязательное разбиение широких срезов

Ниже перечислены внутренние job-ы. Они не меняют номера 56 задач и нужны, чтобы один исполнитель не смешивал независимых владельцев и разные rollback-пути.

| Срез | Внутренние job-ы | Граница перехода |
|---|---|---|
| 02g | `02g-editor-export`, `02g-oem-profiler`, `02g-cert-agentbench` | Следующий job получает только опубликованный контракт и fixture предыдущего |
| 03d | `03d-paritone-migrate`, `03d-azguard-tenant`, `03d-controllm-billium` | Каждый внешний пакет имеет свой SHA и conformance receipt |
| 04b | `04b-client-shell`, `04b-workbench-vue`, `04b-persona-scenarios` | UI job-ы не меняют Rust и не добавляют новый TSX |
| 04f | `04f-ingest-controls`, `04f-anomaly-matrix`, `04f-batch-reconciliation` | Для каждой ANOM нужен отдельный ожидаемый результат и rollback |
| 05e | `05e-documents`, `05e-stock`, `05e-dictionaries` | Матрица конфликтов и пользовательские действия versioned вместе |
| 06f | `06f-agent-budget`, `06f-agent-surfaces`, `06f-voice-widgets` | Голос и виджеты получают готовый budget/PEP contract |
| 09g | `09g-inventory`, `09g-owner-batches`, `09g-evidence-close` | Catch-all запрещён. Каждый PASS-2 ID имеет владельца, evidence path и статус |

## Канонический web-клиент

Согласно `AGENTS.md` и живому `apps/aifina-web/package.json`, web renderer — Vue 3.5 с `vue-tsc`, Nuxt UI и Vite. Новые изменения в `apps/aifina-web` выполняются в `.vue` и TypeScript-модулях. Существующие `.tsx` относятся к переходному слою и не расширяются без отдельного migration write-set. Упоминания React 19 в старых ADR и gate-тексте считаются устаревшими и не меняют этот контракт.

## Общие §2 и §5

Пути карточек указаны от корня AiFina. Сокращение `aifina-…/src/` означает `crates/aifina-…/src/`. Бюджет относится к добавленным строкам Rust на одну операцию, новый файл до 480 строк. Для внешнего кода и UI без Rust стоит прочерк. Если операция превышает лимит, отделить проверяемый контракт и его тесты от подключения. Не вводить заглушек в рабочий маршрут.

Перед работой получить свежий `SLICE_BASE=$(git rev-parse HEAD)`, сверить зависимости через `aifina-ctx locate` и `slice`. Контракт домена и порты остаются без драйверов. Бизнес-записи идут через `CommandBus`, чтение через `SemanticQuery`. Для общих таблиц один `aifina_schema_gen::TableSpec`, PG19 через `TenantTx` с 8 GUC и парными политиками FORCE RLS для `axioma_app`, SQLite3MC через `LocalImmediateTx` с фильтрами организации и арендатора. Проверить обновление заполненной БД, `PRAGMA foreign_key_list`, изоляцию, откат и повтор после рестарта. Использовать один `aifina_testkit::TestPg19` через `OnceLock` на файл.

Локальная работа в одном свободном слоте из корня репозитория. Для второго процесса выбрать другой слот. PostgreSQL занимают только a и b. Блокировка живёт до выхода из подоболочки.

```bash
(
  set -euo pipefail
  source plan/supervisor-kit/cargo-env.sh
  state=${AIFINA_SUPERVISOR_STATE_DIR:-"$HOME/.local/state/aifina-supervisor"}
  slot=a
  mkdir -p "$state"
  exec 8>"$state/.slot-$slot.lock"
  flock -n 8 || exit 1
  export CARGO_TARGET_DIR="$state/cargo-target-$slot"
  plan/supervisor-kit/disk-guard.sh --artifacts-only --prune-slot "$slot" --own-slot "$slot"
  cargo fmt --all -- --check
  cargo run --locked -p aifina-ctx -- verify-freshness
  # Здесь выполнить команды выбранного среза.
  plan/supervisor-kit/disk-guard.sh --check-only
)
```

После тяжёлой проверки освободить старые тестовые бинарники тем же вызовом `--artifacts-only --prune-slot "$slot" --own-slot "$slot"` под удерживаемой блокировкой. Без блокировки убрать `--own-slot`, тогда скрипт сам пропустит занятый слот. При обычной очистке дубликаты библиотек моложе двух часов сохраняются для повторных сборок, Clippy и тестов. Ниже 30 ГиБ скрипт снимает эту отсрочку и проверяет свободные соседние слоты. Ниже 20 ГиБ запуск останавливается. Не очищать общий target целиком.

В Linux для проверки парсера нужны `bwrap` и делегированные контроллеры cgroup v2 `memory` и `pids`. В WSL с пользовательским systemd из той же подоболочки выполнить `cargo build --locked -p aifina-parser-worker`, затем `AIFINA_PARSER_WORKER_BIN="$CARGO_TARGET_DIR/debug/aifina-parser-worker" systemd-run --user --scope -p Delegate=yes -- cargo test --locked -p aifina-api --lib`. Сохранить ограничения песочницы.

В каждой карточке §5 указывает дополнительную проверку. Для Rust выполнить `cargo clippy --locked -p <пакет> --all-targets -- -D warnings` и `cargo test --locked -p <пакет>` по затронутым пакетам. После изменения индексируемых исходников обновить `cargo run --locked -p aifina-ctx -- build` и перепроверить свежесть. Для DDL выполнить `cargo test --locked -p aifina-schema-gen` и `cargo run --locked -p aifina-schema-gen -- --check`. Вторая команда побайтово сверяет все 13 файлов выпуска, включая обе копии PostgreSQL `0003`. Физический `0003` содержит 382 таблицы PostgreSQL и 381 таблицу SQLite. Число 388 относится к логическому baseline release в `baseline_table_specs()`, а ещё 11 таблиц добавлены последующими миграциями. Эти значения нельзя смешивать в одном отчёте. Новые изменения проводить отдельной миграцией. Команда `--emit-migrations` восстанавливает отсутствующие файлы выпуска и прекращает работу при расхождении с существующими. Штатный финальный контроль карточки в отдельном запуске с разрешённым линтером проекта — `tools/bin/card-gate.sh -p <пакет> --base "$SLICE_BASE" --max-added-loc <бюджет>` с повторением `-p` для каждого затронутого пакета. При локальной работе без CI использовать прямые команды Cargo.

Только при изменении соответствующего клиента выполнить `(cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test)` или `(cd apps/aifina-web && pnpm run typecheck && pnpm test)`. Для внешней операции использовать тестовый раннер её зафиксированной версии. В отчёте приложить точную команду, результат §6 и подтверждение отката при смене владельца или хранилища. Запуск без нужной платформы, ключа или сервиса оставить явно непроверенным.
