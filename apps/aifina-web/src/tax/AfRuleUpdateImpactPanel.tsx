import { computed, defineComponent, onBeforeUnmount, ref, watch, type PropType } from 'vue';
import {
  RuleUpdateImpactController,
  formatRuleMoney,
  type RuleUpdateControllerState,
} from './ruleUpdateImpact';

export const AfRuleUpdateImpactPanel = defineComponent({
  name: 'AfRuleUpdateImpactPanel',
  props: {
    controller: {
      type: Object as PropType<RuleUpdateImpactController>,
      required: true,
    },
    attemptKey: {
      type: String,
      default: 'regcontent-attempt-001',
    },
  },
  emits: ['return-to-calc'],
  setup(props, { emit }) {
    const version = ref(0);
    const bump = () => {
      version.value += 1;
    };
    let unsubscribe: (() => void) | null = null;
    watch(
      () => props.controller,
      (ctrl) => {
        unsubscribe?.();
        unsubscribe = ctrl.subscribe(bump);
        bump();
      },
      { immediate: true },
    );
    onBeforeUnmount(() => {
      unsubscribe?.();
      unsubscribe = null;
    });
    const state = computed<Readonly<RuleUpdateControllerState>>(() => {
      void version.value;
      return props.controller.getState();
    });
    const disabledReason = computed(() => {
      void version.value;
      return props.controller.installDisabledReason();
    });

    const onApply = async () => {
      await props.controller.applySelected(props.attemptKey);
      bump();
    };
    const onOpenJournal = async () => {
      await props.controller.openJournal();
      bump();
    };
    const onSwitchImpact = () => {
      props.controller.setTab('impact');
      bump();
    };
    const onRationaleInput = (ev: Event) => {
      const target = ev.target as HTMLTextAreaElement;
      props.controller.setRationale(target.value);
      bump();
    };

    return () => {
      const st = state.value;
      const snap = st.snapshot;
      const reason = disabledReason.value;

      return (
        <section
          data-testid="rule-update-impact-panel"
          data-af-rule-updates-panel
          class="space-y-4"
        >
          <header class="flex items-center justify-between">
            <div>
              <h2>Обновления правил → Влияние</h2>
              {snap && (
                <p data-testid="rule-impact-summary">
                  Период: {snap.reportingPeriod} · Затронуто документов:{' '}
                  <strong data-testid="rule-impact-doc-count">{snap.affectedDocumentCount}</strong> ·
                  Интервал: [{snap.intervalFrom}, {snap.intervalToExclusive})
                </p>
              )}
            </div>
            <div class="flex gap-2">
              <button
                type="button"
                data-testid="tab-impact"
                onClick={onSwitchImpact}
              >
                Влияние
              </button>
              <button
                type="button"
                data-testid="tab-journal"
                onClick={onOpenJournal}
              >
                Журнал применения
              </button>
              <button
                type="button"
                data-testid="btn-return-calc"
                onClick={() => emit('return-to-calc', { period: st.period, packId: st.packId })}
              >
                Вернуться к расчёту
              </button>
            </div>
          </header>

          {st.refusalMessage && (
            <div role="alert" data-testid="rule-impact-alert" data-refusal-kind={st.refusalKind}>
              {st.refusalMessage}
            </div>
          )}

          {st.tab === 'impact' && !snap && (
            <div data-testid="rule-impact-empty">
              <p>Снимок влияния не загружен{st.packId ? ` (пакет: ${st.packId})` : ''}.</p>
              <button
                type="button"
                data-testid="btn-refresh-rule-impact"
                onClick={async () => {
                  await props.controller.refreshImpact();
                  bump();
                }}
              >
                Загрузить влияние
              </button>
            </div>
          )}

          {st.tab === 'impact' && snap && (
            <div class="space-y-3">
              <div data-testid="rule-impact-comparison">
                <span>Базовая версия {snap.baseReturnId}: {formatRuleMoney(snap.baseTaxAmount)}</span>
                {snap.baseReturnSent && (
                  <span data-testid="rule-base-sent-badge"> (отправлена, не заменяется)</span>
                )}
                <span> → Новая {snap.proposedReturnId}: {formatRuleMoney(snap.proposedTaxAmount)}</span>
                <span data-testid="rule-impact-delta"> · Дельта: {formatRuleMoney(snap.deltaTaxAmount)}</span>
              </div>

              <div data-testid="rule-impact-knowledge">
                Знание до: {snap.knowledgeBefore} · Знание после: {snap.knowledgeAfter} · Источник:{' '}
                {snap.sourceRef}
              </div>

              <table data-testid="rule-boundary-table">
                <thead>
                  <tr>
                    <th>Дата</th>
                    <th>Правило</th>
                    <th>Ставка</th>
                    <th>Источник</th>
                    <th>Действие</th>
                    <th>Момент знания</th>
                  </tr>
                </thead>
                <tbody>
                  {snap.rows.map((row) => (
                    <tr key={row.date} data-testid={`boundary-row-${row.date}`} data-side={row.side}>
                      <td>{row.date}</td>
                      <td>{row.ruleId}</td>
                      <td>{row.rateLabel}</td>
                      <td>{row.sourceRef}</td>
                      <td>[{row.effectiveFrom}, {row.effectiveToExclusive})</td>
                      <td>{row.knowledgeCutoff}</td>
                    </tr>
                  ))}
                </tbody>
              </table>

              <label>
                Обоснование выбора поправки
                <textarea
                  data-testid="rule-rationale-input"
                  value={st.rationale}
                  onInput={onRationaleInput}
                />
              </label>

              <div>
                <button
                  type="button"
                  data-testid="btn-install-rule-pack"
                  disabled={Boolean(reason)}
                  onClick={onApply}
                >
                  Установить пакет
                </button>
                {reason && (
                  <p data-testid="install-disabled-reason">{reason}</p>
                )}
              </div>
            </div>
          )}

          {st.tab === 'journal' && (
            <div data-testid="rule-install-journal">
              {st.pendingAttemptKey && st.unknownOutcome && (
                <p data-testid="journal-pending-key">
                  Сверка по исходному ключу: {st.pendingAttemptKey}
                </p>
              )}
              {st.journal.length === 0 ? (
                <p data-testid="journal-empty">Записей применения пока нет.</p>
              ) : (
                <ul>
                  {st.journal.map((entry) => (
                    <li key={entry.idempotencyKey} data-testid={`journal-row-${entry.idempotencyKey}`}>
                      {entry.packId}@{entry.packVersion} · {entry.outcome} · {entry.recordedAt} ·
                      Источник: {entry.sourceRef} · Лицензия не продлена · Сдача не подтверждена
                    </li>
                  ))}
                </ul>
              )}
            </div>
          )}
        </section>
      );
    };
  },
});
