import { defineComponent, nextTick, ref, watch, type PropType } from 'vue';
import { formatCashMoney } from '../cockpit/cashDaySnapshot';
import {
  evaluateLimitPreview,
  formatReviewStateRu,
  type BudgetRequestReviewController,
  type ReviewScope,
} from './budgetRequestReview';

export const AfBudgetRequestReviewPanel = defineComponent({
  name: 'AfBudgetRequestReviewPanel',
  props: {
    controller: {
      type: Object as PropType<BudgetRequestReviewController>,
      required: true,
    },
    scope: {
      type: Object as PropType<ReviewScope>,
      required: true,
    },
    showApprovalActions: {
      type: Boolean,
      default: true,
    },
  },
  setup(props) {
    const rejectReason = ref('');
    const rootRef = ref<HTMLElement | null>(null);

    watch(
      () => props.controller.focusReturnKey.value,
      async key => {
        if (!key) return;
        await nextTick();
        const el = rootRef.value?.querySelector<HTMLElement>(
          `[data-af-review-history-key="${CSS.escape(key)}"]`,
        );
        el?.focus();
      },
      { immediate: true },
    );

    return () => {
      const c = props.controller;
      const item = c.activeItem.value;
      const budget = c.budget.value;
      const pending = c.pendingOutcome.value;
      const cmp = c.activeComparison.value;
      const preview =
        item && budget && item.amount.currency === budget.currency
          ? evaluateLimitPreview(budget, item.amount)
          : null;

      return (
        <section
          ref={rootRef}
          class="af-budget-review-panel"
          data-af-budget-review-panel
          data-af-review-phase={c.phase.value}
          aria-label="Проверка лимита и согласование заявки"
        >
          <header>
            <h3>Согласования → Проверить лимит</h3>
            {c.lastConfirmedVersion.value && (
              <p data-af-review-confirmed-version>
                Подтверждённая версия: {c.lastConfirmedVersion.value}
              </p>
            )}
          </header>

          {c.errorMessage.value && (
            <div role="alert" data-af-review-error>
              <p>{c.errorMessage.value}</p>
              {c.supportRef.value && (
                <p data-af-review-support-ref>Код обращения: {c.supportRef.value}</p>
              )}
            </div>
          )}

          {pending && (
            <section role="status" data-af-review-unknown-outcome>
              <p>
                Неизвестный исход по ключу{' '}
                <code data-af-review-pending-key>{pending.attemptKey}</code>. Не повторяйте
                одобрение — проверьте запись и локальное поручение.
              </p>
              <button
                type="button"
                data-af-review-recover
                onClick={() => void c.recoverByAttemptKey(pending.attemptKey)}
              >
                Проверить по ключу
              </button>
            </section>
          )}

          {c.showHistoryFallback.value && c.queue.value.length === 0 && props.scope.canRead && (
            <p role="status" data-af-review-empty-queue>
              Очередь пуста — открыта история решений.
            </p>
          )}

          {item && props.scope.canRead && (
            <section data-af-review-active-item={item.requestId}>
              <dl>
                <div>
                  <dt>Получатель</dt>
                  <dd data-af-review-payee>{item.payeeName}</dd>
                </div>
                <div>
                  <dt>Счёт</dt>
                  <dd data-af-review-account>{item.payeeAccount}</dd>
                </div>
                <div>
                  <dt>Политика</dt>
                  <dd data-af-review-policy>{item.policy}</dd>
                </div>
                <div>
                  <dt>Сумма заявки</dt>
                  <dd data-af-review-amount>{formatCashMoney(item.amount)}</dd>
                </div>
                {budget && (
                  <>
                    <div>
                      <dt>Резерв</dt>
                      <dd data-af-review-reserved>{formatCashMoney(budget.reserved)}</dd>
                    </div>
                    {preview && (
                      <>
                        <div>
                          <dt>Доступно до решения</dt>
                          <dd data-af-review-available>{formatCashMoney(preview.availableBefore)}</dd>
                        </div>
                        <div>
                          <dt>Превышение</dt>
                          <dd data-af-review-overrun>{formatCashMoney(preview.overrun)}</dd>
                        </div>
                      </>
                    )}
                  </>
                )}
                <div>
                  <dt>Состояние</dt>
                  <dd data-af-review-state>{formatReviewStateRu(item.state)}</dd>
                </div>
                <div>
                  <dt>Передача / списание</dt>
                  <dd data-af-review-settlement>
                    {item.transmittedToBank ? 'Передано в банк' : 'Нет передачи в банк'} · Списано:{' '}
                    {formatCashMoney({ minor: item.debitedMinor as typeof item.amount.minor, currency: item.amount.currency })}
                  </dd>
                </div>
              </dl>

              {preview && <p data-af-review-consequence>{preview.consequence}</p>}
              {item.warningCode && (
                <p role="status" data-af-review-warning>
                  Предупреждение: {item.warningCode}
                </p>
              )}
              {item.nextApproverRole && (
                <p data-af-review-next-approver>
                  Следующий шаг: <strong>{item.nextApproverRole}</strong> · Контакт:{' '}
                  <span data-af-review-contact>{item.approverContact}</span>
                </p>
              )}
              {item.decisionReason && (
                <p data-af-review-decision-reason>Причина решения: {item.decisionReason}</p>
              )}
              {item.localOrderId && (
                <p data-af-review-local-order>Локальное поручение: {item.localOrderId}</p>
              )}
              {item.replacedByRequestId && (
                <button
                  type="button"
                  data-af-review-open-replacement
                  onClick={() => c.openReplacement(item.requestId)}
                >
                  Открыть замену ({item.replacedByRequestId})
                </button>
              )}

              {props.showApprovalActions &&
                props.scope.canApprove &&
                (item.state === 'ESCALATED_CFO' || item.state === 'WITHIN_LIMIT') && (
                  <div data-af-review-actions>
                    <input
                      type="text"
                      data-af-review-reject-reason
                      value={rejectReason.value}
                      placeholder="Причина отказа"
                      onInput={e => {
                        rejectReason.value = (e.target as HTMLInputElement).value;
                      }}
                    />
                    <button
                      type="button"
                      data-af-review-approve-btn
                      disabled={c.phase.value === 'submitting' || Boolean(pending)}
                      onClick={() =>
                        void c.approve({
                          attemptKey: `apr_${item.requestId}`,
                          intentDigest: item.intentDigest,
                          expectedBudgetRevisionNo: budget?.revisionNo ?? item.budgetRevisionNo,
                        })
                      }
                    >
                      Одобрить
                    </button>
                    <button
                      type="button"
                      data-af-review-reject-btn
                      onClick={() =>
                        void c.reject({
                          attemptKey: `rej_${item.requestId}`,
                          reason: rejectReason.value,
                        })
                      }
                    >
                      Отклонить
                    </button>
                  </div>
                )}

              {!props.showApprovalActions && (
                <p role="status" data-af-review-rollback-contact>
                  Действия подтверждения временно скрыты. Контакт согласующего:{' '}
                  {item.approverContact}
                </p>
              )}
            </section>
          )}

          {cmp && props.scope.canRead && (
            <section data-af-review-replacement-compare>
              <h4>Сравнение замены</h4>
              <p>
                {cmp.sourceRequestId} → {cmp.newRequestId} · Было: {formatCashMoney(cmp.oldAmount)} (
                {cmp.oldPayeeAccount}) · Стало: {formatCashMoney(cmp.newAmount)} (
                {cmp.newPayeeAccount}) · Освобождено один раз: {formatCashMoney(cmp.releasedAmount)}
              </p>
              <p data-af-review-invalidated-approval>
                Старое согласие непригодно: {cmp.invalidatedApprovalId}
              </p>
            </section>
          )}

          {c.history.value.length > 0 && props.scope.canRead && (
            <section data-af-review-history>
              <h4>История решений</h4>
              <ul>
                {c.history.value.map((entry, idx) => (
                  <li key={`${entry.attemptKey}-${idx}`}>
                    <button
                      type="button"
                      data-af-review-history-key={entry.attemptKey}
                      onClick={() => void c.recoverByAttemptKey(entry.attemptKey)}
                    >
                      {entry.attemptKey} · {formatReviewStateRu(entry.state)} · rev{entry.budgetRevisionNo}
                    </button>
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
