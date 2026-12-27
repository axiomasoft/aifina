import { computed, defineComponent, nextTick, watch, type PropType } from 'vue';
import {
  computeBatchCounters,
  formatBatchMoney,
  type BatchPostingController,
  type BatchRowFilter,
  type PostingBatchRowView,
} from './batchPostingResult';

const FILTER_LABELS: readonly { readonly key: BatchRowFilter; readonly label: string }[] = [
  { key: 'all', label: 'Все' },
  { key: 'posted', label: 'Принятые' },
  { key: 'open', label: 'Открытые' },
  { key: 'refused', label: 'Отказы' },
  { key: 'unaccepted', label: 'Непринятые' },
];

function rowMatchesFilter(row: PostingBatchRowView, filter: BatchRowFilter): boolean {
  switch (filter) {
    case 'all':
      return true;
    case 'posted':
      return row.outcome.kind === 'posted';
    case 'open':
      return row.outcome.kind === 'open';
    case 'refused':
      return (
        row.outcome.kind === 'period_closed' ||
        row.outcome.kind === 'version_drift' ||
        row.outcome.kind === 'stopped_revoked' ||
        row.outcome.kind === 'failed'
      );
    case 'unaccepted':
      return row.outcome.kind !== 'posted';
  }
}

export const AfBatchPostingPanel = defineComponent({
  name: 'AfBatchPostingPanel',
  props: {
    controller: {
      type: Object as PropType<BatchPostingController>,
      required: true,
    },
    title: {
      type: String,
      default: 'Ожидают подтверждения',
    },
  },
  setup(props) {
    const counters = computed(() => computeBatchCounters(props.controller.snapshot.value));
    const visibleRows = computed(() => {
      const snap = props.controller.snapshot.value;
      if (!snap) return [];
      return snap.rows.filter((r) => rowMatchesFilter(r, props.controller.filter.value));
    });

    const focusByKey = async (key: string): Promise<void> => {
      if (!key) return;
      await nextTick();
      const el = document.querySelector<HTMLElement>(`[data-af-batch-focus="${CSS.escape(key)}"]`);
      el?.focus();
    };

    watch(
      () => [props.controller.status.value, props.controller.focusTargetKey.value] as const,
      ([st, key]) => {
        if (key && st === 'ready') {
          void focusByKey(key);
        }
      },
    );

    return () => {
      const ctrl = props.controller;
      const st = ctrl.status.value;
      const snap = ctrl.snapshot.value;
      const pending = ctrl.pendingAttempt.value;

      return (
        <section
          class="af-batch-posting-panel"
          data-af-batch-panel
          data-af-batch-status={st}
          aria-label={props.title}
        >
          <header data-af-batch-header>
            <h2>{props.title}</h2>
            <p data-af-batch-perm-version>Версия прав: {ctrl.scope.value.permissionVersion || '—'}</p>
          </header>

          {(ctrl.rollbackMode.value || (snap && !snap.postingEnabled)) && (
            <div role="status" data-af-batch-rollback>
              Массовая команда отключена. Ссылки на уже принятые группы сохранены.
            </div>
          )}

          {ctrl.noticeMessage.value && (
            <div role="status" data-af-batch-notice>
              {ctrl.noticeMessage.value}
            </div>
          )}

          {ctrl.errorMessage.value && (
            <div role="alert" data-af-batch-error data-af-batch-error-code={ctrl.errorCode.value}>
              <strong>{ctrl.errorMessage.value}</strong>
              {ctrl.supportRef.value && <span> · Код обращения: {ctrl.supportRef.value}</span>}
              {pending && st !== 'forbidden' && (
                <button
                  type="button"
                  data-af-batch-recover
                  onClick={() => void ctrl.openBatchHistory(pending.intentKey)}
                >
                  Открыть журнал ({pending.intentKey})
                </button>
              )}
            </div>
          )}

          {st !== 'forbidden' && snap && (
            <div data-af-batch-body>
              <dl data-af-batch-summary>
                <dt>Ключ пакета</dt>
                <dd data-af-batch-intent>{snap.intentKey}</dd>
                <dt>Хеш состава</dt>
                <dd data-af-batch-digest>{snap.confirmedDigest}</dd>
                <dt>Черновиков в очереди</dt>
                <dd data-af-batch-queue-count>{snap.queueDraftCount}</dd>
                <dt>Исключений вне отбора</dt>
                <dd data-af-batch-exceptions>{counters.value.exceptionCount}</dd>
                <dt>Принято / Остаток</dt>
                <dd data-af-batch-counts>
                  {counters.value.postedCount} / {counters.value.unacceptedCount}
                </dd>
                <dt>Денежных команд</dt>
                <dd data-af-batch-payment-commands>{snap.paymentCommandsIssued}</dd>
                {snap.lastRefusalReason && (
                  <>
                    <dt>Причина последнего отказа</dt>
                    <dd data-af-batch-last-refusal>{snap.lastRefusalReason}</dd>
                  </>
                )}
              </dl>

              <div class="af-batch-actions">
                <button
                  type="button"
                  data-af-batch-consent
                  onClick={() => ctrl.grantExplicitConsentForCurrentList()}
                >
                  Подтвердить этот состав
                </button>
                <button
                  type="button"
                  data-af-batch-focus={`batch:${snap.intentKey}`}
                  data-af-batch-post
                  disabled={
                    ctrl.rollbackMode.value ||
                    !snap.postingEnabled ||
                    !ctrl.scope.value.canPost ||
                    !ctrl.consentDigest.value ||
                    st === 'posting'
                  }
                  onClick={() => void ctrl.executeConfirmedPost(snap.intentKey)}
                >
                  Провести подтверждённый список
                </button>
              </div>

              <div role="tablist" aria-label="Фильтр строк пакета" data-af-batch-filters>
                {FILTER_LABELS.map((item) => (
                  <button
                    key={item.key}
                    type="button"
                    role="tab"
                    aria-selected={ctrl.filter.value === item.key}
                    data-af-batch-filter={item.key}
                    onClick={() => ctrl.setFilter(item.key)}
                  >
                    {item.label}
                  </button>
                ))}
              </div>

              <ul data-af-batch-rows>
                {visibleRows.value.map((row) => (
                  <li
                    key={row.txId}
                    data-af-batch-row={row.txId}
                    data-af-batch-outcome={row.outcome.kind}
                  >
                    <span>
                      {row.draftId} (ред. {row.expectedRevision}) · {formatBatchMoney(row.amount)} ·{' '}
                      {row.postingDate}
                    </span>{' '}
                    {row.outcome.kind === 'posted' && (
                      <button
                        type="button"
                        data-af-batch-focus={`group:${row.outcome.postingGroupId}`}
                        data-af-batch-group-link={row.outcome.postingGroupId}
                        onClick={() => {
                          if (row.outcome.kind === 'posted') {
                            ctrl.jumpToPostingGroup(row.outcome.postingGroupId);
                          }
                        }}
                      >
                        Группа {row.outcome.postingGroupId}
                      </button>
                    )}
                    {row.outcome.kind === 'period_closed' && (
                      <button
                        type="button"
                        data-af-batch-focus={`refusal:${row.txId}`}
                        data-af-batch-refusal-link={row.txId}
                        onClick={() => ctrl.jumpToPeriodRefusal(row.txId)}
                      >
                        Период закрыт ({row.outcome.period}): {row.outcome.detail}
                      </button>
                    )}
                    {row.outcome.kind === 'open' && (
                      <span>Открыто{row.outcome.reason ? `: ${row.outcome.reason}` : ''}</span>
                    )}
                    {row.outcome.kind === 'version_drift' && (
                      <span>
                        Расхождение версии ({row.outcome.expectedRevision} ≠{' '}
                        {row.outcome.actualRevision ?? '—'})
                      </span>
                    )}
                    {row.outcome.kind === 'stopped_revoked' && (
                      <span>Остановлено: {row.outcome.code}</span>
                    )}
                    {row.outcome.kind === 'failed' && <span>Ошибка: {row.outcome.detail}</span>}
                  </li>
                ))}
              </ul>
            </div>
          )}
        </section>
      );
    };
  },
});
