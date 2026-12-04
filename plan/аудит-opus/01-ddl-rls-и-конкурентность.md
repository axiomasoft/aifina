# Зона 1 — Физический DDL, паритет PG 19 FORCE RLS ↔ SQLite STRICT, триггеры и конкурентность

> Я прочитал заданные диапазоны одним параллельным батчем. Замечания, закрытые в `AUDIT-CLOSURE-LEDGER.md` (§4, `A2-1a..A2-E5`), не повторяю. Ниже только новые находки.

## 1. Найденные скрытые дефекты, гонки и краевые парадоксы

### [OPUS-Z1-01] Миграция `0002` не применится: триггер создаётся дважды
- **Критичность:** `High` (блокирует запуск)
- **Локализация:** `0002...sql`, строки 584–586 и 592–594, `trg_worm_fin_entry_seal`.
- **Механизм отказа:** второй `CREATE TRIGGER trg_worm_fin_entry_seal` падает с `42710 trigger already exists`. Вся транзакция `BEGIN…COMMIT` откатывается. В итоге на PG нет ни таблиц журнала, ни RLS. Тест паритета либо сразу красный, либо (что хуже) молча гоняется на SQLite.
- **Точное решение:** удалить строки 592–594. Добавить недостающие `BEFORE TRUNCATE` для `fin_entry_seal`, `fin_dimension_set`, `fin_dimension_set_entry`, `fin_settlement_allocation`, `pii_vault_destruction_act`. В CI нужен гейт «миграции `0001..0003` применяются на чистом PG 19 и повторно на уже мигрированной базе».

### [OPUS-Z1-02] Скрытая чувствительная нога проводки проходит `I1a` и проверку `ERR_SENSITIVE_ASYMMETRY`
- **Критичность:** `High`
- **Локализация:** `0001`, строки 264–266 (`v_sens_predicate`) и 306–311 (`v_insert_check` без sensitivity-предиката). `0002`, строки 357–435: `fn_enforce_journal_entry_dual_balance` работает как `SECURITY INVOKER`.
- **Механизм отказа:** актор с `axioma.read_sensitive=false` вставляет три строки одной проводки:
  - `L1` Дт 26 на 100 000 коп. (`is_sensitive_entry=false`);
  - `L2` Кт 70 на 100 000 коп. (`false`);
  - `L3` Дт 70 на 5 000 000 коп. (`true`).

  Политика INSERT строку `L3` пропускает, потому что предиката чувствительности в ней нет. Отложенный триггер при `COMMIT` выполняет `SELECT` под RLS вызывающего и видит только `L1`, `L2`. Отсюда `v_sens_true_count=0`, Дт = Кт, `COMMIT` проходит. В книге остаётся несбалансированный Дт 70 на 5 млн. Тот же эффект достигается и без вставки: `set_config('axioma.read_sensitive','false',true)` прямо перед `COMMIT`. Отложенные триггеры читают состояние GUC **на момент фиксации**, а не на момент вставки.
- **Точное решение:**
  1. В `v_insert_check` добавить `v_sens_predicate`: запрет записывать то, что актор не вправе читать.
  2. Вердикт инвариантных триггеров не должен зависеть от scope актора, см. `OPUS-Z1-03`.

### [OPUS-Z1-03] Потолок `I3` считается по RLS-срезу актора; простой переход на `SECURITY DEFINER` ломает всё в обратную сторону
- **Критичность:** `High`
- **Локализация:** `0002`, строки 469–551 (`fn_enforce_red_storno_ceiling_i3`, `SUM` в строках 522–530). Политика `fin_journal_line` с `direction_id` + `is_sensitive_entry`: строка 621.
- **Механизм отказа:** исходная строка `L0` = 100 000 коп. по направлению `D1`.
  - Актор A со scope `*` делает красное сторно `S1` на −100 000 с `direction_id=D2`. `I3` равенство аналитики не проверяет (см. `OPUS-Z1-05`).
  - Актор B со scope `D1` делает `S2` на −100 000 с `direction_id=D1`. Его `SUM` видит только `S2`: 100 000 ≤ 100 000, проверка пройдена.
  - Итого сторнировано 200 % исходной суммы.

  Парадокс «очевидного» исправления: если пометить функцию `SECURITY DEFINER` с текущим владельцем `aifina_owner`, то при `FORCE RLS` для этой роли нет ни одной политики (все `TO axioma_app`). Значит, 0 видимых строк, и **каждая** проводка падает с `ERR_LEDGER_MIN_LINES` / `I3_INVALID_STORNO_TARGET`. Это отказ в обслуживании, а не дыра, но и не решение.
