import { defineComponent, nextTick, ref, watch, type PropType } from 'vue';
import { formatCashDayRu, formatCashMoney } from './cashDaySnapshot';
import {
  formatDeferralStatusRu,
  type CalendarDeferralController,
  type DeferralPermissions,
} from './calendarDeferral';

export const AfCalendarDeferralPanel = defineComponent({
  name: 'AfCalendarDeferralPanel',
  props: {
    controller: {
      type: Object as PropType<CalendarDeferralController>,
      required: true,
    },
    permissions: {
      type: Object as PropType<DeferralPermissions>,
      required: true,
    },
    showRequestAction: {
      type: Boolean,
      default: true,
    },
    onClose: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
  },
  setup(props) {
    const appealText = ref('');
    const decisionText = ref('');
    const rootRef = ref<HTMLElement | null>(null);

    watch(
      () => props.controller.focusReturnKey.value,
      async key => {
        if (!key) return;
        await nextTick();
        const root = rootRef.value;
        if (!root) return;
        const el = root.querySelector<HTMLElement>(`[data-af-deferral-row="${CSS.escape(key)}"]`);
        el?.focus();
      },
      { immediate: true },
    );

    return () => {
      const c = props.controller;
      const phase = c.phase.value;
      const draft = c.draft.value;
      const record = c.activeRecord.value;
      const pending = c.pendingOutcome.value;
      const baseline = c.baselineSeries.value;
      const current = c.currentSeries.value;
      const canRequest = props.permissions.canRequestDeferral && props.showRequestAction;
      const canDecide = props.permissions.canDecideDeferral && props.permissions.basisAccessible;

      return (
        <section
          ref={rootRef}
          class="af-calendar-deferral-panel"
          data-af-deferral-panel
          data-af-screen-id="aifina.cfo.treasury"
          data-af-deferral-phase={phase}
          aria-label="Перенос срока платежа"
        >
          <header>
            <h3>Перенос срока платежа</h3>
            {c.lastConfirmedVersion.value && (
              <p data-af-deferral-last-confirmed>
                Последняя подтверждённая версия: {c.lastConfirmedVersion.value}
              </p>
            )}
            {props.onClose && (
              <button type="button" data-af-deferral-close onClick={() => props.onClose?.()}>
                Закрыть
              </button>
            )}
          </header>

          {!draft && !record && !baseline && !current && !pending && props.permissions.canViewDay && (
            <div role="status" data-af-deferral-empty>
              <p>Нет выбранной даты или остатка обязательства для разбора.</p>
              <button
                type="button"
                data-af-deferral-select-date
                data-af-action-id="open_day"
                onClick={() => void c.refreshSeries()}
              >
                Выбрать дату
              </button>
            </div>
          )}

          {c.basisWarning.value && (
            <p role="status" data-af-deferral-unconfirmed-link>
              {c.basisWarning.value}
            </p>
          )}

          {c.errorMessage.value && (
            <div role="alert" data-af-deferral-error>
              <p>{c.errorMessage.value}</p>
              {c.supportRef.value && (
                <p data-af-deferral-support-ref>Код обращения: {c.supportRef.value}</p>
              )}
              {(phase === 'stale_snapshot' || phase === 'denied') && (
                <button
                  type="button"
                  data-af-deferral-refresh-series
                  onClick={() => void c.refreshSeries()}
                >
                  Обновить весь ряд
                </button>
              )}
            </div>
          )}

          {pending && (
            <section role="status" data-af-deferral-unknown-outcome>
              <p>
                Неизвестный исход отправки по ключу{' '}
                <code data-af-deferral-pending-key>{pending.attemptKey}</code>. Не создавайте
                повторную заявку вручную.
              </p>
              <button
                type="button"
                data-af-deferral-recover
                onClick={() => void c.recoverByAttemptKey(pending.attemptKey)}
              >
                Проверить результат по ключу
              </button>
            </section>
          )}

          {props.showRequestAction && draft && props.permissions.basisAccessible && (
            <section data-af-deferral-draft>
              <p>
                Обязательство: <strong>{draft.obligationId}</strong> · Остаток:{' '}
                <strong data-af-deferral-draft-amount>
                  {formatCashMoney(draft.requestedRemainder)}
                </strong>{' '}
                · Исходная дата: {formatCashDayRu(draft.sourceDay)}
              </p>
              {canRequest ? (
                <>
                  <label>
                    Новая дата{' '}
                    <input
                      type="date"
                      data-af-deferral-target-day
                      value={draft.requestedDay}
                      onInput={e =>
                        c.updateDraftFields({
                          requestedDay: (e.target as HTMLInputElement).value,
                        })
                      }
                    />
                  </label>
                  <label>
                    Причина переноса{' '}
                    <input
                      type="text"
                      data-af-deferral-reason
                      value={draft.reason}
                      onInput={e =>
                        c.updateDraftFields({
                          reason: (e.target as HTMLInputElement).value,
                        })
                      }
                    />
                  </label>
                  <button
                    type="button"
                    data-af-deferral-submit
                    disabled={phase === 'submitting' || Boolean(pending)}
                    onClick={() => void c.submitRequest()}
                  >
                    Запросить перенос
                  </button>
                </>
              ) : (
                <div data-af-deferral-appeal-box>
                  <p>Недостаточно прав для переноса. Можно оставить обращение на рассмотрение.</p>
                  <input
                    type="text"
                    data-af-deferral-appeal-reason
                    value={appealText.value}
                    placeholder="Обоснование обращения"
                    onInput={e => {
                      appealText.value = (e.target as HTMLInputElement).value;
                    }}
                  />
                  <button
                    type="button"
                    data-af-deferral-appeal-submit
                    onClick={() => {
                      void c.submitAppeal(appealText.value);
                    }}
                  >
                    Оставить обращение
                  </button>
                </div>
              )}
            </section>
          )}

          {record && props.permissions.basisAccessible && (
            <section data-af-deferral-active>
              <p>
                Ключ: <code data-af-deferral-attempt-key>{record.attemptKey}</code> · Статус:{' '}
                <strong data-af-deferral-status>{formatDeferralStatusRu(record.status)}</strong>
              </p>
              <p data-af-deferral-dates>
                Исходная дата: {formatCashDayRu(record.originalDay)} · Запрошена:{' '}
                {formatCashDayRu(record.requestedDay)} · Действующая:{' '}
                <strong data-af-deferral-effective-day>{formatCashDayRu(record.effectiveDay)}</strong>{' '}
                · Ревизия: {record.revision}
              </p>
              <p data-af-deferral-amount>{formatCashMoney(record.requestedRemainder)}</p>
              {record.decisionReason && (
                <p data-af-deferral-decision-reason>Решение: {record.decisionReason}</p>
              )}
              {record.status === 'PENDING_TREASURER' && canDecide && (
                <div data-af-deferral-treasurer-actions>
                  <p data-af-deferral-server-guard-note>
                    Актуальный остаток, переводы в пути и лимиты перепроверяются сервером под
                    блокировкой при сохранении решения.
                  </p>
                  <input
                    type="text"
                    data-af-deferral-decision-input
                    value={decisionText.value}
                    placeholder="Причина решения казначея"
                    onInput={e => {
                      decisionText.value = (e.target as HTMLInputElement).value;
                    }}
                  />
                  <button
                    type="button"
                    data-af-deferral-approve
                    onClick={() =>
                      void c.decide({
                        approve: true,
                        attemptKey: record.attemptKey,
                        decisionReason: decisionText.value,
                        ...(current?.snapshotId || record.latestSnapshotId
                          ? { currentSnapshotId: current?.snapshotId ?? record.latestSnapshotId }
                          : {}),
                        ...(record.currentRemainder
                          ? { currentRemainder: record.currentRemainder }
                          : {}),
                      })
                    }
                  >
                    Согласовать перенос
                  </button>
                  <button
                    type="button"
                    data-af-deferral-reject
                    onClick={() =>
                      void c.decide({
                        approve: false,
                        attemptKey: record.attemptKey,
                        decisionReason: decisionText.value,
                        ...(current?.snapshotId || record.latestSnapshotId
                          ? { currentSnapshotId: current?.snapshotId ?? record.latestSnapshotId }
                          : {}),
                        ...(record.currentRemainder
                          ? { currentRemainder: record.currentRemainder }
                          : {}),
                      })
                    }
                  >
                    Отклонить перенос
                  </button>
                </div>
              )}
            </section>
          )}

          {(baseline || current) && props.permissions.basisAccessible && (
            <section data-af-deferral-comparison aria-label="Сравнение рядов">
              <h4>Сравнение ряда до и после</h4>
              {baseline && (
                <p data-af-deferral-series-before>
                  До переноса · Старт: {formatCashMoney(baseline.openingCash)} · Расход:{' '}
                  {formatCashMoney(baseline.futureOutflows)} · R сохранён:{' '}
                  {formatCashMoney(baseline.paidRPreserved)} · Первый разрыв:{' '}
                  {baseline.firstNegativeDay && baseline.firstNegativeClosing
                    ? `${formatCashDayRu(baseline.firstNegativeDay)} (${formatCashMoney(baseline.firstNegativeClosing)})`
                    : 'нет'}{' '}
                  · Минимум:{' '}
                  {baseline.minDay && baseline.minClosing
                    ? `${formatCashDayRu(baseline.minDay)} (${formatCashMoney(baseline.minClosing)})`
                    : 'нет'}
                </p>
              )}
              {current && (
                <p data-af-deferral-series-after>
                  Текущий ряд ({current.snapshotId}) · Первый разрыв:{' '}
                  <strong data-af-deferral-after-first-gap>
                    {current.firstNegativeDay && current.firstNegativeClosing
                      ? `${formatCashDayRu(current.firstNegativeDay)} (${formatCashMoney(current.firstNegativeClosing)})`
                      : 'нет'}
                  </strong>{' '}
                  · Минимум:{' '}
                  <strong data-af-deferral-after-minimum>
                    {current.minDay && current.minClosing
                      ? `${formatCashDayRu(current.minDay)} (${formatCashMoney(current.minClosing)})`
                      : 'нет'}
                  </strong>{' '}
                  · R сохранён: {formatCashMoney(current.paidRPreserved)}
                </p>
              )}
            </section>
          )}

          {c.history.value.length > 0 && props.permissions.basisAccessible && (
            <section data-af-deferral-history>
              <h4>История решений</h4>
              <ul>
                {c.history.value.map(item => (
                  <li key={item.deferralId}>
                    <button
                      type="button"
                      data-af-deferral-row={item.attemptKey}
                      data-af-action-id="open_day"
                      onClick={() => void c.recoverByAttemptKey(item.attemptKey)}
                    >
                      {item.attemptKey} · {formatDeferralStatusRu(item.status)} ·{' '}
                      {formatCashDayRu(item.effectiveDay)}
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          )}

          {c.appeals.value.length > 0 && props.permissions.basisAccessible && (
            <section data-af-deferral-appeals>
              <h4>Обращения</h4>
              <ul>
                {c.appeals.value.map(a => (
                  <li key={a.appealKey} data-af-deferral-appeal-row={a.appealKey}>
                    {a.obligationId} · {a.reason}
                  </li>
                ))}
              </ul>
            </section>
          )}
        </section>
      );
    };
  },
});
