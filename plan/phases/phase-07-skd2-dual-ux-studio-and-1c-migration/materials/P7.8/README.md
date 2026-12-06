# P7.8 — Детализированные инженерные материалы (`materials/P7.8/`)

> **Карточка задачи:** [`P7.8-migration-dual-000-ai-coa-mapper-3gate-and-parallel-run.md`](../../P7.8-migration-dual-000-ai-coa-mapper-3gate-and-parallel-run.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`25-onec-3gate-recon-dual-000-and-parallel-run.md`](./25-onec-3gate-recon-dual-000-and-parallel-run.md) | 239 | 3-гейтовая сверка `mig_3gate_recon` (Gate 1: пообъектный count/hash, Gate 2: ОСВ по счетам БУ/НУ до копейки с двойным счётом `000`, Gate 3: регистры НДС/КУДиР/ЕНС/партий), карантинный журнал нераспознанных объектов, протокол параллельного ведения и точка cutover с криптографическим актом сверки. |