- **Точное решение:** выделенная роль-гарант без `BYPASSRLS`, с собственной парой политик, которые фильтруют только по тенанту:
```sql
CREATE ROLE aifina_ledger_guard NOLOGIN NOSUPERUSER NOBYPASSRLS;
GRANT USAGE ON SCHEMA public, axioma TO aifina_ledger_guard;
GRANT SELECT ON public.fin_journal_line, public.fin_journal_entry,
               public.fin_account_version, public.fin_entry_seal TO aifina_ledger_guard;
-- для каждой из 4 таблиц:
CREATE POLICY axg_guard_tenant ON public.fin_journal_line AS RESTRICTIVE FOR SELECT
  TO aifina_ledger_guard USING (org_id = (SELECT axioma.current_org_id()));
CREATE POLICY axg_guard_read   ON public.fin_journal_line AS PERMISSIVE  FOR SELECT
  TO aifina_ledger_guard USING (true);
ALTER FUNCTION axioma.fn_enforce_red_storno_ceiling_i3() SECURITY DEFINER;
ALTER FUNCTION axioma.fn_enforce_red_storno_ceiling_i3() SET search_path = pg_catalog, public, axioma;
ALTER FUNCTION axioma.fn_enforce_red_storno_ceiling_i3() OWNER TO aifina_ledger_guard;
REVOKE EXECUTE ON FUNCTION axioma.fn_enforce_red_storno_ceiling_i3() FROM PUBLIC;
-- то же для fn_enforce_journal_entry_dual_balance и fn_forbid_line_append_after_seal
```
`install_paired_force_rls` должна атомарно ставить и `axg_guard_*`: сейчас процедура удаляет только свои 7 имён, поэтому повторный вызов guard-политики не тронет, а новые таблицы останутся без них.

### [OPUS-Z1-04] Сторно на уровне заголовка (`reversal_of_id`) и на уровне строки (`storno_of_line_id`) никак не связаны: возможен двойной разворот
- **Критичность:** `High`
- **Локализация:** `0002`, строки 247–249 (`fin_entry_full_storno_once_uq`) и 480–482. `0004`, строки 317–319 и 648–651.
- **Механизм отказа:**
  1. `E1`: Дт 60 Кт 51 на 100 000 коп. (строки `L1`, `L2`).
  2. `S1`: `entry_kind='storno'`, `reversal_of_id=E1`, красные строки по −100 000 с `storno_of_line_id IS NULL`. Это допустимо, потому что `I3` срабатывает только при `storno_of_line_id IS NOT NULL`, и потолок не задействуется.
  3. `S2`: `entry_kind='regular'`, строки с `storno_of_line_id=L1/L2` по −100 000. В `SUM` попадает только `S2`, проверка пройдена.

  Итог: −200 %. Возможен и обратный парадокс. Если частичное сторно помечено `entry_kind='storno'` + `reversal_of_id`, уникальный индекс запрещает **второе частичное**. Если не помечено, индекс не видит частичных вовсе, и «полное после частичного» отклоняется по `I3_STORNO_OVERFLOW` (100 % + частичное > 100 %). Понятия «сторно остатка» в модели нет. Кроме того, строки сторно `E1` могут ссылаться на строки `E2`.
- **Точное решение:** ввести `storno_scope TEXT CHECK (storno_scope IN ('full','partial'))` в `fin_journal_entry` и связующий триггер:
```sql
-- для entry_kind='storno': каждая строка обязана иметь storno_of_line_id,
-- и orig.entry_id = header.reversal_of_id; для is_red_storno-строк вне storno-entry — запрет.
CREATE UNIQUE INDEX fin_entry_full_storno_once_uq ON public.fin_journal_entry (org_id, book_code, reversal_of_id)
  WHERE entry_kind = 'storno' AND storno_scope = 'full';
```
«Полное» сторно определить как «доводит использованный потолок до `cap` по **всем** строкам `orig`» (через счётчик из `OPUS-Z1-07`). Тогда полное после частичного автоматически становится сторно остатка, а любое сторно после полного отсекается насыщенным потолком.

### [OPUS-Z1-05] Красное сторно не сохраняет аналитику, валюту, чувствительность и направление
- **Критичность:** `High` (субкниги и тайна зарплаты)
- **Локализация:** `0002`, строки 505–509 (проверяются только `side` и `account_version_id`). `0004`, строки 664–673.
- **Механизм отказа:**
  - (а) Сторно строки «62 / Покупатель A» с `party_id=B`: ГК сходится, а в субкниге у B минус, у A вечный долг.
  - (б) `currency='USD'` против исходного `RUB`: потолок `ABS(amount_minor)` сравнивает несопоставимые единицы.
  - (в) Сторно строки ФОТ (`is_sensitive_entry=true`, 350 000) с `is_sensitive_entry=false` публикует −350 000 всем бухгалтерам, и оклад восстанавливается вычитанием. Проверка `ERR_SENSITIVE_ASYMMETRY` работает в пределах проводки и это не ловит.
- **Точное решение:** в `I3` (PG и SQLite) добавить условие:
```sql
IF NEW.is_red_storno AND (NEW.currency, NEW.party_id, NEW.contract_id, NEW.direction_id, NEW.article_id,
    NEW.dimension_set_id, NEW.is_sensitive_entry, NEW.tax_diff_code, NEW.pbu18_origin)
  IS DISTINCT FROM (v_orig.currency, v_orig.party_id, v_orig.contract_id, v_orig.direction_id, v_orig.article_id,
    v_orig.dimension_set_id, v_orig.is_sensitive_entry, v_orig.tax_diff_code, v_orig.pbu18_origin)
THEN RAISE EXCEPTION 'I3_RED_STORNO_ANALYTIC_MUTATION' USING ERRCODE = '23514'; END IF;
```

