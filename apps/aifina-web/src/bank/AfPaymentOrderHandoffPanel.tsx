import { computed, defineComponent, nextTick, ref, watch, type PropType } from 'vue';
import {
  HANDOFF_ASSISTANT_NOTICE,
  HANDOFF_MANUAL_RECONCILE_NOTICE,
  HANDOFF_ROLLBACK_NOTICE,
  HANDOFF_UNKNOWN_NOTICE,
  computeConfirmedDebitTotals,
  evaluateExecutionLimitPreview,
  formatOrderMoney,
  formatOutcomeLabelRu,
  formatStatusKindRu,
  type PaymentOrderHandoffState,
  type PaymentOrderTab,
} from './paymentOrderHandoff';

export const AfPaymentOrderHandoffPanel = defineComponent({
  name: 'AfPaymentOrderHandoffPanel',
  props: {
    state: {
      type: Object as PropType<PaymentOrderHandoffState>,
      required: true,
    },
    isAssistantActor: {
      type: Boolean,
      default: false,
    },
    allowDraftHandoff: {
      type: Boolean,
      default: true,
    },
    canPush: {
      type: Boolean,
      default: false,
    },
    canCancel: {
      type: Boolean,
      default: false,
    },
    narrow: {
      type: Boolean,
      default: false,
    },
    onSelectOrder: {
      type: Function as PropType<(orderId: string) => void>,
      required: true,
    },
    onSwitchTab: {
      type: Function as PropType<(tab: PaymentOrderTab) => void>,
      required: true,
    },
    onPushDraft: {
      type: Function as PropType<(attemptKey: string, humanProofToken: string) => void>,
      required: true,
    },
    onReconcile: {
      type: Function as PropType<() => void>,
      required: true,
    },
    onCancelAttempt: {
      type: Function as PropType<(reason: string) => void>,
      required: true,
    },
    onDraftNoteChange: {
      type: Function as PropType<(note: string) => void>,
      required: true,
    },
    onNarrowBack: {
      type: Function as PropType<() => string>,
      required: true,
    },
    onRequestAccess: {
      type: Function as PropType<() => void>,
      required: true,
    },
    onRetryLoad: {
      type: Function as PropType<() => void>,
      required: true,
    },
  },
  setup(props) {
    const rowRefs = new Map<string, HTMLButtonElement>();
    const attemptKeyInput = ref('');
    const humanProofInput = ref('');
    const cancelReasonInput = ref('user_cancel');
    const panelRootRef = ref<HTMLElement | null>(null);

    const setRowRef = (orderId: string, el: unknown) => {
      if (el instanceof HTMLButtonElement) {
        rowRefs.set(orderId, el);
      } else {
        rowRefs.delete(orderId);
      }
    };

    const focusOrderRow = async (orderId: string) => {
      if (!orderId) return;
      await nextTick();
      const target = rowRefs.get(orderId);
      target?.focus();
    };

    watch(
      () => props.state.returnFocusAttemptKey,
      async key => {
        if (!key || !props.state.activeOrderId) return;
        await nextTick();
        const el = panelRootRef.value?.querySelector<HTMLElement>(
          `[data-af-handoff-attempt-focus="${CSS.escape(key)}"]`,
        );
        if (el) el.focus();
      },
    );

    const handleListKeydown = (e: KeyboardEvent, idx: number) => {
      const orders = props.state.orders;
      if (orders.length === 0) return;
      if (e.key === 'ArrowDown') {
        e.preventDefault();
        const next = orders[Math.min(idx + 1, orders.length - 1)];
        if (next) void focusOrderRow(next.orderId);
      } else if (e.key === 'ArrowUp') {
        e.preventDefault();
        const prev = orders[Math.max(idx - 1, 0)];
        if (prev) void focusOrderRow(prev.orderId);
      } else if (e.key === 'Escape' && props.narrow && props.state.selectedOrder) {
        e.preventDefault();
        const focusId = props.onNarrowBack();
        void focusOrderRow(focusId);
      }
    };

    const handleNarrowBack = () => {
      const focusId = props.onNarrowBack();
      void focusOrderRow(focusId);
    };

    const debitTotals = computed(() => {
      const order = props.state.selectedOrder;
      const balances = order?.budgetBalances;
      if (!order || !balances) return null;
      return computeConfirmedDebitTotals(order.amount, balances.matchedDebits);
    });

    const executionPreview = computed(() => {
      const order = props.state.selectedOrder;
      const balances = order?.budgetBalances;
      if (!order || !balances) return null;
      try {
        return evaluateExecutionLimitPreview(balances, order.amount);
      } catch {
        return null;
      }
    });

    return () => {
      const st = props.state;
      const order = st.selectedOrder;
      const handoff = order?.handoff ?? null;
      const balances = order?.budgetBalances ?? null;
      const showList = !props.narrow || !order;
      const showDetail = !props.narrow || Boolean(order) || st.pendingUnknownOutcome || st.objectMissing;

      const confirmedDebits = balances?.matchedDebits.filter(
        d => d.confirmed && d.status === 'POSTED_SETTLED',
      ) ?? [];
      const unconfirmedDebits = balances?.matchedDebits.filter(
        d => !(d.confirmed && d.status === 'POSTED_SETTLED'),
      ) ?? [];

      const effectiveAttemptKey =
        attemptKeyInput.value.trim() ||
        handoff?.attemptKey ||
        st.activeAttemptKey ||
        (order ? `handoff-${order.orderId}-v${order.orderVersion}` : '');

      return (
        <section
          ref={panelRootRef}
          class="af-payment-order-handoff-panel"
          data-af-handoff-panel
          data-af-screen-id="aifina.bank_treasury_operator.payment_drafts"
          data-af-handoff-org={st.orgId}
          data-af-handoff-layout={props.narrow ? 'narrow' : 'wide'}
          aria-label="Казначейство → Рассмотреть заявку"
        >
          <header data-af-handoff-header>
            <h2>Казначейство → Рассмотреть заявку</h2>
            <p data-af-handoff-meta>
              Организация: <span>{st.orgId || '—'}</span> · Версия прав: p{st.policyEpoch}
              {st.lastConfirmedVersion && (
                <>
                  {' '}· Последняя подтверждённая версия:{' '}
                  <strong data-af-handoff-confirmed-version>{st.lastConfirmedVersion}</strong>
                </>
              )}
            </p>
          </header>

          {!props.allowDraftHandoff && (
            <div role="status" data-af-handoff-rollback-banner>
              {HANDOFF_ROLLBACK_NOTICE}
            </div>
          )}

          {props.isAssistantActor && (
            <div role="status" data-af-handoff-assistant-banner>
              {HANDOFF_ASSISTANT_NOTICE}
            </div>
          )}

          {st.authDenied && (
            <div role="alert" data-af-handoff-auth-denied>
              <p>{st.errorMessage || 'Доступ запрещён (403).'}</p>
              <p data-af-handoff-error-code>Код: {st.errorCode || 'HTTP_403'}</p>
              <button
                type="button"
                data-af-handoff-request-access
                disabled={st.accessRequested}
                onClick={props.onRequestAccess}
              >
                {st.accessRequested ? 'Запрос доступа отправлен' : 'Запросить доступ'}
              </button>
            </div>
          )}

          {st.objectMissing && !st.authDenied && (
            <div role="alert" data-af-handoff-missing>
              <p>{st.errorMessage}</p>
              <button type="button" data-af-handoff-retry onClick={props.onRetryLoad}>
                Обновить список
              </button>
            </div>
          )}

          {st.serviceUnavailable && !st.authDenied && (
            <div role="alert" data-af-handoff-unavailable>
              <p>{st.errorMessage}</p>
              {st.activeAttemptKey && (
                <p data-af-handoff-preserved-key>
                  Сохранён ключ попытки: <code>{st.activeAttemptKey}</code>
                </p>
              )}
              <button type="button" data-af-handoff-retry onClick={props.onRetryLoad}>
                Повторить чтение
              </button>
            </div>
          )}

          {st.pendingUnknownOutcome && !st.authDenied && (
            <div role="status" data-af-handoff-unknown-banner>
              <p>{st.pendingReason || HANDOFF_UNKNOWN_NOTICE}</p>
              {st.activeAttemptKey && (
                <p>
                  Ключ попытки:{' '}
                  <code data-af-handoff-active-key>{st.activeAttemptKey}</code>
                </p>
              )}
              <button
                type="button"
                data-af-handoff-reconcile-cta
                disabled={st.busy}
                onClick={props.onReconcile}
              >
                Сверить статус
              </button>
            </div>
          )}

          {handoff?.manualReconcileRequired && !st.pendingUnknownOutcome && !st.authDenied && (
            <div role="status" data-af-handoff-manual-reconcile>
              {HANDOFF_MANUAL_RECONCILE_NOTICE}
            </div>
          )}

          {st.errorMessage && !st.authDenied && !st.objectMissing && !st.serviceUnavailable && !st.pendingUnknownOutcome && (
            <div role="alert" data-af-handoff-error>
              <span>{st.errorMessage}</span>
              {st.errorCode && <code data-af-handoff-error-code> ({st.errorCode})</code>}
            </div>
          )}

          {st.statusNotice && (
            <p role="status" data-af-handoff-notice>
              {st.statusNotice}
            </p>
          )}

          {!st.authDenied && (
            <div class="af-handoff-layout" data-af-handoff-workspace>
              {showList && (
                <nav aria-label="Список поручений" data-af-handoff-list>
                  <h3>Поручения</h3>
                  {st.orders.length === 0 ? (
                    <div data-af-handoff-empty>
                      <p>Нет доступных поручений для передачи.</p>
                      <button
                        type="button"
                        data-af-handoff-select-basis
                        data-af-action-id="new_payment"
                        onClick={props.onRetryLoad}
                      >
                        Выбрать основание
                      </button>
                    </div>
                  ) : (
                    <ul>
                      {st.orders.map((item, idx) => (
                        <li key={item.orderId}>
                          <button
                            ref={el => setRowRef(item.orderId, el)}
                            type="button"
                            data-af-handoff-row={item.orderId}
                            data-af-action-id="new_payment"
                            aria-current={order?.orderId === item.orderId ? 'true' : undefined}
                            onClick={() => props.onSelectOrder(item.orderId)}
                            onKeydown={e => handleListKeydown(e, idx)}
                          >
                            <span>№ {item.number}</span> ·{' '}
                            <span>{formatOrderMoney(item.amount)}</span> ·{' '}
                            <span>{item.payeeName}</span>
                            {item.handoff && (
                              <span data-af-handoff-row-status={item.orderId}>
                                {' '}· {formatOutcomeLabelRu(item.handoff.outcome)}
                              </span>
                            )}
                          </button>
                        </li>
                      ))}
                    </ul>
                  )}
                </nav>
              )}

              {showDetail && order && (
                <article data-af-handoff-detail={order.orderId}>
                  {props.narrow && (
                    <button
                      type="button"
                      data-af-handoff-narrow-back
                      onClick={handleNarrowBack}
                    >
                      Назад к списку
                    </button>
                  )}

                  <div role="tablist" aria-label="Разделы поручения" data-af-handoff-tabs>
                    <button
                      type="button"
                      role="tab"
                      data-af-handoff-tab="order"
                      aria-selected={st.activeTab === 'order'}
                      onClick={() => props.onSwitchTab('order')}
                    >
                      Поручение
                    </button>
                    <button
                      type="button"
                      role="tab"
                      data-af-handoff-tab="history"
                      aria-selected={st.activeTab === 'history'}
                      onClick={() => props.onSwitchTab('history')}
                    >
                      История передачи
                    </button>
                    <button
                      type="button"
                      role="tab"
                      data-af-handoff-tab="debits"
                      aria-selected={st.activeTab === 'debits'}
                      onClick={() => props.onSwitchTab('debits')}
                    >
                      Сопоставленный дебет и остаток
                    </button>
                  </div>

                  {st.activeTab === 'order' && (
                    <div role="tabpanel" data-af-handoff-tabpanel="order">
                      <dl>
                        <div>
                          <dt>Поручение</dt>
                          <dd data-af-handoff-order-id>{order.orderId} (v{order.orderVersion})</dd>
                        </div>
                        <div>
                          <dt>Получатель</dt>
                          <dd>{order.payeeName} · {order.payeeAccount20}</dd>
                        </div>
                        <div>
                          <dt>Сумма</dt>
                          <dd data-af-handoff-amount>{formatOrderMoney(order.amount)}</dd>
                        </div>
                        <div>
                          <dt>Статус</dt>
                          <dd data-af-handoff-order-status>
                            {handoff ? formatOutcomeLabelRu(handoff.outcome) : order.status}
                          </dd>
                        </div>
                        {balances && (
                          <>
                            <div>
                              <dt>Режим лимита исполнения</dt>
                              <dd data-af-handoff-exec-policy>{balances.executionPolicy}</dd>
                            </div>
                            <div>
                              <dt>Лимит исполнения</dt>
                              <dd data-af-handoff-exec-limit>{formatOrderMoney(balances.executionLimit)}</dd>
                            </div>
                            <div>
                              <dt>Исполнено</dt>
                              <dd data-af-handoff-executed>{formatOrderMoney(balances.executed)}</dd>
                            </div>
                            <div>
                              <dt>Резерв исполнения</dt>
                              <dd data-af-handoff-exec-reserved>{formatOrderMoney(balances.executionReserved)}</dd>
                            </div>
                            <div>
                              <dt>Резерв заявок</dt>
                              <dd data-af-handoff-req-reserved>{formatOrderMoney(balances.requestReserved)}</dd>
                            </div>
                            <div>
                              <dt>Превышение</dt>
                              <dd data-af-handoff-overrun>
                                {formatOrderMoney(executionPreview.value?.overrun ?? balances.overrun)}
                              </dd>
                            </div>
                            <div>
                              <dt>Оплачено</dt>
                              <dd data-af-handoff-paid>{formatOrderMoney(balances.paid)}</dd>
                            </div>
                            <div>
                              <dt>Остаток исполнения по Q</dt>
                              <dd data-af-handoff-open>{formatOrderMoney(balances.openAmount)}</dd>
                            </div>
                          </>
                        )}
                      </dl>

                      <label>
                        Заметка оператора (черновик)
                        <input
                          type="text"
                          data-af-handoff-note
                          value={st.draftNote}
                          placeholder="Комментарий к проверке поручения"
                          onInput={e => props.onDraftNoteChange((e.target as HTMLInputElement).value)}
                        />
                      </label>

                      {handoff?.reason && handoff.outcome === 'TERMINAL_REJECTED' && (
                        <div role="status" data-af-handoff-rejection-reason>
                          <p>Причина отказа банка: {handoff.reason}</p>
                          {handoff.reserveOwnerNotified && (
                            <p data-af-handoff-owner-notified>
                              Владелец резерва уведомлён; резерв исполнения освобождён однократно.
                            </p>
                          )}
                          <button
                            type="button"
                            data-af-handoff-reconcile-reserve
                            onClick={props.onReconcile}
                          >
                            Сверка резерва
                          </button>
                        </div>
                      )}

                      {!props.isAssistantActor && props.allowDraftHandoff && (
                        <div data-af-handoff-human-actions>
                          <input
                            type="text"
                            data-af-handoff-attempt-input
                            value={attemptKeyInput.value}
                            placeholder={effectiveAttemptKey}
                            aria-label="Ключ попытки передачи"
                            onInput={e => {
                              attemptKeyInput.value = (e.target as HTMLInputElement).value;
                            }}
                          />
                          <input
                            type="password"
                            data-af-handoff-proof-input
                            value={humanProofInput.value}
                            placeholder="Токен подтверждения человека (MFA)"
                            aria-label="Токен подтверждения человека"
                            onInput={e => {
                              humanProofInput.value = (e.target as HTMLInputElement).value;
                            }}
                          />
                          <button
                            type="button"
                            data-af-handoff-push-btn
                            disabled={!props.canPush}
                            onClick={() =>
                              props.onPushDraft(
                                effectiveAttemptKey,
                                humanProofInput.value.trim(),
                              )
                            }
                          >
                            Передать черновик
                          </button>
                          <button
                            type="button"
                            data-af-handoff-cancel-btn
                            disabled={!props.canCancel}
                            onClick={() => props.onCancelAttempt(cancelReasonInput.value)}
                          >
                            Отменить передачу
                          </button>
                        </div>
                      )}
                    </div>
                  )}

                  {st.activeTab === 'history' && (
                    <div role="tabpanel" data-af-handoff-tabpanel="history">
                      {handoff ? (
                        <>
                          <dl>
                            <div>
                              <dt>Ключ попытки</dt>
                              <dd>
                                <button
                                  type="button"
                                  data-af-handoff-attempt-focus={handoff.attemptKey}
                                  data-af-handoff-history-key
                                >
                                  {handoff.attemptKey}
                                </button>
                              </dd>
                            </div>
                            <div>
                              <dt>Задание очереди</dt>
                              <dd data-af-handoff-job-id>{handoff.jobId ?? '—'}</dd>
                            </div>
                            <div>
                              <dt>Внешняя ссылка банка</dt>
                              <dd data-af-handoff-ext-ref>{handoff.externalRef ?? '—'}</dd>
                            </div>
                            <div>
                              <dt>Версия поручения</dt>
                              <dd data-af-handoff-history-version>v{handoff.orderVersion}</dd>
                            </div>
                            <div>
                              <dt>Статус банка</dt>
                              <dd data-af-handoff-status-kind>{formatStatusKindRu(handoff.statusKind)}</dd>
                            </div>
                            <div>
                              <dt>Причина</dt>
                              <dd data-af-handoff-history-reason>{handoff.reason ?? '—'}</dd>
                            </div>
                            <div>
                              <dt>Оплата</dt>
                              <dd data-af-handoff-history-paid>
                                {handoff.payment} · {formatOrderMoney(handoff.paid)}
                              </dd>
                            </div>
                          </dl>

                          {handoff.reserveOwnerNotified && (
                            <p data-af-handoff-history-owner-notified>
                              Владелец резерва уведомлён.
                            </p>
                          )}

                          <button
                            type="button"
                            data-af-handoff-history-reconcile
                            disabled={st.busy}
                            onClick={props.onReconcile}
                          >
                            Сверить статус
                          </button>

                          {handoff.eventLog.length > 0 && (
                            <ul data-af-handoff-event-log>
                              {handoff.eventLog.map(ev => (
                                <li key={ev.eventId} data-af-handoff-event={ev.eventId}>
                                  {ev.eventId} · {formatStatusKindRu(ev.kind)} · v{ev.orderVersion}
                                  {ev.reason ? ` · ${ev.reason}` : ''}
                                  {ev.externalRef ? ` · ref=${ev.externalRef}` : ''}
                                </li>
                              ))}
                            </ul>
                          )}
                        </>
                      ) : (
                        <p data-af-handoff-no-history>Передача ещё не выполнялась.</p>
                      )}
                    </div>
                  )}

                  {st.activeTab === 'debits' && (
                    <div role="tabpanel" data-af-handoff-tabpanel="debits">
                      {balances && debitTotals.value ? (
                        <>
                          <dl>
                            <div>
                              <dt>Оплачено по Q (подтверждённые дебеты)</dt>
                              <dd data-af-handoff-debits-paid>{formatOrderMoney(debitTotals.value.paid)}</dd>
                            </div>
                            <div>
                              <dt>Открытый остаток по Q</dt>
                              <dd data-af-handoff-debits-open>{formatOrderMoney(debitTotals.value.open)}</dd>
                            </div>
                            <div>
                              <dt>Резерв заявок</dt>
                              <dd data-af-handoff-debits-req-res>{formatOrderMoney(balances.requestReserved)}</dd>
                            </div>
                            <div>
                              <dt>Резерв исполнения</dt>
                              <dd data-af-handoff-debits-exec-res>{formatOrderMoney(balances.executionReserved)}</dd>
                            </div>
                            <div>
                              <dt>Исполнено</dt>
                              <dd data-af-handoff-debits-executed>{formatOrderMoney(balances.executed)}</dd>
                            </div>
                          </dl>

                          <h4>Подтверждённые списания</h4>
                          {confirmedDebits.length === 0 ? (
                            <p data-af-handoff-no-confirmed-debits>
                              Подтверждённых дебетов нет (оплачено по Q: 0,00 {order.amount.currency}).
                            </p>
                          ) : (
                            <ul data-af-handoff-confirmed-list>
                              {confirmedDebits.map(d => (
                                <li key={d.statementRowId} data-af-handoff-confirmed-debit={d.statementRowId}>
                                  {formatOrderMoney(d.amount)} · {d.status} · Источник факта:{' '}
                                  <code>{d.statementRowId}</code>
                                </li>
                              ))}
                            </ul>
                          )}

                          <h4>Неподтверждённые движения (не гасят остаток)</h4>
                          {unconfirmedDebits.length === 0 ? (
                            <p data-af-handoff-no-unconfirmed-debits>Нет неподтверждённых движений.</p>
                          ) : (
                            <ul data-af-handoff-unconfirmed-list>
                              {unconfirmedDebits.map(d => (
                                <li key={d.statementRowId} data-af-handoff-unconfirmed-debit={d.statementRowId}>
                                  {formatOrderMoney(d.amount)} · {d.status} · Не подтверждено (не уменьшает остаток)
                                </li>
                              ))}
                            </ul>
                          )}
                        </>
                      ) : (
                        <p data-af-handoff-no-balances>Нет данных о лимитах и списаниях.</p>
                      )}
                    </div>
                  )}
                </article>
              )}
            </div>
          )}
        </section>
      );
    };
  },
});
