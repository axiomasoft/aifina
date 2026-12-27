import { defineComponent, ref, type PropType } from 'vue';
import { formatMoneyDto } from '../transport/apiClient';
import {
  countDispositions,
  type AcceptanceReceiptView,
  type BankAccountOption,
  type BankImportSessionStore,
  type ImportAttemptView,
  type UnprocessedReportView,
} from './bankStatementImport';

export const AfBankStatementImportPanel = defineComponent({
  name: 'AfBankStatementImportPanel',
  props: {
    session: {
      type: Object as PropType<BankImportSessionStore>,
      required: true,
    },
    accounts: {
      type: Array as PropType<readonly BankAccountOption[]>,
      default: () => [],
    },
    selectedAccountId: {
      type: String,
      default: '',
    },
    manualAccount20: {
      type: String,
      default: '',
    },
    missingAccountNotice: {
      type: String,
      default: '',
    },
    attempt: {
      type: Object as PropType<ImportAttemptView | null>,
      default: null,
    },
    receipt: {
      type: Object as PropType<AcceptanceReceiptView | null>,
      default: null,
    },
    unprocessed: {
      type: Object as PropType<UnprocessedReportView | null>,
      default: null,
    },
    errorMessage: {
      type: String,
      default: '',
    },
    errorCode: {
      type: String,
      default: '',
    },
    authDenied: {
      type: Boolean,
      default: false,
    },
    accessRequested: {
      type: Boolean,
      default: false,
    },
    allowNewSubmission: {
      type: Boolean,
      default: true,
    },
    busy: {
      type: Boolean,
      default: false,
    },
    supportContact: {
      type: String,
      default: 'support@aifina.local',
    },
    onSelectAccount: {
      type: Function as PropType<(accountId: string) => void>,
      default: undefined,
    },
    onUpdateManualAccount20: {
      type: Function as PropType<(value: string) => void>,
      default: undefined,
    },
    onUploadFile: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onFilePicked: {
      type: Function as PropType<(file: File) => void>,
      default: undefined,
    },
    onRequestSync: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onRecoverByIntent: {
      type: Function as PropType<(intentKey: string) => void>,
      default: undefined,
    },
    onToggleLine: {
      type: Function as PropType<(lineIndex: number) => void>,
      default: undefined,
    },
    onAcceptSelected: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onCancelPreview: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onOpenUnprocessed: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onBackToAccounts: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onRequestAccess: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
  },
  setup(props) {
    const fileTriggerRef = ref<HTMLButtonElement | null>(null);
    const fileInputRef = ref<HTMLInputElement | null>(null);

    const handleCancel = () => {
      props.onCancelPreview?.();
      fileTriggerRef.value?.focus();
    };

    const handleUploadClick = () => {
      if (props.onFilePicked && fileInputRef.value) {
        fileInputRef.value.value = '';
        fileInputRef.value.click();
      } else {
        props.onUploadFile?.();
      }
    };

    const handleFileChange = (event: Event) => {
      const input = event.target as HTMLInputElement | null;
      const picked = input?.files?.[0];
      if (!picked) {
        fileTriggerRef.value?.focus();
        return;
      }
      props.onFilePicked?.(picked);
    };

    const handleFileCancel = () => {
      fileTriggerRef.value?.focus();
    };

    return () => {
      const {
        session,
        accounts,
        selectedAccountId,
        manualAccount20,
        missingAccountNotice,
        attempt,
        receipt,
        unprocessed,
        allowNewSubmission,
        authDenied,
      } = props;
      const selectedAcc = selectedAccountId
        ? accounts.find(a => a.accountId === selectedAccountId || a.connectionId === selectedAccountId)
        : undefined;
      const needsManualAccount20 = Boolean(
        !authDenied &&
          allowNewSubmission &&
          selectedAcc &&
          !selectedAcc.account20 &&
          props.onUpdateManualAccount20,
      );

      return (
        <section
          class="af-bank-import-panel"
          data-af-bank-import-panel
          data-af-bank-role={session.activeRole}
        >
          <header>
            <h2>Выписки</h2>
            {session.lastConfirmedVersion && (
              <p data-af-bank-last-confirmed-version>
                Последняя подтверждённая версия: {session.lastConfirmedVersion}
              </p>
            )}
            {props.onBackToAccounts && (
              <button
                type="button"
                data-af-bank-back-accounts
                onClick={() => props.onBackToAccounts?.()}
              >
                К списку счетов
              </button>
            )}
          </header>

          {!allowNewSubmission && (
            <p role="status" data-af-bank-rollback-banner>
              Новая отправка временно отключена. Доступна проверенная история и квитанции по ключу.
            </p>
          )}

          {missingAccountNotice && (
            <p role="alert" data-af-bank-account-missing>
              {missingAccountNotice}
            </p>
          )}

          {authDenied && (
            <section role="alert" data-af-bank-auth-denied>
              <p>Недостаточно прав для работы с выпиской. Роль сохранена: {session.activeRole}.</p>
              <p data-af-bank-support-contact>Контакт для запроса доступа: {props.supportContact}</p>
              {props.onRequestAccess && !props.accessRequested && (
                <button
                  type="button"
                  data-af-bank-request-access
                  onClick={() => props.onRequestAccess?.()}
                >
                  Запросить доступ
                </button>
              )}
              {props.accessRequested && (
                <p role="status" data-af-bank-access-requested>
                  Запрос доступа зафиксирован. Текущая роль не изменена.
                </p>
              )}
            </section>
          )}

          <div key="accounts-slot" data-af-bank-accounts-slot>
            {!authDenied && allowNewSubmission && accounts.length === 0 && !attempt && !receipt && (
              <p key="empty-state" role="status" data-af-bank-empty-state>
                Выбрать счёт и файл
              </p>
            )}

            {!authDenied && accounts.length > 0 && (
              <div key="account-list" class="af-bank-account-list" data-af-bank-account-list>
                <label>
                  Счёт:{' '}
                  <select
                    data-af-bank-account-select
                    value={selectedAccountId}
                    onChange={(e: Event) =>
                      props.onSelectAccount?.((e.target as HTMLSelectElement).value)
                    }
                  >
                    <option value="">Выберите счёт</option>
                    {accounts.map(acc => {
                      const key = acc.accountId || acc.connectionId;
                      const label = acc.account20
                        ? `${acc.provider} · ${acc.account20} (${acc.currency})`
                        : `${acc.provider} · ${acc.connectionId}`;
                      return (
                        <option key={key} value={key}>
                          {label}
                        </option>
                      );
                    })}
                  </select>
                </label>
              </div>
            )}
          </div>

          {needsManualAccount20 && (
            <div class="af-bank-manual-account20">
              <label>
                Номер счёта (20 цифр):{' '}
                <input
                  type="text"
                  inputmode="numeric"
                  maxlength="20"
                  placeholder="40702810400000000001"
                  value={manualAccount20}
                  data-af-bank-account20-input
                  onInput={(e: Event) =>
                    props.onUpdateManualAccount20?.((e.target as HTMLInputElement).value)
                  }
                />
              </label>
            </div>
          )}

          {!authDenied && allowNewSubmission && (
            <div key="entry-actions" class="af-bank-entry-actions">
              {props.onFilePicked && (
                <input
                  ref={fileInputRef}
                  type="file"
                  accept=".txt,.xml,.camt"
                  style="display:none"
                  data-af-bank-file-input
                  onChange={handleFileChange}
                  onCancel={handleFileCancel}
                />
              )}
              {(props.onUploadFile || props.onFilePicked) && (
                <button
                  ref={fileTriggerRef}
                  type="button"
                  disabled={props.busy}
                  data-af-bank-upload-file
                  onClick={handleUploadClick}
                >
                  Загрузить выписку
                </button>
              )}
              {props.onRequestSync && (
                <button
                  type="button"
                  disabled={props.busy}
                  data-af-bank-request-sync
                  onClick={() => props.onRequestSync?.()}
                >
                  Запросить у банка
                </button>
              )}
            </div>
          )}

          {session.pendingUnknownOutcome && (
            <section role="alert" data-af-bank-pending-banner>
              <p>
                Исход отправки не подтверждён ({session.pendingErrorCode || 'обрыв связи'}). Повторная
                запись заблокирована до проверки по ключу {session.activeIntentKey}.
              </p>
              {session.pendingSupportRef && (
                <p data-af-bank-support-ref>Код обращения: {session.pendingSupportRef}</p>
              )}
              {props.onRecoverByIntent && session.activeIntentKey && (
                <button
                  type="button"
                  data-af-bank-recover-intent
                  onClick={() => props.onRecoverByIntent?.(session.activeIntentKey)}
                >
                  Найти попытку
                </button>
              )}
            </section>
          )}

          {props.errorMessage && !authDenied && (
            <section role="alert" data-af-bank-error data-af-bank-error-code={props.errorCode}>
              <p>{props.errorMessage}</p>
            </section>
          )}

          {!authDenied && attempt && attempt.state === 'QUEUED' && (
            <section role="status" data-af-bank-queued>
              <p>
                Ожидает ответа банка (не движение). Попытка: {attempt.intentKey}.
              </p>
              {props.onRecoverByIntent && (
                <button
                  type="button"
                  data-af-bank-check-status
                  onClick={() => props.onRecoverByIntent?.(attempt.intentKey)}
                >
                  Проверить статус
                </button>
              )}
            </section>
          )}

          {!authDenied && attempt && attempt.state === 'REJECTED' && (
            <section
              role="alert"
              data-af-bank-attempt-rejected
              data-af-bank-stage-status={attempt.stageStatus ?? undefined}
            >
              <p>
                Ответ банка отклонён без записи движений
                {attempt.stageStatus ? `: ${attempt.stageStatus}` : ''}. Попытка:{' '}
                {attempt.intentKey}.
              </p>
              {props.onRecoverByIntent && (
                <button
                  type="button"
                  data-af-bank-check-status
                  onClick={() => props.onRecoverByIntent?.(attempt.intentKey)}
                >
                  Проверить статус
                </button>
              )}
            </section>
          )}

          {!authDenied && attempt && (attempt.state === 'PARSED' || attempt.state === 'REVIEWED') && (
            <section data-af-bank-preview data-af-bank-preview-version={attempt.previewVersion}>
              <h3>Просмотр выписки (версия {attempt.previewVersion})</h3>
              {attempt.lineErrors && attempt.lineErrors.length > 0 && (
                <ul role="alert" data-af-bank-line-errors>
                  {attempt.lineErrors.map(err => (
                    <li key={`${err.lineIndex}-${err.reasonCode}`} data-af-bank-line-error={err.lineIndex}>
                      Позиция #{err.lineIndex}: {err.reasonCode}
                      {err.detail ? ` — ${err.detail}` : ''}
                    </li>
                  ))}
                </ul>
              )}
              {attempt.accounts.map(acc => {
                const counts = countDispositions(acc.items);
                const canAccept =
                  allowNewSubmission &&
                  !acc.unknownAccount &&
                  acc.coverage !== 'ZERO_LENGTH' &&
                  acc.coverage !== 'MISSING_EVIDENCE' &&
                  !session.pendingUnknownOutcome;

                return (
                  <article
                    key={acc.account20}
                    data-af-bank-account-card={acc.account20}
                    data-af-bank-unknown-account={acc.unknownAccount ? 'true' : undefined}
                    data-af-bank-coverage={acc.coverage}
                  >
                    <h4>
                      Счёт {acc.account20}
                      {acc.unknownAccount ? ' (неизвестный счёт)' : ''}
                    </h4>
                    <p data-af-bank-coverage-status>Покрытие: {acc.coverage}</p>
                    {acc.openingBalance && acc.closingBalance && (
                      <p data-af-bank-balance-pair>
                        Остаток: {formatMoneyDto(acc.openingBalance)} →{' '}
                        {formatMoneyDto(acc.closingBalance)}
                        {acc.previousDate ? ` (предыдущая дата: ${acc.previousDate})` : ''}
                      </p>
                    )}
                    <p data-af-bank-group-counts>
                      Новые: {counts.added} · Повтор: {counts.duplicate} · Ожидают: {counts.pending} ·
                      Отклонены: {counts.rejected}
                    </p>
                    {Object.entries(acc.totalsByCurrency).map(([currency, tot]) => (
                      <div key={currency} data-af-bank-currency-total={currency}>
                        <span>{currency}: </span>
                        <span>Новые расходы {formatMoneyDto(tot.newOutflow)}</span>
                        <span> · Новые приходы {formatMoneyDto(tot.newInflow)}</span>
                        <span> · Повтор расходы {formatMoneyDto(tot.duplicateOutflow)}</span>
                        <span> · Повтор приходы {formatMoneyDto(tot.duplicateInflow)}</span>
                      </div>
                    ))}
                    {acc.items.length > 0 && (
                      <ul data-af-bank-preview-items>
                        {acc.items.map(line => (
                          <li
                            key={line.lineIndex}
                            data-af-bank-line={line.lineIndex}
                            data-af-bank-disposition={line.disposition}
                          >
                            {line.disposition === 'NEW' && allowNewSubmission && (
                              <input
                                type="checkbox"
                                checked={session.selectedIndices.includes(line.lineIndex)}
                                data-af-bank-select-line={line.lineIndex}
                                onChange={() => props.onToggleLine?.(line.lineIndex)}
                              />
                            )}
                            <span>
                              #{line.lineIndex} · {line.disposition}
                            </span>
                            {line.amount && <span> · {formatMoneyDto(line.amount)}</span>}
                            {line.reasonCode && <span> · {line.reasonCode}</span>}
                          </li>
                        ))}
                      </ul>
                    )}
                    {canAccept && props.onAcceptSelected && (
                      <button
                        type="button"
                        disabled={props.busy}
                        data-af-bank-accept-selected
                        onClick={() => props.onAcceptSelected?.()}
                      >
                        Принять выбранное
                      </button>
                    )}
                  </article>
                );
              })}
              {props.onCancelPreview && (
                <button type="button" data-af-bank-cancel-preview onClick={handleCancel}>
                  Отменить просмотр
                </button>
              )}
            </section>
          )}

          {!authDenied && receipt && (
            <section data-af-bank-receipt data-af-bank-receipt-id={receipt.receiptId}>
              <h3>Квитанция принятия</h3>
              <p data-af-bank-receipt-summary>
                Добавлено: {receipt.addedCount}, повтор: {receipt.duplicateCount}, ожидают:{' '}
                {receipt.pendingCount}, отклонена: {receipt.rejectedCount}
              </p>
              <p data-af-bank-receipt-version>Версия: {receipt.lastConfirmedVersion}</p>
              {Object.entries(receipt.documentLinks).map(([txId, docId]) => (
                <p key={txId} data-af-bank-doc-link={txId}>
                  Связь {txId} → {docId}
                </p>
              ))}
              {receipt.coverageOpen && (
                <p role="status" data-af-bank-coverage-open>
                  Полнота спорных дней остаётся открытой.
                </p>
              )}
              {props.onOpenUnprocessed && (
                <button
                  type="button"
                  data-af-bank-open-unprocessed
                  onClick={() => props.onOpenUnprocessed?.()}
                >
                  Отчёт по необработанным
                </button>
              )}
            </section>
          )}

          {!authDenied && unprocessed && unprocessed.items.length > 0 && (
            <section data-af-bank-unprocessed>
              <h3>Необработанные позиции ({unprocessed.items.length})</h3>
              <ul>
                {unprocessed.items.map(item => (
                  <li key={item.lineIndex} data-af-bank-unprocessed-item={item.lineIndex}>
                    #{item.lineIndex} · {item.disposition} · {item.reasonCode} ·{' '}
                    {item.availableAction}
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
