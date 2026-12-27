import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {safeOpaqueRef} from './accessGuard';

export const CFO_MGMT_PNL_SCREEN_ID = 'aifina.cfo.mgmt_pnl';
export const CFO_OPEN_ARTICLE_ACTION_ID = 'open_article';

export const CFO_MGMT_PNL_UNCONFIGURED_MESSAGE =
  'Источник управленческих доходов и расходов не подключён (граница поставки: HTTP-маршрут cfo/mgmt_pnl с фильтром направления до агрегации отсутствует в sectionEndpoints persona.rs). Действие «Раскрыть статью» закрыто без подстановки владельца или тестовых данных.';
export const CFO_MGMT_PNL_FORBIDDEN_MESSAGE =
  'Доступ к управленческому отчёту закрыт или отозван (требуется report.mgmt.read и допуск к направлению).';
export const CFO_MGMT_PNL_DIRECTION_DENIED_MESSAGE =
  'Доступ к выбранному направлению запрещён. Поля соседнего направления и общие итоги скрыты.';
export const CFO_MGMT_PNL_BASIS_DENIED_MESSAGE =
  'Доступ к основанию статьи запрещён. Поля закрытого документа скрыты.';
export const CFO_MGMT_PNL_EXPORT_DENIED_MESSAGE =
  'Прежняя выгрузка недоступна после сужения доступа до одного направления.';
export const CFO_MGMT_PNL_REVOKED_MESSAGE =
  'Права доступа изменились. Прежние статьи и выгрузка закрыты; выполните повторный вход.';
export const CFO_MGMT_PNL_ROUTE_REVOKED_MESSAGE =
  'Назначение «Доходы и расходы» отключено для текущей роли. Выполнен возврат на разрешённый раздел без прежних полей.';
export const CFO_MGMT_PNL_EMPTY_SELECT_LABEL = 'Сменить период';
export const CFO_MGMT_PNL_EMPTY_NO_ACCESS_MESSAGE =
  'Нет доступных статей. Шаг «Сменить период» закрыт без права report.mgmt.read.';
export const CFO_MGMT_PNL_INCOMPLETE_NOTE =
  'Показана неполная выборка (последняя страница ещё не загружена). Вывод об итогах запрещён.';
export const CFO_MGMT_PNL_MISSING_TARGET_MESSAGE =
  'Запрошенная статья не найдена в разрешённом направлении и периоде. Соседняя статья не подставляется.';
export const CFO_MGMT_PNL_READONLY_NOTE =
  'Финансовый директор: управленческий результат по направлениям (report.mgmt.read и фильтр направления до агрегации).';

const INT_STR_RE = /^(?:0|-?[1-9][0-9]{0,24})$/;
const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,80}$/;
const SAFE_SECTION_RE = /^[a-z0-9_]{1,48}$/;
const SAFE_PERIOD_RE = /^\d{4}-\d{2}$/;

export type CfoMgmtPnlStatus =
  | 'idle'
  | 'unconfigured'
  | 'loading'
  | 'loading_more'
  | 'ok'
  | 'empty'
  | 'forbidden'
  | 'error';

export type CfoMgmtPnlPanelMode = 'none' | 'detail';

export type CfoMgmtPnlArticleRow = {
  readonly articleId: string;
  readonly orgId: string;
  readonly period: string;
  readonly directionId: string;
  readonly directionLabel: string;
  readonly title: string;
  /** Amount in minor units (kopeks, decimal string). */
  readonly amountRubMinor: string;
  /** Share of direction revenue in basis points (e.g. '1000' = 10%). */
  readonly shareBps: string;
  readonly basisAllowed?: boolean;
  readonly basisSummary?: string;
  readonly responsible?: string;
};

export type CfoMgmtPnlListRequest = {
  readonly orgId: string;
  readonly period: string;
  readonly directionId?: string;
  readonly cursor?: string;
  readonly limit?: number;
};

