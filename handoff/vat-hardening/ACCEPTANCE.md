# Правила приёмки аудита и исправлений НДС

В отдельном чистом клоне `axiomasoft/aifina` выполни команды из корня в Bash. Для сравнения нужна история до базового коммита. Сохрани напечатанный SHA для итогового вердикта.

```bash
set -euo pipefail
branch=refactor/audit-p42-hardening
base=d2ff13e9c3a79666e1b05a10b1b9082f2174f208
git fetch origin "refs/heads/$branch:refs/remotes/origin/$branch"
git switch "$branch"
git merge --ff-only "origin/$branch"
test "$(git rev-parse HEAD)" = "$(git rev-parse "origin/$branch")"
git merge-base --is-ancestor "$base" HEAD
git rev-parse HEAD
```

Сверяй утверждения отчёта с обработчиками команд, условиями SQL, границами транзакций и наблюдаемыми результатами на обоих хостах. [Исходное задание](PROMPT.md) · [Протокол аудита, §4](../../plan/ARCH-AUDIT-AND-REFACTOR-PROMPT.md) · [Результаты разработки](../../REFACTOR-AUDIT-REPORT.md)

## Инварианты для проверки

1. Сверь исходное событие НДС, налоговый регистр и запечатанные проводки в обеих валютах. При сумме 1,23 USD, курсе 90 RUB/USD и ставке 22/122 ожидаются 22 цента в валюте документа и 1 996 копеек в функциональной валюте.
2. При двух одинаковых валютных авансах сверяй `open_item_id`, договор, контрагента, фактическую ногу распределения, обе суммы и печать. Проверь одновременные команды, повтор с новым ключом, отмену, дополнительный лист поданного квартала и `REWIND_FULL` после отгрузки задним числом. Вновь распределённый ранее заявленный вычет должен ссылаться на новую ногу. Если платёж позже отгрузки, проверь `RetroReclass` и последующую отмену через доплист исходного квартала. Сверь единственную продажу по исходной СФ, обратные ставки и остатки каждого аванса.
3. Проверь второй частичный вычет по валютной фактуре. Два вычета дают 1 258 + 1 257 копеек. Если исторический первый вычет составил 1 260, второй получает 1 255. Итог в обоих случаях равен 2 515. Проверь нулевую функциональную долю, попытку привязать чужое основание, полное красное сторно, частичную обратную проводку и `tax.reverse`.
4. Установи схему P4.1 из зафиксированной фикстуры, примени штатное обновление и переоткрой обе БД. Проверь старые строки, оба индекса книги покупок, ограничения и значение `barrier_5pct_passed` при отключённой льготе с долей 42 000 ppm. Проверь восстановление книги поданного периода, порядок внешних ключей и перенос байтов `.atcp` в снимке и журнале изменений.
5. Добавь январскую проводку по 68.02 после мартовского закрытия. Проверь новый запуск, замену проводок, повтор без изменений и отсутствие пересчёта от операций другого квартала или счёта. Компенсирующая пара должна менять watermark при прежнем сальдо.
6. Проверь отказ в середине записи покупки на HTTP/PG и native/SQLite. Сравни строки по тому же документу и ключу, сними инъекцию и выполни идентичный запрос дважды. Свяжи налоговое событие, GL, печати, книгу, outbox и квитанцию. В PostgreSQL проверь состояние освобождённой брони TX1.

Сверь граф зависимостей `aifina-ports`, предел в 450 физических строк для рукописных Rust/SQL-файлов, каталог примитивов и карточки P4.4, P4.5 и P4.7. Проверь, что дифф обходит P4.3 и модули USN/KUDIR. Проверь конкурентный перенос и освобождение write fence на PostgreSQL. Отдельно укажи результат полного импорта заполненного VAT-сценария в пустую SQLite, если удалось его выполнить.

## Команды приёмки

Выполни настройку Rust 1.99.1, общего Cargo-кеша, блокировки и системных зависимостей parser worker по README. Для тестов нужны Docker с PostgreSQL 19 и SQLite3MC. Выполняй блоки в одной сессии Bash из корня checkout с экспортированными абсолютными `CARGO_TARGET_DIR` и `AIFINA_BUILD_LOCK`. [Настройка среды на Linux](../../README.md#сборка-rust-на-linux)

```bash
set -euo pipefail
rustup target add wasm32-wasip2 --toolchain 1.99.1
manifest=crates/aifina-rs/Cargo.toml
cargo_run() { flock -s "$AIFINA_BUILD_LOCK" cargo "$@"; }
cargo_run build --manifest-path "$manifest" --release --locked --target wasm32-wasip2 -p aifina-pack-ru-wasm
export AIFINA_RU_VAT_COMPONENT="$CARGO_TARGET_DIR/wasm32-wasip2/release/aifina_pack_ru_wasm.wasm"
cargo_run build --manifest-path "$manifest" -p aifina-parser-sandbox --bin aifina-parser-worker
export AIFINA_PARSER_WORKER_BIN="$CARGO_TARGET_DIR/debug/aifina-parser-worker"
cargo_run test --manifest-path "$manifest" -p aifina-api --test vat_pg_restart
cargo_run test --manifest-path "$manifest" -p aifina-client-bridge --test vat_sqlite_restart
```

Оба адресных теста создают изолированные базы и ставят тестовый выпуск `2026.2.1-test.1` через реальную проверку TUF. Для полного прогона по §4 используй тот же кеш.

```bash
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

Для производственного выпуска `2026.2.0` отдельно укажи, какие проверки удалось выполнить. В опубликованных 14 правилах отсутствует поле `entry_kind`. Если доступен оригинальный WASI, задай `AIFINA_RU_VAT_RELEASE_COMPONENT` с абсолютным путём к нему и выполни команду ниже. Зафиксируй результат сверки подписи, хешей и разбора правил. [Сведения об оригинале и условия закрытия долга](../../TECH_DEBT.md)

```bash
cargo_run run --manifest-path "$manifest" -p aifina-pack-ru-connector --example verify_vat_release
```
