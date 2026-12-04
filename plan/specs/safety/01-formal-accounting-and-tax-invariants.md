# 01. Формальные математические инварианты учёта, налогов, ИИ и паритета СУБД (`T01..T14`)

> **Родительский хаб:** [S05-formal-invariants-golden-tax-and-upstream-prs.md](../S05-formal-invariants-golden-tax-and-upstream-prs.md)
> **Нормативная база ADR:** [DECISIONS.md](../../DECISIONS.md), [ADR-071 и ADR-072](../../decisions/10-ecosystem-reghub-verification-and-swarm.md), [ADR-003..005](../../decisions/01-platform-stack-rust-and-3-contours.md), [ADR-012..016](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [ADR-018..024](../../decisions/03-metadata-ledger-and-zero-reposting.md), [ADR-025..029](../../decisions/04-tax-fsbu-regcloud-and-ens.md), [ADR-041..046](../../decisions/06-trade-inventory-and-marketplace-sellers.md), [ADR-047..051](../../decisions/07-payroll-hr-zup-and-ndfl.md), [ADR-052..056](../../decisions/08-skd2-ux-and-1c-migration.md), [ADR-060..065](../../decisions/09-studio-sdk-agentools-and-ai.md).
> **Назначение:** Формализованный каталог исполняемых математических аксиом, SQL/Dart-предикатов, генераторов `StatefulPropertyTest` (`kiri_check ^1.3.1` + детерминированный симулятор `VOPR`) и матрицы 14 ловушек побайтового паритета `SQLite 3 WAL STRICT === PostgreSQL 19.0`.

---

## 1. Аксиоматический базис денежной и количественной арифметики

Во всех пакетах `packages/erp-sdk`, прикладных модулях `modules/*` и конфигурациях `configurations/*` действуют три базовых типа без `IEEE-754 binary64` (`double`):
1. **Деньги (`Money` в `axioma_contracts`):** кортеж `(int amountMinor, String currencyCode)`, где `amountMinor` — знаковый 64-битный целый тип (`StorageType.int64`, диапазон `[-9_223_372_036_854_775_808 .. +9_223_372_036_854_775_807]`). В промежуточных умножениях пропорций, курсов и налоговых баз используется исключительно произвольная точность `BigInt` или `Decimal` (`decimal: ^3.2.4`) со строгим обратным приведением через `checkedToInt(BigInt)` (`MoneyOverflowError` за границами `int64`).
2. **Количества и курсы (`Quantity`, `rate_nano`):** количества ТМЦ хранятся в микро-единицах `quantity_micro` (`10^6`, `int64`), валютные курсы и доли ставок — в нано-единицах `rate_nano` (`10^9`, `int64`) либо базисных пунктах `bps` (`10^4`, `int64`), цены первичных документов — в масштабе `10^11` (`N(26.11)` УПД 5.03).
3. **Закон распределения Хамильтона (`MoneyAllocation` / `divRounded`):** пропорциональное разбиение суммы $S \in \mathbb{Z}$ по неотрицательным весам $w_1, \dots, w_n$ ($\sum w_i = W > 0$) обязано удовлетворять трём тождествам:
   - **Сохранение копейки:** $\sum_{i=1}^n \text{alloc}_i(S, \mathbf{w}) \equiv S$;
   - **Нулевой вес — нулевая доля:** $w_i = 0 \implies \text{alloc}_i(S, \mathbf{w}) \equiv 0$;
   - **Антисимметрия знака при Красном сторно:** $\text{alloc}(-S, \mathbf{w}) \equiv -\text{alloc}(S, \mathbf{w})$ по единому детерминированному tie-break ключу `(-remainder_i, -weight_i, canonical_id ASC)`.

---

## 2. Каталог инвариантов Главной книги, закрытия периода и ПБУ 18/02

### 2.1 Сводная матрица инвариантов ядра учёта (`ADR-018..020`, `ADR-022..024`)

| Код | Наименование инварианта | Формальный математический предикат | Точка принудительного контроля (DB + Dart) |
|---|---|---|---|
| **`I1a`** | Партиционированный баланс балансовых счетов (`01..99`) | $\forall (e, b) \in \text{Entry} \times \{\text{RSBU}, \text{MGMT}, \text{MGMT\_ELIM}\}$: $\sum_{l \in \text{Dr}(e,b), \text{cls}=\text{bal}} l.\text{base\_minor} \equiv \sum_{l \in \text{Cr}(e,b), \text{cls}=\text{bal}} l.\text{base\_minor}$ | `Ledger.post` (`BigInt`) + PG 19 `CONSTRAINT TRIGGER ... DEFERRABLE INITIALLY DEFERRED` + SQLite `fin_entry_seal` |
| **`I1b`** | Изолированный баланс забалансовых счетов (`001..011` + `000.OB`) | $\forall (e, b)$: $\sum_{l \in \text{Dr}(e,b), \text{cls}=\text{off}} l.\text{base\_minor} \equiv \sum_{l \in \text{Cr}(e,b), \text{cls}=\text{off}} l.\text{base\_minor}$ | Запрет корреспонденции `balance ↔ off_balance`; односторонний забаланс идёт строго в паре со счётом-мостом `000.OB` |
| **`I2`** | `100% Append-Only` WORM-иммутабельность журнала и закрытых периодов | $\forall t_2 > t_1$: $\text{Rows}_{t_1}(T) \subseteq \text{Rows}_{t_2}(T)$ побайтово для $T \in \{\text{fin\_journal\_*}, \text{sys\_audit\_record}, \text{agt\_events}\}$; $\text{status}(p) = \text{BFO\_APPROVED\_SEALED} \implies \neg \exists \text{Reopen}(p)$ | SQLite `BEFORE UPDATE/DELETE RAISE(ABORT)`, PG 19 `REVOKE UPDATE, DELETE FROM axioma_app` + триггер `ERR_LEDGER_IMMUTABLE` |
| **`I3`** | Единственность полного сторно и 4-колонный потолок частичных Красных сторно (`is_red_storno`) | (а) $|\{s \in \text{Storno} \mid s.\text{reversal\_of\_id} = e.\text{id}\}| \le 1$; (б) $\forall l_0 \text{ (orig)}, \forall q \in \{\text{amount\_minor}, \text{base\_amount\_minor}, \text{nu\_amount\_minor}, \text{qty\_micro}\}$: $\sum_{s.\text{storno\_of}=l_0} |s.q| \le |l_0.q|$; (в) $l.\text{is\_red\_storno} \implies l.\text{base\_minor} \le 0 \land l.\text{side} = l_0.\text{side}$ (`0` колонок `pr_amount_minor`/`vr_amount_minor`!) | Частичный индекс `UNIQUE (org_id, book_code, reversal_of_id)`, `CHECK` знака по `is_red_storno` и 4-колонный триггер `I3_STORNO_OVERFLOW` |
| **`INV-FIN-03`** | Копеечный мост сверки `MGMT P&L ↔ RSBU P&L` по 9 кодам `recon_bridge_code` | $\Delta\text{PnL}(g) = \text{PnL}_{\text{MGMT}}(g) - \text{PnL}_{\text{RSBU}}(g) \neq 0 \implies g.\text{recon\_bridge\_code} \notin \{\text{IDENTICAL}, \text{VAT\_EXTRACTION\_BRIDGE}\}$; $\text{PnL}_{\text{MGMT}} - \text{PnL}_{\text{RSBU}} - \sum_{c=3}^{9} \Delta_c \equiv 0$ | Синхронный гейт `PostingPipeline` (`ERR_RECON_BRIDGE_VIOLATION`) + отчёт `fin.profit_reconciliation_bridge` |
| **`INV-CLOSE-IDEMP`** | Идемпотентность и конвергентность `MonthCloseDAG` (`Stage 0..11`) | $\text{Close}(S, h) = \text{NOOP}$ при $h = h_{\text{prev}}$; при $h' \neq h_{\text{prev}}$: $\text{NetEffect}(\text{Run}_{\text{prev}} \cup \text{RedStorno}(\text{Run}_{\text{prev}}) \cup \text{Run}_{\text{new}}) \equiv \text{FreshClose}(S')$; сальдо `25, 26, 90.09, 91.09` после `Stage 7` $\equiv 0$ | Отпечаток `input_fingerprint` в `fin_period_close_run`, пакетное `is_red_storno = true` в одной ACID-транзакции |
| **`INV-PBU18-BAL`** | 3-канальное нетавтологическое балансовое тождество ПБУ 18/02 (Приказ Минфина № 121н) | (1) $\text{PermDiff}_{\text{explicit}} = \sum_{l.\text{tax\_diff\_code} \in \text{PERM\_*}} \text{sign}(l)(l.\text{base\_minor} - l.\text{nu\_minor})$ (запрет остаточного плага!); (2) $\forall \text{obj} \in \text{tax\_deferred\_item\_snap}$: $\text{TD}_{\text{open}} + \text{TD}_{\text{orig}} - \text{TD}_{\text{settl}} \equiv \text{TD}_{\text{close}}$ и $\sum_{\text{obj}} \text{TD}_{\text{close}} \equiv \text{TD}_{g,c}$; (3) $\left| \lfloor(\text{EBT}_{\text{BU}} + \text{PermDiff}_{\text{explicit}}) \cdot r\rceil - (\text{Tax}_{68.04} + \Delta\text{ONO}_{99} - \Delta\text{ONA}_{99}) \right| \le 1\text{ коп.}$ | Явная классификация `fin_journal_line.tax_diff_code` + пообъектный снапшот `tax_deferred_item_snap` + сводный `tax_deferred_balance_snap` на `Stage 9` |

