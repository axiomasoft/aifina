import { defineComponent, type PropType } from 'vue';
import { formatMoneyDto } from '../transport/apiClient';
import { buildConflictDiff } from './bankHistory';
import {
  SETTLE_ROLLBACK_NOTICE,
  type PaymentRequestBasis,
  type SettlementAttemptState,
  type SettlementMovementFact,
} from './bankSettlement';

export const AfBankSettlementPanel = defineComponent({
  name: 'AfBankSettlementPanel',
  props: {
    movement: {
      type: Object as PropType<SettlementMovementFact | null>,
      default: null,
    },
    request: {
      type: Object as PropType<PaymentRequestBasis | null>,
      default: null,
    },
    attempt: {
      type: Object as PropType<SettlementAttemptState | null>,
      default: null,
    },
    canSettle: {
      type: Boolean,
      default: false,
    },
    allowSettlementMatching: {
      type: Boolean,
      default: true,
    },
    accessDenied: {
      type: Boolean,
      default: false,
    },
    scopeChanged: {
      type: Boolean,
      default: false,
    },
    onMatchWithRequest: {
      type: Function as PropType<(movement: SettlementMovementFact, request: PaymentRequestBasis) => void>,
      default: undefined,
    },
    onRecoverByIntent: {
      type: Function as PropType<(txId: string, idempotencyKey: string) => void>,
      default: undefined,
    },
    onOpenCalendar: {
      type: Function as PropType<(requestId: string, plannedDay: string) => void>,
      default: undefined,
    },
    onOpenServiceBasis: {
      type: Function as PropType<(basisRef: string) => void>,
      default: undefined,
    },
  },
  setup(props) {
    return () => {
      if (props.accessDenied || props.scopeChanged) {
        return (
          <section
            class="af-bank-settlement-panel"
            data-af-settlement-panel
            data-af-settlement-hidden={props.scopeChanged ? 'scope_changed' : 'access_denied'}
            role="alert"
          >
            <p>
              {props.scopeChanged
                ? 'Компания или роль изменились. Данные сопоставления скрыты.'
                : 'Доступ казначея отозван. Данные сопоставления и заявки скрыты.'}
            </p>
          </section>
        );
      }

      const { movement, request, attempt } = props;
      const conflictDiff = attempt?.conflict ? buildConflictDiff(attempt.conflict) : [];
      const canShowMatch =
        props.allowSettlementMatching &&
        props.canSettle &&
        Boolean(movement) &&
        Boolean(request) &&
        !movement?.periodClosed &&
        Boolean(props.onMatchWithRequest);

      return (
        <section class="af-bank-settlement-panel" data-af-settlement-panel>
          <header>
            <h2>Зачёт списания по заявке</h2>
          </header>

          {!props.allowSettlementMatching && (
            <p role="status" data-af-settlement-rollback>
              {SETTLE_ROLLBACK_NOTICE}
            </p>
          )}

          {movement && (
            <div data-af-settlement-movement={movement.txId}>
              <p data-af-settlement-debit-amount>
                Списание (неизменяемо): {formatMoneyDto(movement.amount)} · статус {movement.status} · v{movement.version}
              </p>
              {movement.hasServiceBasis && movement.serviceBasisRef && (
                <div data-af-settlement-service-basis={movement.serviceBasisRef}>
                  <span>Отдельный факт услуги вне будущих выплат ({movement.serviceBasisRef})</span>{' '}
                  {props.onOpenServiceBasis && (
                    <button
                      type="button"
                      data-af-open-service-basis
                      onClick={() => props.onOpenServiceBasis?.(movement.serviceBasisRef!)}
                    >
                      Открыть основание услуги
                    </button>
                  )}
                </div>
              )}
            </div>
          )}

          {request && (
            <div data-af-settlement-request={request.requestId}>
              <p data-af-settlement-request-summary>
                Заявка {request.requestId}: сумма {formatMoneyDto(request.amount)} · оплачено{' '}
                {formatMoneyDto(attempt?.outcome?.paid ?? request.paid)} · остаток заявки{' '}
                {formatMoneyDto(
                  attempt?.outcome?.outstanding ?? {
                    minor: (BigInt(request.amount.minor) - BigInt(request.paid.minor)).toString() as typeof request.amount.minor,
                    currency: request.amount.currency,
                  },
                )}
              </p>
              <p data-af-settlement-dual-reserve>
                Резерв заявки: {formatMoneyDto(attempt?.outcome?.requestReserved ?? request.requestReserved)} ·
                резерв исполнения: {formatMoneyDto(attempt?.outcome?.executionReserved ?? request.executionReserved)} ·
                использовано: {formatMoneyDto(attempt?.outcome?.executed ?? request.executed)}
              </p>
              {attempt?.calendarProjection && (
                <div data-af-settlement-calendar>
                  <span>
                    Календарь {attempt.calendarProjection.plannedDay}: остаток{' '}
                    {attempt.calendarProjection.outstandingMinor} {attempt.calendarProjection.currency} (отток{' '}
                    {attempt.calendarProjection.cashOutflowMinor})
                  </span>{' '}
                  {props.onOpenCalendar && (
                    <button
                      type="button"
                      data-af-open-calendar
                      onClick={() =>
                        props.onOpenCalendar?.(
                          attempt.calendarProjection!.requestId,
                          attempt.calendarProjection!.plannedDay,
                        )
                      }
                    >
                      Открыть в календаре
                    </button>
                  )}
                </div>
              )}
            </div>
          )}

          {canShowMatch && movement && request && (
            <button
              type="button"
              data-af-match-request
              onClick={() => props.onMatchWithRequest?.(movement, request)}
            >
              Сопоставить с заявкой
            </button>
          )}

          {attempt?.status === 'confirmed' && (
            <p role="status" data-af-settlement-confirmed>
              Зачёт подтверждён ({attempt.outcome?.statementRef ?? attempt.txId}).
            </p>
          )}

          {attempt?.status === 'replayed' && (
            <p role="status" data-af-settlement-replayed>
              Повтор ключа: дополнительное потребление 0.
            </p>
          )}

          {attempt?.status === 'unknown_outcome' && (
            <div role="alert" data-af-settlement-unknown>
              <p>{attempt.errorMessage}</p>
              <p data-af-settlement-intent-key={attempt.idempotencyKey}>Ключ операции: {attempt.idempotencyKey}</p>
              {props.onRecoverByIntent && (
                <button
                  type="button"
                  data-af-settlement-recover
                  onClick={() => props.onRecoverByIntent?.(attempt.txId, attempt.idempotencyKey)}
                >
                  Найти распределение по ключу
                </button>
              )}
            </div>
          )}

          {attempt?.errorMessage &&
            attempt.status !== 'unknown_outcome' &&
            attempt.status !== 'confirmed' &&
            attempt.status !== 'replayed' && (
              <p role="alert" data-af-settlement-error={attempt.status}>
                {attempt.errorMessage}
                {attempt.lastConfirmedVersion !== null
                  ? ` (подтверждённая версия: v${attempt.lastConfirmedVersion})`
                  : ''}
              </p>
            )}

          {attempt?.conflict && (
            <section role="alert" data-af-settlement-conflict>
              <h3>Конфликт версий по {attempt.conflict.txId}</h3>
              {attempt.conflict.periodClosed && (
                <p data-af-settlement-period-closed>Закрытый период не переписывается.</p>
              )}
              <ul>
                {conflictDiff.map(diff => (
                  <li
                    key={diff.field}
                    data-af-settlement-conflict-field={diff.field}
                    data-af-settlement-immutable={diff.immutable ? 'true' : undefined}
                  >
                    {diff.field}: подтверждено «{diff.confirmed}» vs предложение «{diff.proposed}»
                  </li>
                ))}
              </ul>
            </section>
          )}

          {attempt?.unsavedProposal && attempt.status !== 'confirmed' && attempt.status !== 'replayed' && (
            <p data-af-settlement-proposal>
              Несохранённое предложение: статья «{attempt.unsavedProposal.category}», заявка «
              {attempt.unsavedProposal.matchTarget}»
            </p>
          )}
        </section>
      );
    };
  },
});
