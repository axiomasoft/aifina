# P12.5 — Детализированные инженерные материалы (`materials/P12.5/`)

> **Карточка задачи:** [`P12.5-vopr-10k-stateful-chaos-f01-f15-and-90pct-mutation-suite.md`](../../P12.5-vopr-10k-stateful-chaos-f01-f15-and-90pct-mutation-suite.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`28-vopr-10k-dst-f01-f15-chaos-and-mutants-toml.md`](./28-vopr-10k-dst-f01-f15-chaos-and-mutants-toml.md) | 832 | Полная реализация **`crates/aifina-vopr`** (Deterministic Simulation Testing на 10 000 сидов): детерминированный `SimClock`, `SimRng` (`ChaCha8Rng`), виртуальная сеть и диск с разрывом питания/fsync-reordering, **полная таблица 15 DST-инжекторов `DST-F01..DST-F15`** (строго разведённых с интеграционными `F01..F15` в `aifina-chaos`!), 12 проверяемых инвариантов бухучёта/БД на каждом шаге симуляции, shrinking контрпримера по `seed`, и готовый конфиг `crates/aifina-rs/.config/mutants.toml` (`cargo-mutants >= 90%` kill rate на ядре). |
