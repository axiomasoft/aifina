# Промпт на приёмку рефакторинга ядра AiFina

Прими ветку `origin/refactor/core-architecture-hardening` в `axiomasoft/aifina`. Она содержит структурные изменения существующего PASS-1. База аудита — `965b9120`. Начни с `plan/00-ARCHITECTURE-OVERRIDE.md` и `AGENTS.md`. Зафиксируй полученный SHA и используй отдельное рабочее дерево. Исправляй подтверждённые дефекты и мелкие интеграционные расхождения. Бизнес-правила и матрицы §6-PASS2 оставь для профильных карточек.

## Совместимость с текущим main

За время работы в main появились новые карточки. Сравни обе вершины через `git merge-tree --write-tree`. При интеграции сохрани историю опубликованной ветки. На `7a9ceee9` было четыре пересечения в исходниках:

- В `aifina-store-pg/src/migration/table_io/catalog.rs` сохрани новые кадровые таблицы из main и полный порядок зависимостей этой ветки. Штатный тест каталога сверяет состав и внешние ключи.
- В `aifina-store-sqlite/Cargo.toml` сохрани зависимости торговой конфигурации и тестов из main вместе с общими workspace-зависимостями и opt-in fixtures из ветки.
- В `aifina-store-sqlite/src/adapters/schema_upgrade.rs` сохрани установку родителей строк документов до зависимых складских объектов и регистрацию CDC по фактически установленным таблицам.
- В `packs/ru/connector/src/tks/delivery.rs` учти новый вызов из `sedo/delivery.rs`. Обе подсистемы должны пользоваться общей подготовкой запроса. Для TKS локальная проверка URI и TLS-пина должна завершаться до перехода из QUEUED в SENT.

Проверь также новые потребители конструкторов DDL из main после переноса конструкторов в `dual_db_ddl_generator`. Обнови ветку по реальному коду, если main продвинулся дальше. Конфликты в производных файлах разрешай запуском генераторов.

## Проверки приёмки

Работай с отдельным `CARGO_TARGET_DIR` и манифестом `crates/aifina-rs/Cargo.toml`. При необходимости собери штатные бинарники `aifina-parser-worker`, `aifina-parser-sandbox` и RU-гость `aifina-pack-ru-wasm` для `wasm32-wasip2 --release`. Для сборки libxml2 на машине проекта доступен `~/.local/state/aifina-supervisor/vendor-cache/libxml2-2.15.4.tar.gz` через `AIFINA_LIBXML2_TARBALL`.

1. На итоговом дереве выполни `cargo fmt --all -- --check`, scoped `cargo clippy --lib --tests -- -D warnings` и `cargo test --lib` с указанным манифестом и отдельным `-p` для каждого затронутого пакета. В исходной ветке это `aifina-{api,authz,bridges,ci,client-bridge,config-payroll,core,launcher,ledger,org,pack-ru-connector,parser-sandbox,ports,schema-gen,store-pg,store-sqlite,testkit}`. Оцени состав ещё раз после совмещения с main.
2. Для `aifina-ci --lib` укажи архивный RU-компонент через `AIFINA_RU_VAT_COMPONENT`. Сверь SHA-256 с `wasm_module_sha256` в подписанном релизе `2026.4.1`. На машине проекта совпадающий файл — `~/.local/state/aifina-supervisor/accept-ci-quality-signing/aifina_pack_ru_wasm.wasm`. Остальные тесты используют локально собранный гость. У `aifina-testkit --lib` исключи только Docker-тест `-- --skip pg19::tests::shared_server_is_removed_after_owner_exit_or_kill`.
3. Проверь обновление заполненной SQLite (`--test metadata_upgrade`), календарные месяцы, повтор TKS, конкурентные записи WORM, закрытые начисления и сортировку кадровых списков. Для табеля тест на 511 смен проверяет запросы, дубликат на границе пакетов и откат. У взаиморасчётов проверь порядок строк и число чтений. Запусти переименованные быстрые цели `payroll_lite` и `authorization_invariants`.
4. Выполни `tools/bin/check-clean-core.sh`, `aifina-ci workspace-boundaries`, `aifina-ci deny-check` и `.github/scripts/rust-test-shard.sh --check`. На базе аудита было 12 согласованных архитектурных исключений и шесть прежних сообщений глобального lint (четыре T13, два L06). Сравни результаты по правилу, файлу и сообщению. Сохрани тестовые утверждения и строгость проверок.
5. Если менялись схемы, выполни `aifina-schema-gen --emit-migrations` и `--check`. Выполни `aifina-ctx build` и `verify-freshness`. Вывод `aifina-server --dump-openapi` сверь побайтово с `contracts/openapi/aifina-v1.openapi.json`. Изменения генераторов и их выходных файлов фиксируй раздельно.
6. Не запускай GitHub Actions, Docker PG19 E2E, полный workspace E2E и mutation tests. Зафиксируй мелкие исправления атомарными коммитами с `Why:`, `What:`, `Impact:`. Передай SHA принятой вершины, результаты проверок, исправления и подтверждённые остатки. При наличии блокера укажи воспроизводящую команду и файл.
