import { defineComponent, type PropType } from 'vue';
import type { BudgetPlanFactController } from './budgetPlanFact';
import type { BudgetWhatIfController } from './budgetWhatIf';

export const AfBudgetWhatIfPanel = defineComponent({
  name: 'AfBudgetWhatIfPanel',
  props: {
    planFact: {
      type: Object as PropType<BudgetPlanFactController>,
      required: true,
    },
    whatIf: {
      type: Object as PropType<BudgetWhatIfController>,
      required: true,
    },
    limitId: {
      type: String,
      default: '',
    },
  },
  setup(props) {
    return () => {
      const pf = props.planFact;
      const wi = props.whatIf;
      const base = wi.phase.value === 'base_lost'
        ? null
        : (wi.pinnedRevision.value ?? pf.activeRevision.value);
      const res = wi.result.value;

      return (
        <section
          role="region"
          aria-label="Сценарии"
          data-af-what-if-section
          data-af-what-if-phase={wi.phase.value}
        >
          <h2>Сценарии</h2>
          {!base && (
            <p role="status" data-af-what-if-empty>
              Выбрать базовый план
            </p>
          )}
          {base && (
            <div data-af-what-if-controls>
              <p data-af-what-if-base-label>
                Базовый план: {base.period} · v{base.versionNo} · {wi.formatMoney(base.planAmount)}
              </p>
              <label>
                <span>Изменение расхода (копейки)</span>
                <input
                  type="text"
                  inputmode="numeric"
                  data-af-what-if-delta-input
                  value={wi.deltaInput.value}
                  onInput={e => {
                    wi.deltaInput.value = (e.target as HTMLInputElement).value;
                  }}
                />
              </label>
              <button
                type="button"
                data-af-what-if-calculate
                disabled={wi.phase.value === 'loading'}
                onClick={() => void wi.calculate(props.limitId || base.articleId, base)}
              >
                Рассчитать вариант
              </button>
              <button
                type="button"
                data-af-what-if-reset-base
                onClick={() => wi.resetComparison('Базовая версия сброшена. Выберите базовый план заново.')}
              >
                Сбросить базу
              </button>
            </div>
          )}
          {wi.errorMessage.value && (
            <div role="alert" data-af-what-if-error data-af-what-if-error-code={wi.errorCode.value}>
              <p>{wi.errorMessage.value}</p>
            </div>
          )}
          {res && wi.phase.value === 'ready' && (
            <dl data-af-what-if-result>
              <div>
                <dt>Базовая версия</dt>
                <dd data-af-what-if-base-version>
                  {res.periodMonth} · v{res.baseRevisionNo} ({wi.formatMoney(res.basePlan)})
                </dd>
              </div>
              <div>
                <dt>Вариант</dt>
                <dd data-af-what-if-variant-amount data-minor={res.variantPlan.minor}>
                  {wi.formatMoney(res.variantPlan)}
                </dd>
              </div>
              <div>
                <dt>Разница к базе</dt>
                <dd data-af-what-if-diff-amount data-minor={res.diffFromBase.minor}>
                  {wi.formatDiff(res.diffFromBase)}
                </dd>
              </div>
              <div>
                <dt>Текущая опубликованная версия</dt>
                <dd data-af-what-if-active-version>
                  {res.activeRevisionNo !== null ? `v${res.activeRevisionNo}` : '—'}
                </dd>
              </div>
              <div>
                <dt>Изменения книги, журнала и резервов</dt>
                <dd data-af-what-if-effects>{res.effectsCount}</dd>
              </div>
            </dl>
          )}
        </section>
      );
    };
  },
});