### [OPUS-Z1-06] Режим `storno_mode='counter_entry'` (обратная проводка) не проверяется
- **Критичность:** `Medium`
- **Локализация:** `0002`, строки 209–210 и 505.
- **Механизм отказа:** строка без красного признака с `storno_of_line_id=L0` (счёт 60, дебет), проведённая на **счёт 91** с любой стороны, засчитывается в потолок `L0`. Потолок исчерпан, а счёт 60 не развёрнут.
- **Точное решение:** если `NOT NEW.is_red_storno AND NEW.storno_of_line_id IS NOT NULL`, требовать `NEW.side <> v_orig.side AND NEW.account_version_id = v_orig.account_version_id` плюс равенство аналитики из `OPUS-Z1-05`. Дополнительно нужна согласованность заголовка: `is_red_storno` в заголовке ⇔ все строки красные.

### [OPUS-Z1-07] Advisory-lock не защищает при `REPEATABLE READ`; `SELECT … FOR UPDATE` по `orig` физически невозможен
- **Критичность:** `High`
- **Локализация:** `0002`, строки 485 и 522–530; роль `aifina_worker` (MonthCloseDAG, `transaction_timeout=120s`).
- **Механизм отказа:**
  - При `READ COMMITTED` замок корректен: у каждого оператора plpgsql новый снапшот, поэтому T2 после захвата замка видит зафиксированную строку T1.
  - При `REPEATABLE READ` (типично для пакетного закрытия и консистентных отчётов) снапшот T2 снят **до** фиксации T1. T2 ждёт на `pg_advisory_xact_lock`, получает его, считает `SUM` по старому снапшоту и проходит. Результат: 100 000 + 100 000 при потолке 100 000.
  - `SERIALIZABLE` поймает это через SIREAD только при наличии индексного предиката и с ценой ложных `40001`.

  Предложение «`FOR UPDATE` по `orig`» не работает: любые `FOR … ` требуют привилегии `UPDATE`, которой у `axioma_app` на WORM-таблице нет, а политика UPDATE стоит `USING (FALSE)`, так что строка отфильтруется до блокировки. Плюс `lock_timeout=2s` срабатывает и на advisory, превращая `COMMIT` под нагрузкой в `55P03`.
- **Точное решение:** мутабельный счётчик потолка. Конфликт обновления одной строки корректен в обоих режимах: при RC через EvalPlanQual, при RR через `40001`. Плюс O(1) вместо O(N) на `SUM`.
```sql
CREATE TABLE public.fin_storno_ceiling (
  org_id TEXT COLLATE "C" NOT NULL, orig_line_id TEXT COLLATE "C" NOT NULL,
  cap_base BIGINT NOT NULL, cap_amt BIGINT NOT NULL, cap_nu BIGINT NOT NULL, cap_qty BIGINT NOT NULL,
  used_base BIGINT NOT NULL DEFAULT 0, used_amt BIGINT NOT NULL DEFAULT 0,
  used_nu   BIGINT NOT NULL DEFAULT 0, used_qty BIGINT NOT NULL DEFAULT 0,
  PRIMARY KEY (org_id, orig_line_id),
  FOREIGN KEY (org_id, orig_line_id) REFERENCES public.fin_journal_line (org_id, id),
  CHECK (used_base BETWEEN 0 AND cap_base AND used_amt BETWEEN 0 AND cap_amt
     AND used_nu BETWEEN 0 AND cap_nu AND used_qty BETWEEN 0 AND cap_qty));
-- BEFORE INSERT (НЕ deferred) в guard-функции:
INSERT INTO public.fin_storno_ceiling AS c VALUES (NEW.org_id, v_orig.id,
  abs(v_orig.base_amount_minor), abs(v_orig.amount_minor), abs(v_orig.nu_amount_minor), abs(v_orig.qty_micro),
  abs(NEW.base_amount_minor), abs(NEW.amount_minor), abs(NEW.nu_amount_minor), abs(NEW.qty_micro))
ON CONFLICT (org_id, orig_line_id) DO UPDATE SET
  used_base = c.used_base + EXCLUDED.used_base, used_amt = c.used_amt + EXCLUDED.used_amt,
  used_nu   = c.used_nu   + EXCLUDED.used_nu,   used_qty = c.used_qty + EXCLUDED.used_qty;
-- нарушение CHECK => 23514 (маппинг в I3_STORNO_OVERFLOW)
```
Права на DML: только у `aifina_ledger_guard`. Немедленный режим совпадает с SQLite (там `I3` тоже `BEFORE INSERT`), и разница «AFTER deferred vs BEFORE immediate» между диалектами исчезает. Если `ROLLBACK TO SAVEPOINT` откатывает строку сторно, вместе с ней откатывается и `UPDATE` счётчика.

