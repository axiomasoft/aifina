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
    const replaceAmountMinor = ref('');
    const replaceAccount = ref('');
    const replacePayeeId = ref('');
    const replaceVerified = ref(false);
    const replaceReason = ref('');
    const attemptSeq = ref(0);
    const rootRef = ref<HTMLElement | null>(null);

    function nextAttemptKey(prefix: string, requestId: string, revisionNo: number): string {
      attemptSeq.value += 1;
      return `${prefix}_${requestId}_rev${revisionNo}_a${attemptSeq.value}`;
    }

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
          data-af-screen-id={props.scope.roleId === 'cfo' ? 'aifina.cfo.approvals' : undefined}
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
            <div role="status" data-af-review-empty-queue>
              <p>Очередь пуста — открыта история решений.</p>
              <button
                type="button"
                data-af-review-open-history
                data-af-action-id="review_limit"
                onClick={() => {
                  const histEl = rootRef.value?.querySelector<HTMLElement>('[data-af-review-history]');
                  histEl?.focus();
                }}
              >
                Открыть историю
              </button>
            </div>
          )}

          {item && props.scope.canRead && (
            <section data-af-review-active-item={item.requestId} data-af-action-id="review_limit">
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
                      onClick={() => {
                        const expectedRev = budget?.revisionNo ?? item.budgetRevisionNo;
                        const prefix =
                          item.state === 'ESCALATED_CFO' && expectedRev > item.budgetRevisionNo
                            ? 'rev'
                            : 'apr';
                        void c.approve({
                          attemptKey: nextAttemptKey(prefix, item.requestId, expectedRev),
                          intentDigest: `${item.intentDigest}@rev${expectedRev}`,
                          expectedBudgetRevisionNo: expectedRev,
                        });
                      }}
                    >
                      {item.state === 'ESCALATED_CFO' && (budget?.revisionNo ?? item.budgetRevisionNo) > item.budgetRevisionNo
                        ? 'Повторно рассмотреть'
                        : 'Одобрить'}
                    </button>
                    <button
                      type="button"
                      data-af-review-reject-btn
                      onClick={() =>
                        void c.reject({
                          attemptKey: nextAttemptKey(
                            'rej',
                            item.requestId,
                            budget?.revisionNo ?? item.budgetRevisionNo,
                          ),
                          reason: rejectReason.value,
                        })
                      }
                    >
                      Отклонить
                    </button>
                  </div>
                )}

              {props.showApprovalActions &&
                props.scope.canApprove &&
                (item.state === 'SIGNALLED' ||
                  item.state === 'ESCALATED_CFO' ||
                  item.state === 'WITHIN_LIMIT' ||
                  item.state === 'BEC_HOLD') && (
                  <div data-af-review-replace-form>
                    <input
                      type="text"
                      data-af-review-replace-amount
                      value={replaceAmountMinor.value}
                      placeholder={`Новая сумма (minor, ${item.amount.currency})`}
                      onInput={e => {
                        replaceAmountMinor.value = (e.target as HTMLInputElement).value;
                      }}
                    />
                    <input
                      type="text"
                      data-af-review-replace-payee
                      value={replacePayeeId.value}
                      placeholder="ID нового получателя"
                      onInput={e => {
                        replacePayeeId.value = (e.target as HTMLInputElement).value;
                      }}
                    />
                    <input
                      type="text"
                      data-af-review-replace-account
                      value={replaceAccount.value}
                      placeholder="Новый счёт получателя"
                      onInput={e => {
                        replaceAccount.value = (e.target as HTMLInputElement).value;
                      }}
                    />
                    <label>
                      <input
                        type="checkbox"
                        data-af-review-replace-verified
                        checked={replaceVerified.value}
                        onChange={e => {
                          replaceVerified.value = (e.target as HTMLInputElement).checked;
                        }}
                      />
                      Реквизиты получателя проверены
                    </label>
                    <input
                      type="text"
                      data-af-review-replace-reason
                      value={replaceReason.value}
                      placeholder="Причина замены"
                      onInput={e => {
                        replaceReason.value = (e.target as HTMLInputElement).value;
                      }}
                    />
                    <button
                      type="button"
                      data-af-review-replace-btn
                      disabled={c.phase.value === 'submitting' || Boolean(pending)}
                      onClick={() => {
                        const rawMinor = replaceAmountMinor.value.trim() || item.amount.minor;
                        const nextAccount = replaceAccount.value.trim() || item.payeeAccount;
                        const nextPayee = replacePayeeId.value.trim() || item.payeeId;
                        const expectedRev = budget?.revisionNo ?? item.budgetRevisionNo;
                        void c.replace({
                          attemptKey: nextAttemptKey('rep', item.requestId, expectedRev),
                          newAmount: {
                            minor: rawMinor as typeof item.amount.minor,
                            currency: item.amount.currency,
                          },
                          newPayeeAccount: nextAccount,
                          newPayeeId: nextPayee,
                          payeeVerified: replaceVerified.value,
                          reason: replaceReason.value.trim() || 'Замена заявки',
                        });
                      }}
                    >
                      Заменить заявку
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
            <section data-af-review-history tabindex="-1">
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
