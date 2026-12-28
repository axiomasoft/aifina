import {defineComponent, h, ref, type PropType} from 'vue';
import {
  ALL_DECISION_STEPS,
  MC_SOURCE_REVOKED_MESSAGE,
  computeRevenueDelta,
  periodStateLabel,
  type McDateDecisionReceipt,
  type McDecisionPermissions,
  type McDecisionStepKind,
  type McLateDateOption,
  type McLatePartDetail,
  type McLatePostingReceipt,
  type McPeriodLockState,
  type McRunComparison,
  type McStepAttempt,
} from './monthCloseDecision';
import {formatMoneyMinor} from '../money/wireMoney';

function moneyText(v: {readonly minor: string; readonly currency: string} | null | undefined): string {
  return v ? formatMoneyMinor(v) : '—';
}

export const MonthCloseDecisionPanel = defineComponent({
  name: 'MonthCloseDecisionPanel',
  props: {
    activeRunId: {type: String, required: true},
    decemberState: {type: String as PropType<McPeriodLockState>, required: true},
    part: {type: Object as PropType<McLatePartDetail | null>, default: null},
    selectedOption: {type: Object as PropType<McLateDateOption | null>, default: null},
    decision: {type: Object as PropType<McDateDecisionReceipt | null>, default: null},
    posting: {type: Object as PropType<McLatePostingReceipt | null>, default: null},
    comparison: {type: Object as PropType<McRunComparison | null>, default: null},
    attempts: {
      type: Object as PropType<Partial<Record<McDecisionStepKind, McStepAttempt>>>,
      required: true,
    },
    permissions: {type: Object as PropType<McDecisionPermissions>, required: true},
    sourceRevoked: {type: Boolean, default: false},
    errorCode: {type: String, default: ''},
    errorMessage: {type: String, default: ''},
    reason: {type: String, default: ''},
    onUpdateReason: {type: Function as PropType<(value: string) => void>, required: true},
    onSelectOption: {type: Function as PropType<(opt: McLateDateOption) => void>, required: true},
    onRecordD1: {type: Function as PropType<() => void>, required: true},
    onRetryD1: {type: Function as PropType<() => void>, required: true},
    onPostByD1: {type: Function as PropType<() => void>, required: true},
    onRetryPost: {type: Function as PropType<() => void>, required: true},
    onRecalculateC2: {type: Function as PropType<() => void>, required: true},
    onRetryC2: {type: Function as PropType<() => void>, required: true},
    onReopenPeriod: {type: Function as PropType<(approverActorId: string) => void>, default: undefined},
    onReconcileStep: {type: Function as PropType<(step: McDecisionStepKind) => void>, required: true},
    onBack: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const reopenApprover = ref('');

    return () => {
      const part = props.part;
      const d1 = props.decision;
      const post = props.posting;
      const cmp = props.comparison;
      const delta = cmp ? computeRevenueDelta(cmp.m1Revenue, cmp.m2Revenue) : null;

      return h(
        'section',
        {
          'data-af-mc-decision': '',
          style: 'display:grid;gap:12px;min-width:0;max-width:100%;overflow-wrap:anywhere',
          onKeydown: (e: KeyboardEvent) => {
            if (e.key === 'Escape') {
              e.stopPropagation();
              props.onBack();
            }
          },
        },
        [
          h(
            'div',
            {
              'data-af-mc-decision-header': '',
              style: 'display:flex;flex-wrap:wrap;gap:8px;align-items:center;justify-content:space-between',
            },
            [
              h(
                'button',
                {type: 'button', 'data-af-mc-decision-back': '', onClick: () => props.onBack()},
                'К готовности',
              ),
              h(
                'h3',
                {'data-af-mc-decision-heading': '', style: 'margin:0;overflow-wrap:anywhere'},
                `Решение D1 и сравнение M1/M2 · активна ${props.activeRunId} · декабрь: ${periodStateLabel(props.decemberState)}`,
              ),
            ],
          ),
          props.errorMessage
            ? h(
                'p',
                {
                  role: 'alert',
                  'data-af-mc-decision-error': props.errorCode || 'error',
                  style: 'margin:0;padding:8px 10px;border:1px solid currentColor;border-radius:.4rem',
                },
                `${props.errorCode ? `${props.errorCode}: ` : ''}${props.errorMessage}`,
              )
            : null,
          props.sourceRevoked
            ? h(
                'p',
                {
                  role: 'alert',
                  'data-af-mc-decision-revoked': '',
                  style: 'margin:0;padding:8px 10px;border:1px solid currentColor;border-radius:.4rem',
                },
                MC_SOURCE_REVOKED_MESSAGE,
              )
            : null,
          part
            ? h(
                'article',
                {
                  'data-af-mc-late-part': part.externalPartKey,
                  style: 'padding:10px;border:1px solid currentColor;border-radius:.4rem;display:grid;gap:8px;min-width:0',
                },
                [
                  h(
                    'strong',
                    {'data-af-mc-late-part-summary': ''},
                    `Поздняя часть ${part.externalPartKey} (док. ${part.documentId}) · экономическая дата ${part.economicDate} · получена ${part.receivedOn} · сумма ${moneyText(part.amount)}`,
                  ),
                  h(
                    'p',
                    {style: 'margin:0;font-size:.86rem', 'data-af-mc-late-part-meta': ''},
                    `Политика: ${part.policyVersion} · Эпоха периода: ${part.periodEpoch} · Версия документа: ${part.documentVersion}` +
                      (part.acquiringReconciled !== undefined
                        ? ` · Эквайринг сверен: ${part.acquiringReconciled ? 'да' : 'нет'}`
                        : ''),
                  ),
                  part.deferredComparison
                    ? h(
                        'p',
                        {style: 'margin:0;font-size:.88rem', 'data-af-mc-deferred-comparison': ''},
                        `Сравнение версий: местная ${part.deferredComparison.localVersion}, ` +
                          `подтверждённая ${part.deferredComparison.confirmedVersion}, ` +
                          `сторно=${part.deferredComparison.stornoCreated ? 'да' : 'нет'}, ` +
                          `дальше: ${part.deferredComparison.allowedNextAction}`,
                      )
                    : null,
                  part.refusalReason
                    ? h('p', {role: 'note', 'data-af-mc-refusal-reason': '', style: 'margin:0'}, `Основание отказа: ${part.refusalReason}`)
                    : null,
                  h(
                    'div',
                    {'data-af-mc-date-options': '', style: 'display:flex;flex-wrap:wrap;gap:6px'},
                    part.options.map(opt =>
                      h(
                        'button',
                        {
                          key: `${opt.resolution}-${opt.date}`,
                          type: 'button',
                          'data-af-mc-opt': opt.resolution,
                          'data-af-mc-opt-allowed': opt.allowed ? 'true' : 'false',
                          'aria-pressed':
                            props.selectedOption?.resolution === opt.resolution &&
                            props.selectedOption?.date === opt.date
                              ? 'true'
                              : 'false',
                          onClick: () => props.onSelectOption(opt),
                        },
                        `${opt.label} (${opt.date})` + (opt.allowed ? '' : ' — запрещено'),
                      ),
                    ),
                  ),
                  props.selectedOption && !props.selectedOption.allowed && props.selectedOption.refusalReason
                    ? h('small', {role: 'note', 'data-af-mc-opt-refusal': ''}, props.selectedOption.refusalReason)
                    : null,
                  h('label', {style: 'display:grid;gap:4px;min-width:0'}, [
                    h('span', {style: 'font-size:.88rem'}, 'Основание решения D1 / проведения'),
                    h('input', {
                      type: 'text',
                      'data-af-mc-decision-reason': '',
                      value: props.reason,
                      placeholder: 'Укажите основание выбора даты или проведения',
                      style: 'max-width:100%;box-sizing:border-box',
                      onInput: (e: Event) => {
                        if (e.target instanceof HTMLInputElement) props.onUpdateReason(e.target.value);
                      },
                    }),
                  ]),
                  h('div', {style: 'display:flex;flex-wrap:wrap;gap:8px'}, [
                    props.permissions.canDecideDate
                      ? h(
                          'button',
                          {type: 'button', 'data-af-mc-record-d1': '', onClick: () => props.onRecordD1()},
                          'Записать D1',
                        )
                      : null,
                    props.permissions.canPostLateDoc
                      ? h(
                          'button',
                          {type: 'button', 'data-af-mc-post-p1': '', onClick: () => props.onPostByD1()},
                          'Провести S по D1',
                        )
                      : null,
                    props.permissions.canRerunClose
                      ? h(
                          'button',
                          {type: 'button', 'data-af-mc-reclose-c2': '', onClick: () => props.onRecalculateC2()},
                          'Пересчитать M2 (C2)',
                        )
                      : null,
                  ]),
                  props.permissions.canReopenPeriod && props.onReopenPeriod
                    ? h(
                        'div',
                        {'data-af-mc-reopen-controls': '', style: 'display:flex;flex-wrap:wrap;gap:6px;align-items:center'},
                        [
                          h('input', {
                            type: 'text',
                            'data-af-mc-reopen-approver': '',
                            value: reopenApprover.value,
                            placeholder: 'ID второго участника (approver)',
                            onInput: (e: Event) => {
                              if (e.target instanceof HTMLInputElement) reopenApprover.value = e.target.value;
                            },
                          }),
                          h(
                            'button',
                            {
                              type: 'button',
                              'data-af-mc-reopen-btn': '',
                              onClick: () => props.onReopenPeriod?.(reopenApprover.value.trim()),
                            },
                            'Открыть период (2 участника)',
                          ),
                        ],
                      )
                    : null,
                ],
              )
            : null,
          d1 && !props.sourceRevoked
            ? h(
                'article',
                {
                  'data-af-mc-d1-receipt': d1.decisionId,
                  style: 'padding:10px;border:1px solid currentColor;border-radius:.4rem',
                },
                `D1 ${d1.decisionId} (ключ ${d1.intentKey}) · дата действия ${d1.selectedDate} · период ${d1.targetPeriod} · groupConfirmed=${d1.groupConfirmed} · причина «${d1.reason}»` +
                  (d1.replayedWithoutNewDecision ? ' · повтор' : ''),
              )
            : null,
          post && !props.sourceRevoked
            ? h(
                'article',
                {
                  'data-af-mc-post-receipt': post.postingGroupId,
                  style: 'padding:10px;border:1px solid currentColor;border-radius:.4rem',
                },
                `Проведение ${post.postingGroupId} (ключ ${post.postingIntentKey}) · D1 ${post.decisionId} · дата ${post.occurredOn} · сумма ${moneyText(post.netAmount)}` +
                  (post.replayedWithoutNewPosting ? ' · повтор' : ''),
              )
            : null,
          ...ALL_DECISION_STEPS.map(step => {
            const attempt = props.attempts[step];
            if (!attempt) return null;
            return h(
              'article',
              {
                key: step,
                'data-af-mc-step': step,
                'data-af-mc-step-status': attempt.status,
                style: 'padding:8px 10px;border:1px dashed currentColor;border-radius:.4rem;display:flex;flex-wrap:wrap;gap:8px;align-items:center',
              },
              [
                h(
                  'span',
                  {},
                  `${attempt.step} · ключ ${attempt.intentKey} · статус ${attempt.status} · отправок ${attempt.sendCount} · эффектов ${attempt.effects}` +
                    (attempt.replayed ? ' · повтор' : ''),
                ),
                attempt.note ? h('small', {}, attempt.note) : null,
                attempt.status === 'unknown_outcome' && step === 'decisionD1'
                  ? h(
                      'button',
                      {type: 'button', 'data-af-mc-retry-d1': '', onClick: () => props.onRetryD1()},
                      'Повторить D1',
                    )
                  : null,
                attempt.status === 'unknown_outcome' && step === 'postPart'
                  ? h(
                      'button',
                      {type: 'button', 'data-af-mc-retry-p1': '', onClick: () => props.onRetryPost()},
                      'Повторить P1',
                    )
                  : null,
                attempt.status === 'unknown_outcome' && step === 'recloseC2'
                  ? h(
                      'button',
                      {type: 'button', 'data-af-mc-retry-c2': '', onClick: () => props.onRetryC2()},
                      'Повторить C2',
                    )
                  : null,
                attempt.intentKey
                  ? h(
                      'button',
                      {
                        type: 'button',
                        'data-af-mc-reconcile': step,
                        onClick: () => props.onReconcileStep(step),
                      },
                      'Сверить квитанцию',
                    )
                  : null,
              ],
            );
          }),
          cmp && !props.sourceRevoked
            ? h(
                'article',
                {
                  'data-af-mc-comparison': `${cmp.m1RunId}-${cmp.m2RunId}`,
                  style: 'padding:10px;border:2px solid currentColor;border-radius:.4rem;display:grid;gap:4px',
                },
                [
                  h(
                    'strong',
                    {'data-af-mc-comparison-header': ''},
                    `Сравнение ${cmp.m1RunId} (${cmp.m1Status}) → ${cmp.m2RunId} (${cmp.m2Status}) · активна ${cmp.activeRunId}`,
                  ),
                  h(
                    'p',
                    {style: 'margin:0', 'data-af-mc-comparison-delta': ''},
                    `Выручка: ${moneyText(cmp.m1Revenue)} → ${moneyText(cmp.m2Revenue)} · разница ${moneyText(delta)} · часть ${cmp.linkedPartKey} · D1 ${cmp.linkedDecisionId} · автор ${cmp.diffAuthor} · дата ${cmp.effectiveDate}`,
                  ),
                  cmp.budgetVersion || cmp.budgetPlan || cmp.m1BudgetVariance || cmp.m2BudgetVariance
                    ? h(
                        'p',
                        {style: 'margin:0;font-size:.88rem', 'data-af-mc-comparison-budget': ''},
                        `Бюджет ${cmp.budgetVersion ?? '—'} (план ${moneyText(cmp.budgetPlan)}) · ` +
                          `исходный ${cmp.m1RunId}: факт ${moneyText(cmp.m1Actual)}, отклонение ${moneyText(cmp.m1BudgetVariance)} → ` +
                          `редакция ${cmp.m2RunId}: факт ${moneyText(cmp.m2Actual)}, отклонение ${moneyText(cmp.m2BudgetVariance)}`,
                      )
                    : null,
                  h(
                    'p',
                    {style: 'margin:0;font-size:.88rem', 'data-af-mc-comparison-reversals': ''},
                    `Сторно записей M1: ${cmp.m1ReversalCount} · исходная продажа сторнирована: ${cmp.sourceSaleReversed ? 'да' : 'нет'}` +
                      (cmp.bankLineSecondSale !== undefined
                        ? ` · вторая продажа от банковской строки: ${cmp.bankLineSecondSale ? 'да' : 'нет'}`
                        : ''),
                  ),
                ],
              )
            : null,
        ],
      );
    };
  },
});