### [OPUS-Z1-08] Блокировки периода в БД нет; `period_locked_until` можно понизить
- **Критичность:** `High`
- **Локализация:** `0001`, строка 384 (`period_locked_until BIGINT`) и строка 390 (политика UPDATE для любого актора, кроме `external_auditor`). В `0002` и `0004` нет триггера, сверяющего `posting_period` / `economic_date` с блокировкой.
- **Механизм отказа:** T1 (закрытие) выполняет `UPDATE … SET period_locked_until`. T2 при RC заранее прочитал старое значение, проверил на уровне приложения и вставил проводку в `2026-11`. Оба фиксируются, и в закрытом периоде появляется проводка. Кроме того, любой бухгалтер одним `UPDATE` переоткрывает период, что нарушает `I2`: `BFO_APPROVED_SEALED ⟹ ¬Reopen`. Типы тоже не согласованы: эпоха в `BIGINT` против `TEXT 'YYYY-MM'`, и разрез по `book_code` отсутствует.
- **Точное решение:**
```sql
CREATE TABLE public.fin_period_lock (org_id TEXT COLLATE "C", book_code TEXT COLLATE "C",
  locked_through TEXT COLLATE "C" NOT NULL CHECK (locked_through ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
  lock_epoch BIGINT NOT NULL, PRIMARY KEY (org_id, book_code));
-- BEFORE INSERT ON fin_journal_entry (guard, SECURITY DEFINER, guard имеет UPDATE(lock_epoch) ради FOR SHARE):
SELECT locked_through INTO v_lt FROM public.fin_period_lock
 WHERE org_id = NEW.org_id AND book_code = NEW.book_code FOR SHARE;
IF NEW.posting_period <= v_lt THEN RAISE EXCEPTION 'ERR_PERIOD_LOCKED' USING ERRCODE='55000'; END IF;
-- BEFORE UPDATE ON fin_period_lock: NEW.locked_through >= OLD.locked_through, иначе только через WORM-акт fin_period_reopen_act
```
При RC `FOR SHARE` ждёт `UPDATE` закрытия и перечитывает свежую версию строки; при RR получает `40001`. Обязателен ещё `CHECK (posting_period = substr(economic_date,1,7) OR entry_kind IN ('month_close','year_reformation','fx_revaluation'))`.

### [OPUS-Z1-09] `fin_open_item`: потерянное обновление и зачёт между несвязанными позициями
- **Критичность:** `Medium–High`
- **Локализация:** `0003`, строки 125–195. В `0004`, строки 420–475, та же картина.
- **Механизм отказа:**
  - T1 и T2 при RC оба читают `open_amount_minor=1000` по одному авансу, оба вставляют `allocation` на 1000 и оба пишут `SET open_amount_minor = 0` абсолютным значением. Все `CHECK` проходят: аванс зачтён дважды, НДС с аванса восстановлен дважды.
  - Кроме того, нет ограничений на совпадение `party_id` / `contract_id` / `book_code` / `currency` между `invoice_item` и `advance_item`, на допустимые пары видов (`AR_INVOICE` с `AR_ADVANCE`) и на `Σ allocated ≤ orig`.
- **Точное решение:** уменьшение остатка только относительное, внутри `AFTER INSERT ON fin_settlement_allocation` (guard):
```sql
UPDATE public.fin_open_item SET open_amount_minor = open_amount_minor - NEW.allocated_amount_minor,
  open_vat_minor = open_vat_minor - NEW.allocated_vat_minor, ...,
  status = CASE WHEN open_amount_minor = NEW.allocated_amount_minor THEN 'CLEARED' ELSE 'OPEN' END
WHERE org_id = NEW.org_id AND id = NEW.advance_item_id AND status = 'OPEN'
  AND open_amount_minor >= NEW.allocated_amount_minor;
IF NOT FOUND THEN RAISE EXCEPTION 'ERR_OPEN_ITEM_OVERALLOC' USING ERRCODE='23514'; END IF;
```
Плюс проверка пар и совпадения party/contract/currency. Прямой `UPDATE` суммовых колонок `fin_open_item` для `axioma_app` отозвать (`REVOKE UPDATE (open_*)`).

### [OPUS-Z1-10] Один указатель `superseded_by_id` не выражает расщепление интервала
- **Критичность:** `Medium` (`Architectural`)
- **Локализация:** `0003`, строки 18–31 и 92–107.
- **Механизм отказа:** версия `V1 [2024-01-01, ∞)`; нужно изменить свойства с `2025-01-01`. `valid_to` у `V1` менять нельзя (supersede-only), поэтому нужны **два** преемника: `V1' [2024-01-01, 2025-01-01)` и `V2 [2025-01-01, ∞)`. Указатель же один: `V1 → V1'`, а `V2` вставляется «сиротой» без связи. Если сделать `V1 → V2`, на 2024 год активной версии нет, и поиск на дату по 2024 возвращает пусто, хотя строки журнала ссылаются на `V1`. Время записи тоже теряется: у вытесненной строки нет `recorded_to`, и восстановить состояние «по состоянию знаний на T» нельзя.
- **Точное решение:** `recorded_to BIGINT NULL` вместо `superseded_by_id` (активный срез: `recorded_to IS NULL`) и связующая WORM-таблица `temporal_supersession(org_id, old_id, new_id, tx_ts)` с отношением «многие ко многим». Для активного среза добавить инвариант покрытия: объединение интервалов не уменьшается (проверка при `COMMIT`, guard).

