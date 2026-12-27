import { defineComponent, nextTick, watch, type PropType } from 'vue';
import {
  formatHoldingMoney,
  reasonLabelRu,
  type HoldingConsolidationController,
  type HoldingDetailRow,
  type HoldingPairSummary,
} from './holdingConsolidation';

const PAGE_SIZES = [25, 50, 100, 200] as const;

function rowAmountText(row: HoldingDetailRow): string {
  if (row.amount) return formatHoldingMoney(row.amount);
  if (row.mgmtNetMinor !== undefined && row.currency) {
    return formatHoldingMoney({
      minor: row.mgmtNetMinor as NonNullable<HoldingDetailRow['amount']>['minor'],
      currency: row.currency,
    });
  }
  return '—';
}

function escapeAttr(val: string): string {
  if (typeof CSS !== 'undefined' && typeof CSS.escape === 'function') {
    return CSS.escape(val);
  }
  return val.replace(/["\\]/g, '\\$&');
}

export const AfHoldingConsolidationPanel = defineComponent({
  name: 'AfHoldingConsolidationPanel',
  props: {
    controller: {
      type: Object as PropType<HoldingConsolidationController>,
      required: true,
    },
    allowedDirections: {
      type: Array as PropType<readonly string[]>,
      default: () => ['*'],
    },
    title: {
      type: String,
      default: 'Группа компаний',
    },
  },
  setup(props) {
    const focusLine = async (lineId: string) => {
      if (!lineId) return;
      await nextTick();
      const el = document.querySelector<HTMLElement>(`[data-af-holding-line="${escapeAttr(lineId)}"]`);
      el?.focus();
    };

    watch(
      () => [props.controller.viewState.value.kind, props.controller.activeLineId.value] as const,
      ([kind, lineId]) => {
        if (kind === 'loaded' && lineId) {
          void focusLine(lineId);
        }
      },
    );

    return () => {
      const ctrl = props.controller;
      const state = ctrl.viewState.value;

      const controls = (
        <header class="af-holding-header" data-af-holding-controls>
          <h2>{props.title}</h2>
          <div class="af-holding-filters">
            <label>
              Период
              <input
                type="text"
                data-af-holding-period
                value={ctrl.period.value}
                onInput={(e) => {
                  ctrl.period.value = (e.target as HTMLInputElement).value;
                }}
              />
            </label>
            <label>
              Направление
              <select
                data-af-holding-direction
                value={ctrl.direction.value}
                onChange={(e) => {
                  ctrl.direction.value = (e.target as HTMLSelectElement).value;
                }}
              >
                <option value="">Все разрешённые</option>
                {props.allowedDirections
                  .filter((d) => d !== '*')
                  .map((d) => (
                    <option key={d} value={d}>
                      {d}
                    </option>
                  ))}
              </select>
            </label>
            <label>
              Размер страницы
              <select
                data-af-holding-page-size
                value={String(ctrl.pageSize.value)}
                onChange={(e) => {
                  ctrl.pageSize.value = Number.parseInt((e.target as HTMLSelectElement).value, 10);
                  void ctrl.openComposition();
                }}
              >
                {PAGE_SIZES.map((sz) => (
                  <option key={sz} value={String(sz)}>
                    {sz}
                  </option>
                ))}
              </select>
            </label>
            <button
              type="button"
              data-af-holding-open
              onClick={() => void ctrl.openComposition()}
            >
              Показать состав
            </button>
            <button
              type="button"
              data-af-holding-new-snapshot
              onClick={() => void ctrl.refreshNewSnapshot()}
            >
              Новый снимок
            </button>
          </div>
        </header>
      );

      if (state.kind === 'idle') {
        return (
          <section class="af-holding-panel" data-af-holding-panel data-af-holding-state="idle">
            {controls}
            <p data-af-holding-empty-prompt>
              Проверить состав группы: нажмите «Показать состав», чтобы загрузить согласованный снимок группы.
            </p>
          </section>
        );
      }

      if (state.kind === 'loading') {
        return (
          <section
            class="af-holding-panel"
            data-af-holding-panel
            data-af-holding-state="loading"
            role="status"
          >
            {controls}
            <p>Загружаем снимок за {state.period} (попытка {state.attemptKey})…</p>
          </section>
        );
      }

      if (state.kind === 'session_expired') {
        return (
          <section
            class="af-holding-panel"
            data-af-holding-panel
            data-af-holding-state="session_expired"
            role="alert"
          >
            {controls}
            <p data-af-holding-session-expired>{state.message}</p>
            <p>Попытка: {state.attemptKey}</p>
          </section>
        );
      }

      if (state.kind === 'error') {
        const p = state.problem;
        return (
          <section
            class="af-holding-panel"
            data-af-holding-panel
            data-af-holding-state="error"
            data-af-holding-error-code={p.code}
            role="alert"
          >
            {controls}
            <p data-af-holding-error-message>
              [{p.status}] {p.message}
            </p>
            <p data-af-holding-attempt>Попытка: {state.attemptKey}</p>
            {ctrl.lastConfirmedVersion.value ? (
              <p data-af-holding-last-confirmed>
                Последняя подтверждённая версия: {ctrl.lastConfirmedVersion.value}
              </p>
            ) : null}
            {p.hint ? <p data-af-holding-hint>{p.hint}</p> : null}
            {p.supportedServerEntry ? (
              <p data-af-holding-supported-entry>
                Поддерживаемый вход: {p.supportedServerEntry}
              </p>
            ) : null}
          </section>
        );
      }

      const env = state.envelope;
      const scope = env.scope;
      const currencyEntries = Object.entries(env.currencies);
      const pairEntries: readonly [string, HoldingPairSummary][] = Object.entries(env.pairs ?? {});
      const selectedPair = ctrl.activePairId.value
        ? env.pairs?.[ctrl.activePairId.value]
        : undefined;

      return (
        <section
          class="af-holding-panel"
          data-af-holding-panel
          data-af-holding-state="loaded"
          data-af-holding-complete={String(scope.complete)}
          data-af-holding-empty-kind={scope.emptyKind}
        >
          {controls}

          <div class="af-holding-meta" data-af-holding-meta>
            <span data-af-holding-as-of-date>
              Дата среза: {scope.asOfDate ?? env.asOfDate ?? scope.snapshotDate ?? env.snapshotDate ?? '—'}
            </span>
            <span data-af-holding-period-value>Период: {env.postingPeriod}</span>
            <span data-af-holding-active-direction>
              Направление: {scope.directionIds && scope.directionIds.length > 0
                ? scope.directionIds.join(', ')
                : ctrl.direction.value || 'Все разрешённые'}
            </span>
            <span>Снимок: {scope.snapshotId ?? '—'}</span>
            <span>Попытка: {env.attemptKey}</span>
            {env.lastConfirmedVersion ? (
              <span data-af-holding-last-confirmed>
                Подтверждённая версия: {env.lastConfirmedVersion}
              </span>
            ) : null}
            {scope.restrictedScope ? (
              <strong data-af-holding-restricted>Доступный состав ограничен</strong>
            ) : null}
            <span>Игнорировано подытогов: {env.ignoredSubtotalCount}</span>
            <span>Дедуплицировано пар: {env.deduplicatedPairCount}</span>
          </div>

          {!scope.complete && scope.reason ? (
            <div class="af-holding-warning" data-af-holding-incomplete role="alert">
              <p>{reasonLabelRu(scope.reason)}</p>
              {env.hint ? <p data-af-holding-hint>{env.hint}</p> : null}
            </div>
          ) : null}

          {env.includedCompanies && env.includedCompanies.length > 0 ? (
            <div data-af-holding-included>
              <h3>Компании в периметре</h3>
              <ul>
                {env.includedCompanies.map((c) => (
                  <li key={c.orgId} data-af-holding-company={c.orgId}>
                    {c.title}
                  </li>
                ))}
              </ul>
            </div>
          ) : null}

          {env.explainedExclusions.length > 0 ? (
            <div data-af-holding-exclusions>
              <h3>Исключения из периметра</h3>
              <ul>
                {env.explainedExclusions.map((ex) => (
                  <li key={ex.orgId} data-af-holding-exclusion={ex.orgId}>
                    {ex.orgId} — {ex.reason} ({ex.basis})
                  </li>
                ))}
              </ul>
            </div>
          ) : null}

          {scope.emptyKind === 'forbidden' ? (
            <p data-af-holding-forbidden role="alert">
              Доступ к составу запрещён. Подтверждённая пустота не подразумевается.
            </p>
          ) : scope.emptyKind === 'confirmed_empty' ? (
            <p data-af-holding-confirmed-empty>
              Подтверждённо пустая группа за {env.postingPeriod} (валюта не подставлена). Проверить состав группы.
            </p>
          ) : currencyEntries.length === 0 ? (
            <p data-af-holding-no-currency role="status">
              Валютные итоги не переданы (валюта не подставлена).
            </p>
          ) : null}

          <div class="af-holding-currencies" data-af-holding-currencies>
            {currencyEntries.map(([code, rec]) => (
              <article
                key={code}
                class="af-holding-currency-card"
                data-af-holding-currency={code}
                data-af-holding-currency-complete={String(rec.complete)}
              >
                <h3>{code}</h3>
                <p>До исключения: {formatHoldingMoney(rec.preElimTotal)}</p>
                <p>Исключение оборота: {formatHoldingMoney(rec.elimTotal)}</p>
                <p data-af-holding-currency-total={code}>
                  Итого по валюте: {formatHoldingMoney(rec.consolidatedTotal)}
                </p>
                {!rec.complete && rec.incompleteReason ? (
                  <p data-af-holding-currency-reason={code}>
                    {reasonLabelRu(rec.incompleteReason)}
                  </p>
                ) : null}
              </article>
            ))}
          </div>

          {pairEntries.length > 0 ? (
            <div data-af-holding-pairs>
              <h3>Пары исключения оборота</h3>
              <ul>
                {pairEntries.map(([id, p]) => (
                  <li key={id}>
                    <button
                      type="button"
                      data-af-holding-pair-open={id}
                      onClick={() => ctrl.openPair(id)}
                    >
                      {id}: {formatHoldingMoney(p.adjustment)} ({p.status})
                    </button>
                  </li>
                ))}
              </ul>
            </div>
          ) : null}

          {selectedPair ? (
            <aside data-af-holding-pair-detail={selectedPair.pairId}>
              <h4>Пара {selectedPair.pairId}</h4>
              <p>Сумма исключения: {formatHoldingMoney(selectedPair.adjustment)}</p>
              {selectedPair.sourceBookmarks.map((bm) => (
                <button
                  key={bm.lineId}
                  type="button"
                  data-af-holding-return-line={bm.lineId}
                  onClick={() => ctrl.returnToLine(bm.lineId)}
                >
                  Вернуться к строке {bm.position} ({bm.lineId})
                </button>
              ))}
              <button
                type="button"
                data-af-holding-pair-close
                onClick={() => {
                  ctrl.activePairId.value = '';
                }}
              >
                Закрыть пару
              </button>
            </aside>
          ) : null}

          <table data-af-holding-rows>
            <thead>
              <tr>
                <th>Строка</th>
                <th>Дата</th>
                <th>Направление</th>
                <th>Сумма</th>
              </tr>
            </thead>
            <tbody>
              {env.rows.map((row) => (
                <tr
                  key={row.lineId}
                  tabindex={-1}
                  data-af-holding-line={row.lineId}
                  data-af-holding-line-active={String(ctrl.activeLineId.value === row.lineId)}
                >
                  <td>{row.lineId}</td>
                  <td>{row.occurredOn ?? '—'}</td>
                  <td>{row.directionId ?? '—'}</td>
                  <td>{rowAmountText(row)}</td>
                </tr>
              ))}
            </tbody>
          </table>

          {scope.cursor && scope.cursorValid ? (
            <button
              type="button"
              data-af-holding-next-page
              onClick={() =>
                void ctrl.openComposition({
                  cursor: scope.cursor ?? undefined,
                  snapshotId: scope.snapshotId ?? undefined,
                })
              }
            >
              Следующая страница
            </button>
          ) : null}
        </section>
      );
    };
  },
});
