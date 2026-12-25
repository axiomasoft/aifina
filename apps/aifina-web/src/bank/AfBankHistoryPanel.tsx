import { defineComponent, ref, type PropType } from 'vue';
import { formatMoneyDto } from '../transport/apiClient';
import {
  buildConflictDiff,
  type BankHistoryPage,
  type HistoryConflictState,
  type HistoryMovementRow,
} from './bankHistory';
import {
  DRAFT_ROLLBACK_NOTICE,
  resolveVerifiedDraftHref,
  type BankDraftAttemptState,
  type BankDraftLink,
} from './bankDraftAction';

export const AfBankHistoryPanel = defineComponent({
  name: 'AfBankHistoryPanel',
  props: {
    page: {
      type: Object as PropType<BankHistoryPage | null>,
      default: null,
    },
    selectedRow: {
      type: Object as PropType<HistoryMovementRow | null>,
      default: null,
    },
    conflict: {
      type: Object as PropType<HistoryConflictState | null>,
      default: null,
    },
    draftLink: {
      type: Object as PropType<BankDraftLink | null>,
      default: null,
    },
    draftAttempt: {
      type: Object as PropType<BankDraftAttemptState | null>,
      default: null,
    },
    allowDraftCreation: {
      type: Boolean,
      default: true,
    },
    canCreateDraft: {
      type: Boolean,
      default: false,
    },
    accessDenied: {
      type: Boolean,
      default: false,
    },
    scopeChanged: {
      type: Boolean,
      default: false,
    },
    allowEditing: {
      type: Boolean,
      default: true,
    },
    searchIntentKey: {
      type: String,
      default: '',
    },
    onSearchIntent: {
      type: Function as PropType<(intentKey: string) => void>,
      default: undefined,
    },
    onSelectRow: {
      type: Function as PropType<(row: HistoryMovementRow) => void>,
      default: undefined,
    },
    onLoadNextPage: {
      type: Function as PropType<(cursor: string) => void>,
      default: undefined,
    },
    onSaveCategoryProposal: {
      type: Function as PropType<(txId: string, category: string) => void>,
      default: undefined,
    },
    onCreateDraft: {
      type: Function as PropType<(row: HistoryMovementRow) => void>,
      default: undefined,
    },
    onRecoverDraftLink: {
      type: Function as PropType<(row: HistoryMovementRow) => void>,
      default: undefined,
    },
    onOpenDraftDocument: {
      type: Function as PropType<(row: HistoryMovementRow, link: BankDraftLink, href: string) => void>,
      default: undefined,
    },
    onBackToSource: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
    onOpenExceptions: {
      type: Function as PropType<() => void>,
      default: undefined,
    },
  },
  setup(props) {
    const queryDraft = ref(props.searchIntentKey);
    const categoryDraft = ref('');
    const shortcutCount = ref(0);

    const onSearchKeydown = (ev: KeyboardEvent) => {
      // Never trigger global shortcuts inside editable input fields (Russian or Latin layout).
      if (ev.key === 'R' || ev.key === 'К' || ev.key === 'к') {
        ev.stopPropagation();
        return;
      }
      if (ev.key === 'Enter') {
        props.onSearchIntent?.(queryDraft.value.trim());
      }
    };

    return () => {
      const { page, selectedRow, conflict, accessDenied, scopeChanged, allowEditing } = props;

      if (accessDenied || scopeChanged) {
        return (
          <section
            class="af-bank-history-panel"
            data-af-bank-history-panel
            data-af-bank-history-hidden={scopeChanged ? 'scope_changed' : 'access_denied'}
            role="alert"
          >
            <p>
              {scopeChanged
                ? 'Область компании или роли изменилась. Старый ответ истории скрыт.'
                : 'Доступ к истории и основаниям запрещён. Данные скрыты.'}
            </p>
          </section>
        );
      }

      const activeConflict =
        conflict ??
        (props.draftAttempt && selectedRow && props.draftAttempt.txId === selectedRow.txId
          ? props.draftAttempt.conflict
          : null);
      const conflictDiff = activeConflict ? buildConflictDiff(activeConflict) : [];

      return (
        <section class="af-bank-history-panel" data-af-bank-history-panel data-af-shortcut-hits={shortcutCount.value}>
          <header>
            <h2>История выписок и движений</h2>
            <input
              type="search"
              data-af-bank-history-search
              value={queryDraft.value}
              placeholder="Поиск по ключу попытки"
              onInput={ev => { queryDraft.value = (ev.target as HTMLInputElement).value; }}
              onKeydown={onSearchKeydown}
            />
            {props.onSearchIntent && (
              <button
                type="button"
                data-af-bank-history-search-btn
                onClick={() => props.onSearchIntent?.(queryDraft.value.trim())}
              >
                Найти по ключу
              </button>
            )}
            {props.onOpenExceptions && (
              <button type="button" data-af-bank-open-exceptions onClick={() => props.onOpenExceptions?.()}>
                Исключения
              </button>
            )}
            {props.onBackToSource && (
              <button type="button" data-af-bank-back-source onClick={() => props.onBackToSource?.()}>
                К исходнику
              </button>
            )}
          </header>

          {!allowEditing && (
            <p role="status" data-af-bank-history-readonly>
              Режим возврата: список доступен только для чтения, поиск по ключу попытки сохранён.
            </p>
          )}

          {page && (
            <div data-af-bank-history-summary>
              <p data-af-bank-history-counts>
                Добавлено: {page.counts.added}, повтор: {page.counts.duplicate}, ожидают:{' '}
                {page.counts.pending}, отклонена: {page.counts.rejected}
              </p>
              <div data-af-bank-history-totals>
                {Object.entries(page.totalsByCurrency).map(([currency, money]) => (
                  <span key={currency} data-af-bank-history-total={currency}>
                    {currency}: {formatMoneyDto(money)}{' '}
                  </span>
                ))}
              </div>
              {page.coverageOpen && (
                <p role="status" data-af-bank-history-coverage-open>
                  Полнота спорных дней остаётся открытой.
                </p>
              )}
            </div>
          )}

          {page && page.items.length > 0 && (
            <ul data-af-bank-history-list>
              {page.items.map(row => (
                <li
                  key={row.txId}
                  data-af-bank-history-row={row.txId}
                  data-af-bank-row-status={row.status}
                  data-af-bank-row-version={row.version}
                >
                  <button
                    type="button"
                    data-af-bank-select-row={row.txId}
                    onClick={() => props.onSelectRow?.(row)}
                  >
                    {row.bookingDate} · {formatMoneyDto(row.amount)} · {row.status} · {row.category}
                  </button>
                  <span data-af-bank-row-author> · v{row.version} · {row.lastAuthor}</span>
                  <span data-af-bank-row-sources> · источников: {row.sources.length}</span>
                  {row.pendingReason && <span data-af-bank-row-reason> · {row.pendingReason}</span>}
                </li>
              ))}
            </ul>
          )}

          {page?.nextCursor && props.onLoadNextPage && (
            <button
              type="button"
              data-af-bank-history-next-page
              onClick={() => props.onLoadNextPage?.(page.nextCursor!)}
            >
              Загрузить следующую страницу
            </button>
          )}

          {selectedRow && (
            <article data-af-bank-history-detail={selectedRow.txId}>
              <h3>Движение {selectedRow.txId}</h3>
              <p data-af-bank-detail-amount>
                Сумма банка (неизменяема): {formatMoneyDto(selectedRow.amount)}
              </p>
              {selectedRow.fx ? (
                <p data-af-bank-detail-fx>
                  Эквивалент {selectedRow.fx.targetCurrency}:{' '}
                  {formatMoneyDto({
                    minor: selectedRow.fx.equivalentMinor as typeof selectedRow.amount.minor,
                    currency: selectedRow.fx.targetCurrency,
                  })}{' '}
                  · дата курса {selectedRow.fx.rateDate} · источник {selectedRow.fx.rateSource} ·
                  правило {selectedRow.fx.roundingRule}
                </p>
              ) : (
                selectedRow.amount.currency !== 'RUB' && (
                  <p data-af-bank-detail-fx-missing>
                    Курс на дату отсутствует — рублёвый эквивалент не рассчитан.
                  </p>
                )
              )}
              {selectedRow.documentLink && (
                <p data-af-bank-detail-doc-link>Основание: {selectedRow.documentLink}</p>
              )}
              <h4>Исходники</h4>
              <ul data-af-bank-detail-sources>
                {selectedRow.sources.map((src, i) => (
                  <li key={`${src.sourceRefId}-${src.lineIndex}-${i}`} data-af-bank-source-ref={i}>
                    {src.sourceKind} · строка #{src.lineIndex} · ext={src.externalEntryId}
                    {src.sbpTrxId ? ` · id=${src.sbpTrxId}` : ''}
                    {src.replay ? ' · повтор' : ' · исходное'}
                  </li>
                ))}
              </ul>
              <h4>История статьи</h4>
              <ul data-af-bank-category-history>
                {selectedRow.categoryHistory.map(rev => (
                  <li key={rev.version} data-af-bank-category-rev={rev.version}>
                    v{rev.version}: {rev.category} · автор {rev.author} ·{' '}
                    {rev.confirmed ? 'подтверждено ядром' : 'предложение'}
                  </li>
                ))}
              </ul>
              {selectedRow.periodClosed && (
                <p role="alert" data-af-bank-period-closed>
                  Период закрыт — изменение записи запрещено.
                </p>
              )}
              {(() => {
                const candidateLink =
                  props.draftLink && props.draftLink.statementTxId === selectedRow.txId
                    ? props.draftLink
                    : props.draftAttempt?.draftLink &&
                        props.draftAttempt.draftLink.statementTxId === selectedRow.txId
                      ? props.draftAttempt.draftLink
                      : null;
                const verifiedHref = resolveVerifiedDraftHref(selectedRow, candidateLink);
                const attempt =
                  props.draftAttempt && props.draftAttempt.txId === selectedRow.txId
                    ? props.draftAttempt
                    : null;
                const canShowCreateButton =
                  props.allowDraftCreation &&
                  props.canCreateDraft &&
                  !selectedRow.periodClosed &&
                  selectedRow.status !== 'REJECTED' &&
                  !candidateLink &&
                  Boolean(props.onCreateDraft);

                return (
                  <div data-af-bank-draft-section>
                    {!props.allowDraftCreation && (
                      <p role="status" data-af-bank-draft-rollback>
                        {DRAFT_ROLLBACK_NOTICE}
                      </p>
                    )}
                    {candidateLink && verifiedHref && (
                      <div
                        data-af-bank-draft-link={candidateLink.draftId}
                        data-af-bank-draft-status={candidateLink.status}
                        data-af-bank-draft-revision={candidateLink.revision}
                      >
                        <span>
                          Учётный черновик: {candidateLink.draftId} · статус {candidateLink.status}
                          {candidateLink.accountCode ? ` · счёт ${candidateLink.accountCode}` : ''}
                          {candidateLink.status === 'DRAFT' ? ' (не проведён)' : ''}
                        </span>{' '}
                        <a
                          href={verifiedHref}
                          data-af-bank-open-draft
                          onClick={ev => {
                            if (props.onOpenDraftDocument) {
                              ev.preventDefault();
                              props.onOpenDraftDocument(selectedRow, candidateLink, verifiedHref);
                            }
                          }}
                        >
                          Открыть учётный черновик
                        </a>
                      </div>
                    )}
                    {canShowCreateButton && (
                      <button
                        type="button"
                        data-af-bank-create-draft
                        disabled={attempt?.status === 'creating'}
                        onClick={() => props.onCreateDraft?.(selectedRow)}
                      >
                        Создать учётный черновик
                      </button>
                    )}
                    {attempt?.status === 'unknown_outcome' && (
                      <div role="alert" data-af-bank-draft-unknown>
                        <p>{attempt.errorMessage}</p>
                        <p data-af-bank-draft-idempotency={attempt.idempotencyKey}>
                          Ключ операции: {attempt.idempotencyKey}
                        </p>
                        {props.onRecoverDraftLink && (
                          <button
                            type="button"
                            data-af-bank-recover-draft
                            onClick={() => props.onRecoverDraftLink?.(selectedRow)}
                          >
                            Перечитать ссылки строки
                          </button>
                        )}
                      </div>
                    )}
                    {attempt?.errorMessage &&
                      attempt.status !== 'unknown_outcome' &&
                      attempt.status !== 'confirmed' && (
                        <p role="alert" data-af-bank-draft-error={attempt.status}>
                          {attempt.errorMessage}
                          {attempt.lastConfirmedVersion !== null
                            ? ` (последняя подтверждённая версия: v${attempt.lastConfirmedVersion})`
                            : ''}
                        </p>
                      )}
                    {attempt?.unsavedProposal && attempt.status !== 'confirmed' && (
                      <div data-af-bank-draft-proposal>
                        Несохранённое предложение: статья «{attempt.unsavedProposal.category}»
                        {attempt.unsavedProposal.matchTarget
                          ? `, сопоставление «${attempt.unsavedProposal.matchTarget}»`
                          : ''}
                      </div>
                    )}
                  </div>
                );
              })()}
              {allowEditing && !selectedRow.periodClosed && props.onSaveCategoryProposal && (
                <div data-af-bank-category-editor>
                  <input
                    type="text"
                    data-af-bank-category-input
                    value={categoryDraft.value}
                    placeholder="Новая статья"
                    onInput={ev => { categoryDraft.value = (ev.target as HTMLInputElement).value; }}
                  />
                  <button
                    type="button"
                    data-af-bank-save-category
                    onClick={() => props.onSaveCategoryProposal?.(selectedRow.txId, categoryDraft.value)}
                  >
                    Сохранить предложение
                  </button>
                </div>
              )}
            </article>
          )}

          {activeConflict && (
            <section role="alert" data-af-bank-history-conflict>
              <h3>Конфликт версий по {activeConflict.txId}</h3>
              <p data-af-bank-conflict-server>
                Подтверждённое решение (v{activeConflict.serverVersion}, {activeConflict.serverAuthor}): статья{' '}
                {activeConflict.serverCategory}
              </p>
              {activeConflict.periodClosed && (
                <p data-af-bank-conflict-period-closed>Закрытый период не переписывается.</p>
              )}
              <ul>
                {conflictDiff.map(diff => (
                  <li
                    key={diff.field}
                    data-af-bank-conflict-field={diff.field}
                    data-af-bank-immutable={diff.immutable ? 'true' : undefined}
                  >
                    {diff.field}: подтверждено «{diff.confirmed}» vs предложение «{diff.proposed}»
                    {diff.immutable ? ' (сумма банка неизменяема)' : ''}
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