### [OPUS-Z1-11] SQLite `*_supersede_only` проверяет неполный список колонок: можно переписать историю
- **Критичность:** `High` (нарушение паритета)
- **Локализация:** `0004`, строки 749–765, 785–800, 821–834. PG сравнивает **всю** строку через `to_jsonb(OLD) - 'superseded_by_id'` (`0003`, строки 97–100).
- **Механизм отказа:** в SQLite проходит `UPDATE fin_account_version SET superseded_by_id=:v2, fx_reval_mode='none', is_tax_tracked_nu=0, subkonto_schema='{}', disallow_negative_balance=0, parent_path=…`. Переоценка исторического валютного счёта и признак НУ меняются задним числом, а PG на том же векторе отвечает `55000`. Для `party_identifier` не сравниваются `source` и `recorded_at`.
- **Точное решение:** генерировать `WHEN`-список из `PRAGMA table_info` на этапе кодогенерации Drift (сравнивать все колонки, кроме `superseded_by_id`, через `IS NOT`, а не через `<>`, иначе `NULL` проходит). Property-тест: для каждой колонки и каждой из трёх таблиц `UPDATE` обязан падать в обоих диалектах.

### [OPUS-Z1-12] Эмуляция `EXCLUDE … daterange` в SQLite: формат дат и сентинел `9999-12-31` против `infinity`
- **Критичность:** `Medium`
- **Локализация:** `0004`, строки 742–743 и 778–779; CHECK `length(...)=10` в строках 181, 207. PG: `valid_from::date` (`0003`, строки 29 и 86).
- **Механизм отказа:**
  - `'2024-13-45'` и `'2024/01/01'` в SQLite проходят `length=10` и сравниваются лексикографически; в PG приведение к `::date` падает. Формат `'2024-1-015'` даёт в SQLite ложное «нет пересечения».
  - Явное `valid_to='9999-12-31'` против `NULL`: в PG `[x, 9999-12-31)` и `[9999-12-31, ∞)` не пересекаются, а SQLite сворачивает оба в один сентинел.
  - То же касается `economic_date` и `occurred_on` в журнале: формат не проверяется ни в одной из СУБД.
- **Точное решение:** SQLite: `CHECK (date(valid_from) IS valid_from)`. PG: `CHECK (valid_from ~ '^\d{4}-(0[1-9]|1[0-2])-(0[1-9]|[12]\d|3[01])$')`. Значение `'9999-12-31'` в `valid_to` запретить в обеих схемах.

### [OPUS-Z1-13] Переполнение int64: промежуточная сумма в SQLite и `ABS(INT64_MIN)`
- **Критичность:** `Low–Medium`
- **Локализация:** `0004`, строки 627 и 638 (`SUM(±base)` в одном накопителе), строки 692–724. `0002`, строки 385–388 (`NUMERIC`, раздельно Дт/Кт).
- **Механизм отказа:** строки в порядке скана `+2^62, +2^62, −2^62, −2^62`. SQLite `SUM` бросает `integer overflow` на втором слагаемом, хотя итог 0; PG в `NUMERIC` принимает. Красная строка `base_amount_minor = −9223372036854775808` проходит `CHECK ≤ 0`, но `ABS` падает в обоих диалектах (`22003` против `integer overflow`): коды разные, вердикт непредсказуем. Агрегаты `rpt_rollup_*` в `BIGINT` переполнятся раньше журнала.
- **Точное решение:** ограничение модуля на уровне строки в обоих DDL: `CHECK (abs(amount_minor) <= 1e15 AND abs(base_amount_minor) <= 1e15 AND abs(nu_amount_minor) <= 1e15 AND abs(qty_micro) <= 1e15)`, то есть 10 трлн ₽, плюс лимит строк проводки ≤ 9000. Тогда никакая промежуточная сумма не выходит за 2^63.

### [OPUS-Z1-14] Песочница `is_sandbox` и `placement_epoch` нигде не применяются
- **Критичность:** `Medium`
- **Локализация:** `0001`, строки 183–197 (функции есть, но не входят ни в одну политику и не переданы `aifina_owner` в строках 218–224). Ни в одной таблице `0001..0004` нет колонки `is_sandbox`.
- **Механизм отказа:** сессия с `axioma.sandbox=true` пишет в боевой `fin_journal_line` того же `org_id`, и RLS это не различает. RI-проверки PG выполняются в обход RLS (так задумано), поэтому боевые строки свободно ссылаются на «песочные» справочники, и наоборот.
- **Точное решение:** либо песочница как отдельный `org_id` с `org_kind='SANDBOX'` (рекомендую: 0 новых предикатов), либо `is_sandbox BOOLEAN NOT NULL` в составе ключа `UNIQUE (org_id, is_sandbox, id)` и составных FK, плюс `RESTRICTIVE`-политика `is_sandbox = (SELECT axioma.is_sandbox())`. `placement_epoch` нужно либо включить в restrictive-фрейм (fencing после восстановления, `A2-11b`), либо удалить.