### 2.2 Исполняемые SQL и Dart предикаты контура Главной книги

```sql
-- 1. Триггерный предикат двойного партиционированного баланса I1a + I1b и запрета синтетических групп (PG 19)
CREATE OR REPLACE FUNCTION fin_enforce_entry_invariants() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
  v_bal_dr NUMERIC := 0; v_bal_cr NUMERIC := 0;
  v_off_dr NUMERIC := 0; v_off_cr NUMERIC := 0;
  v_bad_synth INT := 0;  v_storno_overflow INT := 0;
BEGIN
  SELECT
    COALESCE(SUM(CASE WHEN av.account_class = 'balance' AND jl.side = 'debit'  THEN jl.base_amount_minor ELSE 0 END), 0),
    COALESCE(SUM(CASE WHEN av.account_class = 'balance' AND jl.side = 'credit' THEN jl.base_amount_minor ELSE 0 END), 0),
    COALESCE(SUM(CASE WHEN av.account_class = 'off_balance' AND jl.side = 'debit'  THEN jl.base_amount_minor ELSE 0 END), 0),
    COALESCE(SUM(CASE WHEN av.account_class = 'off_balance' AND jl.side = 'credit' THEN jl.base_amount_minor ELSE 0 END), 0),
    COUNT(*) FILTER (WHERE av.is_postable = FALSE)
  INTO v_bal_dr, v_bal_cr, v_off_dr, v_off_cr, v_bad_synth
  FROM fin_journal_line jl
  JOIN fin_account_version av ON av.org_id = jl.org_id AND av.id = jl.account_version_id
  WHERE jl.org_id = NEW.org_id AND jl.entry_id = NEW.id;

  IF v_bad_synth > 0 THEN RAISE EXCEPTION 'SYNTHETIC_ACCOUNT_POSTING: entry=%', NEW.id; END IF;
  IF v_bal_dr <> v_bal_cr THEN RAISE EXCEPTION 'I1a_BALANCE_MISMATCH: dr=% cr=% entry=%', v_bal_dr, v_bal_cr, NEW.id; END IF;
  IF v_off_dr <> v_off_cr THEN RAISE EXCEPTION 'I1b_OFFBALANCE_MISMATCH: dr=% cr=% entry=%', v_off_dr, v_off_cr, NEW.id; END IF;

  -- Проверка 4-колонного потолка частичных красных сторно I3 (amount_minor, base_amount_minor, nu_amount_minor, qty_micro; 0 PR/VR колонок!)
  SELECT COUNT(*) INTO v_storno_overflow
  FROM fin_journal_line st
  JOIN fin_journal_line orig ON orig.org_id = st.org_id AND orig.id = st.storno_of_line_id
  WHERE st.org_id = NEW.org_id AND st.entry_id = NEW.id
    AND (
      (SELECT COALESCE(SUM(ABS(s2.base_amount_minor)), 0) FROM fin_journal_line s2 WHERE s2.org_id = orig.org_id AND s2.storno_of_line_id = orig.id) > ABS(orig.base_amount_minor)
      OR (SELECT COALESCE(SUM(ABS(s2.amount_minor)), 0) FROM fin_journal_line s2 WHERE s2.org_id = orig.org_id AND s2.storno_of_line_id = orig.id) > ABS(orig.amount_minor)
      OR (SELECT COALESCE(SUM(ABS(s2.nu_amount_minor)), 0) FROM fin_journal_line s2 WHERE s2.org_id = orig.org_id AND s2.storno_of_line_id = orig.id) > ABS(orig.nu_amount_minor)
      OR (SELECT COALESCE(SUM(ABS(s2.qty_micro)), 0) FROM fin_journal_line s2 WHERE s2.org_id = orig.org_id AND s2.storno_of_line_id = orig.id) > ABS(orig.qty_micro)
    );
  IF v_storno_overflow > 0 THEN RAISE EXCEPTION 'I3_STORNO_OVERFLOW: entry=%', NEW.id; END IF;
  RETURN NEW;
END;
$$;
```

