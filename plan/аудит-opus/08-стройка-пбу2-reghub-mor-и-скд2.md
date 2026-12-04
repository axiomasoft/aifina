# Зона 8 — Строительство ПБУ 2/2008 (46.02, КС-2/3, 62.ГУ, М-15), Маркетплейс RegHub (Kill-Switch + MoR LIFO) и СКД 2.0 / REST Wire

Охват: P12.1 (L1–176), P12.4 (L1–171), Домен 05 (L1–216), contracts/01 (L1–478). Закрытые пункты A2-1a..A2-E5 из AUDIT-CLOSURE-LEDGER (L130–148) я не трогал.

## 1. Найденные скрытые дефекты, гонки и краевые парадоксы

### [OPUS-Z8-01] Резерв п. 19 ПБУ 2/2008 учитывает ожидаемый убыток дважды и не идемпотентен
- **Критичность:** High
- **Локализация:** [P12.1 L85](file:///home/vostrikov/projects/aifina/plan/phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.1-conf-construction-pbu2-4602-ks2-ks3-22pct-and-m15-003.md#L85), `pbu2_progress_revenue_service.dart`, счёт `96.02.PBU2`.
- **Механизм отказа:** выручка без НДС R = 10 000 000 ₽, бюджет пересмотрен до B = 12 000 000 ₽, ожидаемый убыток 2 000 000 ₽. При C = 6 000 000 ₽ (50%): выручка 5 000 000 ₽ − себестоимость 6 000 000 ₽ = −1 000 000 ₽, плюс резерв на весь убыток −2 000 000 ₽, итого −3 000 000 ₽. При 100% получится −2 000 000 ₽ фактического убытка и ещё −2 000 000 ₽ резерва, всего −4 000 000 ₽. Резерв ни разу не используется. Если расчёт идёт на каждую отчётную дату «по всей сумме», `Дт 90.02.1 Кт 96.02` начисляется заново каждый квартал.
- **Точное решение:** считать целевое сальдо резерва: `provisionTarget = max(0, B − R) − max(0, C − cumRev) = max(0,B−R)·(1 − C/B)` (BigInt, `divRounded`). Проводить только дельту `provisionTarget − balance(96.02.PBU2, contract)`, при снижении — красным сторно. Добавить колонку `loss_provision_minor` в `cns_contract_pbu2` и `CHECK (loss_provision_minor >= 0)`. Инвариант: на 100% сальдо 96.02.PBU2 равно 0.

### [OPUS-Z8-02] Отрицательная дельта выручки и превышение КС-2 над признанной выручкой дают красное сальдо на активном 46.02
- **Критичность:** High
- **Локализация:** [P12.1 L84, L87, L96–97](file:///home/vostrikov/projects/aifina/plan/phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.1-conf-construction-pbu2-4602-ks2-ks3-22pct-and-m15-003.md#L84-L97).
- **Механизм отказа:** по L97 часть КС-2 сверх 46.02 сразу уходит в `Кт 90.01.1`, то есть выручка признаётся по выставленному, а не по готовности. В CST-PBU2-003: в Q2 заказчик подписал КС-2 на 7 320 000 ₽ (46.02 → 0), после чего бюджет пересмотрен до 11 200 000 ₽ при C = 5 600 000 ₽. Готовность падает до 50%, `cumRevNetTarget = 5 000 000`, `deltaNet = −1 000 000`. Проводка `Дт 46.02 Кт 90.01.1` на −1 220 000 ₽ даёт красное сальдо 46.02, а это обязательство, показанное как отрицательный актив. Expand-Bifurcate этого не поймает: счёта 46 нет в списке активно-пассивных ([Домен 05 L65–69](file:///home/vostrikov/projects/aifina/plan/domains/05-skd2-analytics-dual-persona-ux-and-1c-migration.md#L65-L69)).
- **Точное решение:** КС-2 всегда закрывает всю сумму акта: `Дт 62.01 Кт 46.02 = works_gross`. Выручка признаётся только по готовности. Счёт 46.02 перевести в `account_kind = active_passive` с `settlement_grain = (contract_id, stage_id)`. Дебетовое сальдо — актив по договору (стр. 1230), кредитовое — «выставлено сверх признанного» (стр. 1520 / авансы). Отложенный НДС 76.Н в этом режиме работает симметрично.

### [OPUS-Z8-03] Частичная КС-2: в НУ списывается весь налоговый НЗП 20.01, а не доля этапа
- **Критичность:** High
- **Локализация:** [P12.1 L98](file:///home/vostrikov/projects/aifina/plan/phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.1-conf-construction-pbu2-4602-ks2-ks3-22pct-and-m15-003.md#L98); `cns_ks2_act`, [L73](file:///home/vostrikov/projects/aifina/plan/phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.1-conf-construction-pbu2-4602-ks2-ks3-22pct-and-m15-003.md#L73).
- **Механизм отказа:** контракт из 3 этапов, заказчик подписал КС-2 только по этапу 1 (30% сметы), объём по этапу 2 оспорен. L98 предписывает «списать накопленный налоговый НЗП 20.01» целиком: расходы НУ завышены примерно на 70%, ОНА по L98 «в 0» гасится досрочно. В результате ПР/ВР не сходятся (`CHECK = BU − (NU+PR+VR) ≠ 0`).
- **Точное решение:** в `cns_ks2_act` добавить `stage_id`, `claimed_net_minor`, `accepted_net_minor` (`CHECK (accepted_net_minor <= claimed_net_minor)`), `acceptance_mode IN ('BILATERAL','PARTIAL_WITH_PROTOCOL','UNILATERAL_753_4')`, `disputed_net_minor GENERATED`. Налоговый НЗП списывать по методу ст. 319 из учётной политики (`wip_nu_alloc_method`: `SMETA_SHARE` / `DIRECT_STAGE`): `nuCostRelease = НЗП_НУ × accepted_net / remaining_contract_net` через `MoneyAllocation`. Оспоренная часть остаётся на 46.02, НДС по ней не начисляется до подписания. Исключение — односторонний акт по ст. 753 п. 4: тогда НДС начисляется.

### [OPUS-Z8-04] Изменяемая смета в строке договора делает отчётность невоспроизводимой
- **Критичность:** Medium
- **Локализация:** [P12.1 L72](file:///home/vostrikov/projects/aifina/plan/phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.1-conf-construction-pbu2-4602-ks2-ks3-22pct-and-m15-003.md#L72): `total_budget_cost_minor` и `total_contract_rev_net_minor` хранятся как скалярные колонки.
- **Механизм отказа:** пересчёт Q1 после правки сметы в Q3 (MonthCloseDAG rerun, превью «ОСВ до/после», `facts_hash`) берёт новый бюджет и даёт другой процент Q1. Нарушается неизменяемость снимка (A2-7b). Плюс при `total_budget_cost_minor = 0` делится на ноль.
- **Точное решение:** вынести оценки в темпоральную таблицу `cns_contract_estimate_rev (contract_id, rev_no, effective_period, total_rev_net_minor, total_budget_cost_minor CHECK (> 0), vat_rate_ref, approved_by)` с `UNIQUE(contract_id, effective_period)`. Сервис берёт ревизию по отчётной дате. Пересмотр оценки учитывается кумулятивным доначислением в текущем периоде (ПБУ 21/2008), прошлые периоды не трогаются.

### [OPUS-Z8-05] Округление НДС по каждой дельте и смена ставки 20→22% оставляют остаток на 76.Н
- **Критичность:** Medium
- **Локализация:** [P12.1 L87–88, L96](file:///home/vostrikov/projects/aifina/plan/phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.1-conf-construction-pbu2-4602-ks2-ks3-22pct-and-m15-003.md#L87-L96), формулировка «соответствующую долю».
- **Механизм отказа:** (а) `deltaDeferredVat` округляется по каждому периоду: 12 периодов × до 0,5 коп. дают до 6 коп. остатка на 76.Н. Property-тест из L123 проверяет только 100%-ю КС-2, частичную нет. (б) Договор 2025 года: 76.Н начислен по 20/120, а КС-2 подписана в 2026 по 22%. Перенос «доли» не обнуляет 76.Н, а при фиксированной цене с НДС чистая выручка меняется, и это снова отрицательная дельта (см. Z8-02).
- **Точное решение:** считать кумулятивные цели: `cumVatTarget = round(cumGrossTarget × rate/(100+rate))`, а дельта = цель − сальдо. При КС-2 переносить фактическое сальдо 76.Н по `(contract, stage)` пропорционально `accepted/remaining`, последний акт этапа закрывает остаток. Разницу ставок проводить отдельно: `Дт 90.03 Кт 68.02` с `tax_diff_code = VAT_RATE_TRANSITION`.

### [OPUS-Z8-06] Статус `OFFSET_DEFECT_CLAIM` смешивает уменьшение цены (УКД) и возмещение ущерба
- **Критичность:** Medium
- **Локализация:** [P12.1 L74, L100](file:///home/vostrikov/projects/aifina/plan/phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.1-conf-construction-pbu2-4602-ks2-ks3-22pct-and-m15-003.md#L74), `cns_retentions`.
- **Механизм отказа:** удержание 610 000 ₽ на 62.ГУ закрыто зачётом дефектов. Если стороны договорились о снижении цены, нужна УКД 5.02 (КВО 18), уменьшение 90.01.1 и 68.02. Если это неустойка или убытки, НДС не корректируется: `Дт 91.02 Кт 62.ГУ`. Один статус не различает эти случаи, поэтому НДС ошибается в одну из сторон. Кроме того, нет сценария «невостребовано»: исковая давность истекла, и нужно `Дт 91.02 Кт 62.ГУ` (безнадёжный долг, п. 2 ст. 266), а у заказчика `Дт 60.ГУ Кт 91.01` (доход по п. 18 ст. 250).
- **Точное решение:** статусы `HELD_WARRANTY | PARTIALLY_RELEASED | RELEASED_TO_AR_AP | PRICE_REDUCED_UKD | OFFSET_DAMAGES | WRITTEN_OFF_LIMITATION`, ссылка `ukd_doc_id NULL` с `CHECK (status <> 'PRICE_REDUCED_UKD' OR ukd_doc_id IS NOT NULL)`, `CHECK (0 <= open_retained_minor AND open_retained_minor <= retained_amount_minor)`, журнал частичных выпусков `cns_retention_movement`. Удержание со сроком выпуска больше 12 месяцев переклассифицировать в долгосрочную ДЗ (стр. 1170) в БФО.

### [OPUS-Z8-07] М-15: экономия, перерасход и переход права собственности не отражены ни в DDL, ни в проводках
- **Критичность:** Medium
- **Локализация:** [P12.1 L75, L110](file:///home/vostrikov/projects/aifina/plan/phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.1-conf-construction-pbu2-4602-ks2-ks3-22pct-and-m15-003.md#L75).
- **Механизм отказа:** передано 1000 т, израсходовано 950 т, 50 т экономии подрядчик выкупает. `CHECK (consumed <= transferred)` разрешает «потерять» 50 т навсегда, и 003.01 не закрывается, вопреки инварианту «`003.*` = 0» из L120. Выкуп требует связанных проводок в одном батче: забаланс `Дт 000.OB Кт 003.01`, балансовые `Дт 10.01 Кт 60.01 + Дт 19.03`. У заказчика: `Дт 62 Кт 91.01`, `Дт 91.02 Кт 10.07`, НДС 68.02. При перерасходе своих материалов подрядчика их стоимость обязана попасть в 20.01, то есть в `COST_TO_COST`. Формулировка L110 «реализация/ущерб» оставляет это неоднозначным.
- **Точное решение:** колонки `returned_qty_micro`, `bought_out_qty_micro`, `overrun_qty_micro`, `CHECK (consumed + returned + bought_out <= transferred)` и закрывающий гейт `= transferred` при `contract.status = CLOSED`. Новые события `M15_BOUGHT_OUT`, `M15_OVERRUN_COMPENSATED` выполнять одним `Ledger.post` с `posting_batch_id`: допускается разноклассовый батч, но каждая проводка остаётся одноклассовой, так что I1b сохраняется. Списание стоимости с 003 вести пропорционально количеству, последняя единица забирает остаток.

### [OPUS-Z8-08] Накопленная комиссия MoR из округлённых по заказам сумм не совпадает с тождеством LIFO
- **Критичность:** High
- **Локализация:** [P12.4 L102, L116](file:///home/vostrikov/projects/aifina/plan/phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.4-reghub-marketplace-wasi-bwrap-4barrier-killswitch-and-mor.md#L102).
- **Механизм отказа:** `fifteenPctPart = 1 003 коп.` даёт 150,45 → 150 коп. Два заказа дают 300 коп., а по тождеству 15% × 2006 = 300,9 → 301. Расхождение — до 0,5 коп. на заказ, за 10 000 заказов до 50 ₽. Утверждение «с точностью до копейки» из L116 ложно. При возвратах сторнируется комиссия, округлённая иначе.
- **Точное решение:** считать кумулятивную цель по ИНН: `feeCumTarget = divRounded(taxable_15pct_tranche × 1500, 10000, halfUp)`, а `feeDelta = feeCumTarget − fee_charged_cum`. Колонку `fee_charged_cum_minor` держать в той же строке под `FOR UPDATE`. Возврат пересчитывает ту же цель, и тождество выполняется точно, без допуска.

### [OPUS-Z8-09] Возврат покупателю в новом квартале: сторно агентского УПД вместо УКД агента
- **Критичность:** High
- **Локализация:** [P12.4 L104](file:///home/vostrikov/projects/aifina/plan/phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.4-reghub-marketplace-wasi-bwrap-4barrier-killswitch-and-mor.md#L104) («со сторнированием … НДС с неё»).
- **Механизм отказа:** продажа в марте, ежемесячный Отчёт агента и УПД 5.03 вендору на комиссию 7 500 ₽ + НДС 22% = 1 650 ₽, квартал Q1 сдан. Возврат в мае. Красное сторно исходного УПД попадает в закрытый период (409 `period_closed`) или задним числом меняет Книгу продаж Q1. Корректировку надо делать УКД 5.02 датой возврата: вычет агента в Книге покупок Q2 (п. 10 ст. 172, КВО 18), а у вендора на ОСНО восстановление входящего НДС (пп. 4 п. 3 ст. 170). По LIFO возвращаемая комиссия может относиться к другому заказу, чем возвращаемый (Z8-08), так что УКД нужно привязывать к агентским УПД по LIFO-слоям.
- **Точное решение:** `reghub_fee_layer (vendor_inn, layer_seq, agent_upd_id, fee_minor, vat_minor, unwound_minor)`. Возврат снимает слои в порядке `layer_seq DESC` и выпускает `AgentFeeCorrection` (УКД 5.02) с `economic_date = refund_date` на каждый затронутый УПД. Отдельно — чек «возврат прихода» ФФД 1.2 с тегами 1222/1224/1226 исходного вендора.

### [OPUS-Z8-10] Возврат больше holdback: неописанный отрицательный баланс вендора и парадокс аннулирования чека НПД
- **Критичность:** High
- **Локализация:** [P12.4 L76, L105](file:///home/vostrikov/projects/aifina/plan/phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.4-reghub-marketplace-wasi-bwrap-4barrier-killswitch-and-mor.md#L105), `reghub_payout_holdback`.
- **Механизм отказа:** продажа 100 000 ₽, комиссия 15 000 ₽, holdback 10% от выплаты (8 500 ₽), к выплате 76 500 ₽. На 20-й день holdback раскрыт, приходит возврат 100 000 ₽. Платформа платит покупателю из собственных денег, а учёта долга вендора нет. Парадокс НПД: вендор законно аннулирует чек по возвращённому заказу, и `HOLD_NPD_RECEIPT_ANNULLED` блокирует holdback по его другим, невозвращённым заказам.
- **Точное решение:** `reghub_vendor_settlement (vendor_inn, balance_minor BIGINT)` без `CHECK ≥ 0`. Отрицательное сальдо отражается как `Дт 76.ВЕНДОР Кт 51`, гасится зачётом из будущих выплат (`payout = max(0, gross − debt)`), после N дней — претензия, затем резерв сомнительных долгов (`Дт 91.02 Кт 63`). Проверку НПД вести по чеку на уровне заказа: `npd_receipt_uuid` и `refund_link_id`. Аннулирование, сопряжённое с возвратом, нормально (`ANNULLED_BY_REFUND`) и блокирует только свой заказ.

### [OPUS-Z8-11] Kill-Switch посреди многошаговой внешней операции: повтор побочного эффекта и частичный коммит без хука
- **Критичность:** High
- **Локализация:** [P12.4 L95–96](file:///home/vostrikov/projects/aifina/plan/phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.4-reghub-marketplace-wasi-bwrap-4barrier-killswitch-and-mor.md#L95-L96).
- **Механизм отказа:** (а) задача bwrap-коннектора отправила платёж через `EgressPort` и получила SIGKILL до записи результата. Задача паркуется с тем же `attempt_count`, после разблокировки исполняется заново и шлёт второй платёж. (б) `Ledger.post` с `PostingContributor`-хуком: Wasm Epoch Trap → `ROLLBACK TO SAVEPOINT sp_module_hook`, а внешняя транзакция продолжается и коммитит проводку без строк плагина. (в) Пропагация по кластеру до 1 с: узел B ещё пишет в `plg_*`, хотя на A уже `READ_ONLY_QUARANTINE`. (г) Пропатченная версия исполняет payload, созданный отозванной (вредоносной) версией.
- **Точное решение:** (а) журнал шагов `work_step_log (job_id, step_no, outbound_idem_key, state IN ('PREPARED','SENT','ACKED'))`. Задачи, убитые в состоянии `SENT`, паркуются как `PARKED_IN_DOUBT`. Перед возобновлением идёт сверка с внешней системой по `outbound_idem_key`. (б) trap хука означает `abort` всей команды с `503 aifina.plugin.incompatible_or_parked`, а не продолжение после savepoint. (в) DB-фенсинг: таблица `plg_module_epoch(module_id, generation)` и триггер на `plg_*`, отклоняющий запись при `generation` из GUC сессии меньше текущего. (г) При снятии парковки — повторная валидация payload по схеме новой версии и `payload_origin_release_sha256 ≠ revoked` (иначе карантин, а не исполнение).

### [OPUS-Z8-12] Порядок middleware: Kill-Switch стоит раньше replay и ломает идемпотентность
- **Критичность:** Medium
- **Локализация:** [contracts/01 L20–24, L334](file:///home/vostrikov/projects/aifina/plan/specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md#L20-L24).
- **Механизм отказа:** команда закоммичена (`cmd_receipt.completed`), ответ потерян. Модуль отключён Kill-Switch, повтор с тем же ключом получает 503 от M3, не доходя до replay в M7. Клиент считает операцию проваленной и шлёт новый ключ, после разблокировки — дубль. Дополнительно: код `MODULE_DISABLED_BY_KILL_SWITCH` из P12.4 L93 отсутствует в каталоге из 40 кодов, а `retryable: true` для `SECURITY_REVOKED` провоцирует шторм повторов.
- **Точное решение:** вставить read-only `IdempotencyReplayProbe` перед M3: если receipt `completed` и fingerprint совпадает, отдавать сохранённый ответ даже при отключённом модуле. Канонизировать один код с полем `reason IN ('SECURITY_REVOKED','COMPAT_GATE','ADMIN_PARK')`, `retryable = (reason != 'SECURITY_REVOKED')`.

### [OPUS-Z8-13] Fingerprint без параметров пути: replay чужого результата
- **Критичность:** High
- **Локализация:** [contracts/01 L344–347](file:///home/vostrikov/projects/aifina/plan/specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md#L344-L347), пример [L87](file:///home/vostrikov/projects/aifina/plan/specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md#L87).
- **Механизм отказа:** `POST /ledger/entries/A/red-storno` с телом `{}` и ключом K, затем из-за ошибки клиента `POST /ledger/entries/B/red-storno` с `{}` и тем же K. `command_key` совпадает, `sha256(JCS({}))` совпадает: ответ `ReplayStored` содержит сторно A, а B не сторнирован, хотя клиент получил 200.
- **Точное решение:** `fingerprint = sha256(JCS({m: method, r: routeTemplate, p: pathParams, q: canonicalQuery, b: body, o: orgId}))`. Для Wire-швов ключ брать из `eventId` конверта: `Idempotency-Key := envelope.eventId`, при расхождении 400.

### [OPUS-Z8-14] Истечение lease `in_progress` без фенсинга: двойное исполнение
- **Критичность:** High
- **Локализация:** [contracts/01 L353–358](file:///home/vostrikov/projects/aifina/plan/specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md#L353-L358).
- **Механизм отказа:** TX1 захватывает K в t0. TX2 состоит из нескольких statement'ов по ≤ 15 с (`statement_timeout`) и ждёт `FOR UPDATE` на `reghub_vendor_tax_profiles`, в сумме больше 30 с. В t0+31 повтор видит истёкший lease, захватывает K и исполняет. Обе TX2 коммитят проводки.
- **Точное решение:** `cmd_receipt.lease_token UUID` и `lease_until`. Захват после истечения ротирует token. Co-commit TX2 выполняет `UPDATE cmd_receipt SET state='completed', result=$r WHERE id=$id AND lease_token=$mine AND state='in_progress'`, при `rowcount = 0` — `ROLLBACK`. Плюс `SET LOCAL idle_in_transaction_session_timeout` и общий `transaction_timeout ≤ lease − 5 с` (PG 17+).

### [OPUS-Z8-15] Стриминговые мутации (`export/xlsx`, саги) нельзя воспроизвести из `cmd_receipt.result`
- **Критичность:** Medium
- **Локализация:** [contracts/01 L36, L184](file:///home/vostrikov/projects/aifina/plan/specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md#L184), L361.
- **Механизм отказа:** `POST /reports/export/xlsx` — мутирующий POST, ключ обязателен. Обрыв соединения на 60% стрима, повтор с K: receipt `completed`, но результат — многомегабайтный ZIP64, которого в `result` нет. Если же генерировать заново на новом `head_ledger_seq`, файл другой при «том же» ответе.
- **Точное решение:** класс команд `streaming_artifact`. Генерация закрепляется на `pinned_watermark`, артефакт пишется в Vaulter CAS, а `result = {blobRef, sha256, pinnedWatermark, byteLen}`. Replay отдаёт `200` с `Accept-Ranges: bytes` (докачка по `Range`) либо `303 See Other` на `GET /api/v1/blobs/{ref}`. Состояние `in_progress` открыто до `finish` writer'а, `abort` переводит в `released`.

### [OPUS-Z8-16] `rpt_rollup`: пропуск проводок при неупорядоченном коммите `ledger_seq`
- **Критичность:** High
- **Локализация:** [Домен 05 L74–79](file:///home/vostrikov/projects/aifina/plan/domains/05-skd2-analytics-dual-persona-ux-and-1c-migration.md#L74-L79) (`head_ledger_seq`, `materialized_seq`, Lambda Tail Merge).
- **Механизм отказа:** T1 (проводка задним числом в март) получает seq 100, T2 — seq 101, T2 коммитится первой. Builder материализует до 101, `materialized_seq = 101`. Затем коммитится T1. Tail Merge читает `seq > 101`, в кубы seq 100 не попала: строка не видна нигде, ОСВ расходится с ГК. Если builder читает очередь, а Tail Merge — диапазон seq, получается двойной счёт.
- **Точное решение:** в PG — `commit_xid xid8 DEFAULT pg_current_xact_id()`, watermark = `pg_snapshot_xmin(pg_current_snapshot())`: материализуются только строки с xid меньше xmin, то есть гарантированно завершённые. В SQLite (один писатель) seq выдаётся внутри `BEGIN IMMEDIATE`, проблемы нет. Tail Merge = `Rollup ∪ (delta_queue NOT consumed)` по идентичности строки, а не по диапазону. Builder — единственный писатель (advisory lock). `open_net_*` последующих месяцев обновляется в той же транзакции, что и потребление дельты.

### [OPUS-Z8-17] Шахматка для многоногих проводок: недетерминированное разложение и двойной счёт
- **Критичность:** High
- **Локализация:** [Домен 05 L77, L97](file:///home/vostrikov/projects/aifina/plan/domains/05-skd2-analytics-dual-persona-ux-and-1c-migration.md#L77), `rpt_rollup_corr_month (dr_account_id, cr_account_id)` поверх строчной `fin_journal_line`.
- **Механизм отказа:** `retro_reclass`: Дт 90.02 300 / Дт 44 200 / Кт 20.01 400 / Кт 25 100. Наивный cross-join даёт 4 пары на 1000 при обороте 500. Произвольное спаривание при каждом пересчёте даёт разные ячейки Шахматки, а красное сторно разлагается иначе, чем оригинал. Отсюда остатки в ячейках и неверный косвенный ДДС.
- **Точное решение:** разложение на пары фиксируется при `Ledger.post` и хранится как `fin_journal_corr_pair (entry_id, dr_line_id, cr_line_id, amount_minor)`. Для 1:N пары однозначны. Для N:M — пропорционально по методу Хамильтона (`MoneyAllocation`, tie-break `line_id ASC`) или по явным `corr_pair_hint` из PostingContributor. Сторно копирует пары оригинала со знаком минус. Инвариант: `Σ_pairs(dr=a) = turnover_dr(a)` по `rpt_rollup_account_day`.

### [OPUS-Z8-18] Внутрисинтетические перемещения 62.ГУ↔62.01, 46.02↔62.01 раздувают обороты синтетики и косвенный ДДС
- **Критичность:** Low
- **Локализация:** [Домен 05 L70, L97](file:///home/vostrikov/projects/aifina/plan/domains/05-skd2-analytics-dual-persona-ux-and-1c-migration.md#L97); [P12.1 L100](file:///home/vostrikov/projects/aifina/plan/phases/phase-12-construction-holding-vgo-reghub-and-release-gate/P12.1-conf-construction-pbu2-4602-ks2-ks3-22pct-and-m15-003.md#L100).
- **Механизм отказа:** `Дт 62.ГУ Кт 62.01` на 610 000 ₽ попадает на диагональ «62×62» Шахматки, увеличивает обороты Дт и Кт счёта 62 и может уйти в фильтры неденежных операций косвенного ДДС.
- **Точное решение:** флаг `is_intra_synthetic` в `fin_journal_corr_pair`. Режим отчёта `collapse_intra_synthetic` (по умолчанию для синтетики, отключаемый для 1С-паритета в `OnecDiffEngine`). Косвенный ДДС обрабатывает такие пары как нейтральные.

## 2. Предложения по усилению и упрощению схемы / архитектуры

1. **Единый механизм кумулятивных целей.** Z8-01, -02, -05, -08 — один класс ошибки: дельта считается от дельты. Ввести в `axioma_finance` примитив `CumulativeTargetPoster<K>(key, targetFn, balanceFn)`, который всегда проводит `target − balance` по ключу. Его используют ПБУ 2 (выручка, 76.Н, резерв п. 19), MoR-комиссия, ОНО/ОНА. Телескопичность получается автоматически, и property-тест проверяет одно свойство примитива.
2. **Актив/обязательство по договору (46.02).** Перевести 46.02 в `active_passive` с зерном `(contract_id, stage_id)`, а КС-2 всегда проводить на полную сумму. Отпадает ветка «сверх 46.02 → 90.01.1» (L97) и путаница 46.01/46.02. Выручка всегда равна `cumRevNetTarget`.
3. **Слои комиссий MoR как субкнига.** `reghub_fee_layer` с LIFO снятием — та же модель, что `inv_cost_lot`. Можно взять готовый `LotConsumptionEngine` с режимом `LIFO` и не писать отдельный алгоритм размотки.
4. **Kill-Switch с DB-фенсингом.** RAM-снимок держит латентность < 5 мс, а корректность обеспечивает `plg_module_epoch` в БД. Окно ≤ 1 с между узлами перестаёт быть окном записи.
5. **Порядок middleware.** `Trace → Deadline → Authn → Persona → PDP/RLS → IdempotencyReplayProbe → KillSwitch → IdempotencyClaim → Handler`. Replay безопасен до Kill-Switch, но после authn/PDP: чужой receipt не утекает.
6. **Классы идемпотентности в OpenAPI.** Расширение `x-aifina-idempotency: unary | streaming_artifact | saga_step | wire_event`. Генератор маршрутов выбирает стратегию хранения результата и источник ключа (заголовок или `eventId`).
7. **Watermark через `xid8` в PG.** Отказаться от «seq как часы» для материализации. В SQLite оставить seq под `BEGIN IMMEDIATE`. Паритет проверять тестом конкурентных вставок задним числом.

## 3. Новые кандидаты в Golden-векторы и формальные инварианты

**Golden-векторы (Семейство 11 / новое Семейство MoR):**
- `CST-PBU2-004-LOSS-PROVISION`: R = 10 000 000 ₽, B 8 000 000 ₽ пересмотрен до 12 000 000 ₽ в Q2, C = 6 000 000 ₽. Ожидается: резерв 96.02 = 1 000 000 ₽, P&L нарастающим итогом −2 000 000 ₽. На 100%: 96.02 = 0, P&L = −2 000 000 ₽.
- `CST-PBU2-005-NEG-DELTA`: КС-2 в Q2 на 7 320 000 ₽, затем пересмотр до B = 11 200 000 ₽ при C = 5 600 000 ₽. Ожидается: `deltaNet = −1 000 000`, кредитовое сальдо 46.02 = 1 220 000 ₽ (стр. 1520), 0 красных сальдо на активных счетах.
- `CST-PBU2-006-PARTIAL-KS2-DISPUTE`: 3 этапа, акт по этапу 1 = 30%, этап 2 оспорен. Ожидается: НЗП НУ списан на 30%, ОНА погашено пропорционально, НДС только с `accepted_net`.
- `CST-PBU2-007-VAT-20-22-TRANSITION`: накопление 2025 года по 20/120, КС-2 в 2026. 76.Н = 0, разница с `tax_diff_code = VAT_RATE_TRANSITION`.
- `CST-RET-008-WRITE-OFF`: 62.ГУ 610 000 ₽ проходит три ветки — `PRICE_REDUCED_UKD` (КВО 18), `OFFSET_DAMAGES` (0 изменения НДС) и `WRITTEN_OFF_LIMITATION`.
- `CST-M15-009-BUYOUT-OVERRUN`: 1000 т, 950 т израсходовано, 50 т выкуплено. Ожидается: `003.* = 0`, `10.01 += 50 т`, у заказчика 91.01/68.02.
- `MOR-010-ROUNDING-10K`: 10 000 заказов с `fifteenPctPart = 1 003 коп.` Комиссия равна `round(0,15 × Σ)` ровно, без допуска.
- `MOR-011-CROSS-QUARTER-REFUND`: продажа в марте, возврат в мае. УКД 5.02 в Книге покупок агента Q2, Q1 не изменён.
- `MOR-012-NEGATIVE-BALANCE`: возврат 100 000 ₽ после раскрытия holdback. `76.ВЕНДОР = 91 500 ₽`, гашение из следующей выплаты.
- `KS-013-IN-DOUBT`: SIGKILL после `SENT`. Ожидается: `PARKED_IN_DOUBT`, 0 повторных внешних вызовов до сверки.
- `IDEM-014-PATH-PARAM` и `IDEM-015-LEASE-FENCE`: два red-storno с одним ключом дают 422. Takeover lease даёт ровно один commit.
- `RPT-016-OUT-OF-ORDER-COMMIT`: seq 100 коммитится после 101. ОСВ из кубов совпадает с ГК до копейки.

**Формальные инварианты:**
- `INV-PBU2-PROV`: `balance(96.02.PBU2,c) = max(0,B−R)·(1 − C/B)` ± 1 коп. на каждую отчётную дату; `= 0` при закрытии.
- `INV-PBU2-REV`: `Σ 90.01.1(c) ≡ cumRevNetTarget(c, t)` для любого t (выручка не зависит от графика КС-2).
- `INV-PBU2-NU-WIP`: `НЗП_НУ(c) = Σ 20.01_НУ(c) − Σ released_by_accepted_ks2(c)` ≥ 0.
- `INV-M15-QTY`: `consumed + returned + bought_out (+ on_hand) = transferred`; при `CLOSED` — `on_hand = 0`.
- `INV-MOR-FEE`: `fee_charged_cum(inn) = divRounded(0,15 × max(0, net_gmv(inn) − 100_000_000))` точно.
- `INV-MOR-UKD`: каждая возвращённая копейка комиссии ссылается на ровно один `agent_upd_id` через `reghub_fee_layer`.
- `INV-KS-NO-PARTIAL-HOOK`: trap хука означает `abort` всей команды; 0 закоммиченных `fin_journal_entry` с `expected_contributors ≠ applied_contributors`.
- `INV-KS-FENCE`: 0 записей в `plg_*` с `session_generation < plg_module_epoch.generation`.
- `INV-IDEM-FENCE`: на каждый `(org, command_key, key)` не больше одного коммита с бизнес-эффектом.
- `INV-RPT-COMPLETE`: `Rollup(≤ wm) ∪ Tail(> wm) = fin_journal_line` как мультимножество, при любом порядке коммитов.
- `INV-CORR-PAIR`: `Σ_pairs(dr=a, month) = turnover_dr(a, month)` и `Σ_pairs(cr=a) = turnover_cr(a)`; сторно зеркально копирует пары оригинала.