### [OPUS-Z1-15] Деградация плана: `direction_allowed()` вызывается на каждую строку без InitPlan
- **Критичность:** `Medium`
- **Локализация:** `0001`, строки 148–173 и 260–262.
- **Механизм отказа:** в отличие от `current_org_id()`, вызов `axioma.direction_allowed(direction_id)` не обёрнут в `(SELECT …)`. Встроенный SQL-CASE на **каждом** кортеже вызывает `current_setting` до трёх раз и `string_to_array`. На ОСВ по 10 млн строк это несколько секунд CPU, а индекс по `direction_id` не используется. Мелочь: `'D1,*'` не распознаётся как «все направления», пробелы после запятых не обрезаются.
- **Точное решение:**
```sql
-- предикат политики:
(direction_id IS NULL OR (SELECT axioma.scope_all())
 OR direction_id = ANY ((SELECT axioma.visible_direction_ids())))
```
`scope_all()` и `visible_direction_ids()` пометить `STABLE PARALLEL SAFE LEAKPROOF` (создаёт суперпользователь). Нормализацию списка (`trim`, удаление дублей, `*` в любом месте) перенести в функцию.

### [OPUS-Z1-16] Защиту ПДн на legal hold можно обойти в два шага; уничтоженный ключ можно «воскресить»
- **Критичность:** `Medium–High` (152-ФЗ / 402-ФЗ)
- **Локализация:** `0003`, строки 334–396. `0004`, строки 837–875.
- **Механизм отказа:** оператор 1: `UPDATE pii_vault_subject SET active_fz402_hold=false, litigation_hold=false, effective_retain_until='2000-01-01'`. Триггер его пропускает, потому что статус не `CRYPTO_SHREDDED`. Оператор 2: шредирование, проверка `OLD` уже чистая. Отдельно: переход ключа `DESTROYED → ACTIVE` с новым `wrapped_dek_blob` никто не запрещает, хотя акт РКН уже выпущен. Ещё одна дыра: можно выставить `CRYPTO_SHREDDED`, оставив `CORE_STATUTORY_DEK` в состоянии `ACTIVE`.
- **Точное решение:**
  - монотонность: `NEW.effective_retain_until >= OLD.effective_retain_until`;
  - снятие hold только при свежей записи в WORM-таблице `pii_vault_hold_release(subject_id, reason, approved_by, created_at)`, требование «release старше 24 ч»;
  - `DESTROYED` терминален;
  - отложенная проверка: `CRYPTO_SHREDDED ⇒ все ключи DESTROYED ∧ 0 строк blind_index`.

### [OPUS-Z1-17] Мелкие расхождения паритета и утечки через RI
- **Критичность:** `Low`
- **Локализация и решения:**
  - (а) FK `storno_of_line_id` на чувствительную строку проверяется в обход RLS. Ответы `23503` против `I3_INVALID_STORNO_TARGET` дают оракул существования ULID. Решение: guard-триггер проверяет цель первым и возвращает **единый** код.
  - (б) В SQLite нет индекса `fin_line_storno_target_idx`, и `SUM` в `I3` (строки 692–724, восемь подзапросов на строку) превращается в O(N²) при пакетном сторно MonthCloseDAG. Решение: `CREATE INDEX … (org_id, storno_of_line_id) WHERE storno_of_line_id IS NOT NULL` или счётчик из `OPUS-Z1-07`.
  - (в) В SQLite у `fin_settlement_allocation` нет FK на `vat_deduction_entry_id` и `fx_realized_entry_id` (строки 472–474).
  - (г) Если соединение Drift открыто без `PRAGMA foreign_keys=ON`, отложенная связь с `fin_entry_seal` не действует, и проводки фиксируются без проверки `I1`. Решение: Barrier 3 `SELECT foreign_keys FROM pragma_foreign_keys` = 1 плюс `PRAGMA foreign_key_check` в health-check. Транзакции только `BEGIN IMMEDIATE`, иначе `SQLITE_BUSY_SNAPSHOT` при повышении блокировки до записи.

### [OPUS-Z1-18] `qty_micro` без ограничения знака; версия счёта не сверяется с датой проводки
- **Критичность:** `Low–Medium`
- **Локализация:** `0002`, строки 326–332; `0004`, строки 376–382; строки 318 и 369 (FK на `account_version_id` без проверки интервала).
- **Механизм отказа:**
  - Строка без красного признака с `qty_micro=−5` и `amount=1` проходит. Тогда у её красного сторно `qty>0` тоже проходит, потому что ветка `orig.qty>=0` ложна.
  - Проводка от `2023-05-10` на версию счёта `[2024-01-01, ∞)` принимается.
  - Парадокс: сторно в 2026 году обязано ссылаться на версию, у которой `valid_to` уже в прошлом.
- **Точное решение:** `CHECK ((NOT is_red_storno AND qty_micro >= 0) OR (is_red_storno AND qty_micro <= 0))`. Guard-проверка `economic_date ∈ [av.valid_from, av.valid_to)` с явным исключением для `storno_of_line_id IS NOT NULL`, где важна дата исходной проводки.

