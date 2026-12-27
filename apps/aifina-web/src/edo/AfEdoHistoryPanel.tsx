import { defineComponent, nextTick, watch, type PropType } from 'vue';
import { edoStateLabelRu, type EdoHistoryController } from './edoHistory';

export const AfEdoHistoryPanel = defineComponent({
  name: 'AfEdoHistoryPanel',
  props: {
    controller: {
      type: Object as PropType<EdoHistoryController>,
      required: true,
    },
    title: {
      type: String,
      default: 'История обмена и титулы ЭДО',
    },
    onCheckConnection: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
  },
  setup(props) {
    const focusReturn = async (key: string): Promise<void> => {
      if (!key) return;
      await nextTick();
      const el = document.querySelector<HTMLElement>(`[data-af-edo-focus="${CSS.escape(key)}"]`);
      el?.focus();
    };

    watch(
      () => [props.controller.status.value, props.controller.focusReturnKey.value] as const,
      ([st, key]) => {
        if (st === 'ready' && key) {
          void focusReturn(key);
        }
      },
      { immediate: true },
    );

    return () => {
      const ctrl = props.controller;
      const st = ctrl.status.value;
      const snap = ctrl.snapshot.value;
      const pending = ctrl.pendingAttempt.value;

      return (
        <section
          class="af-edo-history-panel"
          data-af-edo-history-panel
          data-af-edo-history-status={st}
          aria-label={props.title}
        >
          <header data-af-edo-history-header>
            <h2>{props.title}</h2>
            <p data-af-edo-last-sync>
              Последний успешный обмен: {ctrl.lastSyncAt.value ?? 'нет данных'}
            </p>
            {snap?.recipient && <p data-af-edo-recipient>Адресат: {snap.recipient}</p>}
            {snap?.effectiveState && (
              <p data-af-edo-effective-state>
                Состояние оператора: {edoStateLabelRu(snap.effectiveState)}
              </p>
            )}
            {snap?.requiresReconciliation && (
              <p role="alert" data-af-edo-reconciliation-required>
                Обнаружено расхождение или неизвестный статус. Требуется ручная сверка с оператором.
              </p>
            )}
          </header>

          {ctrl.sendDisabledRollback.value && (
            <div role="status" data-af-edo-send-disabled>
              Отправка отключена. Проверка обмена и квитанций по ящику остаётся доступной.
            </div>
          )}

          {ctrl.noticeMessage.value && (
            <div role="status" data-af-edo-history-notice>
              {ctrl.noticeMessage.value}
            </div>
          )}

          {ctrl.errorMessage.value && (
            <div role="alert" data-af-edo-history-error data-af-edo-error-code={ctrl.errorCode.value}>
              <strong>{ctrl.errorMessage.value}</strong>
              {ctrl.supportRef.value && <span> · Код обращения: {ctrl.supportRef.value}</span>}
              {pending && st !== 'forbidden' && (
                <button
                  type="button"
                  data-af-edo-check-queue
                  onClick={() => void ctrl.checkQueue(pending.deliveryKey)}
                >
                  Проверить очередь ({pending.deliveryKey})
                </button>
              )}
            </div>
          )}

          {st === 'empty' && (
            <div role="status" data-af-edo-empty>
              <p>Ящик пуст. Сообщений и квитанций пока нет.</p>
              <button
                type="button"
                data-af-edo-check-connection
                onClick={() => {
                  if (props.onCheckConnection) props.onCheckConnection();
                  else void ctrl.checkQueue();
                }}
              >
                Проверить подключение
              </button>
            </div>
          )}

          {st !== 'forbidden' && st !== 'empty' && snap && (
            <div data-af-edo-content>
              <div data-af-edo-artifacts>
                {snap.originalRef && (
                  <button
                    type="button"
                    data-af-edo-open-original
                    onClick={() => ctrl.openArtifact('edo_original', snap.originalRef ?? '')}
                  >
                    Открыть оригинал ЭДО
                  </button>
                )}
                {snap.scanRef && (
                  <button
                    type="button"
                    data-af-edo-open-scan
                    onClick={() => ctrl.openArtifact('scan', snap.scanRef ?? '')}
                  >
                    Открыть скан
                  </button>
                )}
                {snap.printedViewRef && (
                  <button
                    type="button"
                    data-af-edo-open-print
                    onClick={() => ctrl.openArtifact('printed_view', snap.printedViewRef ?? '')}
                  >
                    Печатная форма
                  </button>
                )}
              </div>

              {ctrl.activeArtifact.value && (
                <p role="status" data-af-edo-active-artifact={ctrl.activeArtifact.value.kind}>
                  Открыт артефакт ({ctrl.activeArtifact.value.kind}): {ctrl.activeArtifact.value.ref}
                </p>
              )}

              <section data-af-edo-titles aria-label="Титулы">
                <h3>Титулы ({snap.titles.length})</h3>
                <ul>
                  {snap.titles.map((t) => (
                    <li key={`${t.envelopeId}:${t.entityId}`} data-af-edo-title={t.envelopeId}>
                      {t.envelopeId} · {t.participant} · {edoStateLabelRu(t.state)}
                    </li>
                  ))}
                </ul>
              </section>

              <section data-af-edo-receipts aria-label="Цепочка квитанций">
                <h3>Цепочка квитанций ({snap.receipts.length})</h3>
                <ul>
                  {snap.receipts.map((r) => (
                    <li
                      key={`${r.envelopeId}:${r.messageId}`}
                      data-af-edo-receipt={r.envelopeId}
                      data-af-edo-focus={r.envelopeId}
                      tabindex={-1}
                    >
                      {r.envelopeId} · {r.operatorCode}/{r.boxId} · {edoStateLabelRu(r.state)}
                      {r.occurredAt ? ` · ${r.occurredAt}` : ''}
                    </li>
                  ))}
                </ul>
              </section>
            </div>
          )}

          {st !== 'forbidden' && ctrl.deliveries.value.length > 0 && (
            <section data-af-edo-deliveries aria-label="Очередь доставок">
              <h3>Очередь доставок ({ctrl.deliveries.value.length})</h3>
              <ul>
                {ctrl.deliveries.value.map((d) => (
                  <li
                    key={d.deliveryKey}
                    data-af-edo-delivery={d.deliveryKey}
                    data-af-edo-focus={d.deliveryKey}
                    tabindex={-1}
                  >
                    {d.deliveryKey} · {edoStateLabelRu(d.state)}
                    {d.reason ? ` · Причина: ${d.reason}` : ''}
                    <button
                      type="button"
                      data-af-edo-refresh-delivery={d.deliveryKey}
                      onClick={() => void ctrl.checkQueue(d.deliveryKey)}
                    >
                      Обновить статус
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
