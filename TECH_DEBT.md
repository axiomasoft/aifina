# Технический долг

Открытых записей по аудиту `P03..P4.1` нет (16/16 закрыты).

## Закрытые остаточные пункты `P3.7.review.r2.out` (сверка на машине супервизора)

1. **`R1 B2` — выбор правил другого пакета/режима и округления `PROFIT_TAX` для нормативов:** в `aifina-ledger::adapters::month_close::policy_storage` и обоих адаптерах (`aifina-store-pg` / `aifina-store-sqlite` `adapters/month_close/policy_loader.rs`) резолвер привязан к применимому проверенному пакету и режиму организации (`tax_filing_unit` / `tax_pack_install` / `fin_statutory_policy_version` / `core_organization.settings` / `OrgClosePolicyElections.tax_regime_code`), запрещает смешивание правил между пакетами или режимами (при неоднозначности возвращает `422 aifina.ledger.ambiguous_tax_pack`) и переносит индивидуальный `RoundingMode` каждого правила (`normative_fot_rounding`, `normative_rev_rounding`, `loss_carryforward_rounding`). Покрыто быстрым unit-тестом `conflicting_packs_bind_single_regime_and_preserve_per_rule_rounding`.
2. **`R1 B2` — пропущенный квартальный график НДС (`vat_170: None`) превращался в нулевой снимок Stage 6V:** в `MonthCloseDagOrchestrator::execute` и `resolve_period_vat_170_plan` на конец квартала требуется явный график `vat170` (при `None` — отказ `422 aifina.ledger.missing_vat170_schedule` до записи `fin_month_close_run`), при этом явный нулевой график неактивного квартала сохраняется штатно. Покрыто `stage4_aggregates_by_rule_before_ceiling_and_quarter_end_vat_requires_schedule`.
3. **`R1 B3` — повторное расходование годового лимита Stage 4 несколькими строками одного правила:** `evaluate_stage_4_normative_expenses` агрегирует строки по `norm_code` до применения годового потолка (отклоняя противоречивые ненулевые `ytdBaseMinor`), применяет лимит и живой ФОТ однократно на правило и формирует итоговую проводку НУ строго в пределах потолка. Покрыто `stage4_aggregates_by_rule_before_ceiling_and_quarter_end_vat_requires_schedule`.
4. **`R1 M2` / `R1 M3` — полнота снимков отката при замене закрытия и сверка замороженной HTTP-квитанции:** `capture_pg_rollback_snap` (`month_close_pg_restart/guards_and_upgrade.rs`) и `capture_rollback_snap` (`month_close_sqlite_restart/guards_and_upgrade.rs`) сравнивают детерминированное упорядоченное по ключам содержимое строк всех затронутых таблиц, включая `fin_journal_line`; `month_close_pg_restart.rs` читает сохранённую квитанцию из `cmd_receipt.result_json` после сброса первого HTTP-ответа и сверяет полный канонический `data` при повторе на новом экземпляре хоста.

### P4.2a (RU VAT 22% Pure Core, WASM & Schema) — R2 ACCEPTED (MAX_ROUNDS=2) Notes (closing in P4.2b)
- `packs/ru/atcp/report_mappings.json:3`: map `KND1151001` to a guest procedure accepting `filing_batch::Batch` shape.
- `packs/ru/connector/src/vat/vat_books_1137_service.rs:193`: check main-sheet `FILED_LOCKED` (`409 period_locked`) BEFORE `422 deduction_period_too_early`.
- `packs/ru/wasm/src/vat/separate_5pct_types.rs:281`: distinguish OS (`19.01`) vs NMA (`19.02`) input VAT account role when `is_os_nma = true` and `input_vat_account` is omitted.
- `crates/aifina-rs/crates/aifina-schema-gen/sql/ru_vat_{pg,sqlite}_guards.sql`: enforce agreement between book row `filing_unit_id` and invoice tax event's `filing_unit_id` before lock check.
- `packs/ru/connector/src/lib.rs:28`: wire publisher key delegation / trust root cleanly in `P4.2b` installer E2E.