## 2. Предложения по усилению и упрощению схемы / архитектуры

1. **Модель доверия из двух ролей.** `axioma_app` отвечает за видимость, `aifina_ledger_guard` за инварианты. Все проверки `I1`, `I3`, периода и open items переводятся на `SECURITY DEFINER` от guard-роли. Их вердикт по построению не зависит от `visible_direction_ids` и `read_sensitive`, а значит и от подмены GUC перед `COMMIT`.
2. **Одна точка проверки для обоих диалектов.** Перевести `I3` на `BEFORE INSERT` + счётчик `fin_storno_ceiling` (immediate) в PG и SQLite одинаково. Отложенным в PG остаётся только `I1` на `fin_entry_seal`, что соответствует SQLite (`BEFORE INSERT ON fin_entry_seal`), потому что после печати строки не добавляются.
3. **Кодогенерация SQLite-триггеров из канонической схемы.** Supersede-only, WORM и эмуляция `EXCLUDE` генерируются из одного YAML-описания. Ручной список колонок в `OPUS-Z1-11` — классический дрейф паритета.
4. **Канонический протокол сторно.** `storno_scope` + связь «заголовок ↔ строки» + равенство аналитики, валюты и чувствительности. «Полное сторно» = насыщение потолка всех строк `orig`; уникальный индекс ставится только на `full`.

5. **Один источник для DDL с генерацией обоих диалектов вместо двух SQL-файлов, которые правятся вручную.** Сейчас `0004` расходится с `0001..0003` по нескольким пунктам:
   - SQLite-триггер `supersede_only` сравнивает около 10 колонок, а PG сравнивает весь `to_jsonb(OLD)`;
   - запрет пересечения интервалов в SQLite проверяется только на `INSERT`;
   - `'infinity'` в PG против `'9999-12-31'` в SQLite;
   - результат `SUM` разного типа: `NUMERIC` в PG против переполнения `INTEGER` в SQLite.

   Решение: декларативный `ledger_schema.yaml` (таблицы, CHECK, временные срезы, правила `I1/I3`) и генератор `tool/ddl_codegen`, который выдаёт `0002/0003` для PG и `0004` для SQLite. Для `supersede_only` в SQLite список колонок генерируется из `pragma_table_info` минус `superseded_by_id`, вручную его не пишут. CI-гейт: при ручной правке сгенерированного файла `git diff --exit-code` даёт `EXIT 1`.

6. **Контекст сессии вместо разрозненных GUC и планировщик без деградации.**
   - Восемь вызовов `current_setting(...)` заменить одним `set_config('axioma.ctx', '<jcs>', true)` и функцией `axioma.ctx()` (`STABLE`), которая парсит его один раз и возвращает составной тип.
   - `direction_allowed(%I)` в политиках разбить на `(SELECT axioma.visible_direction_ids())` как InitPlan и `%I = ANY(...)` либо `'*' = ANY(...)`. Тогда условие индексируется и не вызывает функцию на каждый кортеж.
   - Хелперы пометить `LEAKPROOF`. Это делается от суперпользователя при bootstrap; после этого предикаты RLS могут опускаться под пользовательские `WHERE`.
   - Все проверки инвариантов в триггерах (`I1`, `I3`, период) вынести в функции `SECURITY DEFINER`. Их владелец — отдельная роль `aifina_invariant_checker` с `BYPASSRLS`, без `LOGIN`, с правами только `SELECT`, и `SET search_path = pg_catalog, public`. Тогда суммы в триггерах не зависят от видимости строк для актора.

## 3. Новые кандидаты в Golden-векторы и формальные инварианты

### 3.1 Golden-векторы (хаос- и property-тесты, обязательны для PG 19 и SQLite)