export type CfoMgmtPnlResponse = {
  readonly orgId: string;
  readonly period: string;
  readonly canReadMgmt: boolean;
  readonly restrictedScope: boolean;
  readonly allowedDirectionIds: readonly string[];
  readonly complete: boolean;
  readonly items: readonly CfoMgmtPnlArticleRow[];
  readonly revenueRubMinor?: string | null;
  readonly grandTotalRubMinor?: string | null;
  readonly exportRef?: string | null;
  readonly permissionsVersion?: string;
  readonly snapshotLabel?: string;
  readonly nextCursor?: string | null;
  readonly responsible?: string;
};

export type CfoMgmtPnlOpenArticleRequest = {
  readonly orgId: string;
  readonly period: string;
  readonly directionId: string;
  readonly articleId: string;
};

export type CfoMgmtPnlExportRequest = {
  readonly orgId: string;
  readonly exportRef: string;
};

export function isValidPnlPeriod(raw: string): boolean {
  return SAFE_PERIOD_RE.test(raw.trim());
}

export function formatRubFromMinorRu(raw: string | undefined | null): string {
  const trimmed = (raw ?? '').trim();
  if (!INT_STR_RE.test(trimmed)) return '—';
  const val = BigInt(trimmed);
  const neg = val < 0n;
  const abs = neg ? -val : val;
  const rub = abs / 100n;
  const kop = abs % 100n;
  const sign = neg ? '−' : '';
  if (kop === 0n) return `${sign}${rub.toString()} ₽`;
  return `${sign}${rub.toString()},${kop.toString().padStart(2, '0')} ₽`;
}

export function formatBpsPercentRu(bpsRaw: string | undefined | null): string {
  const t = (bpsRaw ?? '').trim();
  if (!INT_STR_RE.test(t)) return '—';
  const bps = BigInt(t);
  const neg = bps < 0n;
  const abs = neg ? -bps : bps;
  const whole = abs / 100n;
  const frac = abs % 100n;
  const sign = neg ? '−' : '';
  if (frac === 0n) return `${sign}${whole.toString()}%`;
  return `${sign}${whole.toString()}.${frac.toString().padStart(2, '0')}%`;
}

export function filterAllowedPnlArticles(
  items: readonly CfoMgmtPnlArticleRow[],
  allowedDirectionIds: readonly string[],
  selectedDirectionId: string,
): CfoMgmtPnlArticleRow[] {
  const allowed = new Set(allowedDirectionIds);
  const wantDir = selectedDirectionId.trim();
  return items.filter(row => {
    if (allowed.size > 0 && !allowed.has(row.directionId)) return false;
    if (wantDir && row.directionId !== wantDir) return false;
    return true;
  });
}

export function mergePnlArticles(
  existing: readonly CfoMgmtPnlArticleRow[],
  incoming: readonly CfoMgmtPnlArticleRow[],
): CfoMgmtPnlArticleRow[] {
  const byId = new Map<string, CfoMgmtPnlArticleRow>();
  for (const item of existing) byId.set(item.articleId, item);
  for (const item of incoming) byId.set(item.articleId, item);
  return [...byId.values()];
}

export function readCfoMgmtPnlRoute(
  search = typeof window !== 'undefined' ? window.location.search : '',
): {
  readonly section: string;
  readonly period: string;
  readonly directionId: string;
  readonly articleId: string;
} {
  const params = new URLSearchParams(search);
  const rawSection = (params.get('section') ?? '').trim();
  const rawPeriod = (params.get('pnlPeriod') ?? '').trim();
  const rawDir = (params.get('pnlDir') ?? '').trim();
  const rawArt = (params.get('pnlArticle') ?? '').trim();
  return {
    section: SAFE_SECTION_RE.test(rawSection) ? rawSection : '',
    period: SAFE_PERIOD_RE.test(rawPeriod) ? rawPeriod : '',
    directionId: SAFE_ID_RE.test(rawDir) ? rawDir : '',
    articleId: SAFE_ID_RE.test(rawArt) ? rawArt : '',
  };
}

