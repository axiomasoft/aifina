import { defineComponent, type PropType } from 'vue';
import {
  formatCashDayRu,
  formatCashMoney,
  type CashDayKind,
  type CashDayVerification,
  type ForecastTraceEntry,
} from './cashDaySnapshot';
import {
  computeBankReconciliation,
  type CashBasisAccessState,
  type CashReconciliationBasis,
} from './bankExplanation';

export type CashDayCompositionStatus =
  | { readonly kind: 'idle' }
  | { readonly kind: 'loading'; readonly loadedCount: number; readonly rowCount: number | null }
  | { readonly kind: 'partial'; readonly loadedCount: number; readonly rowCount: number; readonly items: readonly ForecastTraceEntry[]; readonly snapshotId: string }
  | { readonly kind: 'complete'; readonly loadedCount: number; readonly rowCount: number; readonly items: readonly ForecastTraceEntry[]; readonly snapshotId: string }
  | { readonly kind: 'snapshot_changed'; readonly expectedId: string; readonly actualId: string; readonly message: string }
  | { readonly kind: 'error'; readonly message: string; readonly supportRef?: string };

export type CashDayPanelState =
  | { readonly kind: 'idle' }
  | { readonly kind: 'loading'; readonly day: string; readonly snapshotId: string }
  | {
      readonly kind: 'unavailable';
      readonly expectedId: string;
      readonly message: string;
      readonly supportRef?: string;
    }
  | {
      readonly kind: 'error';
      readonly message: string;
      readonly supportRef?: string;
      readonly retryable: boolean;
    }
  | { readonly kind: 'verified'; readonly verification: CashDayVerification };