| ID | Сценарий | Ожидание |
|---|---|---|
| `GV-Z1-01` | Актор с `read_sensitive=false` вставляет 2 сбалансированные несекретные строки и 1 секретную `Дт 70` `500 000 коп.` без пары, затем `fin_entry_seal`. | `ERR_I1A_BALANCE_MISMATCH` или `ERR_SENSITIVE_ASYMMETRY`. Сейчас в PG проводка проходит: триггер-инвокер не видит секретную строку. |
| `GV-Z1-02` | Оригинал `base=100 000`, видим только для `direction=D1`. Актор A (D1) сторнирует `−60 000`, актор B (D2, через `storno_of_line_id` вне видимости) — `−60 000`. | Второе сторно отклоняется: `I3_INVALID_STORNO_TARGET` или `I3_STORNO_OVERFLOW`. Сумма сторно `≤ 100 000` при любой видимости. |
| `GV-Z1-03` | Частичное сторно документа E: `−30%`, затем ещё `−20%` (оба с `entry_kind='storno'` и `reversal_of_id=E`). | Оба принимаются. Отклоняется только третье *полное* сторно или полное после частичных (`fin_entry_full_storno_once_uq` должен стоять на `storno_scope='FULL'`). |
| `GV-Z1-04` | Полное сторно после частичного `−40%`. | Полное сторно гасит ровно оставшиеся `60%` по 4 колонкам; попытка на `100%` даёт `I3_STORNO_OVERFLOW`. |
| `GV-Z1-05` | Сторно встречной проводкой (`is_red_storno=false`, `storno_of_line_id` задан) на ту же сторону или другой счёт. | `I3_COUNTER_STORNO_SIDE_MISMATCH`: сторона обязана быть противоположной, счёт — тем же. |
| `GV-Z1-06` | Хаос: 64 параллельных транзакции READ COMMITTED по `−2 000` на строку `100 000`, коммиты в случайном порядке, `pg_terminate_backend` у 10% из них. | Ровно 50 закоммичено, `Σ\|сторно\| = 100 000`, 0 дедлоков при сортированном порядке захвата блокировок. |
| `GV-Z1-07` | T1 вставляет проводку с `posting_period='2026-11'`, T2 параллельно ставит `period_locked_until` на `2026-11-30`. | Либо T1 коммитится до блокировки, либо получает `ERR_PERIOD_LOCKED`. Проводки в закрытом периоде после коммита T2 запрещены (`FOR SHARE` на `core_organization` или проверка в триггере при seal). |
| `GV-Z1-08` | Два параллельных зачёта одного `fin_open_item` (`open=10 000`, зачёты по `7 000`). | Один проходит, второй получает `23514` или `40001`. `open_amount_minor ≥ 0` и `Σ allocated = orig − open` (CAS по `updated_at`/`row_version`). |
| `GV-Z1-09` | SQLite: `SUM(ABS(base))` по двум строкам `4.7e18`. | PG (`NUMERIC`) и SQLite дают одинаковый `I3_STORNO_OVERFLOW`, а не `integer overflow` против прохождения. Суммы считать через `TOTAL()`/`decimal` или заранее ограничить строку `≤ 2^62`. |
| `GV-Z1-10` | `SAVEPOINT s; INSERT fin_entry_seal; ROLLBACK TO s; INSERT line; INSERT seal`. | В обоих диалектах I1 проверяется по итоговому составу строк, и ни одна строка не принимается после финального seal. |
| `GV-Z1-11` | Версии счёта: `valid_to='9999-12-31'` явно, плюс версия с `valid_to=NULL`. | Пересечение определяется одинаково (`23P01`) в PG (`infinity`) и SQLite. |
| `GV-Z1-12` | SQLite: `UPDATE fin_account_version SET fx_reval_mode=...` вместе с `superseded_by_id`. | `ERR_TEMPORAL_UPDATE_FORBIDDEN`, как в PG (сейчас в SQLite проходит). |
| `GV-Z1-13` | FK-оракул: актор без `read_sensitive` вставляет строку со `storno_of_line_id` = угаданному ULID секретной строки. | Ответ неотличим от отсутствующего ULID: `I3_INVALID_STORNO_TARGET` до проверки FK, без утечки через `23503` против `23514`. |
| `GV-Z1-14` | Песочница: `axioma.sandbox=true`, сторно ссылается на боевую строку. | `ERR_SANDBOX_CROSS_REFERENCE`: `is_sandbox` у оригинала и сторно обязан совпадать. |

### 3.2 Формальные инварианты (кандидаты в `safety/01 §2.1`)

- **`I1-VIS` (независимость от видимости):** результат `Validate_I1(e)` и `Validate_I3(l)` одинаков для любой пары `(actor, scope)` с правом `INSERT`. Иначе говоря, функции проверки не зависят от GUC `visible_direction_ids`, `read_sensitive`, `active_persona`.
- **`I3-SCOPE`:** `|{s : s.reversal_of_id = e ∧ s.storno_scope = FULL}| ≤ 1`, полное сторно исключает дальнейшие частичные, и `Σ_{PARTIAL ∪ FULL} |s.q| ≤ |l₀.q|` для всех `q ∈ {amount, base, nu, qty}`.
- **`I3-COUNTER`:** `¬s.is_red_storno ∧ s.storno_of_line_id = l₀ ⟹ s.side ≠ l₀.side ∧ s.account_version_id = l₀.account_version_id`.
- **`I3-ISO` (согласованность изоляции):** для любой истории RC-транзакций с перестановкой коммитов состояние после коммита удовлетворяет `I3(б)`. Проверяется линеаризуемостью в VOPR-симуляторе с моделью Elle/Jepsen.
- **`PER-LOCK`:** `e.posting_period ≤ month(org.period_locked_until) ⟹ e ∉ Commit` после коммита блокировки (порядок «блокировка, затем вставка» сериализуем).
- **`OI-CONS`:** `∀ oi: oi.orig − oi.open = Σ alloc(oi).amount ∧ oi.open_vat = 0 ⟸ oi.open = 0`.
- **`PAR-DDL` (паритет):** `∀ op ∈ Ops*: Outcome_PG(op) ≡ Outcome_SQLite(op)` с точностью до класса `SQLSTATE` (`23514/23P01/55000/23503`). Генерируется property-тестом `kiri_check` по общему `ledger_schema.yaml`.
- **`SANDBOX-ISO`:** ссылки `storno_of_line_id`, `reversal_of_id`, `source_entry_id`, `clearing_entry_id` никогда не связывают строки с разным `is_sandbox`.
