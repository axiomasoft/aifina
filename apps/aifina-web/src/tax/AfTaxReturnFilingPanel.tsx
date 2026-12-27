import { defineComponent, nextTick, watch, type PropType } from 'vue';
import type { TaxReturnFilingController } from './taxReturnFiling';
import { formatTaxMoney, generateTaxId, type TaxFilingTab } from './taxReturnTypes';

const TAB_LABELS: readonly { key: TaxFilingTab; label: string }[] = [
  { key: 'export', label: 'Выгрузка и сверка' },
  { key: 'sign', label: 'Подписание' },
  { key: 'submit', label: 'Отправка' },
  { key: 'receipts', label: 'Квитанции (Q2)' },
];

export const AfTaxReturnFilingPanel = defineComponent({
  name: 'AfTaxReturnFilingPanel',
  props: {
    controller: {
      type: Object as PropType<TaxReturnFilingController>,
      required: true,
    },
    humanProofToken: {
      type: String,
      default: '',
    },
    defaultAttemptKey: {
      type: String,
      default: '',
    },
    defaultSubmissionId: {
      type: String,
      default: '',
    },
    heading: {
      type: String,
      default: 'Отчётность',
    },
    onOpenOsv: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
  },
  setup(props) {
    const focusByKey = async (key: string): Promise<void> => {
      if (!key) return;
      await nextTick();
      const el = document.querySelector<HTMLElement>(`[data-af-tax-focus="${CSS.escape(key)}"]`);
      el?.focus();
    };

    watch(
      () => props.controller.focusTargetKey.value,
      (key) => {
        if (key) void focusByKey(key);
      },
    );

    return () => {
      const ctrl = props.controller;
      const tab = ctrl.activeTab.value;
      const artifact = ctrl.exportArtifact.value;
      const prep = ctrl.prepareContext.value;
      const signed = ctrl.signedPayload.value;
      const pending = ctrl.pendingSubmission.value;
      const lookup = ctrl.receiptLookup.value;
      const selected = ctrl.selectedSnapshot.value;
      const submitBlocked =
        !ctrl.scope.value.canSubmit ||
        !ctrl.isWriteAllowed.value ||
        !signed ||
        pending?.status === 'unknown_outcome' ||
        pending?.status === 'submitting';

      return (
        <section
          class="af-tax-filing-panel"
          data-af-tax-filing-panel
          data-af-screen-id="aifina.chief_accountant.taxes"
          data-af-tax-tab={tab}
          data-af-tax-failure={ctrl.failureKind.value}
          aria-label="Отчётность: выгрузка, подпись и квитанции"
        >
          <header>
            <h2>{props.heading}</h2>
            <p data-af-tax-scope-meta>
              Версия прав: {ctrl.scope.value.permissionVersion || '—'} · Клиент: {ctrl.scope.value.clientVersion}
            </p>
            <div role="tablist" aria-label="Этапы отчётности">
              {props.onOpenOsv && (
                <button type="button" data-af-tax-back-osv onClick={() => props.onOpenOsv?.()}>
                  ОСВ
                </button>
              )}
              {TAB_LABELS.map((item) => (
                <button
                  key={item.key}
                  type="button"
                  role="tab"
                  aria-selected={tab === item.key}
                  data-af-tax-tab-btn={item.key}
                  onClick={() => ctrl.setTab(item.key)}
                >
                  {item.label}
                </button>
              ))}
            </div>
          </header>

          {ctrl.notice.value && (
            <div role="status" data-af-tax-notice>
              {ctrl.notice.value}
            </div>
          )}

          {ctrl.errorMessage.value && (
            <div role="alert" data-af-tax-error data-af-tax-error-code={ctrl.errorCode.value}>
              <strong>{ctrl.errorMessage.value}</strong>
              {ctrl.supportRef.value && <span> · Код обращения: {ctrl.supportRef.value}</span>}
              {ctrl.missingParts.value.length > 0 && (
                <ul data-af-tax-missing-parts>
                  {ctrl.missingParts.value.map((part) => (
                    <li key={part}>{part}</li>
                  ))}
                </ul>
              )}
              {ctrl.controlIssues.value.length > 0 && (
                <ul data-af-tax-control-issues>
                  {ctrl.controlIssues.value.map((issue, idx) => (
                    <li key={`${issue.code}-${idx}`}>
                      [{issue.severity}] {issue.code}: {issue.message}
                    </li>
                  ))}
                </ul>
              )}
              {ctrl.lastExportAttemptKey.value && tab === 'export' && (
                <button
                  type="button"
                  data-af-tax-reconcile-export
                  onClick={() => void ctrl.reconcileExport()}
                >
                  Сверить выгрузку ({ctrl.lastExportAttemptKey.value})
                </button>
              )}
            </div>
          )}

          {tab === 'export' && (
            <div data-af-tax-view="export">
              <div>
                <label>
                  Фильтр версий{' '}
                  <input
                    type="search"
                    data-af-tax-filter
                    value={ctrl.filterText.value}
                    onInput={(e) => ctrl.setFilter((e.target as HTMLInputElement).value)}
                    placeholder="Версия, период, правило"
                  />
                </label>
                <button
                  type="button"
                  data-af-tax-refresh
                  data-af-action-id="show_calculation"
                  onClick={() => void ctrl.loadSnapshots()}
                >
                  Проверить расчёт
                </button>
                <button
                  type="button"
                  data-af-tax-export-btn
                  disabled={!ctrl.selectedReturnId.value || !ctrl.scope.value.canExport}
                  onClick={() => void ctrl.exportSelectedReturn()}
                >
                  Выгрузить выбранную версию
                </button>
                <button
                  type="button"
                  data-af-tax-prepare-btn
                  disabled={!ctrl.selectedReturnId.value}
                  onClick={() => void ctrl.openPrepare()}
                >
                  Перейти к подписи
                </button>
                <button
                  type="button"
                  data-af-tax-archive-btn
                  onClick={() => void ctrl.inspectArchive()}
                >
                  Архив документов
                </button>
              </div>

              {ctrl.activeDrilldown.value && (
                <aside role="region" aria-label="Основание расчёта" data-af-tax-drilldown>
                  <h3>{ctrl.activeDrilldown.value.label}</h3>
                  <p data-af-tax-drilldown-ref>
                    Тип: {ctrl.activeDrilldown.value.kind} · Ссылка: {ctrl.activeDrilldown.value.targetRef}
                  </p>
                  <button
                    type="button"
                    data-af-tax-drilldown-back
                    onClick={() => ctrl.returnFromDrilldown()}
                  >
                    Вернуться к расчёту
                  </button>
                </aside>
              )}

              {ctrl.filteredSnapshots.value.length === 0 && (
                <p role="status" data-af-tax-empty>
                  Расчёты не найдены. Выбрать режим и период.
                </p>
              )}

              <ul data-af-tax-snapshot-list>
                {ctrl.filteredSnapshots.value.map((item) => (
                  <li key={item.returnId} data-af-tax-row={item.returnId}>
                    <button
                      type="button"
                      data-af-tax-focus={`row:${item.returnId}`}
                      data-af-tax-select={item.returnId}
                      aria-pressed={ctrl.selectedReturnId.value === item.returnId}
                      onClick={() => ctrl.selectReturn(item.returnId)}
                    >
                      {item.label} · {item.status} · {item.monthSlice}
                    </button>{' '}
                    <span>База: {formatTaxMoney(item.baseAmount)}</span>{' '}
                    <span>Налог: {formatTaxMoney(item.taxAmount)}</span>{' '}
                    {item.deltaAmount && <span>Дельта: {formatTaxMoney(item.deltaAmount)}</span>}{' '}
                    {item.receiptId && <span data-af-tax-row-receipt>Квитанция: {item.receiptId}</span>}
                    {item.registers.length > 0 && (
                      <span>
                        {item.registers.map((link) => (
                          <button
                            key={link.id}
                            type="button"
                            data-af-tax-focus={`drill:${link.id}`}
                            data-af-tax-drill-btn={link.id}
                            onClick={() => ctrl.openDrilldown(link)}
                          >
                            {link.label}
                          </button>
                        ))}
                      </span>
                    )}
                  </li>
                ))}
              </ul>

              {artifact && (
                <section data-af-tax-artifact>
                  <h3>Файл выгрузки</h3>
                  <dl>
                    <dt>Версия</dt>
                    <dd data-af-tax-artifact-id>{artifact.aggregateId}</dd>
                    <dt>Форма</dt>
                    <dd data-af-tax-artifact-form>
                      {artifact.formKnd} {artifact.formVersion}
                    </dd>
                    <dt>Контрольный хэш (SHA-256)</dt>
                    <dd data-af-tax-artifact-sha>{artifact.contentSha256}</dd>
                    <dt>Исторический снимок</dt>
                    <dd data-af-tax-artifact-historical>{artifact.historical ? 'Да (только чтение)' : 'Нет'}</dd>
                    <dt>Право на архив</dt>
                    <dd data-af-tax-artifact-archive-access>{artifact.archiveAccess ? 'Да' : 'Нет'}</dd>
                  </dl>
                  {selected && (
                    <p data-af-tax-header-sha>
                      Срез заголовка: {selected.contentSha256 || artifact.contentSha256}
                    </p>
                  )}
                </section>
              )}

              {ctrl.archiveError.value && (
                <p role="alert" data-af-tax-archive-error>
                  {ctrl.archiveError.value}
                </p>
              )}
              {ctrl.archiveSummary.value && (
                <section data-af-tax-archive-summary>
                  <h3>Архив (отдельный доступ)</h3>
                  <p>
                    Архив: {ctrl.archiveSummary.value.archiveId} · Оригиналов: {ctrl.archiveSummary.value.originalCount} ·
                    Сумма: {formatTaxMoney(ctrl.archiveSummary.value.totalAmount)}
                  </p>
                </section>
              )}
            </div>
          )}

          {tab === 'sign' && (
            <div data-af-tax-view="sign">
              {prep ? (
                <>
                  <dl data-af-tax-prepare-summary>
                    <dt>Декларация</dt>
                    <dd data-af-tax-prep-id>{prep.aggregateId}</dd>
                    <dt>Форма</dt>
                    <dd>
                      {prep.formKnd} {prep.formVersion}
                    </dd>
                    <dt>Хэш файла</dt>
                    <dd data-af-tax-prep-sha>{prep.contentSha256}</dd>
                    <dt>Сумма</dt>
                    <dd>{formatTaxMoney(prep.amount)}</dd>
                    <dt>Полномочие</dt>
                    <dd data-af-tax-prep-mandate>
                      {prep.mandate ? `${prep.mandate.mchdGuid} (${prep.mandate.holderLabel})` : 'Прямая подпись'}
                    </dd>
                  </dl>
                  <label>
                    Код адресата (4 цифры){' '}
                    <input
                      type="text"
                      data-af-tax-authority-input
                      value={ctrl.authorityCode.value}
                      onInput={(e) => ctrl.setAuthorityCode((e.target as HTMLInputElement).value)}
                    />
                  </label>

                  {ctrl.certificates.value.length > 0 ? (
                    <fieldset data-af-tax-cert-list>
                      <legend>Выберите сертификат явно</legend>
                      {ctrl.certificates.value.map((cert) => (
                        <label key={cert.thumbprint} data-af-tax-cert-option={cert.thumbprint}>
                          <input
                            type="radio"
                            name="tax-return-cert"
                            data-af-tax-focus={`cert:${cert.thumbprint}`}
                            data-af-tax-cert-radio={cert.thumbprint}
                            checked={ctrl.selectedCertThumbprint.value === cert.thumbprint}
                            disabled={Boolean(cert.revoked)}
                            onChange={() => ctrl.selectCertificate(cert.thumbprint)}
                          />
                          {cert.subjectLabel} · {cert.issuerLabel} · до {cert.validUntil}
                        </label>
                      ))}
                    </fieldset>
                  ) : (
                    <p role="status" data-af-tax-no-certs>
                      Нет доступных сертификатов.{' '}
                      <button
                        type="button"
                        data-af-tax-return-same-form
                        onClick={() => ctrl.setTab('export')}
                      >
                        Вернуться к этой же форме
                      </button>
                    </p>
                  )}

                  <div>
                    <button
                      type="button"
                      data-af-tax-sign-btn
                      disabled={!ctrl.selectedCertThumbprint.value || !ctrl.scope.value.canSign || !ctrl.isWriteAllowed.value}
                      onClick={() => void ctrl.signSelectedReturn()}
                    >
                      Подписать выбранный файл
                    </button>
                  </div>
                </>
              ) : (
                <p role="status" data-af-tax-sign-empty>
                  Выберите проверенную версию во вкладке «Выгрузка и сверка» и нажмите «Перейти к подписи».
                </p>
              )}
            </div>
          )}

          {tab === 'submit' && (
            <div data-af-tax-view="submit">
              {signed ? (
                <dl data-af-tax-signed-summary>
                  <dt>Подписанная версия</dt>
                  <dd data-af-tax-signed-id>{signed.returnId}</dd>
                  <dt>Адресат</dt>
                  <dd data-af-tax-signed-authority>{signed.authorityCode}</dd>
                  <dt>Сертификат</dt>
                  <dd data-af-tax-signed-cert>{signed.certLabel}</dd>
                  <dt>Хэш файла</dt>
                  <dd data-af-tax-signed-sha>{signed.contentSha256}</dd>
                  <dt>Статус отправки</dt>
                  <dd data-af-tax-delivery-state>
                    {pending ? pending.status.toUpperCase() : 'NOT_QUEUED'} · доставка:{' '}
                    {pending?.deliveryConfirmed ? 'подтверждена' : 'не подтверждена'}
                  </dd>
                </dl>
              ) : (
                <p role="status" data-af-tax-submit-empty>
                  Подписанная декларация отсутствует. Сначала подпишите выбранный файл.
                </p>
              )}
              <div>
                <button
                  type="button"
                  data-af-tax-submit-btn
                  disabled={submitBlocked}
                  onClick={() =>
                    void ctrl.confirmAndSubmit({
                      attemptKey: props.defaultAttemptKey || ctrl.lastAttemptKey.value || `q2-${signed?.returnId ?? 'ret'}`,
                      submissionId: props.defaultSubmissionId || ctrl.lastSubmissionId.value || generateTaxId(),
                      humanProofToken: props.humanProofToken,
                    })
                  }
                >
                  Отправить
                </button>
                {(pending || ctrl.lastAttemptKey.value) && (
                  <button
                    type="button"
                    data-af-tax-go-receipts
                    onClick={() => {
                      ctrl.setTab('receipts');
                      void ctrl.lookupReceiptByKey();
                    }}
                  >
                    Сверить по ключу Q2
                  </button>
                )}
              </div>
            </div>
          )}

          {tab === 'receipts' && (
            <div data-af-tax-view="receipts">
              <p data-af-tax-receipt-pointer>
                Ключ Q2: {pending?.attemptKey || ctrl.lastAttemptKey.value || '—'} · Отправление S2:{' '}
                {pending?.submissionId || ctrl.lastSubmissionId.value || '—'}
              </p>
              <button
                type="button"
                data-af-tax-lookup-q2
                disabled={!(pending?.attemptKey || ctrl.lastAttemptKey.value)}
                onClick={() => void ctrl.lookupReceiptByKey()}
              >
                Проверить квитанцию по ключу Q2
              </button>
              {lookup && (
                <dl data-af-tax-receipt-result>
                  <dt>Результат</dt>
                  <dd data-af-tax-lookup-state>{lookup.result}</dd>
                  <dt>Отправление S2</dt>
                  <dd data-af-tax-lookup-sub>{lookup.submissionId || '—'}</dd>
                  <dt>Доставка подтверждена</dt>
                  <dd data-af-tax-lookup-delivered>{lookup.deliveryConfirmed ? 'Да' : 'Нет'}</dd>
                  <dt>Проверено оператором</dt>
                  <dd data-af-tax-lookup-operator>{lookup.operatorVerified ? 'Да' : 'Нет'}</dd>
                  <dt>Повтор разрешён</dt>
                  <dd data-af-tax-lookup-retry>{lookup.retryAllowed ? 'Да' : 'Нет'}</dd>
                  <dt>Эффектов</dt>
                  <dd data-af-tax-lookup-effects>{lookup.effects}</dd>
                </dl>
              )}
            </div>
          )}
        </section>
      );
    };
  },
});
