import { defineComponent, nextTick, ref, watch, type PropType } from 'vue';
import { formatCashMoney } from '../cockpit/cashDaySnapshot';
import {
  computePlanFactMetrics,
  formatSignedMoneyRu,
  type BudgetPlanFactController,
  type PlanFactScope,
  type PublishPlanInput,
} from './budgetPlanFact';

export const AfBudgetPlanFactPanel = defineComponent({
  name: 'AfBudgetPlanFactPanel',
  props: {
    controller: {
      type: Object as PropType<BudgetPlanFactController>,
      required: true,
    },
    scope: {
      type: Object as PropType<PlanFactScope>,
      required: true,
    },
    showPublishButton: {
      type: Boolean,
      default: true,
    },
    onPublishDraft: {
      type: Function as PropType<(() => PublishPlanInput) | undefined>,
      default: undefined,
    },
  },
  setup(props) {
    const rootRef = ref<HTMLElement | null>(null);

    watch(
      () => props.controller.focusReturnKey.value,
      async key => {
        if (!key) return;
        await nextTick();
        const el = rootRef.value?.querySelector<HTMLElement>(
          `[data-af-plan-history-key="${CSS.escape(key)}"]`,
        );
        el?.focus();
      },
      { immediate: true },
    );

    return () => {
      const c = props.controller;
      const rev = c.activeRevision.value;
      const metrics = rev ? computePlanFactMetrics(rev) : null;
      const compat = c.compatibility.value;
      const pending = c.pendingOutcome.value;
      const canPublish =
        props.showPublishButton &&
        props.scope.canPublish &&
        compat.writeAllowed &&
        c.offerRepublishForPeriod.value;

      return (
        <section
          ref={rootRef}
          class="af-budget-plan-fact-panel"
          data-af-plan-fact-panel
          data-af-screen-id="aifina.cfo.bdds"
          data-af-plan-phase={c.phase.value}
          data-af-plan-compat={compat.mode}
          aria-label="План-факт и история версий бюджета"
        >
          <header>
            <h3>Бюджет денег → Разобрать отклонение</h3>
            {c.lastConfirmedVersion.value && (
              <p data-af-plan-confirmed-version>
                Последняя подтверждённая версия: {c.lastConfirmedVersion.value}
              </p>
            )}
          </header>

          {compat.actionPrompt && (
            <p role="status" data-af-plan-compat-prompt>
              {compat.actionPrompt}
            </p>
          )}

          {c.errorMessage.value && (
            <div role="alert" data-af-plan-error>
              <p>{c.errorMessage.value}</p>
              {c.supportRef.value && (
                <p data-af-plan-support-ref>Код обращения: {c.supportRef.value}</p>
              )}
            </div>
          )}

          {pending && (
            <section role="status" data-af-plan-unknown-outcome>
              <p>
                Неизвестный исход публикации{' '}
                <code data-af-plan-pending-key>{pending.attemptKey}</code>.
              </p>
              <button
                type="button"
                data-af-plan-recover
                onClick={() => void c.recoverByAttemptKey(pending.attemptKey)}
              >
                Найти публикацию по ключу
              </button>
            </section>
          )}

          {c.phase.value === 'empty' && compat.readAllowed && props.scope.canRead && (
            <section data-af-plan-empty role="status">
              <p>До первой публикации плана нет. Выберите опубликованный план, когда он появится.</p>
              {c.publishedPeriods.value.length === 0 ? (
                <button
                  type="button"
                  data-af-plan-select-published
                  data-af-action-id="explain_variance"
                  disabled
                >
                  Выбрать опубликованный план
                </button>
              ) : (
                c.publishedPeriods.value.map(p => (
                  <button
                    key={p}
                    type="button"
                    data-af-plan-pick-period={p}
                    data-af-action-id="explain_variance"
                    onClick={() => c.selectPeriod(p)}
                  >
                    {p}
                  </button>
                ))
              )}
            </section>
          )}

          {rev && metrics && compat.readAllowed && props.scope.canRead && (
            <section data-af-plan-active={rev.revisionId} data-af-action-id="explain_variance">
              <dl>
                <div>
                  <dt>Период / редакция</dt>
                  <dd data-af-plan-period-version>
                    {rev.period} · v{rev.versionNo}
                  </dd>
                </div>
                <div>
                  <dt>Статья</dt>
                  <dd data-af-plan-article>{rev.articleTitle}</dd>
                </div>
                <div>
                  <dt>План</dt>
                  <dd data-af-plan-amount>{formatCashMoney(metrics.plan)}</dd>
                </div>
                <div>
                  <dt>Подтверждённый факт</dt>
                  <dd data-af-plan-fact>{formatCashMoney(metrics.fact)}</dd>
                </div>
                <div>
                  <dt>Факт минус план</dt>
                  <dd data-af-plan-variance>{formatSignedMoneyRu(metrics.varianceFactMinusPlan)}</dd>
                </div>
                <div>
                  <dt>Резерв</dt>
                  <dd data-af-plan-reserved>{formatCashMoney(metrics.reserved)}</dd>
                </div>
                <div>
                  <dt>Политика заявок / исполнения</dt>
                  <dd data-af-plan-policies>
                    {rev.requestPolicy} / {rev.executionPolicy}
                  </dd>
                </div>
                <div>
                  <dt>Автор и основание</dt>
                  <dd data-af-plan-author-basis>
                    {rev.authorId} · {rev.basisSummary}
                  </dd>
                </div>
                <div>
                  <dt>Границы</dt>
                  <dd data-af-plan-boundaries>
                    {rev.validFrom} — {rev.validTo}
                  </dd>
                </div>
              </dl>

              {rev.factBasis.length > 0 && (
                <ul data-af-plan-fact-basis>
                  {rev.factBasis.map(b => (
                    <li key={b.basisId}>
                      {b.label} · {formatCashMoney(b.amount)} ({b.confirmedAt})
                    </li>
                  ))}
                </ul>
              )}
            </section>
          )}

          {canPublish && props.onPublishDraft && (
            <button
              type="button"
              data-af-plan-publish-btn
              onClick={() => {
                const draft = props.onPublishDraft?.();
                if (draft) void c.publish(draft);
              }}
            >
              Опубликовать версию
            </button>
          )}

          {c.revisions.value.length > 0 && compat.readAllowed && props.scope.canRead && (
            <section data-af-plan-history>
              <h4>История версий</h4>
              <ul>
                {c.revisions.value.map(item => (
                  <li key={item.revisionId}>
                    <button
                      type="button"
                      data-af-plan-history-key={item.attemptKey}
                      data-af-plan-history-rev={item.revisionId}
                      onClick={() => c.selectRevision(item.revisionId)}
                    >
                      {item.period} v{item.versionNo} · {item.authorId} · {item.basisSummary}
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
