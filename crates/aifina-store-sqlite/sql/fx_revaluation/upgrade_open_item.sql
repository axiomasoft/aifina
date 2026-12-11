-- SQLite 3.54+ STRICT `fin_open_item` CHECK relaxation for FX/UE open-base growth runs atomically
-- inside `aifina_store_sqlite::adapters::settlement::migration::ensure_fin_open_item_fx_bounds`
-- (table rebuild preserving rows, FKs, indexes, triggers, verified via PRAGMA foreign_key_check).

CREATE VIEW IF NOT EXISTS fx_revaluation_schema_version AS SELECT 1 AS version;