```dart
/// Проверка инварианта INV-FIN-03 (9 кодов моста сверки P&L MGMT <-> RSBU) до коммита пакета.
enum ReconBridgeCode {
  identical,
  vatExtractionBridge,
  timingAccrualDiff,
  valuationPolicyDiff,
  scopeMgmtOnly,
  taxNonDeductiblePerm,
  currentProfitTax,
  taxTemporaryDiff,
  intercompanyElimination,
}

void assertReconBridgeInvariant({
  required BigInt mgmtPnlMinor,
  required BigInt rsbuPreTaxPnlMinor,
  required ReconBridgeCode bridgeCode,
}) {
  final delta = mgmtPnlMinor - rsbuPreTaxPnlMinor;
  final requiresZeroPreTaxDelta = bridgeCode == ReconBridgeCode.identical ||
      bridgeCode == ReconBridgeCode.vatExtractionBridge ||
      bridgeCode == ReconBridgeCode.taxNonDeductiblePerm;
  if (requiresZeroPreTaxDelta && delta != BigInt.zero) {
    throw StateError(
      'ERR_RECON_BRIDGE_VIOLATION: bridge=$bridgeCode requires pre-tax delta=0, got $delta',
    );
  }
}

/// Нетавтологическая проверка контрольного тождества п. 20 ПБУ 18/02 (INV-PBU18-BAL):
/// 1) Perm_Diff собирается СТРОГО по явно размеченным строкам tax_diff_code IN ('PERM_*'),
///    а НЕ остаточным вычитанием (EBT_NU - EBT_BU), чтобы любая пропущенная в НУ проводка
///    гарантированно ломала тождество на Stage 9!
/// 2) Временные разницы 09/77 сверяются пообъектно через tax_deferred_item_snap (ОС, лизинг,
///    открытая валютная позиция, убыток ст. 283 НК) от возникновения до погашения.
void assertNonTautologicalPbu18Identity({
  required BigInt ebtBuMinor,
  required BigInt explicitPermDiffMinor, // сумма только по PERM_ART270_NONDED / PERM_ART264_CAP_EXCESS / PERM_ART54_PRIOR_YEAR_RATE / PERM_ART251_EXEMPT
  required int unclassifiedBuNuPnlLinesCount,
  required BigInt itemSnapClosingTdSumMinor,
  required BigInt categoryBalanceTdMinor,
  required BigInt currentTax6804Minor,
  required BigInt deltaOnoPnl99Minor,
  required BigInt deltaOnaPnl99Minor,
  required int profitTaxRateBps,
}) {
  if (unclassifiedBuNuPnlLinesCount > 0) {
    throw StateError('ERR_UNCLASSIFIED_BU_NU_DIFF: $unclassifiedBuNuPnlLinesCount P&L lines lack tax_diff_code');
  }
  if (itemSnapClosingTdSumMinor != categoryBalanceTdMinor) {
    throw StateError('ERR_PBU18_ITEM_SNAP_MISMATCH: items=$itemSnapClosingTdSumMinor != balance=$categoryBalanceTdMinor');
  }
  final expectedTaxExpense = BigInt.from(
    divRounded((ebtBuMinor + explicitPermDiffMinor) * BigInt.from(profitTaxRateBps), BigInt.from(10000), RoundingMode.halfUp),
  );
  final actualTaxExpense = currentTax6804Minor + deltaOnoPnl99Minor - deltaOnaPnl99Minor;
  if ((expectedTaxExpense - actualTaxExpense).abs() > BigInt.one) {
    throw StateError('ERR_PBU18_IDENTITY_BROKEN: expected=$expectedTaxExpense actual=$actualTaxExpense');
  }
}
```

---

## 3. Инварианты субкниг, склада `FIFO/AVCO`, КУДиР УСН 15%, селлеров и миграции 1С

### 3.1 Сводная матрица доменных инвариантов (`ADR-021`, `ADR-026`, `ADR-041..045`, `ADR-056`)