export function writeCfoMgmtPnlRoute(
  next: {
    readonly section?: string;
    readonly period?: string;
    readonly directionId?: string;
    readonly articleId?: string;
  },
  mode: 'push' | 'replace' = 'replace',
): void {
  if (typeof window === 'undefined') return;
  const url = new URL(window.location.href);
  let changed = false;
  const pairs: readonly [keyof typeof next, string, RegExp][] = [
    ['section', 'section', SAFE_SECTION_RE],
    ['period', 'pnlPeriod', SAFE_PERIOD_RE],
    ['directionId', 'pnlDir', SAFE_ID_RE],
    ['articleId', 'pnlArticle', SAFE_ID_RE],
  ];
  for (const [key, param, validator] of pairs) {
    if (!(key in next)) continue;
    const raw = next[key] ?? '';
    const val = raw && validator.test(raw) ? raw : '';
    const prev = url.searchParams.get(param) ?? '';
    if (val !== prev) {
      if (val) url.searchParams.set(param, val);
      else url.searchParams.delete(param);
      changed = true;
    }
  }
  if (!changed) return;
  const target = `${url.pathname}${url.search}${url.hash}`;
  if (mode === 'push') {
    window.history.pushState(
      {
        afPnlSection: next.section ?? '',
        afPnlPeriod: next.period ?? '',
        afPnlDir: next.directionId ?? '',
        afPnlArticle: next.articleId ?? '',
      },
      '',
      target,
    );
  } else {
    window.history.replaceState(window.history.state, '', target);
  }
}

