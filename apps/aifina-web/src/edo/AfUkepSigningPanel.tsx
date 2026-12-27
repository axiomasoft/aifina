import { defineComponent, nextTick, watch, type PropType } from 'vue';
import { formatUkepMoney, type UkepSigningController } from './ukepSigning';

export const AfUkepSigningPanel = defineComponent({
  name: 'AfUkepSigningPanel',
  props: {
    controller: {
      type: Object as PropType<UkepSigningController>,
      required: true,
    },
    title: {
      type: String,
      default: 'Электронные документы → Подписать',
    },
    onOpenDraft: {
      type: Function as PropType<(path: string) => void>,
      default: undefined,
    },
  },
  setup(props) {
    const focusByKey = async (key: string): Promise<void> => {
      if (!key) return;
      await nextTick();
      const el = document.querySelector<HTMLElement>(`[data-af-ukep-focus="${CSS.escape(key)}"]`);
      el?.focus();
    };

    watch(
      () => [props.controller.status.value, props.controller.focusTargetKey.value] as const,
      ([st, key]) => {
        if (key && (st === 'ready' || st === 'confirmed' || st === 'pending_recovery')) {
          void focusByKey(key);
        }
      },
    );

    return () => {
      const ctrl = props.controller;
      const st = ctrl.status.value;
      const ctx = ctrl.context.value;
      const rec = ctrl.receipt.value;
      const pending = ctrl.pendingAttempt.value;

      return (
        <section
          class="af-ukep-panel"
          data-af-ukep-panel
          data-af-ukep-status={st}
          data-af-ukep-compat={ctrl.compatibilityMode.value}
          aria-label={props.title}
        >
          <header data-af-ukep-header>
            <h2>{props.title}</h2>
            <p data-af-ukep-perm-version>Версия прав: {ctrl.scope.value.permissionVersion || '—'}</p>
            <p data-af-ukep-client-version>
              Версия клиента: {ctrl.scope.value.clientVersion} ({ctrl.compatibilityMode.value})
            </p>
          </header>

          <div data-af-ukep-statuses>
            <span data-af-ukep-signature-status={ctrl.signatureStatus.value}>
              Статус подписи: {ctrl.signatureStatus.value}
            </span>
            {' · '}
            <span data-af-ukep-delivery-status={ctrl.deliveryStatus.value}>
              Статус доставки (отдельный): {ctrl.deliveryStatus.value}
            </span>
          </div>

          {ctrl.noticeMessage.value && (
            <div role="status" data-af-ukep-notice>
              {ctrl.noticeMessage.value}
            </div>
          )}

          {ctrl.errorMessage.value && (
            <div role="alert" data-af-ukep-error data-af-ukep-error-code={ctrl.errorCode.value}>
              <strong>{ctrl.errorMessage.value}</strong>
              {ctrl.supportRef.value && <span> · Код обращения: {ctrl.supportRef.value}</span>}
              {ctrl.draftPath.value && (
                <button
                  type="button"
                  data-af-ukep-draft-link
                  onClick={() => props.onOpenDraft?.(ctrl.draftPath.value)}
                >
                  Открыть сохранённый черновик ({ctrl.draftPath.value})
                </button>
              )}
              {pending && st !== 'forbidden' && (
                <button
                  type="button"
                  data-af-ukep-check-receipt
                  onClick={() => void ctrl.readReceiptFromHistory(pending.attemptKey)}
                >
                  Проверить квитанцию в истории ({pending.attemptKey})
                </button>
              )}
            </div>
          )}

          {st !== 'forbidden' && st !== 'incompatible' && ctx && (
            <dl class="af-ukep-context" data-af-ukep-context>
              <dt>Титул документа</dt>
              <dd data-af-ukep-title>{ctx.documentTitle}</dd>
              <dt>Редакция</dt>
              <dd data-af-ukep-revision>{ctx.documentRevision}</dd>
              <dt>Организация</dt>
              <dd data-af-ukep-org>{ctx.orgTitle || ctx.orgId}</dd>
              <dt>Адресат</dt>
              <dd data-af-ukep-recipient>{ctx.recipient}</dd>
              <dt>Сумма</dt>
              <dd data-af-ukep-amount>{formatUkepMoney(ctx.amount)}</dd>
              <dt>Подписант</dt>
              <dd data-af-ukep-signer>{ctx.signerLabel || ctx.actorId}</dd>
              <dt>Полномочие (право)</dt>
              <dd data-af-ukep-mandate>
                {ctx.mandateId} ({ctx.mandateVersion})
              </dd>
            </dl>
          )}

          {st === 'ready' && ctrl.certificates.value.length > 0 && (
            <fieldset data-af-ukep-cert-list>
              <legend>Выберите сертификат явно</legend>
              {ctrl.certificates.value.map((cert) => (
                <label key={cert.thumbprint} data-af-ukep-cert-option={cert.thumbprint}>
                  <input
                    type="radio"
                    name="ukep-cert"
                    data-af-ukep-focus={`cert:${cert.thumbprint}`}
                    data-af-ukep-cert-radio={cert.thumbprint}
                    checked={ctrl.selectedCertThumbprint.value === cert.thumbprint}
                    onChange={() => {
                      ctrl.selectCertificate(cert.thumbprint);
                    }}
                  />
                  {cert.subjectLabel} · {cert.issuerLabel} · до {cert.validUntil}
                </label>
              ))}
              <div class="af-ukep-actions">
                <button
                  type="button"
                  data-af-ukep-sign
                  disabled={!ctrl.selectedCertThumbprint.value || !ctrl.scope.value.canSign}
                  onClick={() =>
                    void ctrl.signAndConfirm(
                      pending?.attemptKey ||
                        `ukep-sign-${ctx?.envelopeId ?? 'env'}-r${ctx?.documentRevision ?? '0'}`,
                    )
                  }
                >
                  Подписать выбранным сертификатом
                </button>
                <button
                  type="button"
                  data-af-ukep-cancel
                  onClick={() => ctrl.cancelSigning()}
                >
                  Отменить
                </button>
              </div>
            </fieldset>
          )}

          {rec && rec.verified && st !== 'forbidden' && (
            <section data-af-ukep-receipt>
              <h3>Проверенная квитанция</h3>
              <p data-af-ukep-receipt-id>Квитанция: {rec.receiptId}</p>
              <p data-af-ukep-receipt-cert>Сертификат: {rec.certThumbprint}</p>
              <p data-af-ukep-receipt-effects>Эффектов: {rec.effects}</p>
              <div role="tablist" aria-label="Представления подписанного документа">
                <button
                  type="button"
                  role="tab"
                  aria-selected={ctrl.activeArtifactKind.value === 'signed_original'}
                  data-af-ukep-tab-original
                  onClick={() => ctrl.openArtifactView('signed_original')}
                >
                  Подписанный оригинал
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={ctrl.activeArtifactKind.value === 'printed_view'}
                  data-af-ukep-tab-print
                  onClick={() => ctrl.openArtifactView('printed_view')}
                >
                  Печатное представление
                </button>
              </div>
              <p data-af-ukep-active-view={ctrl.activeArtifactKind.value}>
                {ctrl.activeArtifactKind.value === 'signed_original'
                  ? rec.signedOriginalRef || ctx?.signedOriginalRef || '—'
                  : rec.printedViewRef || ctx?.printedViewRef || '—'}
              </p>
            </section>
          )}
        </section>
      );
    };
  },
});