| Код | Контур | Точная математическая формула и граничное условие | Защищаемый дефект 1С / конкурентов |
|---|---|---|---|
| **`INV-SETTLE-ZERO`** | Расчёты `60/62` и НДС с авансов `76.АВ`/`76.ВА` | (1) $\forall (\text{org}, \text{party}, \text{contract})$: $\min(\text{Dr}_{62.01}, \text{Cr}_{62.02}) \equiv 0 \land \min(\text{Cr}_{60.01}, \text{Dr}_{60.02}) \equiv 0$; (2) при зачёте транша $M \le A_{\text{open}}$: $V = A_{\text{vat}}$ при $M = A_{\text{open}}$, иначе $\text{divRounded}(A_{\text{vat}} \cdot M, A_{\text{open}}, \text{halfUp})$ $\implies (A_{\text{open}} = 0 \implies A_{\text{vat}} = 0)$ | Ложное развёрнутое сальдо при вводе отгрузки задним числом (`retro_reclass` лечит без перепроведения!) и зависшие 1–3 коп. на `76.АВ` |
| **`ZQC-01`** | Складской стоимостной контур `FIFO / AVCO` | $\forall \text{lot} \in \text{inv\_cost\_lot\_state}$: $\text{remaining\_qty\_micro} = 0 \iff \text{remaining\_cost\_minor} = 0$ (и $\text{qty} > 0 \implies \text{cost} \ge 0$); терминальное списание полного остатка слоя забирает ровно $100\%$ `remaining_cost_minor` без деления | «Вечная копейка» на счёте `41.01` / `10.01` при нулевом физическом остатке (партия 3 шт. за `100,00 ₽` $\to 33,33 + 33,34 + 33,33$) |
| **`DAG-02`** | Родословная партий `inv_lot_lineage` | Граф $(V = \text{inv\_cost\_lot}, E = \text{inv\_lot\_lineage})$ строго ацикличен: $\forall (u \to v) \in E$: $u.\text{lot\_seq} < v.\text{lot\_seq} \land v.\text{root\_lot\_id} = u.\text{root\_lot\_id}$; при разборке комплекта $\sum w_i^{\text{nano}} \equiv 10^9$ | Бесконечные циклы СЛАУ РАУЗ при встречных перемещениях `41.01 ↔ 45.01 FBO` и возвратах покупателей |
| **`USN-MON-04`** | Решётка 3 условий КУДиР УСН 15% (`tax_usn_goods_lot`) | Для перестановки $\pi \in S_m$ событий прихода $(Q_{\text{rec}}, C_{\text{net}}, V_{\text{in}}, G_{\text{tot}})$, оплат $\Delta P$ и реализаций $\pm \Delta S$: накопленный расход $R_{\text{net}}(P_k, S_k) = \lfloor C_{\text{net}} \cdot \min(P_k / G_{\text{tot}}, S_k / Q_{\text{rec}}) \rceil_{\text{halfUp}}$ коммутативен ($\forall \pi_1, \pi_2: \sum \Delta R(\pi_1) \equiv \sum \Delta R(\pi_2)$), монотонен по $(P_k, S_k)$ и при $P_k = G_{\text{tot}} \land S_k = Q_{\text{rec}}$ даёт $\sum \Delta_{\text{net}} \equiv C_{\text{net}} \land \sum \Delta_{\text{vat}} \equiv V_{\text{in}}$ | Зависимость КУДиР от хронологии проведения банковской выписки и накладной; смешивание товара (пп. 23) и НДС (пп. 8) на УСН `5%/7%` |
| **`MKT-TAX-03`** | Налоговая база селлеров WB / Ozon / Я.Маркет | $\text{TaxIncome}_{\text{USN}} \equiv \sum \text{BuyerPaid}_{\text{net}} + \text{NegativeVvComp}_{\text{net}} + \text{PointsAwardAct}_{\text{net}}$ (**запрет** расчёта от `Дт 51 Кт 76.09`); $\text{SalesBook} = \text{КВО}_{26}^{\text{B2C}} \sqcup \text{КВО}_{01}^{\text{B2B}} \sqcup \text{КВО}_{01}^{\text{Buyout}}$ ($\bigcap = \emptyset$); штрафы МП `is_tax_deductible = false` (`0` в КУДиР) | Занижение налога на комиссию/логистику МП, двойной НДС на B2B-продажах и незаконное включение штрафов площадки в расходы |
| **`IDEMP-08`** | Потоковая загрузка отчётов селлеров (`mkt_settlement_line`) | `UNIQUE (org_id, seller_account_id, line_fingerprint)` на `BLAKE3` без мутабельных полей `paymentStatus`/`bankOrderDate`; `posting_status = 'POSTED' => reconciliation_delta_minor == 0` (`Σ net_for_pay === header_for_pay`) | Удвоение выручки на Яндекс.Маркет при смене статуса выплаты и зависшее сальдо `76.09` на новых кодах удержаний МП |
| **`INV-MIG-3`** | 3-Gate сходимость миграции начальных остатков из 1С | Финализация `migration_run` разрешена $\iff$ (**Gate 1**) $\text{Bal}(000.\text{balancing}) \equiv 0 \land \text{Bal}(000.\text{unmapped}) \equiv 0$; (**Gate 2**) $\sum \text{Active}_{\text{FSBU4}} \equiv \sum \text{Passive}_{\text{FSBU4}}$; (**Gate 3**) $\forall k \in \{50/51, 60, 62, 10/41/45, 01/02, 70, 68/69\}$: $\text{Subledger}_k \equiv \text{GL}_k$ (`0` коп.) | Запуск учёта с ненулевым вспомогательным счётом `000` или разрывом между партионным складом и счётом `41` |

### 3.2 Эталонный предикат коммутативной `BigInt`-решётки УСН 15% (`USN-MON-04`)

```dart
/// Точное перекрёстное сравнение P_k / G_tot <= S_k / Q_rec в BigInt без потери точности.
({int recognizedNetMinor, int recognizedVatMinor}) evalUsnGoodsLattice({
  required BigInt qReceivedMicro,
  required BigInt costNetMinor,
  required BigInt inputVatMinor,
  required BigInt paidCumulativeMinor,
  required BigInt soldCumulativeMicro,
}) {
  final grossTotalMinor = costNetMinor + inputVatMinor;
  assert(qReceivedMicro > BigInt.zero && grossTotalMinor > BigInt.zero);
  assert(paidCumulativeMinor >= BigInt.zero && paidCumulativeMinor <= grossTotalMinor);
  assert(soldCumulativeMicro >= BigInt.zero && soldCumulativeMicro <= qReceivedMicro);

  // Полное выполнение всех 3 условий: 0 копеек ошибки округления
  if (paidCumulativeMinor == grossTotalMinor && soldCumulativeMicro == qReceivedMicro) {
    return (
      recognizedNetMinor: checkedToInt(costNetMinor),
      recognizedVatMinor: checkedToInt(inputVatMinor),
    );
  }

  final leftCross = paidCumulativeMinor * qReceivedMicro;
  final rightCross = grossTotalMinor * soldCumulativeMicro;
  if (leftCross <= rightCross) {
    // Лимитирует доля оплаты поставщику P_k / G_tot
    return (
      recognizedNetMinor: divRounded(costNetMinor * paidCumulativeMinor, grossTotalMinor, RoundingMode.halfUp),
      recognizedVatMinor: divRounded(inputVatMinor * paidCumulativeMinor, grossTotalMinor, RoundingMode.halfUp),
    );
  } else {
    // Лимитирует доля реализации покупателям S_k / Q_rec
    return (
      recognizedNetMinor: divRounded(costNetMinor * soldCumulativeMicro, qReceivedMicro, RoundingMode.halfUp),
      recognizedVatMinor: divRounded(inputVatMinor * soldCumulativeMicro, qReceivedMicro, RoundingMode.halfUp),
    );
  }
}
```

---

## 4. Инварианты аналитики, 152-ФЗ, AI-безопасности, биллинга и `RuntimeAuthority`

### 4.1 Аналитика СКД 2.0 и защита чувствительных контуров (`ADR-013`, `ADR-051`, `ADR-052`, `ADR-060`)