export const CfoMgmtPnlPanel = defineComponent({
  name: 'CfoMgmtPnlPanel',
  props: {
    status: {type: String as PropType<CfoMgmtPnlStatus>, required: true},
    period: {type: String, required: true},
    selectedDirectionId: {type: String, required: true},
    allowedDirectionIds: {
      type: Array as PropType<readonly string[]>,
      required: true,
    },
    restrictedScope: {type: Boolean, required: true},
    canReadMgmt: {type: Boolean, required: true},
    revenueRubMinor: {type: String as PropType<string | null>, default: null},
    grandTotalRubMinor: {type: String as PropType<string | null>, default: null},
    exportRef: {type: String as PropType<string | null>, default: null},
    exportStatusMessage: {type: String, default: ''},
    items: {
      type: Array as PropType<readonly CfoMgmtPnlArticleRow[]>,
      required: true,
    },
    selectedArticle: {
      type: Object as PropType<CfoMgmtPnlArticleRow | null>,
      default: null,
    },
    panelMode: {type: String as PropType<CfoMgmtPnlPanelMode>, required: true},
    responsible: {type: String, required: true},
    complete: {type: Boolean, required: true},
    nextCursor: {type: String as PropType<string | null>, default: null},
    snapshotLabel: {type: String, required: true},
    error: {type: String, required: true},
    supportRef: {type: String, required: true},
    notice: {type: String, required: true},
    focusTarget: {type: String, required: true},
    onSelectPeriodAndDirection: {
      type: Function as PropType<(period: string, directionId: string) => void>,
      required: true,
    },
    onResetFilterAndReload: {type: Function as PropType<() => void>, required: true},
    onOpenArticle: {type: Function as PropType<(articleId: string) => void>, required: true},
    onCloseDetail: {type: Function as PropType<() => void>, required: true},
    onRequestExport: {type: Function as PropType<() => void>, required: true},
    onSelectEmptyStep: {type: Function as PropType<() => void>, required: true},
    onLoadMore: {type: Function as PropType<() => void>, required: true},
    onReload: {type: Function as PropType<() => void>, required: true},
    onOpenHelp: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const headingEl = ref<HTMLElement | null>(null);
    const openActionBtnEl = ref<HTMLButtonElement | null>(null);
    const detailCloseEl = ref<HTMLButtonElement | null>(null);
    const periodInputEl = ref<HTMLInputElement | null>(null);
    const rowButtons = new Map<string, HTMLButtonElement>();

    watch(
      () => props.focusTarget,
      target => {
        if (!target) return;
        void nextTick(() => {
          if (target === 'heading') headingEl.value?.focus();
          else if (target === 'open_article') openActionBtnEl.value?.focus();
          else if (target === 'detail_close') detailCloseEl.value?.focus();
          else if (target === 'period_picker') periodInputEl.value?.focus();
          else if (target.startsWith('row:')) {
            rowButtons.get(target.slice('row:'.length))?.focus();
          }
        });
      },
      {immediate: true},
    );

    const setRowButton = (articleId: string, el: unknown) => {
      if (el instanceof HTMLButtonElement) rowButtons.set(articleId, el);
      else rowButtons.delete(articleId);
    };

    const canRunRead = () =>
      props.status !== 'unconfigured' &&
      props.status !== 'forbidden' &&
      props.canReadMgmt;

    return () => {
      const errRef = safeOpaqueRef(props.supportRef);
      const visibleItems = filterAllowedPnlArticles(
        props.items,
        props.allowedDirectionIds,
        props.selectedDirectionId,
      );
      const firstVisible = visibleItems[0] ?? null;

      const children = [
        h('header', {class: 'cfo-mgmt-pnl-head'}, [
          h(
            'h2',
            {ref: headingEl, 'data-af-pnl-heading': 'true', tabindex: '-1'},
            'Доходы и расходы',
          ),
          h('div', {class: 'cfo-mgmt-pnl-actions'}, [
            h(
              'button',
              {
                ref: openActionBtnEl,
                type: 'button',
                'data-af-pnl-open-action': 'true',
                'data-af-action-id': CFO_OPEN_ARTICLE_ACTION_ID,
                disabled: !canRunRead() || !firstVisible,
                onClick: () => {
                  if (firstVisible) props.onOpenArticle(firstVisible.articleId);
                },
              },
              'Раскрыть статью',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-pnl-reset-filter': 'true',
                disabled: props.status === 'unconfigured',
                onClick: () => props.onResetFilterAndReload(),
              },
              'Сбросить фильтр',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-pnl-reload': 'true',
                disabled:
                  props.status === 'loading' ||
                  props.status === 'loading_more' ||
                  props.status === 'unconfigured',
                onClick: () => props.onReload(),
              },
              'Обновить',
            ),
            h(
              'button',
              {
                type: 'button',
                'data-af-pnl-help': 'true',
                onClick: () => props.onOpenHelp(),
              },
              'Помощь',
            ),
          ]),
        ]),
        h('p', {'data-af-pnl-readonly-note': 'true'}, CFO_MGMT_PNL_READONLY_NOTE),
        h('div', {'data-af-pnl-admissions': 'true'}, [
          h(
            'span',
            {'data-af-pnl-perm-mgmt': props.canReadMgmt ? 'true' : 'false'},
            `report.mgmt.read: ${props.canReadMgmt ? 'разрешено' : 'закрыто'}`,
          ),
          h(
            'span',
            {'data-af-pnl-scope-mode': props.restrictedScope ? 'restricted' : 'full'},
            props.restrictedScope ? 'Периметр: ограниченный' : 'Периметр: полный',
          ),
          props.snapshotLabel
            ? h('span', {'data-af-pnl-snapshot': 'true'}, `Срез: ${props.snapshotLabel}`)
            : null,
        ]),
      ];

      if (props.status === 'unconfigured') {
        children.push(
          h('div', {role: 'status', 'data-af-pnl-unconfigured': 'true'}, CFO_MGMT_PNL_UNCONFIGURED_MESSAGE),
        );
      }

      if (props.notice) {
        children.push(h('p', {role: 'status', 'data-af-pnl-notice': 'true'}, props.notice));
      }

      if (props.exportStatusMessage) {
        children.push(
          h('p', {role: 'alert', 'data-af-pnl-export-status': 'true'}, props.exportStatusMessage),
        );
      }

      if (props.status === 'forbidden') {
        children.push(
          h('div', {role: 'alert', 'data-af-pnl-forbidden': 'true'}, [
            h('p', props.error || CFO_MGMT_PNL_FORBIDDEN_MESSAGE),
            props.responsible
              ? h('p', {'data-af-pnl-responsible': 'true'}, `Ответственный: ${props.responsible}`)
              : null,
            errRef ? h('p', {'data-af-pnl-support-ref': errRef}, `Код обращения: ${errRef}`) : null,
          ]),
        );
      } else if (props.status === 'error') {
        children.push(
          h('div', {role: 'alert', 'data-af-pnl-error': 'true'}, [
            h('p', props.error || 'Не удалось загрузить управленческий отчёт.'),
            errRef ? h('p', {'data-af-pnl-support-ref': errRef}, `Код обращения: ${errRef}`) : null,
          ]),
        );
      }

      if (props.status !== 'unconfigured' && props.status !== 'forbidden') {
        children.push(
          h('div', {'data-af-pnl-filter-bar': 'true'}, [
            h('label', {for: 'af-pnl-period-input'}, 'Период: '),
            h('input', {
              ref: periodInputEl,
              id: 'af-pnl-period-input',
              type: 'text',
              'data-af-pnl-period-input': 'true',
              value: props.period,
              onChange: (ev: Event) => {
                const nextPeriod = (ev.target as HTMLInputElement).value.trim();
                if (isValidPnlPeriod(nextPeriod)) {
                  props.onSelectPeriodAndDirection(nextPeriod, props.selectedDirectionId);
                }
              },
            }),
            h('label', {for: 'af-pnl-dir-select'}, ' Направление: '),
            h(
              'select',
              {
                id: 'af-pnl-dir-select',
                'data-af-pnl-dir-filter': 'true',
                value: props.selectedDirectionId,
                onChange: (ev: Event) => {
                  const nextDir = (ev.target as HTMLSelectElement).value;
                  props.onSelectPeriodAndDirection(props.period, nextDir);
                },
              },
              [
                h('option', {value: ''}, 'Разрешённые направления'),
                ...props.allowedDirectionIds.map(dirId =>
                  h('option', {key: dirId, value: dirId}, dirId),
                ),
              ],
            ),
            props.exportRef && !props.restrictedScope
              ? h(
                  'button',
                  {
                    type: 'button',
                    'data-af-pnl-export-btn': 'true',
                    onClick: () => props.onRequestExport(),
                  },
                  'Скачать выгрузку',
                )
              : null,
          ]),
        );

        // Totals and revenue are strictly suppressed in restricted scope (Z193).
        if (!props.restrictedScope && props.complete) {
          children.push(
            h('div', {'data-af-pnl-totals': 'true'}, [
              props.revenueRubMinor
                ? h(
                    'span',
                    {'data-af-pnl-revenue': props.revenueRubMinor},
                    `Доход: ${formatRubFromMinorRu(props.revenueRubMinor)}`,
                  )
                : null,
              props.grandTotalRubMinor
                ? h(
                    'span',
                    {'data-af-pnl-grand-total': props.grandTotalRubMinor},
                    ` · Общий итог: ${formatRubFromMinorRu(props.grandTotalRubMinor)}`,
                  )
                : null,
            ]),
          );
        }

        if (!props.complete && props.status !== 'loading') {
          children.push(
            h('p', {role: 'status', 'data-af-pnl-incomplete': 'true'}, CFO_MGMT_PNL_INCOMPLETE_NOTE),
          );
        }

        if (props.status === 'loading') {
          children.push(h('p', {role: 'status', 'data-af-pnl-loading': 'true'}, 'Загрузка статей...'));
        } else if (visibleItems.length === 0) {
          if (props.complete && (props.status === 'empty' || props.items.length > 0)) {
            children.push(
              h('div', {'data-af-pnl-empty': 'true'}, [
                h(
                  'p',
                  props.canReadMgmt
                    ? 'За выбранный период статей в разрешённом направлении не найдено.'
                    : CFO_MGMT_PNL_EMPTY_NO_ACCESS_MESSAGE,
                ),
                props.canReadMgmt
                  ? h(
                      'button',
                      {
                        type: 'button',
                        'data-af-pnl-empty-step': 'true',
                        onClick: () => props.onSelectEmptyStep(),
                      },
                      CFO_MGMT_PNL_EMPTY_SELECT_LABEL,
                    )
                  : null,
              ]),
            );
          }
        } else {
          children.push(
            h(
              'ul',
              {'data-af-pnl-list': 'true'},
              visibleItems.map(row => {
                const basisDenied = row.basisAllowed === false;
                return h('li', {key: row.articleId, 'data-af-pnl-row': row.articleId}, [
                  h('div', {'data-af-pnl-row-summary': row.articleId}, [
                    h('strong', `${row.title} · ${row.directionLabel}`),
                    ` · ${row.period}`,
                    ` · Сумма: ${formatRubFromMinorRu(row.amountRubMinor)}`,
                    ` · Доля: ${formatBpsPercentRu(row.shareBps)}`,
                    basisDenied
                      ? h(
                          'span',
                          {'data-af-pnl-row-basis-denied': row.articleId},
                          ` · ${CFO_MGMT_PNL_BASIS_DENIED_MESSAGE}`,
                        )
                      : null,
                  ]),
                  h(
                    'button',
                    {
                      ref: el => setRowButton(row.articleId, el),
                      type: 'button',
                      'data-af-pnl-open-row': row.articleId,
                      onClick: () => props.onOpenArticle(row.articleId),
                    },
                    'Раскрыть статью',
                  ),
                ]);
              }),
            ),
          );
        }

        if (!props.complete && props.nextCursor) {
          children.push(
            h(
              'button',
              {
                type: 'button',
                'data-af-pnl-load-more': 'true',
                disabled: props.status === 'loading_more',
                onClick: () => props.onLoadMore(),
              },
              props.status === 'loading_more' ? 'Загрузка...' : 'Показать ещё',
            ),
          );
        }
      }

      if (props.panelMode === 'detail' && props.selectedArticle) {
        const row = props.selectedArticle;
        const basisDenied = row.basisAllowed === false;
        children.push(
          h(
            'aside',
            {
              role: 'region',
              'aria-label': `Статья ${row.articleId}`,
              'data-af-pnl-detail': row.articleId,
            },
            [
              h('h3', `${row.title} (${row.directionLabel})`),
              h('p', {'data-af-pnl-detail-period': row.period}, `Период: ${row.period}`),
              h('p', {'data-af-pnl-detail-dir': row.directionId}, `Направление: ${row.directionLabel}`),
              h('p', {'data-af-pnl-detail-amount': row.amountRubMinor}, `Сумма: ${formatRubFromMinorRu(row.amountRubMinor)}`),
              h('p', {'data-af-pnl-detail-share': row.shareBps}, `Доля: ${formatBpsPercentRu(row.shareBps)}`),
              basisDenied
                ? h('div', {role: 'alert', 'data-af-pnl-detail-basis-denied': 'true'}, [
                    h('p', CFO_MGMT_PNL_BASIS_DENIED_MESSAGE),
                    row.responsible || props.responsible
                      ? h('p', `Ответственный: ${row.responsible || props.responsible}`)
                      : null,
                  ])
                : row.basisSummary
                  ? h('p', {'data-af-pnl-detail-basis': 'true'}, `Основание: ${row.basisSummary}`)
                  : null,
              h(
                'button',
                {
                  ref: detailCloseEl,
                  type: 'button',
                  'data-af-pnl-detail-close': 'true',
                  onClick: () => props.onCloseDetail(),
                },
                'Вернуться к списку',
              ),
            ],
          ),
        );
      }

      return h(
        'section',
        {
          class: 'cfo-mgmt-pnl-panel',
          'data-ui-element-id': 'mgmt_pnl',
          'data-af-screen-id': CFO_MGMT_PNL_SCREEN_ID,
        },
        children,
      );
    };
  },
});
