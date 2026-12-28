import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {
  MONTH_CLOSE_EMPTY_MESSAGE,
  MONTH_CLOSE_EXPORT_REVOKED_MESSAGE,
  MONTH_CLOSE_FORBIDDEN_MESSAGE,
  MONTH_CLOSE_MISSING_CANDIDATE_MESSAGE,
  MONTH_CLOSE_READONLY_NOTE,
  MONTH_CLOSE_SOURCE_UNAVAILABLE_EMPTY_MESSAGE,
  MONTH_CLOSE_UNCONFIGURED_MESSAGE,
  filterFindings,
  findingRowKey,
  formatMoneyDiffMinor,
  summarizeReadinessCounts,
  type McBookOption,
  type McCandidateItem,
  type McDrilldownDetail,
  type McDrilldownStatus,
  type McExportArtifact,
  type McExportStatus,
  type McFindingItem,
  type McReadinessSnapshot,
  type McReadinessStatus,
  type McSourceFilter,
} from './monthCloseReadiness';
import {formatMoneyMinor} from '../money/wireMoney';

const FILTER_LABELS: readonly (readonly [McSourceFilter, string])[] = [
  ['all', 'Все'],
  ['ledger', 'Книга (L1)'],
  ['copilot', 'Помощник (A1)'],
  ['unmapped', 'Без пары'],
];

function moneyText(v: {readonly minor: string; readonly currency: string} | undefined): string {
  return v ? formatMoneyMinor(v) : '—';
}