- **`INV-SEM-1` (Единственность и копеечная точность `SemanticQuery`):** все отчёты, дашборды Владельца, КПЭ бухфирмы, декларативные маппинги БФО/ФНС и аналитические MCP-тулы читают данные исключительно через `SemanticQuery` (`packages/axioma_data/lib/src/reporting/semantic_query.dart`). Для любого среза `(org_id, book_code, period)` выполняется метаморфическое тождество `Lambda Tail Merge`:
  $$\text{Rollup}([\text{genesis} .. \text{materialized\_seq}]) + \text{RawTail}((\text{materialized\_seq} .. \text{head\_seq}]) \equiv \text{DirectAggregate}(\text{fin\_journal\_line}[\text{genesis} .. \text{head\_seq}])$$
- **`INV-SEM-2` (Запрет тихого усечения и защита зарплатной тайны `k >= 3`):**
  1. На глобальных финансовых итогах и вызовах MCP действует политика `reject_on_partial`: если `PDP` ограничивает доступ субъекта к чувствительному контуру (`sensitivity = 'executive_payroll'`), запрос возвращает детерминированный `SemanticReject('ERR_SCOPE_PARTIAL_RESTRICTED')`, никогда не выдавая усечённую сумму за полный итог компании.
  2. В рабочих отчётах бухгалтера режим `sealed_contour_partial` применяет **Sealed Contour Projection (`SCP`)**: `MandatorySecurityRewriter` фильтрует обе корреспондирующие ноги проводки (`is_sensitive = true`), выводит явный бейдж `scope: partial` и балансирующую строку `__SEALED__` ($\sum \text{Dr} \equiv \sum \text{Cr}$), а при числе сотрудников в паре `(dept_id, cost_account)` строго меньше **`k = 3`** когортно поглощает проводку на уровне счёта `26` всей организации, исключая вычисление оклада директора вычитанием.
  3. Любое разрешённое чтение пофамильных регистров `is_sensitive = true` исполняет fail-closed обязательство **`AuditReadObligation`** (`axioma_authz`): запись в `authz_read_audit` фиксируется в БД **до** возврата строк вызывающему коду.
- **`INV-PII-ZERO-LEDGER` (`0` байт открытых ПДн в леджере и аудите):** в `fin_journal_entry`, `fin_journal_line`, `tax_calculation`, `tax_payer_state`, `sys_audit_record`, `cmd_receipt` и `agt_events` запрещены ФИО, СНИЛС, ИНН ФЛ, серии паспортов и номера карт физлиц (хранится только 26-символьный `subject_ulid`). Персональные данные изолированы в `pii_vault_subject` / `hr_pii_vault` под по-субъектным ключом `DEK_subject` (`XChaCha20-Poly1305` с `AAD = org_id:subject_ulid:kek_ver`). По истечении максимального законного удержания (`30 дн. / 5 лет / 6 лет / 50–75 лет` в `pii_vault_retention_hold`) уничтожение `DEK_subject` и строк `pii_vault_blind_index` с выпуском Акта РКН № 179 в `pii_destruction_act` делает ПДн криптографически невосстановимыми (включая старые бэкапы) при **нуле изменённых байтов** в Главной книге.

### 4.2 Семь инвариантов безопасности ИИ и MCP (`INV-ASSIST-1..7`, `ADR-040`, `ADR-062..065`)

| Код | Формальное правило безопасности AI-контура | Механизм принудительного исполнения |
|---|---|---|
| **`INV-ASSIST-1`** | **Абсолютный запрет исполнения платежей и УКЭП ИИ (`ai_forbidden`):** ни один LLM-агент, MCP-клиент или автопилот `Tier 3` не может подписать платёжное поручение в банк, документ ЮЗЭДО или налоговую декларацию | Тройной замок: (1) `authz_ability.ai_forbidden = true` отсекается в `PDP` за `2 мкс` при `actor.kind == ai`; (2) пишущие платёжные тулы физически отсутствуют в `McpRegistry`; (3) `Proxyma` `DraftOnlyPayloadGuard` вырезает подписи и блокирует `/sign` |
| **`INV-ASSIST-2`** | **Запрет «голых» чисел от LLM (`ZeroRawNumberValidator`):** языковая модель не имеет права генерировать финансовые/налоговые суммы из собственных весов | `ExplanationAssembler` (`axioma_assistant`) принимает числа исключительно через типизированные `NumberSlot`, связанные с `SemanticTrace` или `CalculationTrace` |
| **`INV-ASSIST-3`** | **Трёхслойная изоляция от Indirect Prompt Injection (`XPIA`):** недоверенный документ (PDF/XML/выписка) никогда не может расширить план действий или подменить реквизиты контрагента | (1) `UntrustedDocumentSanitizer` + PUA `Spotlighting` (`U+E100..U+E8FF` + CSPRNG `nonce`); (2) заморозка `FrozenPlanBounds` (`writeTools` + `allowedPartyIds`) **до** чтения текста; (3) монотонная метка `session.isTainted = true`, блокирующая мутации `party_party` и счетов |
| **`INV-ASSIST-4`** | **Безгаллюцинационный юридический RAG (`R0SubstringGuard`):** запрет пересказа норм НК РФ/ФСБУ без дословной верификации и темпорального фильтра | Битемпоральный SQL-предикат `valid_from <= :at AND (valid_to IS NULL OR valid_to > :at)` в `KnowKit` + посимвольная проверка `R0.contains(verbatim_quote)` и `rerank_score >= 0.72` (иначе честный `abstain`) |
| **`INV-ASSIST-5`** | **Атомарный двухфазный Co-Commit (`L3`):** ни одна мутация от ИИ не минует токен подтверждения и повторную проверку прав/ревизии в момент коммита | В единой ACID-транзакции `TX2` (`axioma_data`): CAS `agt_confirmation_tokens ('pending' -> 'committed')` + `AxiomaPdpCommitAuthorizer` (`PDP.can`, `PeriodCloseService.isOpen`, `expected_revision`, `factsHash`, `DescriptorDigest`) + `CommandBus` (`cmd_receipt`) + `agt_events` |
| **`INV-ASSIST-6`** | **Девять конъюнктивных гейтов автопилота `Tier 3`:** автопроведение типовой операции допускается только при одновременной истинности всех 9 условий | `StandingAuthorization` $\land$ `¬ai_forbidden` $\land$ `streak >= 5` $\land$ `Z_MAD <= 3.0` $\land$ `cos_sim >= 0.88 & < FSBU6_cap` $\land$ `p_cal >= 0.96` $\land$ `int64_sum_exact` $\land$ `period_open & GREEN` $\land$ `¬duplicate` |
| **`INV-ASSIST-7`** | **Append-Only обратимость саг `ScenarioRunner`:** откат многошаговой саги `PHP ↔ Dart` никогда не выполняет физический `DELETE` проведённых записей | Компенсация выполняется исключительно через `Ledger.reverse` (`is_red_storno = true`) с детерминированным JCS-ключом шага `'agt_step_' + sha256(JCS)` и tombstone-квитанцией в `agt_idempotency_records` |

