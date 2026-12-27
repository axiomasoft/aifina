import { computed, defineComponent, nextTick, watch, type PropType } from 'vue';
import {
  computeSelectedTotals,
  formatBulkMoney,
  type BulkDecisionController,
} from './bulkDecision';

export const AfBulkDecisionPanel = defineComponent({
  name: 'AfBulkDecisionPanel',
  props: {
    controller: {
      type: Object as PropType<BulkDecisionController>,
      required: true,
    },
    title: {
      type: String,
      default: 'Предложения для массового решения',
    },
    onOpenQueue: {
      type: Function as PropType<(queueIntentKey: string) => void>,
      default: undefined,
    },
    onLoadSnapshot: {
      type: Function as PropType<() => void | Promise<void>>,
      default: undefined,
    },
  },
  setup(props) {
    const totals = computed(() => {
      const snap = props.controller.snapshot.value;
      if (!snap) return null;
      return computeSelectedTotals(
        snap.candidates,
        props.controller.selectedTxIds.value,
        snap.exclusions.length,
      );
    });

    const focusReturn = async (key: string): Promise<void> => {
      if (!key) return;
      await nextTick();
      const el = document.querySelector<HTMLElement>(`[data-af-bulk-focus="${CSS.escape(key)}"]`);
      el?.focus();
    };

    watch(
      () => [props.controller.status.value, props.controller.focusReturnKey.value] as const,
      ([st, key]) => {
        if (st === 'ready' && key) {
          void focusReturn(key);
        }
      },
    );

    return () => {
      const ctrl = props.controller;
      const st = ctrl.status.value;
      const snap = ctrl.snapshot.value;
      const cmp = ctrl.comparison.value;
      const acc = ctrl.acceptRecord.value;
      const pending = ctrl.pendingAttempt.value;

      return (
        <section
          class="af-bulk-decision-panel"
          data-af-bulk-panel
          data-af-bulk-status={st}
          aria-label={props.title}
        >
          <header data-af-bulk-header>
            <h2>{props.title}</h2>
            <p data-af-bulk-perm-version>Версия прав: {ctrl.scope.value.permissionVersion || '—'}</p>
            <p data-af-bulk-safety-note>
              Подтверждение предложения не проводит документ и не переводит деньги.
            </p>
          </header>

          {ctrl.rollbackMode.value && (
            <div role="status" data-af-bulk-rollback>
              Возврат к отдельным строкам. Уже принятые решения сохранены.
            </div>
          )}

          {ctrl.noticeMessage.value && (
            <div role="status" data-af-bulk-notice>
              {ctrl.noticeMessage.value}
            </div>
          )}

          {ctrl.errorMessage.value && (
            <div role="alert" data-af-bulk-error data-af-bulk-error-code={ctrl.errorCode.value}>
              <strong>{ctrl.errorMessage.value}</strong>
              {ctrl.supportRef.value && <span> · Код обращения: {ctrl.supportRef.value}</span>}
              {pending && st !== 'forbidden' && pending.kind === 'accept' && (
                <button
                  type="button"
                  data-af-bulk-recover
                  onClick={() => void ctrl.recoverAcceptance(pending.intentKey)}
                >
                  Восстановить из истории ({pending.intentKey})
                </button>
              )}
            </div>
          )}

          {st !== 'forbidden' && !snap && (
            <div data-af-bulk-empty>
              <p>Снимок предложений ещё не построен.</p>
              {props.onLoadSnapshot && ctrl.scope.value.canAccept && (
                <button
                  type="button"
                  data-af-bulk-load-btn
                  onClick={() => void props.onLoadSnapshot?.()}
                >
                  Загрузить предложения
                </button>
              )}
              {pending && pending.kind === 'accept' && !ctrl.errorMessage.value && (
                <button
                  type="button"
                  data-af-bulk-recover-pending
                  onClick={() => void ctrl.recoverAcceptance(pending.intentKey)}
                >
                  Восстановить попытку ({pending.intentKey})
                </button>
              )}
            </div>
          )}

          {st !== 'forbidden' && snap && (
            <div data-af-bulk-snapshot>
              <p data-af-bulk-criterion>Критерий: {snap.criterion}</p>
              {totals.value && (
                <p data-af-bulk-totals>
                  Выбрано: {totals.value.selectedCount} из {snap.candidates.length} · Исключено:{' '}
                  {totals.value.excludedCount}
                  {totals.value.byCurrency.map((b) => (
                    <span key={b.currency} data-af-bulk-currency={b.currency}>
                      {' '}
                      · {b.currency} (расход {b.outflowMinor}, приход {b.inflowMinor})
                    </span>
                  ))}
                </p>
              )}

              <ul data-af-bulk-candidates>
                {snap.candidates.map((cand) => {
                  const checked = ctrl.selectedTxIds.value.has(cand.txId);
                  return (
                    <li key={cand.txId} data-af-bulk-row={cand.txId}>
                      <label>
                        <input
                          type="checkbox"
                          checked={checked}
                          disabled={!ctrl.scope.value.canAccept}
                          data-af-bulk-checkbox={cand.txId}
                          data-af-bulk-focus={cand.txId}
                          onChange={() => ctrl.toggleCandidate(cand.txId)}
                        />
                        {cand.txId} · {cand.proposedArticle} · {formatBulkMoney(cand.amount)}
                      </label>
                    </li>
                  );
                })}
              </ul>

              {snap.exclusions.length > 0 && (
                <section data-af-bulk-exclusions aria-label="Исключения">
                  <h3>Исключения ({snap.exclusions.length})</h3>
                  <ul>
                    {snap.exclusions.map((ex) => (
                      <li key={ex.txId} data-af-bulk-exclusion={ex.txId}>
                        {ex.txId} · {ex.reason} · {formatBulkMoney(ex.amount)}
                      </li>
                    ))}
                  </ul>
                </section>
              )}

              <div data-af-bulk-actions>
                <button
                  type="button"
                  data-af-bulk-compare
                  onClick={() => void ctrl.compareCurrent()}
                >
                  Сравнить с текущими строками
                </button>
                {cmp && cmp.drifted.length > 0 && (
                  <button
                    type="button"
                    data-af-bulk-select-unchanged
                    onClick={() => ctrl.selectOnlyUnchanged()}
                  >
                    Выбрать только неизменные ({cmp.unchanged.length})
                  </button>
                )}
                <button
                  type="button"
                  data-af-bulk-accept
                  disabled={!ctrl.scope.value.canAccept || ctrl.requiresFreshConfirm.value}
                  onClick={() =>
                    void ctrl.acceptSelected({
                      intentKey: `sel_${snap.reviewId}_${ctrl.selectedTxIds.value.size}`,
                    })
                  }
                >
                  Подтвердить выбранные
                </button>
                <button
                  type="button"
                  data-af-bulk-return
                  onClick={() => ctrl.returnToIndividualRows()}
                >
                  К отдельным строкам
                </button>
              </div>
            </div>
          )}

          {st !== 'forbidden' && cmp && cmp.drifted.length > 0 && (
            <section data-af-bulk-drifted aria-label="Изменённые строки">
              <h3>Требуют нового просмотра ({cmp.drifted.length})</h3>
              <ul>
                {cmp.drifted.map((d) => (
                  <li key={d.txId} data-af-bulk-drifted-row={d.txId}>
                    {d.txId} · {d.reason} · {d.snapshotArticle} → {d.currentArticle ?? '—'}
                  </li>
                ))}
              </ul>
            </section>
          )}

          {st !== 'forbidden' && acc && (
            <section data-af-bulk-accept-summary aria-label="Итог массового решения">
              <h3>Решение {acc.intentKey}</h3>
              <p data-af-bulk-accept-counts>
                Принято: {acc.acceptedCount} · На повторный просмотр: {acc.staleCount} · Не начато:{' '}
                {acc.notStartedCount}
              </p>
              {ctrl.queueHandoff.value && (
                <p data-af-bulk-queue-handoff>
                  Очередь {ctrl.queueHandoff.value.intentKey}: черновиков{' '}
                  {ctrl.queueHandoff.value.linkedCount} · исключений открыто{' '}
                  {ctrl.queueHandoff.value.exceptionCount}
                </p>
              )}
              {ctrl.scope.value.canEnqueue && acc.acceptedCount > 0 && (
                <button
                  type="button"
                  data-af-bulk-enqueue
                  onClick={() =>
                    void ctrl
                      .enqueueAccepted({ queueIntentKey: `q_${acc.intentKey}` })
                      .then((res) => {
                        if (res && props.onOpenQueue) props.onOpenQueue(res.intentKey);
                      })
                  }
                >
                  Передать принятые в очередь проведения
                </button>
              )}
            </section>
          )}
        </section>
      );
    };
  },
});