export const AfCashDayPanel = defineComponent({
  name: 'AfCashDayPanel',
  props: {
    state: {
      type: Object as PropType<CashDayPanelState>,
      required: true,
    },
    period: {
      type: String,
      default: '',
    },
    freshness: {
      type: String,
      default: '',
    },
    originLabel: {
      type: String,
      default: 'Обзор',
    },
    surface: {
      type: String as PropType<'main' | 'inspector'>,
      default: 'main',
    },
    reconciliationBasis: {
      type: Object as PropType<CashReconciliationBasis | null>,
      default: null,
    },
    basisState: {
      type: Object as PropType<CashBasisAccessState | null>,
      default: null,
    },
    showBreakdown: {
      type: Boolean,
      default: true,
    },
    onOpenBasis: {
      type: Function as PropType<(flow: ForecastTraceEntry) => void>,
      default: undefined,
    },
    onRequestDeferral: {
      type: Function as PropType<(flow: ForecastTraceEntry) => void>,
      default: undefined,
    },
    onRequestAccess: {
      type: Function as PropType<(sourceId: string) => void>,
      default: undefined,
    },
    onCloseBasis: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    compositionState: {
      type: Object as PropType<CashDayCompositionStatus | null>,
      default: null,
    },
    onLoadMoreComposition: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onSwitchDay: {
      type: Function as PropType<(day: string, dayKind: CashDayKind) => void>,
      default: undefined,
    },
    onRefresh: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onRefreshAll: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onBackToSignal: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
  },
  setup(props) {
    return () => {
      const s = props.state;
      const isInspector = props.surface === 'inspector';
      if (s.kind === 'idle') return null;

      const backButton = props.onBackToSignal ? (
        <button type="button" data-af-cash-back-signal onClick={() => props.onBackToSignal?.()}>
          Назад к сигналу ({props.originLabel})
        </button>
      ) : null;

      if (s.kind === 'loading') {
        return (
          <section
            class="af-cash-day-panel"
            data-af-cash-day-panel={props.surface}
            data-af-cash-state="loading"
            role="status"
          >
            <p>
              Обновляем состав дня{s.day ? ` (${formatCashDayRu(s.day)})` : ''}
              {s.snapshotId ? ` · снимок ${s.snapshotId}` : ''}…
            </p>
            {backButton}
          </section>
        );
      }

      if (s.kind === 'unavailable') {
        return (
          <section
            class="af-cash-day-panel"
            data-af-cash-day-panel={props.surface}
            data-af-cash-state="snapshot_unavailable"
            role="alert"
          >
            <p>
              Снимок {s.expectedId || 'запрошенной версии'} недоступен. Раскрытие остановлено до
              полного обновления.
            </p>
            <p>{s.message}</p>
            {s.supportRef && <p data-af-cash-support-ref>Код обращения: {s.supportRef}</p>}
            {props.period && <p data-af-cash-period-preserved>Период сохранён: {props.period}</p>}
            <div class="af-cash-day-actions">
              {props.onRefreshAll && (
                <button type="button" data-af-cash-refresh-all onClick={() => props.onRefreshAll?.()}>
                  Обновить всё
                </button>
              )}
              {backButton}
            </div>
          </section>
        );
      }

      if (s.kind === 'error') {
        return (
          <section
            class="af-cash-day-panel"
            data-af-cash-day-panel={props.surface}
            data-af-cash-state="error"
            role="alert"
          >
            <p>{s.message}</p>
            {s.supportRef && <p data-af-cash-support-ref>Код обращения: {s.supportRef}</p>}
            {props.period && <p data-af-cash-period-preserved>Период сохранён: {props.period}</p>}
            <div class="af-cash-day-actions">
              {s.retryable && props.onRefresh && (
                <button type="button" data-af-cash-retry onClick={() => props.onRefresh?.()}>
                  Повторить
                </button>
              )}
              {backButton}
            </div>
          </section>
        );
      }

      const v = s.verification;

      if (v.status === 'snapshot_changed') {
        return (
          <section
            class="af-cash-day-panel"
            data-af-cash-day-panel={props.surface}
            data-af-cash-state="snapshot_changed"
            data-af-expected-snapshot={v.expectedId}
            data-af-actual-snapshot={v.actualId}
            role="alert"
          >
            <p>
              Версия снимка изменилась ({v.expectedId} → {v.actualId}). Раскрытие остановлено, чтобы
              не смешивать разные расчёты.
            </p>
            {props.period && <p data-af-cash-period-preserved>Период сохранён: {props.period}</p>}
            <div class="af-cash-day-actions">
              {props.onRefreshAll && (
                <button type="button" data-af-cash-refresh-all onClick={() => props.onRefreshAll?.()}>
                  Обновить всё
                </button>
              )}
              {backButton}
            </div>
          </section>
        );
      }

      if (
        v.status === 'org_mismatch' ||
        v.status === 'permissions_changed' ||
        v.status === 'currency_mismatch' ||
        v.status === 'context_mismatch'
      ) {
        return (
          <section
            class="af-cash-day-panel"
            data-af-cash-day-panel={props.surface}
            data-af-cash-state={v.status}
            role="alert"
          >
            <p>{v.message}</p>
            {props.period && <p data-af-cash-period-preserved>Период сохранён: {props.period}</p>}
            <div class="af-cash-day-actions">
              {props.onRefreshAll && (
                <button type="button" data-af-cash-refresh-all onClick={() => props.onRefreshAll?.()}>
                  Обновить всё
                </button>
              )}
              {backButton}
            </div>
          </section>
        );
      }

      if (v.status === 'day_missing') {
        return (
          <section
            class="af-cash-day-panel"
            data-af-cash-day-panel={props.surface}
            data-af-cash-state="day_missing"
            role="alert"
          >
            <p>{v.message}</p>
            {props.period && <p data-af-cash-period-preserved>Период сохранён: {props.period}</p>}
            <div class="af-cash-day-actions">
              {props.onRefreshAll && (
                <button type="button" data-af-cash-refresh-all onClick={() => props.onRefreshAll?.()}>
                  Пересчитать
                </button>
              )}
              {backButton}
            </div>
          </section>
        );
      }

      const { snapshot, day, facts, firstGapDay, minimumDay } = v;
      const snapLabel = snapshot.legacyBare
        ? 'без версии (прежний формат)'
        : snapshot.id || 'не указан';
      const hasDistinctDays = Boolean(firstGapDay && minimumDay && firstGapDay !== minimumDay);
      const basis = props.reconciliationBasis;
      const basisSummary = basis ? computeBankReconciliation(basis) : null;
      const basisState = props.basisState;
      const basisSnapshotChanged = basisState?.kind === 'snapshot_changed';
      const basisPanelDenied = Boolean(basis?.authDenied);
      const basisDenied = Boolean(basisPanelDenied || basisState?.kind === 'denied');
      const lastConfirmedVersion =
        (basisState?.kind === 'denied' ? basisState.lastConfirmedVersion : undefined)
        ?? basis?.lastConfirmedVersion
        ?? '';
      const minimumPoint = minimumDay
        ? snapshot.dailySeries.find(p => p.day === minimumDay) ?? null
        : null;

      return (
        <section
          class="af-cash-day-panel"
          data-af-cash-day-panel={props.surface}
          data-af-cash-state="ok"
          data-af-cash-snapshot={snapshot.id}
          data-af-cash-day={day}
          data-af-cash-as-of={snapshot.asOfDay}
          data-af-cash-currency={snapshot.currency}
        >
          <header class="af-cash-day-head">
            <h3 data-af-cash-day-heading>
              {isInspector ? 'Состав дня (инспектор)' : 'Состав дня'}
              {day ? ` · ${formatCashDayRu(day)}` : ''}
            </h3>
            <p data-af-cash-meta>
              Снимок: {snapLabel} · Дата расчёта: {snapshot.asOfDay} · Валюта: {snapshot.currency} ·
              Горизонт: {snapshot.horizonDays} дн.
              {snapshot.permissionsVersion ? ` · Права: ${snapshot.permissionsVersion}` : ''}
              {props.freshness || snapshot.freshness
                ? ` · Свежесть: ${snapshot.freshness ?? props.freshness}`
                : ''}
            </p>
            {props.period && <p data-af-cash-period>Период: {props.period}</p>}
          </header>

          {!isInspector && props.onSwitchDay && (firstGapDay || minimumDay) && (
            <div class="af-cash-day-switches" role="group" aria-label="Ключевые даты снимка">
              {firstGapDay && (
                <button
                  type="button"
                  data-af-cash-pick-day="first_gap"
                  data-af-cash-pick-date={firstGapDay}
                  aria-pressed={day === firstGapDay}
                  onClick={() => props.onSwitchDay?.(firstGapDay, 'first_gap')}
                >
                  Первый разрыв · {formatCashDayRu(firstGapDay)}
                </button>
              )}
              {minimumDay && hasDistinctDays && (
                <button
                  type="button"
                  data-af-cash-pick-day="minimum"
                  data-af-cash-pick-date={minimumDay}
                  aria-pressed={day === minimumDay}
                  onClick={() => props.onSwitchDay?.(minimumDay, 'minimum')}
                >
                  Минимум · {formatCashDayRu(minimumDay)}
                </button>
              )}
              {minimumDay && !hasDistinctDays && !firstGapDay && (
                <button
                  type="button"
                  data-af-cash-pick-day="minimum"
                  data-af-cash-pick-date={minimumDay}
                  aria-pressed={day === minimumDay}
                  onClick={() => props.onSwitchDay?.(minimumDay, 'minimum')}
                >
                  Минимум · {formatCashDayRu(minimumDay)}
                </button>
              )}
            </div>
          )}

          {facts && (
            <div class="af-cash-day-summary">
              <p data-af-cash-opening>
                Начало ({day === snapshot.asOfDay ? 'расчёт' : 'остаток'}):{' '}
                <strong>{formatCashMoney(facts.opening)}</strong>
              </p>
              <p data-af-cash-start>
                Старт расчёта: <strong>{formatCashMoney(snapshot.freeCashB0)}</strong>
              </p>
              <p data-af-cash-day-flow-total>
                Движения за {formatCashDayRu(day)}:{' '}
                <strong>{formatCashMoney(facts.netFlow)}</strong>
              </p>
              <p data-af-cash-closing>
                Закрытие к концу дня {formatCashDayRu(day)}:{' '}
                <strong>{formatCashMoney(facts.closing)}</strong>
              </p>
              <p data-af-cash-note>
                Дневное закрытие не гарантирует деньги к конкретному часу (указан итог к концу дня).
                Чтение не создаёт снимков и не отправляет платежи.
              </p>
            </div>
          )}

          {!props.showBreakdown ? (
            <section class="af-cash-rollback-summary" data-af-cash-rollback-summary role="status">
              <p>
                Детализация новой версии отключена. Разрешённый итог на{' '}
                {day ? formatCashDayRu(day) : snapshot.asOfDay}:{' '}
                <strong>
                  {facts ? formatCashMoney(facts.closing) : formatCashMoney(snapshot.minBalance.p50)}
                </strong>
                {basisSummary?.needsReconciliation ? ' · требуется сверка с книгой.' : '.'}
              </p>
            </section>
          ) : (
            <>
              {!basisSnapshotChanged && basis && basisSummary && (
                <section class="af-cash-how-computed" data-af-cash-how-computed>
                  <h4>Как посчитано</h4>
                  {basisPanelDenied ? (
                    <div data-af-cash-basis-denied role="alert">
                      <p>Доступ к основанию ограничен. Реквизиты и детализация скрыты.</p>
                      {lastConfirmedVersion && (
                        <p data-af-cash-last-confirmed-version>
                          Последняя подтверждённая версия: {lastConfirmedVersion}
                        </p>
                      )}
                      {basis.supportRef && (
                        <p data-af-cash-support-ref>Код обращения: {basis.supportRef}</p>
                      )}
                      {props.onRequestAccess && (
                        <button
                          type="button"
                          data-af-cash-request-access
                          onClick={() =>
                            props.onRequestAccess?.(
                              basisState?.kind === 'denied' ? basisState.sourceId : basis.snapshotId,
                            )
                          }
                        >
                          Запросить доступ
                        </button>
                      )}
                    </div>
                  ) : (
                    <>
                      <dl>
                        <div>
                          <dt>Остаток банка</dt>
                          <dd data-af-cash-bank-closing>{formatCashMoney(basis.bankClosing)}</dd>
                        </div>
                        <div>
                          <dt>Ограничения</dt>
                          <dd data-af-cash-restrictions>{formatCashMoney(basis.restrictions)}</dd>
                        </div>
                        <div>
                          <dt>Остаток аренды</dt>
                          <dd data-af-cash-remaining-rent>{formatCashMoney(basis.remainingRent)}</dd>
                        </div>
                        <div>
                          <dt>Будущие расходы</dt>
                          <dd data-af-cash-future-outflows>{formatCashMoney(basis.futureOutflows)}</dd>
                        </div>
                        <div>
                          <dt>Расхождение оборота</dt>
                          <dd data-af-cash-movement-variance>
                            {formatCashMoney(basisSummary.movementVariance)}
                          </dd>
                        </div>
                        <div>
                          <dt>Расхождение с книгой</dt>
                          <dd data-af-cash-book-variance>
                            {formatCashMoney(basisSummary.bookVariance)}
                          </dd>
                        </div>
                        {firstGapDay && (
                          <div>
                            <dt>Первый разрыв</dt>
                            <dd data-af-cash-first-gap>{formatCashDayRu(firstGapDay)}</dd>
                          </div>
                        )}
                        {minimumDay && (
                          <div>
                            <dt>Минимум</dt>
                            <dd data-af-cash-minimum>
                              {formatCashDayRu(minimumDay)}
                              {minimumPoint ? ` · ${formatCashMoney(minimumPoint.p50)}` : ''}
                            </dd>
                          </div>
                        )}
                      </dl>
                      {basis.continuityGap && (
                        <p role="alert" data-af-cash-continuity-gap>
                          Разрыв последовательности на {formatCashDayRu(basis.continuityGap.day)}:
                          предыдущее закрытие {formatCashMoney(basis.continuityGap.previousClosing)},
                          текущее открытие {formatCashMoney(basis.continuityGap.currentOpening)}.
                        </p>
                      )}
                      {basis.missingBalancePairDate && (
                        <p role="alert" data-af-cash-missing-pair>
                          Пропущена пара остатков на {formatCashDayRu(basis.missingBalancePairDate)}.
                        </p>
                      )}
                      {basisSummary.needsReconciliation && (
                        <p role="alert" data-af-cash-reconciliation-warning>
                          Требуется сверка банка и книги — уверенный прогноз недоступен до
                          устранения расхождения.
                        </p>
                      )}
                      {basis.lastConfirmedVersion && (
                        <p data-af-cash-last-confirmed-version>
                          Подтверждённая версия: {basis.lastConfirmedVersion}
                        </p>
                      )}
                    </>
                  )}
                </section>
              )}

              {basisState?.kind === 'allowed' && (
                <section class="af-cash-basis-detail" data-af-cash-basis-detail role="region" aria-label="Основание" tabindex="-1">
                  <h5>Основание: {basisState.title}</h5>
                  <p data-af-cash-basis-version>
                    Документ: {basisState.sourceId} · Версия: {basisState.version} ·{' '}
                    {formatCashMoney(basisState.amount)}
                  </p>
                  {basisState.note && <p>{basisState.note}</p>}
                  {props.onCloseBasis && (
                    <button
                      type="button"
                      data-af-cash-basis-close
                      onClick={() => props.onCloseBasis?.()}
                    >
                      Вернуться к дате
                    </button>
                  )}
                </section>
              )}

              {basisState?.kind === 'denied' && !basisPanelDenied && (
                <section class="af-cash-basis-denied" data-af-cash-basis-denied role="alert" tabindex="-1">
                  <p>{basisState.message}</p>
                  {basisState.lastConfirmedVersion && (
                    <p data-af-cash-last-confirmed-version>
                      Последняя подтверждённая версия: {basisState.lastConfirmedVersion}
                    </p>
                  )}
                  {basisState.supportRef && (
                    <p data-af-cash-support-ref>Код обращения: {basisState.supportRef}</p>
                  )}
                  <div class="af-cash-day-actions">
                    {props.onRequestAccess && (
                      <button
                        type="button"
                        data-af-cash-request-access
                        onClick={() => props.onRequestAccess?.(basisState.sourceId)}
                      >
                        Запросить доступ
                      </button>
                    )}
                    {props.onCloseBasis && (
                      <button
                        type="button"
                        data-af-cash-basis-close
                        onClick={() => props.onCloseBasis?.()}
                      >
                        Вернуться к дате
                      </button>
                    )}
                  </div>
                </section>
              )}

              {props.compositionState?.kind === 'loading' && (
                <p role="status" data-af-cash-composition-loading>
                  Загружаем состав дня
                  {props.compositionState.rowCount !== null
                    ? ` (${props.compositionState.loadedCount} из ${props.compositionState.rowCount})`
                    : ''}
                  …
                </p>
              )}

              {props.compositionState?.kind === 'partial' && (
                <div role="status" data-af-cash-composition-partial>
                  <p>
                    Неполная страница: загружено {props.compositionState.loadedCount} из{' '}
                    {props.compositionState.rowCount} (снимок {props.compositionState.snapshotId}).
                  </p>
                  {props.onLoadMoreComposition && (
                    <button
                      type="button"
                      data-af-cash-load-more
                      onClick={() => props.onLoadMoreComposition?.()}
                    >
                      Загрузить ещё
                    </button>
                  )}
                </div>
              )}

              {props.compositionState?.kind === 'snapshot_changed' && (
                <div role="alert" data-af-cash-composition-snapshot-changed>
                  <p>{props.compositionState.message}</p>
                  {props.onRefreshAll && (
                    <button type="button" data-af-cash-refresh-all onClick={() => props.onRefreshAll?.()}>
                      Обновить всё
                    </button>
                  )}
                </div>
              )}

              {props.compositionState?.kind === 'error' && (
                <div role="alert" data-af-cash-composition-error>
                  <p>{props.compositionState.message}</p>
                  {props.compositionState.supportRef && (
                    <p data-af-cash-support-ref>Код обращения: {props.compositionState.supportRef}</p>
                  )}
                </div>
              )}

              {basisState?.kind === 'snapshot_changed' && (
                <section class="af-cash-basis-stale" data-af-cash-basis-snapshot-changed role="alert">
                  <p>
                    Снимок обновился ({basisState.expectedSnapshotId} →{' '}
                    {basisState.actualSnapshotId}). Обновите расчёт целиком с возвратом к{' '}
                    {formatCashDayRu(basisState.targetDay)}.
                  </p>
                  {props.onRefreshAll && (
                    <button type="button" data-af-cash-refresh-all onClick={() => props.onRefreshAll?.()}>
                      Обновить целиком
                    </button>
                  )}
                </section>
              )}

              {(() => {
                const comp = props.compositionState;
                const compBlocksFacts = comp?.kind === 'snapshot_changed' || comp?.kind === 'error';
                const displayFlows = comp && (comp.kind === 'partial' || comp.kind === 'complete')
                  ? comp.items
                  : compBlocksFacts
                    ? []
                    : facts?.flows ?? [];
                const loadingComp = comp?.kind === 'loading' || comp?.kind === 'partial';
                if (!basisSnapshotChanged && !basisDenied && displayFlows.length > 0) {
                  return (
                    <ul class="af-cash-day-flows" data-af-cash-flows>
                      {displayFlows.map((flow, idx) => (
                        <li
                          key={`${flow.day}-${flow.sourceId ?? flow.reason}-${idx}`}
                          data-af-cash-flow-row={idx}
                          data-af-cash-flow-day={flow.day}
                          data-af-cash-flow-kind={flow.basisKind ?? undefined}
                        >
                          <span>{flow.reason}</span>
                          {flow.basisKind === 'applied_request' && <span> (погашение заявки)</span>}
                          {flow.basisKind === 'one_off_service' && <span> (разовая услуга вне плана)</span>}
                          {flow.sourceId && !flow.accessDenied && <span> · {flow.sourceId}</span>}
                          <strong> · {formatCashMoney(flow.contribution.p50)}</strong>
                          {flow.accessDenied && props.onRequestAccess && (
                            <button
                              type="button"
                              data-af-cash-request-access-flow={idx}
                              onClick={() => props.onRequestAccess?.(flow.sourceId ?? flow.reason)}
                            >
                              Запросить доступ
                            </button>
                          )}
                          {!flow.accessDenied && flow.sourceId && props.onOpenBasis && (
                            <button
                              type="button"
                              data-af-cash-open-basis={idx}
                              onClick={() => props.onOpenBasis?.(flow)}
                            >
                              Открыть основание
                            </button>
                          )}
                          {!flow.accessDenied && flow.sourceId && props.onRequestDeferral && (
                            <button
                              type="button"
                              data-af-cash-request-deferral={idx}
                              onClick={() => props.onRequestDeferral?.(flow)}
                            >
                              Запросить перенос
                            </button>
                          )}
                        </li>
                      ))}
                    </ul>
                  );
                }
                if (!basisSnapshotChanged && !basisDenied && !loadingComp && comp?.kind !== 'error' && comp?.kind !== 'snapshot_changed') {
                  return (
                    <p role="status" data-af-cash-flows-empty>
                      На {day ? formatCashDayRu(day) : 'выбранную дату'} нет запланированных выплат или
                      поступлений.
                    </p>
                  );
                }
                return null;
              })()}
            </>
          )}

          <div class="af-cash-day-actions">
            {props.onRefresh && (
              <button type="button" data-af-cash-refresh onClick={() => props.onRefresh?.()}>
                Обновить
              </button>
            )}
            {backButton}
          </div>
        </section>
      );
    };
  },
});