### 4.3 Семь инвариантов лицензирования, биллинга и `RuntimeAuthority` (`INV-BILL-1..7` и `INV-AUTH-FENCE-BEFORE-EFFECT`)

| Код | Формальное правило лицензирования, биллинга и авторитета записи | Предикат верификации |
|---|---|---|
| **`INV-BILL-1`** | **Единый конверт 3 плоскостей `.axlic` (`AxiomaEntitlementEnvelope v1`):** выпускается исключительно `AxlicIssuerService` (`apps/control-plane`) поверх `PureEdDSA Ed25519` + `Rfc8785Jcs` с защитой от отката `envelopeSeq` (`7 -> 8 -> 7`) | `Ed25519.verify(pubKey, utf8.encode(Rfc8785Jcs.encode(payload)), sig) == true` $\land$ `envelopeSeq >= last_accepted_envelope_seq` $\land$ `planeAInstance.instanceId == localInstanceId` |
| **`INV-BILL-2`** | **Этика суверенитета данных (`Grace -> Read-Only`):** истечение подписки, даунгрейд квот или смена железа никогда не блокируют открытие БД, чтение, печать ОСВ/первички и полный экспорт `ModeMigration` | Переход `VALID -> GRACE (14d) -> READ_ONLY_*` разрешает 100% `SELECT`, рендер `aifina-render` и `ModeMigration.exportSnapshot()`; `TAMPER_FAIL_CLOSED` срабатывает только при криптографически доказанной подделке подписи/бинаря |
| **`INV-BILL-3`** | **Неотчуждаемость установленного законодательства (`INV-REGC-9`):** окончание подписки Плоскости `B` останавливает скачивание новых `.atcp`, но никогда не отключает уже установленные пакеты | $\forall t > \text{entitlement\_until}$: установленные записи `tax_rule` / `regc_package` остаются активными с маркировкой `exported_stale_pack` |
| **`INV-BILL-4`** | **Толерантная привязка железа `K=3 из N=5` и монотонность часов:** плановая замена до 2 компонентов ПК не сбивает лицензию; открутка системных часов назад перехватывается | $|\{i \in 1..5 \mid \text{HMAC}(s, \text{hw}_i) = \text{lic}_i\}| \ge 3 \land t_{\text{os}} \ge \max(t_{\text{tpm}}, \max(\text{fin\_journal\_entry.posted\_at}), t_{\text{hwm}}) - 300\text{s}$ |
| **`INV-BILL-5`** | **Однонаправленность, 3-путевая сверка `economicContentSha256` и карантин `FinBridge`:** `==` даёт `noopAlreadyApplied`, `!=` паркуется в `finbridge_quarantine` (`PAYLOAD_CONFLICT_SAME_FACT_REF`) без остановки курсора, блокируя `Hard Close` | `finbridge_quarantine(status='OPEN') > 0 => PeriodCloseService.hardClose() == Err(PeriodCloseBlockedByQuarantine)` |
| **`INV-BILL-6`** | **Копеечная сверка счёта `62` между `Billium` и `AiFina` (`Δ === 0`):** ежедневное и предзакрытийное равенство открытой ДЗ и незачтённых авансов на едином `cursor_seq` | $\Delta_{62.01} = \text{BilliumOpenAR} - (\text{SaldoDr}_{62.01} - \text{NetFxReval}_{62.01}) \equiv 0 \;\land\; \Delta_{62.02} = \text{BilliumUnappliedCash} - \text{SaldoCr}_{62.02} \equiv 0$ |
| **`INV-BILL-7`** | **Безутечный 2-раундовый биллинг токенов `ControLLM`:** скользящее резервирование на 2 раунда (`reserve_v2 -> capture_v2 + release_v2`) без зависших резервов при обрыве сети | После прогона `AssistantRecoveryReconciler`: $\sum \text{Captured} \le \sum \text{Reserved} \land \text{OpenOrphanHolds}(t > \text{TTL}) \equiv 0$ |
| **`INV-AUTH-FENCE-BEFORE-EFFECT`** | **Внешний анкер `RuntimeAuthority` против PITR Split-Brain и клонирования `.aifina`:** ни один внешний эффект (Банк, 54-ФЗ, ЭДО) не исполняется без подтверждения монотонности эпохи во внешнем якоре | Перед запуском воркеров `DurableJobStorage`: `db_writer_epoch == anchor_epoch && db_effect_seq == anchor_high_water_seq` (`cp_runtime_authority_ledger` в Cloud / OS Keychain + `seal.jcs` в On-Prem & Desktop); иначе мгновенный `FENCED_RECONCILIATION_MODE` |

---

## 5. Архитектура `StatefulPropertyTest` (`kiri_check`) и детерминированного симулятора `VOPR`

### 5.1 Конвейер алгебраической и симуляционной верификации (`ADR-071`)

```mermaid
flowchart TB
    SEED["Фиксируемый PRNG Seed (CI reproducible + Nightly random)"]
    GEN["Генератор команд kiri_check ^1.3.1 (Post, RedStorno, AdvanceAlloc, FxReval, UsnLot, SupersedeAtcp, SoftClose)"]
    CLOCK["Детерминированное окружение: FixedClock + FixedUlidGenerator + In-Memory Fault/Reorder Bus"]
    EXEC_ON["Онлайн-исполнение трассы (500..1 000 шагов x 10 000 прогонов VOPR)"]
    INV_TICK["Проверка инвариантов после КАЖДОГО тика: I1a, I1b, I3, INV-FIN-03, INV-SETTLE-ZERO, ZQC-01, USN-MON-04"]
    REBUILD["Полная пересборка с генезиса: rebuild_from_genesis(fin_journal_entry + doc_log)"]
    META{"Побайтовое совпадение: online_projection === rebuild_from_genesis И rpt_rollup === raw_lines?"}
    SHRINK["Авто-shrinking kiri_check до минимального контрпримера (3..7 команд)"]

    SEED --> GEN --> CLOCK --> EXEC_ON --> INV_TICK --> REBUILD --> META
    META -->|"Нет (расхождение >= 1 коп. или хеша)"| SHRINK
    META -->|"Да (100% паритет)"| PASS["PASS: Закон сходимости доказан"]
```

### 5.2 Спецификация раннера `VOPR` и `StatefulPropertyTest`

