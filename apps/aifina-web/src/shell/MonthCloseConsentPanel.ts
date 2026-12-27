import {defineComponent, h, ref, type PropType} from 'vue';
import {
  MONTH_CLOSE_BLOCKED_WITH_ACK_MESSAGE,
  MONTH_CLOSE_RUN_NOT_FOUND_MESSAGE,
  computeBudgetVariance,
  type McConsentDraft,
  type McConsentRoleCaps,
  type McPendingAttemptState,
  type McRunRecord,
  type McWarningAck,
} from './monthCloseConsent';
import {formatMoneyMinor} from '../money/wireMoney';

function moneyText(v: {readonly minor: string; readonly currency: string} | null | undefined): string {
  return v ? formatMoneyMinor(v) : '—';
}

export const MonthCloseConsentPanel = defineComponent({
  name: 'MonthCloseConsentPanel',
  props: {
    draft: {type: Object as PropType<McConsentDraft | null>, default: null},
    caps: {type: Object as PropType<McConsentRoleCaps>, required: true},
    attempt: {type: Object as PropType<McPendingAttemptState | null>, default: null},
    runs: {type: Array as PropType<readonly McRunRecord[]>, required: true},
    selectedRun: {type: Object as PropType<McRunRecord | null>, default: null},
    historyStatus: {type: String as PropType<'idle' | 'loading' | 'ready' | 'missing' | 'forbidden' | 'error'>, required: true},
    historyError: {type: String, default: ''},
    draftError: {type: String, default: ''},
    ackRuleCode: {type: String, default: 'MC-36'},
    activeActorId: {type: String, default: ''},
    hasBlockingFinding: {type: Boolean, default: false},
    onAckWarning: {type: Function as PropType<(ack: McWarningAck) => void>, required: true},
    onConfirmClose: {type: Function as PropType<() => void>, required: true},
    onReplaySameKey: {type: Function as PropType<() => void>, required: true},
    onCheckReceipt: {type: Function as PropType<() => void>, required: true},
    onLoadHistory: {type: Function as PropType<() => void>, required: true},
    onSelectRun: {type: Function as PropType<(runId: string) => void>, required: true},
    onOpenDecision: {type: Function as PropType<(runId: string) => void>, default: undefined},
    onBackToReadiness: {type: Function as PropType<() => void>, default: undefined},
  },
  setup(props) {
    const ackReason = ref('');

    return () => {
      const draft = props.draft;
      const variance = draft ? computeBudgetVariance(draft.budget) : null;
      const attempt = props.attempt;
      const blockedByFinding = Boolean(props.hasBlockingFinding || draft?.hasBlockingFinding);

      return h(
        'section',
        {
          'data-af-mc-consent': '',
          style: 'display:grid;gap:12px;min-width:0;max-width:100%;overflow-wrap:anywhere',
        },
        [
          h('div', {style: 'display:flex;flex-wrap:wrap;gap:8px;align-items:center;justify-content:space-between'}, [
            h('h3', {style: 'margin:0'}, 'Подтверждение состава месяца (отдельно от готовности)'),
            props.onBackToReadiness
              ? h(
                  'button',
                  {type: 'button', 'data-af-mc-back-readiness': '', onClick: () => props.onBackToReadiness?.()},
                  'Назад к готовности',
                )
              : null,
          ]),
          props.caps.readOnlyReason
            ? h('p', {role: 'note', 'data-af-mc-role-note': '', style: 'margin:0'}, props.caps.readOnlyReason)
            : null,
          props.draftError
            ? h('p', {role: 'alert', 'data-af-mc-draft-error': '', style: 'margin:0'}, props.draftError)
            : null,
          draft
            ? h(
                'article',
                {
                  'data-af-mc-composition': '',
                  style: 'padding:10px;border:1px solid currentColor;border-radius:.4rem;display:grid;gap:6px',
                },
                [
                  h('strong', {}, `Книга: ${draft.bookCode} · Период: ${draft.postingPeriod}`),
                  h(
                    'p',
                    {style: 'margin:0;font-size:.9rem', 'data-af-mc-slice-versions': ''},
                    `Политика: ${draft.expectedPolicyVersion} · Бюджет: ${draft.budget.budgetVersion}` +
                      (draft.expectedPredecessorRunId
                        ? ` · Предшественник: ${draft.expectedPredecessorRunId}`
                        : '') +
                      (draft.clientContractVersion
                        ? ` · Клиент v${draft.clientContractVersion}`
                        : ''),
                  ),
                  h(
                    'p',
                    {style: 'margin:0;font-size:.9rem', 'data-af-mc-budget-summary': ''},
                    `План: ${moneyText(draft.budget.planAmount)} · ` +
                      `Расход: ${moneyText(draft.budget.actualAmount)} · ` +
                      `Расход минус план: ${moneyText(variance)}` +
                      (draft.budget.nextPeriodPlan
                        ? ` · План ${draft.budget.nextPeriodLabel ?? 'след. периода'}: ${moneyText(draft.budget.nextPeriodPlan)}`
                        : ''),
                  ),
                  h(
                    'p',
                    {style: 'margin:0;font-size:.82rem;opacity:.8', 'data-af-mc-fingerprints': ''},
                    `Сверка: ${draft.expectedReconciliationDigest} · Фин. отпечаток: ${draft.expectedFinancialFingerprint}`,
                  ),
                  blockedByFinding
                    ? h('p', {role: 'alert', 'data-af-mc-blocked-banner': '', style: 'margin:0'}, MONTH_CLOSE_BLOCKED_WITH_ACK_MESSAGE)
                    : null,
                  h('div', {'data-af-mc-warnings': '', style: 'display:grid;gap:6px'}, [
                    h('strong', {}, `Принятые исключения/предупреждения: ${draft.warningAcks.length}`),
                    ...draft.warningAcks.map((ack, idx) =>
                      h(
                        'p',
                        {key: `${ack.ruleCode}-${idx}`, 'data-af-mc-warning-ack': ack.ruleCode, style: 'margin:0;font-size:.9rem'},
                        `${ack.ruleCode} · Автор: ${ack.authorId} · Версия: ${ack.policyVersion} · Причина: ${ack.reason}`,
                      ),
                    ),
                    props.caps.canAckWarning
                      ? h('div', {style: 'display:flex;flex-wrap:wrap;gap:6px;align-items:center'}, [
                          h('input', {
                            type: 'text',
                            'data-af-mc-ack-reason': '',
                            value: ackReason.value,
                            placeholder: `Причина решения по ${props.ackRuleCode}`,
                            onInput: (e: Event) => {
                              if (e.target instanceof HTMLInputElement) ackReason.value = e.target.value;
                            },
                          }),
                          h(
                            'button',
                            {
                              type: 'button',
                              'data-af-mc-ack-btn': '',
                              onClick: () => {
                                const trimmed = ackReason.value.trim();
                                if (!trimmed) return;
                                props.onAckWarning({
                                  ruleCode: props.ackRuleCode,
                                  authorId: props.activeActorId || 'actor_current',
                                  policyVersion: draft.expectedPolicyVersion,
                                  reason: trimmed,
                                });
                                ackReason.value = '';
                              },
                            },
                            `Принять предупреждение ${props.ackRuleCode}`,
                          ),
                        ])
                      : null,
                  ]),
                  h('div', {style: 'display:flex;flex-wrap:wrap;gap:8px;margin-top:4px'}, [
                    props.caps.canConfirmSoftClose
                      ? h(
                          'button',
                          {
                            type: 'button',
                            'data-af-mc-confirm-btn': '',
                            disabled: blockedByFinding || attempt?.outcome === 'submitting',
                            onClick: () => props.onConfirmClose(),
                          },
                          draft.expectedPredecessorRunId
                            ? 'Подтвердить замену (C2)'
                            : 'Подтвердить мягкое закрытие (C1)',
                        )
                      : null,
                  ]),
                ],
              )
            : h('p', {role: 'status'}, 'Состав закрытия не подготовлен. Сначала выполните проверку готовности.'),
          attempt && attempt.outcome !== 'idle'
            ? h(
                'article',
                {
                  'data-af-mc-attempt': attempt.outcome,
                  role: attempt.outcome === 'committed' ? 'status' : 'alert',
                  style: 'padding:10px;border:2px solid currentColor;border-radius:.4rem;display:grid;gap:6px',
                },
                [
                  h('strong', {}, `Попытка: ${attempt.intentKey} (${attempt.outcome})`),
                  h('p', {style: 'margin:0'}, attempt.message),
                  attempt.closeRunId
                    ? h(
                        'p',
                        {style: 'margin:0;font-size:.9rem', 'data-af-mc-attempt-receipt': ''},
                        `Запуск: ${attempt.closeRunId}` +
                          (attempt.cmdReceiptId ? ` · Квитанция: ${attempt.cmdReceiptId}` : '') +
                          (attempt.idempotencyReplayed ? ' · Повтор без новых проводок' : '') +
                          (attempt.budgetVariance ? ` · Отклонение: ${moneyText(attempt.budgetVariance)}` : '') +
                          (attempt.reversalCount !== undefined
                            ? ` · Обратных записей: ${attempt.reversalCount}`
                            : ''),
                      )
                    : null,
                  attempt.supportRef
                    ? h('small', {}, `Код обращения: ${attempt.supportRef}`)
                    : null,
                  h('div', {style: 'display:flex;flex-wrap:wrap;gap:6px'}, [
                    h(
                      'button',
                      {type: 'button', 'data-af-mc-check-receipt': '', onClick: () => props.onCheckReceipt()},
                      'Сверить квитанцию по ключу',
                    ),
                    attempt.outcome === 'unknown_outcome' || attempt.outcome === 'write_disabled'
                      ? h(
                          'button',
                          {type: 'button', 'data-af-mc-replay-btn': '', onClick: () => props.onReplaySameKey()},
                          'Повторить с исходным ключом',
                        )
                      : null,
                  ]),
                ],
              )
            : null,
          h(
            'section',
            {'data-af-mc-history': props.historyStatus, style: 'display:grid;gap:8px'},
            [
              h('div', {style: 'display:flex;flex-wrap:wrap;gap:8px;align-items:center'}, [
                h('h4', {style: 'margin:0'}, 'История запусков и квитанций'),
                h(
                  'button',
                  {type: 'button', 'data-af-mc-history-refresh': '', onClick: () => props.onLoadHistory()},
                  'Обновить историю',
                ),
              ]),
              props.historyStatus === 'missing'
                ? h('p', {role: 'alert', 'data-af-mc-history-missing': ''}, props.historyError || MONTH_CLOSE_RUN_NOT_FOUND_MESSAGE)
                : props.historyStatus === 'forbidden'
                  ? h('p', {role: 'alert', 'data-af-mc-history-forbidden': ''}, props.historyError || 'Нет доступа к деталям запуска.')
                  : props.historyStatus === 'error'
                    ? h('p', {role: 'alert', 'data-af-mc-history-error': ''}, props.historyError || 'Ошибка чтения истории.')
                    : null,
              props.runs.length === 0
                ? h('p', {role: 'status', 'data-af-mc-history-empty': ''}, 'Запуски закрытия для выбранного периода отсутствуют.')
                : h(
                    'div',
                    {style: 'display:grid;gap:6px'},
                    props.runs.map(run =>
                      h(
                        'article',
                        {
                          key: run.id,
                          'data-af-mc-run': run.id,
                          'data-af-mc-run-status': run.status,
                          'data-af-mc-run-origin': run.originStatus,
                          style: 'padding:8px 10px;border:1px solid currentColor;border-radius:.4rem;display:grid;gap:4px',
                        },
                        [
                          h('div', {style: 'display:flex;flex-wrap:wrap;gap:8px;justify-content:space-between'}, [
                            h('strong', {}, `${run.id} · ${run.status}`),
                            h(
                              'span',
                              {},
                              run.originConfirmed
                                ? `Подтверждён v${run.schemaVersion}`
                                : 'LEGACY_V1_UNKNOWN (происхождение неизвестно)',
                            ),
                          ]),
                          run.refreshRequired
                            ? h('small', {role: 'note', 'data-af-mc-legacy-run': ''}, 'Требуется обновление проверки — детали старого запуска только для чтения.')
                            : null,
                          run.detailAllowed
                            ? h(
                                'p',
                                {style: 'margin:0;font-size:.88rem'},
                                `Политика: ${run.policyVersion ?? '—'} · Бюджет: ${run.budgetVersion ?? '—'} · ` +
                                  `Отклонение: ${moneyText(run.budgetVariance)}` +
                                  (run.supersededRunId ? ` · Заменил: ${run.supersededRunId}` : '') +
                                  (run.reversalCount !== undefined ? ` · Обратных записей: ${run.reversalCount}` : ''),
                              )
                            : h(
                                'p',
                                {style: 'margin:0;font-size:.85rem', 'data-af-mc-run-redacted': ''},
                                'Детали скрыты текущими правами.',
                              ),
                          h('div', {}, [
                            h(
                              'button',
                              {
                                type: 'button',
                                'data-af-mc-select-run': run.id,
                                'aria-pressed': props.selectedRun?.id === run.id ? 'true' : 'false',
                                onClick: () => props.onSelectRun(run.id),
                              },
                              'Открыть квитанцию запуска',
                            ),
                          ]),
                        ],
                      ),
                    ),
                  ),
              props.selectedRun
                ? h(
                    'article',
                    {
                      'data-af-mc-selected-run': props.selectedRun.id,
                      style: 'padding:10px;border:1px dashed currentColor;border-radius:.4rem;display:grid;gap:4px',
                    },
                    [
                      h('strong', {}, `Выбранный запуск: ${props.selectedRun.id} (${props.selectedRun.status})`),
                      h(
                        'p',
                        {style: 'margin:0;font-size:.88rem'},
                        `Происхождение: ${props.selectedRun.originStatus} · ` +
                          `Книга: ${props.selectedRun.bookCode} · Период: ${props.selectedRun.postingPeriod}` +
                          (props.selectedRun.intentKey ? ` · Ключ: ${props.selectedRun.intentKey}` : ''),
                      ),
                      props.selectedRun.emittedEntryIds?.length
                        ? h(
                            'p',
                            {style: 'margin:0;font-size:.85rem'},
                            `Проводки: ${props.selectedRun.emittedEntryIds.join(', ')}`,
                          )
                        : null,
                      props.onOpenDecision
                        ? h('div', {style: 'margin-top:4px'}, [
                            h(
                              'button',
                              {
                                type: 'button',
                                'data-af-mc-open-decision': props.selectedRun.id,
                                onClick: () => props.onOpenDecision?.(props.selectedRun!.id),
                              },
                              'Разобрать позднюю часть (D1)',
                            ),
                          ])
                        : null,
                    ],
                  )
                : null,
            ],
          ),
        ],
      );
    };
  },
});