export const MonthCloseReadinessPanel = defineComponent({
  name: 'MonthCloseReadinessPanel',
  props: {
    status: {type: String as PropType<McReadinessStatus>, required: true},
    bookCode: {type: String, required: true},
    books: {type: Array as PropType<readonly McBookOption[]>, required: true},
    period: {type: String, required: true},
    sourceFilter: {type: String as PropType<McSourceFilter>, required: true},
    searchQuery: {type: String, required: true},
    snapshot: {type: Object as PropType<McReadinessSnapshot | null>, default: null},
    error: {type: String, default: ''},
    supportRef: {type: String, default: ''},
    notice: {type: String, default: ''},
    drilldownStatus: {type: String as PropType<McDrilldownStatus>, required: true},
    drilldown: {type: Object as PropType<McDrilldownDetail | null>, default: null},
    drilldownError: {type: String, default: ''},
    selectedCandidateId: {type: String, default: ''},
    focusFindingKey: {type: String, default: ''},
    scrollPosition: {type: Number, default: 0},
    exportStatus: {type: String as PropType<McExportStatus>, required: true},
    exportArtifact: {type: Object as PropType<McExportArtifact | null>, default: null},
    exportError: {type: String, default: ''},
    onSelectBook: {type: Function as PropType<(code: string) => void>, required: true},
    onSelectPeriod: {type: Function as PropType<(period: string) => void>, required: true},
    onCheckReadiness: {type: Function as PropType<() => void>, required: true},
    onFilterChange: {type: Function as PropType<(filter: McSourceFilter) => void>, required: true},
    onQueryChange: {type: Function as PropType<(q: string) => void>, required: true},
    onResetFilter: {type: Function as PropType<() => void>, required: true},
    onOpenFinding: {type: Function as PropType<(item: McFindingItem) => void>, required: true},
    onSelectCandidate: {type: Function as PropType<(candidate: McCandidateItem) => void>, required: true},
    onOpenPrimaryDoc: {type: Function as PropType<(docId: string) => void>, required: true},
    onCloseDrilldown: {type: Function as PropType<() => void>, required: true},
    onExport: {type: Function as PropType<(format: 'pdf' | 'xlsx') => void>, required: true},
    onOpenConsent: {type: Function as PropType<() => void>, default: undefined},
  },
  setup(props) {
    const rowButtons = new Map<string, HTMLButtonElement>();
    const listWrapRef = ref<HTMLElement | null>(null);
    const filterInputRef = ref<HTMLInputElement | null>(null);
    const periodInputRef = ref<HTMLInputElement | null>(null);

    const setRowRef = (key: string) => (el: unknown) => {
      if (el instanceof HTMLButtonElement) rowButtons.set(key, el);
      else rowButtons.delete(key);
    };

    watch(
      () => props.focusFindingKey,
      async key => {
        if (!key) return;
        await nextTick();
        const btn = rowButtons.get(key);
        if (btn) {
          btn.focus();
          if (listWrapRef.value && props.scrollPosition > 0) {
            listWrapRef.value.scrollTop = props.scrollPosition;
          }
        }
      },
      {flush: 'post'},
    );

    const renderFindingRow = (item: McFindingItem) => {
      const key = findingRowKey(item);
      const refV2 = item.findingRef;
      const diffText =
        item.value && item.expectedValue
          ? formatMoneyDiffMinor(item.value, item.expectedValue)
          : null;
      const badges: string[] = [];
      badges.push(item.severity === 'BLOCKING' ? 'Блокирует' : 'Предупреждение');
      if (item.unmappedLedgerBlocker) badges.push('Без пары в помощнике');
      if (!item.originConfirmed) badges.push('Только чтение (v1/неизвестно)');
      if (item.sliceTag) badges.push(`Срез ${item.sliceTag}`);

      return h(
        'article',
        {
          key,
          'data-af-mc-finding': key,
          'data-af-mc-source-code': refV2?.origin.sourceCode ?? item.ruleCode,
          'data-af-mc-display-code': item.displayCode,
          'data-af-mc-severity': item.severity,
          'data-af-mc-unmapped': item.unmappedLedgerBlocker ? 'true' : 'false',
          'data-af-mc-pos': item.listPosition !== undefined ? String(item.listPosition) : undefined,
          style:
            'padding:10px;border:1px solid currentColor;border-radius:.4rem;display:grid;gap:6px;min-width:0;overflow-wrap:anywhere',
        },
        [
          h('div', {style: 'display:flex;flex-wrap:wrap;gap:8px;align-items:baseline;justify-content:space-between'}, [
            h(
              'strong',
              {},
              refV2?.translation
                ? `${refV2.origin.sourceCode} → ${refV2.translation.displayCode} · ${item.objectRef}`
                : `${item.ruleCode} · ${item.objectRef}`,
            ),
            h('span', {'data-af-mc-badges': ''}, badges.join(' · ')),
          ]),
          h('p', {style: 'margin:0'}, item.message),
          h(
            'p',
            {style: 'margin:0;font-size:.9rem;opacity:.85'},
            `Источник: ${item.sourceLabel} · Исполнитель: ${item.ownerRole} · Количество: ${item.itemCount}` +
              (item.listPosition !== undefined && item.listLength !== undefined
                ? ` · Позиция ${item.listPosition} из ${item.listLength}`
                : ''),
          ),
          refV2
            ? h(
                'p',
                {style: 'margin:0;font-size:.82rem;opacity:.75', 'data-af-mc-provenance': ''},
                `Каталог: ${refV2.origin.catalog}@${refV2.origin.revision}` +
                  (refV2.translation
                    ? ` · Перевод: ${refV2.translation.translationVersion}`
                    : '') +
                  ` · Маршрут: ${refV2.actionRoute || '—'} · Ревизия проверки: ${refV2.origin.checkVersion}`,
              )
            : null,
          item.value || diffText
            ? h(
                'p',
                {style: 'margin:0;font-size:.9rem', 'data-af-mc-amount': ''},
                `Значение: ${moneyText(item.value)}` +
                  (item.expectedValue ? ` · Ожидалось: ${moneyText(item.expectedValue)}` : '') +
                  (diffText ? ` · Разница: ${diffText}` : ''),
              )
            : null,
          item.readonlyReason
            ? h('p', {style: 'margin:0;font-size:.85rem', role: 'note', 'data-af-mc-readonly-reason': ''}, item.readonlyReason)
            : null,
          item.decisionPrompt
            ? h('p', {style: 'margin:0;font-size:.85rem', 'data-af-mc-decision-prompt': ''}, item.decisionPrompt)
            : null,
          item.candidates.length > 1
            ? h(
                'span',
                {style: 'font-size:.85rem', 'data-af-mc-multiple-candidates': ''},
                `Несколько оснований (${item.candidates.length}): требуется ручной выбор.`,
              )
            : null,
          h('div', {style: 'display:flex;flex-wrap:wrap;gap:6px'}, [
            h(
              'button',
              {
                ref: setRowRef(key),
                type: 'button',
                'data-af-mc-finding-btn': key,
                onClick: () => props.onOpenFinding(item),
              },
              item.originConfirmed ? 'Открыть основание' : 'Просмотреть (только чтение)',
            ),
          ]),
        ],
      );
    };

    const renderDrilldown = () => {
      if (props.drilldownStatus === 'none') return null;
      return h(
        'section',
        {
          role: 'region',
          'aria-label': 'Основание причины закрытия',
          'data-af-mc-drilldown': props.drilldownStatus,
          style:
            'padding:12px;border:2px solid currentColor;border-radius:.4rem;display:grid;gap:8px;min-width:0;overflow-wrap:anywhere',
          onKeydown: (e: KeyboardEvent) => {
            if (e.key === 'Escape') {
              e.stopPropagation();
              props.onCloseDrilldown();
            }
          },
        },
        [
          h('div', {style: 'display:flex;flex-wrap:wrap;gap:8px;align-items:center;justify-content:space-between'}, [
            h(
              'h3',
              {style: 'margin:0'},
              props.drilldown ? props.drilldown.title : 'Основание причины',
            ),
            h(
              'button',
              {type: 'button', 'data-af-mc-drilldown-back': '', onClick: () => props.onCloseDrilldown()},
              'Назад к списку причин',
            ),
          ]),
          props.drilldownStatus === 'loading'
            ? h('p', {role: 'status'}, 'Загружаем основание…')
            : null,
          props.drilldownStatus === 'forbidden'
            ? h(
                'p',
                {role: 'alert', 'data-af-mc-drilldown-forbidden': ''},
                props.drilldownError || MONTH_CLOSE_FORBIDDEN_MESSAGE,
              )
            : null,
          props.drilldownStatus === 'missing'
            ? h(
                'p',
                {role: 'alert', 'data-af-mc-drilldown-missing': ''},
                props.drilldownError || MONTH_CLOSE_MISSING_CANDIDATE_MESSAGE,
              )
            : null,
          props.drilldownStatus === 'error'
            ? h(
                'p',
                {role: 'alert', 'data-af-mc-drilldown-error': ''},
                props.drilldownError || 'Не удалось открыть основание.',
              )
            : null,
          props.drilldownStatus === 'open' && props.drilldown
            ? h('div', {style: 'display:grid;gap:8px'}, [
                h(
                  'p',
                  {style: 'margin:0;font-size:.9rem', 'data-af-mc-drilldown-route': ''},
                  `Код: ${props.drilldown.sourceCode} → ${props.drilldown.displayCode} · ` +
                    `Объект: ${props.drilldown.objectKind}/${props.drilldown.objectId} · ` +
                    `Маршрут: ${props.drilldown.actionRoute}` +
                    (props.drilldown.listPosition !== undefined && props.drilldown.listLength !== undefined
                      ? ` · Позиция ${props.drilldown.listPosition} из ${props.drilldown.listLength}`
                      : ''),
                ),
                props.drilldown.subtitle ? h('p', {style: 'margin:0'}, props.drilldown.subtitle) : null,
                props.drilldown.ownerRole || props.drilldown.itemCount !== undefined
                  ? h(
                      'p',
                      {style: 'margin:0;font-size:.9rem', 'data-af-mc-drilldown-meta': ''},
                      [
                        props.drilldown.ownerRole ? `Ответственный: ${props.drilldown.ownerRole}` : '',
                        props.drilldown.itemCount !== undefined
                          ? `Количество: ${props.drilldown.itemCount}`
                          : '',
                      ]
                        .filter(Boolean)
                        .join(' · '),
                    )
                  : null,
                props.drilldown.value
                  ? h('p', {style: 'margin:0'}, `Сумма: ${moneyText(props.drilldown.value)}`)
                  : null,
                props.drilldown.readonlyOnly
                  ? h(
                      'p',
                      {role: 'note', 'data-af-mc-drilldown-readonly': ''},
                      'Только чтение: происхождение не подтверждено или версия не поддерживается. Автоисправление запрещено.',
                    )
                  : null,
                props.drilldown.candidates.length > 0
                  ? h(
                      'div',
                      {style: 'display:grid;gap:6px', 'data-af-mc-candidates': ''},
                      [
                        h(
                          'strong',
                          {},
                          props.drilldown.candidates.length > 1
                            ? 'Выберите строку или версию вручную:'
                            : 'Связанное основание:',
                        ),
                        ...props.drilldown.candidates.map(c =>
                          h(
                            'button',
                            {
                              key: c.id,
                              type: 'button',
                              'data-af-mc-candidate': c.id,
                              'aria-pressed': props.selectedCandidateId === c.id ? 'true' : 'false',
                              onClick: () => props.onSelectCandidate(c),
                              style: 'text-align:left;padding:6px 10px;border:1px solid currentColor;border-radius:.3rem',
                            },
                            `${c.label}` +
                              (c.version ? ` · v${c.version}` : '') +
                              (c.value ? ` · ${moneyText(c.value)}` : '') +
                              (c.position !== undefined ? ` · поз. ${c.position}` : ''),
                          ),
                        ),
                      ],
                    )
                  : null,
                props.drilldown.primaryDocId
                  ? h(
                      'div',
                      {style: 'display:flex;flex-wrap:wrap;gap:6px'},
                      [
                        h(
                          'button',
                          {
                            type: 'button',
                            'data-af-mc-open-primary': props.drilldown.primaryDocId,
                            onClick: () =>
                              props.drilldown?.primaryDocId &&
                              props.onOpenPrimaryDoc(props.drilldown.primaryDocId),
                          },
                          props.drilldown.primaryDocLabel ||
                            `Открыть документ ${props.drilldown.primaryDocId}`,
                        ),
                      ],
                    )
                  : null,
              ])
            : null,
        ],
      );
    };

    return () => {
      const snap = props.snapshot;
      const counts = snap ? summarizeReadinessCounts(snap) : null;
      const visible = snap ? filterFindings(snap, props.sourceFilter, props.searchQuery) : [];

      return h(
        'section',
        {
          'data-af-mc-readiness': props.status,
          'data-af-screen-id': 'aifina.chief_accountant.close',
          style: 'display:grid;gap:10px;min-width:0;max-width:100%;overflow-wrap:anywhere',
        },
        [
          h('div', {style: 'display:flex;flex-wrap:wrap;gap:8px;align-items:center'}, [
            h('label', {style: 'display:flex;gap:6px;align-items:center'}, [
              h('span', {}, 'Книга'),
              h(
                'select',
                {
                  'data-af-mc-book': '',
                  value: props.bookCode,
                  onChange: (e: Event) => {
                    if (e.target instanceof HTMLSelectElement) props.onSelectBook(e.target.value);
                  },
                },
                props.books.map(b => h('option', {key: b.code, value: b.code}, b.title)),
              ),
            ]),
            h('label', {style: 'display:flex;gap:6px;align-items:center'}, [
              h('span', {}, 'Период'),
              h('input', {
                ref: periodInputRef,
                type: 'text',
                'data-af-mc-period': '',
                value: props.period,
                placeholder: 'YYYY-MM',
                onChange: (e: Event) => {
                  if (e.target instanceof HTMLInputElement) props.onSelectPeriod(e.target.value.trim());
                },
              }),
            ]),
            h(
              'button',
              {
                type: 'button',
                'data-af-mc-check': '',
                'data-af-action-id': 'precheck_close',
                disabled: props.status === 'loading',
                onClick: () => props.onCheckReadiness(),
              },
              'Проверить готовность',
            ),
            props.onOpenConsent
              ? h(
                  'button',
                  {
                    type: 'button',
                    'data-af-mc-go-consent': '',
                    onClick: () => props.onOpenConsent?.(),
                  },
                  'К подтверждению месяца',
                )
              : null,
          ]),
          h('p', {role: 'note', style: 'margin:0;font-size:.85rem;opacity:.85'}, MONTH_CLOSE_READONLY_NOTE),
          props.notice
            ? h('p', {role: 'status', 'data-af-mc-notice': '', style: 'margin:0'}, props.notice)
            : null,
          props.status === 'unconfigured'
            ? h('p', {role: 'status', 'data-af-mc-unconfigured': ''}, MONTH_CLOSE_UNCONFIGURED_MESSAGE)
            : null,
          props.status === 'loading'
            ? h('p', {role: 'status', 'data-af-mc-loading': ''}, 'Проверяем готовность закрытия…')
            : null,
          props.status === 'forbidden'
            ? h(
                'div',
                {role: 'alert', 'data-af-mc-forbidden': ''},
                [
                  h('p', {style: 'margin:0'}, props.error || MONTH_CLOSE_FORBIDDEN_MESSAGE),
                  props.supportRef ? h('small', {}, `Код обращения: ${props.supportRef}`) : null,
                ],
              )
            : null,
          props.status === 'error'
            ? h(
                'div',
                {role: 'alert', 'data-af-mc-error': ''},
                [
                  h('p', {style: 'margin:0'}, props.error || 'Ошибка чтения проверки готовности.'),
                  props.supportRef ? h('small', {}, `Код обращения: ${props.supportRef}`) : null,
                ],
              )
            : null,
          snap && counts
            ? h('div', {style: 'display:grid;gap:8px'}, [
                h(
                  'div',
                  {
                    'data-af-mc-summary': '',
                    style: 'display:flex;flex-wrap:wrap;gap:10px;padding:8px 10px;border:1px solid currentColor;border-radius:.4rem',
                  },
                  [
                    h('span', {}, `Книга: ${snap.bookTitle}`),
                    h('span', {}, `Период: ${snap.postingPeriod}`),
                    h('span', {}, `Проверка: ${snap.checkVersion}`),
                    snap.policyVersion ? h('span', {}, `Политика: ${snap.policyVersion}`) : null,
                    snap.sliceId ? h('span', {}, `Срез: ${snap.sliceId}`) : null,
                    h('strong', {'data-af-mc-blocking-count': ''}, `Блокирующих: ${counts.blockingCount}`),
                    h('span', {'data-af-mc-warning-count': ''}, `Предупреждений: ${counts.warningCount}`),
                    h('span', {'data-af-mc-unmapped-count': ''}, `Без пары: ${counts.unmappedCount}`),
                    h('span', {'data-af-mc-source-err-count': ''}, `Ошибок источников: ${counts.sourceErrorCount}`),
                  ],
                ),
                snap.activeBatchNotice
                  ? h('p', {role: 'status', 'data-af-mc-batch-notice': '', style: 'margin:0'}, snap.activeBatchNotice)
                  : null,
                snap.legacyV1
                  ? h(
                      'p',
                      {role: 'alert', 'data-af-mc-legacy-banner': '', style: 'margin:0'},
                      'Получен ответ без подтверждённого происхождения v2. Показан только для чтения; обновите проверку.',
                    )
                  : null,
                snap.sourceErrors.length > 0
                  ? h(
                      'div',
                      {'data-af-mc-source-errors': '', role: 'alert', style: 'display:grid;gap:6px'},
                      snap.sourceErrors.map(se =>
                        h(
                          'article',
                          {
                            key: se.sourceKey,
                            'data-af-mc-source-error': se.sourceKey,
                            style: 'padding:8px 10px;border:1px dashed currentColor;border-radius:.4rem',
                          },
                          [
                            h('strong', {}, `${se.label} (${se.code}, HTTP ${se.status})`),
                            h('p', {style: 'margin:4px 0 0'}, `${se.message} · Исполнитель: ${se.ownerRole}`),
                            h(
                              'small',
                              {},
                              se.blocksClose
                                ? 'Недоступность источника не равна нулю — закрытие заблокировано.'
                                : 'Информационная ошибка источника.',
                            ),
                          ],
                        ),
                      ),
                    )
                  : null,
                h('div', {style: 'display:flex;flex-wrap:wrap;gap:6px;align-items:center'}, [
                  ...FILTER_LABELS.map(([code, label]) =>
                    h(
                      'button',
                      {
                        key: code,
                        type: 'button',
                        'data-af-mc-filter': code,
                        'aria-pressed': props.sourceFilter === code ? 'true' : 'false',
                        onClick: () => props.onFilterChange(code),
                      },
                      label,
                    ),
                  ),
                  h('input', {
                    ref: filterInputRef,
                    type: 'search',
                    'data-af-mc-search': '',
                    value: props.searchQuery,
                    placeholder: 'Фильтр по коду, объекту или исполнителю',
                    onInput: (e: Event) => {
                      if (e.target instanceof HTMLInputElement) props.onQueryChange(e.target.value);
                    },
                  }),
                  props.sourceFilter !== 'all' || props.searchQuery
                    ? h(
                        'button',
                        {type: 'button', 'data-af-mc-reset-filter': '', onClick: () => props.onResetFilter()},
                        'Сбросить фильтр',
                      )
                    : null,
                  h(
                    'button',
                    {
                      type: 'button',
                      'data-af-mc-export-pdf': '',
                      disabled: props.exportStatus === 'exporting',
                      onClick: () => props.onExport('pdf'),
                    },
                    'Экспорт PDF',
                  ),
                  h(
                    'button',
                    {
                      type: 'button',
                      'data-af-mc-export-xlsx': '',
                      disabled: props.exportStatus === 'exporting',
                      onClick: () => props.onExport('xlsx'),
                    },
                    'Экспорт XLSX',
                  ),
                ]),
                props.exportStatus === 'revoked'
                  ? h(
                      'p',
                      {role: 'alert', 'data-af-mc-export-revoked': ''},
                      props.exportError || MONTH_CLOSE_EXPORT_REVOKED_MESSAGE,
                    )
                  : props.exportStatus === 'error'
                    ? h('p', {role: 'alert', 'data-af-mc-export-error': ''}, props.exportError || 'Ошибка выгрузки.')
                    : props.exportStatus === 'complete' && props.exportArtifact
                      ? h(
                          'p',
                          {role: 'status', 'data-af-mc-export-complete': ''},
                          `Файл ${props.exportArtifact.fileName} готов (${props.exportArtifact.format.toUpperCase()}): ` +
                            `${props.exportArtifact.rowCount} строк` +
                            (props.exportArtifact.includesLastRow ? ', включая последнюю' : '') +
                            ` · Срез ${props.exportArtifact.sliceVersion}` +
                            (props.exportArtifact.valueSummary
                              ? ` · Итого ${moneyText(props.exportArtifact.valueSummary)}`
                              : ''),
                        )
                      : null,
                renderDrilldown(),
                visible.length === 0
                  ? h(
                      'div',
                      {role: 'status', 'data-af-mc-empty': '', style: 'display:flex;flex-wrap:wrap;gap:8px;align-items:center'},
                      [
                        h(
                          'span',
                          {},
                          snap.sourceErrors.length > 0 &&
                            snap.findings.length === 0 &&
                            snap.unmappedLedgerBlockers.length === 0
                            ? MONTH_CLOSE_SOURCE_UNAVAILABLE_EMPTY_MESSAGE
                            : snap.findings.length === 0 && snap.unmappedLedgerBlockers.length === 0
                              ? MONTH_CLOSE_EMPTY_MESSAGE
                              : 'По текущему фильтру причин не найдено.',
                        ),
                        snap.sourceErrors.length === 0 &&
                          snap.findings.length === 0 &&
                          snap.unmappedLedgerBlockers.length === 0
                          ? h(
                              'button',
                              {
                                type: 'button',
                                'data-af-mc-empty-select-period': '',
                                onClick: () => periodInputRef.value?.focus(),
                              },
                              'Выбрать период',
                            )
                          : null,
                      ],
                    )
                  : h(
                      'div',
                      {
                        ref: listWrapRef,
                        'data-af-mc-findings-list': '',
                        style: 'display:grid;gap:8px;max-height:520px;overflow:auto',
                      },
                      visible.map(renderFindingRow),
                    ),
              ])
            : null,
        ],
      );
    };
  },
});