1. **Пространство состояний и команд (`tools/vopr_sim/` + `packages/*/test/property/`):**
   - Генератор `AccountingCommandArbitrary` на базе `kiri_check: ^1.3.1` порождает валидные и граничные команды над пулом из `3` книг (`RSBU`, `MGMT`, `MGMT_ELIM`), `5` валют (`RUB`, `USD`, `CNY`, `JPY` scale `0`, `KWD` scale `3`), переходящих дат `2025-12-20 .. 2027-01-15`, частичных предоплат/отгрузок/возвратов, заднечисловых вставок (`d_inv < d_adv`), смен ставок `.atcp` через `TemporalRepository.supersede()` и перезапусков `MonthCloseDAG`.
   - На каждом PR локальный и CI-гейт исполняет **`1 000` последовательностей по `200` команд** (`Fast Property Lane`, `< 45 с` с детерминированным `CI_SEED`), а квалификационный релизный контур `VOPR` прогоняет **`10 000` случайных последовательностей по `500` конкурирующих операций** с инжекцией переупорядочивания воркеров, `SQLITE_BUSY` и обрывов `SAVEPOINT`.
2. **Четыре проверяемых метаморфических закона после каждой трассы $L = [c_1, \dots, c_N]$:**
   - **Закон генезиса проекций:** `BLAKE3(CanonicalSnapshot(onlineState)) == BLAKE3(CanonicalSnapshot(ProjectionBuilder.rebuildFromGenesis(journalLog)))` по таблицам `BalanceProjection`, `rpt_rollup*`, `tax_payer_state`, `fin_open_item`, `inv_cost_lot_state` и `tax_usn_lot_settlement`.
   - **Групповой закон обратимости сторно:** для любого проведённого документа $d$ последовательность $[c_1, \dots, c_k, \text{post}(d), \text{reverse}_{\text{red}}(d)]$ оставляет чистые обороты ОСВ, открытые позиции `60/62`, остатки `76.АВ`, слои `FIFO` и налоговые базы `tax_payer_state` **тождественно равными** состоянию после $[c_1, \dots, c_k]$.
   - **Закон самостабилизации налоговых шкал:** для годовых и двумерных шкал (`MarginalSchedule` НДФЛ 5 ступеней, `WindowedSliceSchedule` взносов МСП `MONTH × YEAR`) при произвольном разбиении базы $B = \sum_{j=1}^m b_j$ внутри окна выполняется $\sum_{j=1}^m \Delta\text{Tax}_j \equiv \text{Schedule}(B)$.
   - **Закон перестановочной инвариантности:** для любого набора коммутирующих первичных фактов $\{f_1, \dots, f_k\}$ (оплата, приход, реализация партии УСН 15%; аванс и отгрузка в `SettlementAllocationEngine`) итоговое сальдо всех счетов и сумма налога одинаковы для всех перестановок ввода.

```dart
// Каркас проверки закона rebuild_from_genesis === online_projection на kiri_check
property('VOPR-01: online incremental projections match full genesis rebuild bit-for-bit', () {
  forAll(
    accountingTraceArbitrary(minSteps: 100, maxSteps: 500),
    (trace) async {
      final clock = FixedClock(DateTime.utc(2026, 1, 1));
      final ulids = FixedUlidGenerator(seed: trace.seed);
      final env = await VoprAccountingHarness.bootDualDialect(clock: clock, ulids: ulids);

      for (final step in trace.steps) {
        await env.applyStep(step);
        await env.assertTickInvariants(); // I1a, I1b, I3, INV-FIN-03, INV-SETTLE-ZERO, ZQC-01
      }

      final onlineDigest = await env.captureCanonicalProjectionDigest();
      final rebuiltDigest = await env.rebuildAllProjectionsFromGenesisAndDigest();
      expect(rebuiltDigest, equals(onlineDigest));

      final rollupResult = await env.runSemanticTrialBalance(useRollup: true);
      final rawLinesResult = await env.runSemanticTrialBalance(useRollup: false);
      expect(rollupResult.canonicalJcs, equals(rawLinesResult.canonicalJcs));
    },
    maxExamples: 1000, // 10_000 в профиле VOPR Qualification Gate
  );
});
```

---

## 6. Матрица 14 именных ловушек паритета `SQLite 3 WAL STRICT === PostgreSQL 19` (`T01..T14`, `ADR-072`)

Ни один тест в сьюте паритета не имеет права нормализовать порядок строк, округлять суммы на стороне теста или пропускать лейн PostgreSQL 19 (`pgvector/pgvector:pg19` + `Yandex Odyssey` / `PgBouncer` в `transaction` mode). Все 14 расхождений диалектов устранены в корне внутри `packages/axioma_data/lib/src/db/dialect/`:

| Код | Именная ловушка диалекта | Поведение без защиты (SQLite 3 vs PostgreSQL 19) | Каноническое решение в `axioma_data` | Обязательный паритет-тест (`H10`) |
|---|---|---|---|---|
| **`T01`** | **Strict Type Affinity** | SQLite по умолчанию принимает строку `'100'` в колонку `INTEGER`, искажая сортировку и агрегаты; PG 19 бросает `22P02` | Все таблицы SQLite компилируются `DdlPolicy` строго с суффиксом `CREATE TABLE ... (...) STRICT` | `parity/t01_strict_affinity_test.dart`: попытка записи неверного типа даёт идентичный отказ на обеих СУБД |
| **`T02`** | **Int64 `SUM()` Overflow** | SQLite `SUM(int64)` выбрасывает `integer overflow` за `±9.22e18`; PG 19 `SUM(BIGINT)` молча расширяет тип возврата в `NUMERIC` | Чтение агрегатов в `_ReportingDialect` проверяет границы `checkedToInt(BigInt)` и контролирует переполнение до возврата в домен | `parity/t02_int64_sum_overflow_test.dart`: суммы вокруг `maxInt64 - 1` и `maxInt64 + 1` ведут себя бит-в-бит одинаково |
| **`T03`** | **Negative Integer `DIV / MOD`** | Различия округления целочисленного `/` и `%` на отрицательных суммах и запрет `float`-деления в SQL | Деление и пропорции в SQL запрещены: вся дробная математика исполняется в Dart через `divRounded(BigInt, BigInt, RoundingMode)` | `parity/t03_negative_div_mod_test.dart`: сторно-аллокации `-100.01` на 3 части дают идентичные копейки |
| **`T04`** | **Cyrillic & ULID Collation** | SQLite `BINARY` сравнивает байты UTF-8 (`'Ё' < 'А'`/`'Я'`), тогда как PG 19 с локалью `ru_RU.UTF-8` / ICU меняет порядок строк и keyset-курсоров | В PG 19 все колонки `id`, `org_id`, `code`, `account_code` и ключи сортировки объявляются строго `TEXT COLLATE "C" NOT NULL` | `parity/t04_cyrillic_c_collation_test.dart`: курсорная пагинация по `'А'`, `'Ё'`, `'Я'`, латинице и `Ulid` совпадает поиндексно |
| **`T05`** | **`NULL` Ordering & Tie-Break** | В SQLite `NULL` меньше любого значения (`ASC -> NULLS FIRST`); в PG 19 `ASC -> NULLS LAST`. Одинаковый `created_at` меняет получателя последней копейки Хамильтона! | Компилятор запросов принудительно эмитирует `NULLS FIRST` / `NULLS LAST` и дописывает детерминированный tie-break `, id ASC` в каждый `ORDER BY` | `parity/t05_null_ordering_tiebreak_test.dart`: 50 записей с равным `occurred_on` и `NULL` дают идентичное распределение копейки |
| **`T06`** | **`JSON1` TEXT vs `JSONB`** | SQLite хранит JSON как `TEXT`; PG 19 `JSONB` нормализует числа и переставляет ключи объектов, ломая сырой `SHA-256` колонки | Все крипто-дайджесты (`facts_hash`, `snapshot_digest`, `DescriptorDigest`) вычисляются строго через `Rfc8785Jcs` / `CanonicalJsonUtf8V1` до записи | `parity/t06_json_canonical_digest_test.dart`: round-trip JSON с вложенными ключами и суррогатными парами сохраняет дайджест |
| **`T07`** | **Bind Placeholders & `32 766` Cap** | SQLite использует `?` / `?NNN` с жёстким потолком `32 766` параметров на запрос; `drift_postgres` требует `$1..$N` (потолок `65 535`) | Единый генератор батчей в `_DataDialect` чанкует массовые вставки/выборки строго по `<= 500` строк (`<= 16 000` параметров) | `parity/t07_batch_bind_chunking_test.dart`: батч-импорт 5 000 строк выписки проходит без ошибки лимита параметров |
| **`T08`** | **Write Serialization & Deadlocks** | SQLite сериализует писателей на уровне файла (`BEGIN IMMEDIATE` + `busy_timeout = 5000`); PG 19 берёт строковые/транзакционные замки (риск дедлока при разном порядке ключей!) | В `WorkPersistence.lockOrderedKeys()` ключи лексикографически сортируются перед `pg_advisory_xact_lock(fnv1a32)` / `FOR NO KEY UPDATE`; в SQLite весь `supersede()` ретраится на `SQLITE_BUSY (5/517)` | `parity/t08_concurrent_lock_order_test.dart`: 20 параллельных воркеров на пересекающихся ключах дают `0` дедлоков |
| **`T09`** | **Calendar `BusinessDate` Shift** | Конвертация учётной даты `'2026-03-31'` через `DateTime.toUtc()` во Владивостоке (`UTC+10`) сдвигает день на `'2026-03-30'`, ломая квартал НДС | `BusinessDate` хранится строго как `TEXT` `'YYYY-MM-DD'` (`StorageType.text`), а метки времени — как `INT64` UTC epoch ms без часовых смещений ОС | `parity/t09_business_date_tz_immunity_test.dart`: прогон под `TZ=Asia/Kamchatka` и `TZ=Europe/Kaliningrad` даёт один квартал |
| **`T10`** | **Partial Unique & `NULL` Semantics** | Множественные `NULL` в стандартном `UNIQUE (org_id, code, deleted_at)` свободно дублируются в обеих СУБД | Запрет nullable-колонок в бизнес-ключах уникальности: используются строгие частичные индексы `CREATE UNIQUE INDEX ... WHERE superseded_by_id IS NULL` (или `NULLS NOT DISTINCT` / сентинел) | `parity/t10_partial_unique_active_row_test.dart`: повторная вставка активной версии над тем же ключом отвергается идентично |
| **`T11`** | **Temporal Non-Overlap (`[from, to)`)** | PG 19 перехватывает наложение интервалов через `EXCLUDE USING gist (... WITH &&)` (`SQLSTATE 23P01`); в SQLite нет индексного `gist` | `_TemporalDialect` в SQLite исполняет внутри `BEGIN IMMEDIATE` проверку пересечения полуинтервалов + `BEFORE INSERT` триггер, маппя обе ошибки в единый `OverlapViolation` | `parity/t11_temporal_non_overlap_test.dart`: пересекающиеся ревизии ставки/ОС бросают `OverlapViolation` в обеих СУБД |
| **`T12`** | **Deferred Balance & WORM Triggers** | PG 19 проверяет сумму проводки в конце транзакции через `DEFERRABLE INITIALLY DEFERRED`; в SQLite обычные триггеры срабатывают построчно | В SQLite проводка запечатывается вставкой в `fin_entry_seal` после записи всех `fin_journal_line` + отложенным `FOREIGN KEY DEFERRABLE INITIALLY DEFERRED` | `parity/t12_deferred_balance_worm_test.dart`: несбалансированная 4-ногая проводка и попытка `UPDATE` откатываются идентично |
| **`T13`** | **Transaction Pooling (`Odyssey` / `PgBouncer`)** | Сессионный `SET axioma.org_id` утекает соседнему тенанту при возврате соединения в transaction-пул, а несогласованный `PREPARE` падает с `26000` | Пролог соединения в PG 19 использует **только** транзакционный `SELECT set_config('axioma.org_id', $1, true)` (`is_local = true` внутри `BEGIN..COMMIT`) за 1 RTT | `parity/t13_pooler_guc_isolation_test.dart`: чередование 100 транзакций 10 тенантов через пулер даёт `0` утечек GUC |
| **`T14`** | **Idempotent Upsert under `FORCE RLS`** | В PG 19 `INSERT ... ON CONFLICT DO NOTHING` не возвращает существующую строку, а `DO UPDATE` плодит dead tuples и требует прав `UPDATE` на append-only таблице | В PG 19 19.0 используется нативный `INSERT ... ON CONFLICT (org_id, idempotency_key) DO SELECT FOR UPDATE RETURNING *` под `FORCE RLS`; в SQLite — `INSERT OR IGNORE` + `SELECT` внутри `BEGIN IMMEDIATE` | `parity/t14_rls_idempotent_upsert_test.dart`: конкурентный дубль команды возвращает сохранённый `StoredResult` без прав `UPDATE` |
