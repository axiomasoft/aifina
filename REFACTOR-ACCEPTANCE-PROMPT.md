# Промпт для независимой приёмки второй итерации аудита

Проведи приёмку ветки `refactor/audit-p42-hardening` репозитория `axiomasoft/aifina` относительно `d2ff13e9c3a79666e1b05a10b1b9082f2174f208`. Запиши полный SHA проверяемой вершины. Работай в отдельном checkout. Если ветка передана через Git bundle, проверь его в клоне с базовым коммитом командой `git bundle verify "$bundle"`, сверь `git bundle list-heads "$bundle"` с SHA из сообщения о передаче и получи вершину через `git fetch "$bundle" refs/heads/refactor/audit-p42-hardening`. В отдельном checkout выполни `git switch --detach FETCH_HEAD` и проверь `git rev-parse HEAD`. Сначала прочитай `plan/00-ARCHITECTURE-OVERRIDE.md`, затем `AGENTS.md`, `plan/ARCH-AUDIT-AND-REFACTOR-PROMPT.md`, `REFACTOR-AUDIT-REPORT.md` и `TECH_DEBT.md`. Сверяй утверждения отчёта с вызовами штатных команд, условиями SQL, транзакциями и проверками на обоих хостах. Карточка P4.3 и новые USN/KUDIR-модули принадлежат параллельной работе.

## Инварианты для проверки

1. Сверь исходное событие, налоговый регистр и запечатанные проводки в обеих валютах. Пример 1,23 USD по 90 RUB/USD даёт 22 цента и 1 996 копеек. Два вычета по другой фактуре дают 1 258 + 1 257, исторический первый вычет в 1 260 оставляет 1 255. Общий итог — 2 515. Проверь нулевую функциональную долю, перепривязку чужого основания, полное красное сторно, частичную обратную проводку и `tax.reverse`.
2. При двух одинаковых валютных авансах сверяй `open_item_id`, договор, контрагента, фактическую ногу распределения, обе суммы и печать. Проверь одновременные команды, повтор с новым ключом, отмену, дополнительный лист поданного квартала и `REWIND_FULL` после отгрузки задним числом. Вновь распределённый ранее заявленный вычет должен ссылаться на новую ногу. Если платёж позже отгрузки, проверь `RetroReclass` и последующую отмену через доплист исходного квартала. Сверь единственную продажу по исходной СФ, обратные ставки и остатки каждого аванса.
3. Установи схему P4.1 из зафиксированной фикстуры, примени штатное обновление и переоткрой обе БД. Проверь старые строки, оба индекса книги покупок, ограничения и снимок при отключённой льготе с долей 42 000 ppm. Проверь восстановление книги поданного периода, порядок внешних ключей и перенос байтов `.atcp` в снимке и журнале изменений.
4. Добавь январскую проводку по 68.02 после мартовского закрытия. Проверь новый запуск, замену проводок, повтор без изменений и отсутствие пересчёта от операций другого квартала или счёта. Компенсирующая пара должна менять watermark при прежнем сальдо.
5. Проверь отказ в середине записи покупки на HTTP/PG и native/SQLite. Сравни строки по тому же документу и ключу, сними инъекцию и выполни идентичный запрос дважды. Свяжи налоговое событие, GL, печати, книгу, outbox и квитанцию. В PostgreSQL проверь состояние освобождённой брони TX1.
6. Проверь граф зависимостей `aifina-ports`, размер рукописных Rust/SQL-файлов до 450 физических строк и отсутствие изменений P4.3. Сверь каталог примитивов и карточки P4.4, P4.5 и P4.7. Отдельно сверь конкурентный перенос и освобождение write fence на PostgreSQL.

## Команды приёмки

Подготовь Rust 1.99.1, цель `wasm32-wasip2`, Docker с PostgreSQL 19, SQLite3MC и зависимости parser worker по README. Используй общий абсолютный `CARGO_TARGET_DIR` и `AIFINA_BUILD_LOCK`. Команды выполняются из корня репозитория в Bash.

```bash
set -euo pipefail
manifest=crates/aifina-rs/Cargo.toml
cargo_run() { flock -s "$AIFINA_BUILD_LOCK" cargo "$@"; }
cargo_run build --manifest-path "$manifest" --release --locked --target wasm32-wasip2 -p aifina-pack-ru-wasm
export AIFINA_RU_VAT_COMPONENT="$CARGO_TARGET_DIR/wasm32-wasip2/release/aifina_pack_ru_wasm.wasm"
cargo_run build --manifest-path "$manifest" -p aifina-parser-sandbox --bin aifina-parser-worker
export AIFINA_PARSER_WORKER_BIN="$CARGO_TARGET_DIR/debug/aifina-parser-worker"
cargo_run run --manifest-path "$manifest" -p aifina-ctx -- build
cargo_run run --manifest-path "$manifest" -p aifina-ctx -- verify-freshness
git diff --exit-code HEAD -- architecture/generated/ast-facts.json
cargo_run run --manifest-path "$manifest" -p aifina-schema-gen -- --check
cargo_run fmt --manifest-path "$manifest" --all -- --check
cargo_run clippy --manifest-path "$manifest" --workspace --all-targets -- -D warnings
packages=(api authz ci client-bridge core crypto-gost ctx launcher ledger licensing migration olap org pack-ru-connector parser-sandbox partners render schema-gen store-pg store-sqlite tax testkit wasm-host xml-xsd)
args=()
for pkg in "${packages[@]}"; do args+=(-p "aifina-$pkg"); done
RUST_TEST_THREADS=1 cargo_run test --manifest-path "$manifest" "${args[@]}"
cargo_run build --manifest-path "$manifest" -p aifina-ci
tools/bin/card-gate.sh --base d2ff13e --max-file-loc 450 --max-added-loc 65000 --skip-tests "${args[@]}"
```

Для быстрой адресной перепроверки бухгалтерских проводок используй `cargo test` с `-p aifina-api --test vat_pg_restart -p aifina-client-bridge --test vat_sqlite_restart` и теми же переменными окружения. Сценарии создают изолированные базы и ставят `2026.2.1-test.1` через реальную проверку TUF. Для опубликованной сборки `2026.2.0` известны происхождение подписи, хеши восьми файлов и несовместимость 14 правил. Если доступен оригинальный WASI, передай его в `AIFINA_RU_VAT_RELEASE_COMPONENT` примеру `verify_vat_release` и отдельно запиши результат проверки байтов и разбора правил.

Верни `APPROVED` или `CHANGES REQUESTED`, проверенный SHA, результаты фактически исполненных команд и сведения о производственном пакете. Для каждого блокирующего замечания укажи сценарий, наблюдаемое расхождение, файл и строку. Работу по слиянию оставь владельцу.
