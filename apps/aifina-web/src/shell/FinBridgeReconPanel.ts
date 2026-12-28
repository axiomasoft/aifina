import {defineComponent, h, nextTick, ref, watch, type PropType} from 'vue';
import {
  EXPOSURE_KIND_LABELS,
  FINBRIDGE_ASSIGN_FORBIDDEN_MESSAGE,
  FINBRIDGE_B3_READONLY_NOTICE,
  FINBRIDGE_EMPTY_MESSAGE,
  FINBRIDGE_FORBIDDEN_MESSAGE,
  FINBRIDGE_MISSING_FACT_MESSAGE,
  FINBRIDGE_UNCONFIGURED_MESSAGE,
  FINBRIDGE_UNKNOWN_OUTCOME_MESSAGE,
  QUARANTINE_REASONS,
  QUARANTINE_REASON_LABELS,
  RESPONSIBLE_ROLE_LABELS,
  evaluateFinBridgeVerdict,
  filterFinBridgeDiffs,
  filterFinBridgeOpenings,
  formatSignedKopecks,
  formatSignedMinor,
  type FinBridgeEffectsSnapshot,
  type FinBridgeExposureDiff,
  type FinBridgeLoadStatus,
  type FinBridgeOpeningItem,
  type FinBridgePendingAttempt,
  type FinBridgeTab,
  type FinBridgeThreeWayReceipt,
} from './finbridgeReconciliation';

export type FinBridgeSelectedFact =
  | {readonly kind: 'diff'; readonly factRef: string; readonly item: FinBridgeExposureDiff}
  | {readonly kind: 'opening'; readonly factRef: string; readonly item: FinBridgeOpeningItem};

const TAB_ITEMS: readonly (readonly [FinBridgeTab, string])[] = [
  ['overview', 'Тройная сверка'],
  ['exposures', 'Спорные основания (76)'],
  ['openings', 'Карантин и дела'],
  ['receipts', 'История квитанций'],
];

export const FinBridgeReconPanel = defineComponent({
  name: 'FinBridgeReconPanel',
  props: {
    status: {type: String as PropType<FinBridgeLoadStatus>, required: true},
    streamId: {type: String, required: true},
    currency: {type: String, required: true},
    cursor: {type: String, default: ''},
    effectVersion: {type: String, default: ''},
    reasonFilter: {type: String, default: 'all'},
    searchQuery: {type: String, default: ''},
    activeTab: {type: String as PropType<FinBridgeTab>, required: true},
    snapshot: {type: Object as PropType<FinBridgeEffectsSnapshot | null>, default: null},
    error: {type: String, default: ''},
    supportRef: {type: String, default: ''},
    notice: {type: String, default: ''},
    canManage: {type: Boolean, default: false},
    selectedFact: {type: Object as PropType<FinBridgeSelectedFact | null>, default: null},
    missingFactRef: {type: String, default: ''},
    focusFactRef: {type: String, default: ''},
    draftAssignee: {type: String, default: ''},
    draftNote: {type: String, default: ''},
    pendingAttempt: {type: Object as PropType<FinBridgePendingAttempt | null>, default: null},
    assignBusy: {type: Boolean, default: false},
    onChangeStream: {type: Function as PropType<(streamId: string) => void>, required: true},
    onChangeCurrency: {type: Function as PropType<(currency: string) => void>, required: true},
    onChangeCursor: {type: Function as PropType<(cursor: string) => void>, required: true},
    onChangeTab: {type: Function as PropType<(tab: FinBridgeTab) => void>, required: true},
    onChangeReason: {type: Function as PropType<(reason: string) => void>, required: true},
    onChangeQuery: {type: Function as PropType<(q: string) => void>, required: true},
    onResetFilters: {type: Function as PropType<() => void>, required: true},
    onRereadSlice: {type: Function as PropType<() => void>, required: true},
    onSelectReceiptVersion: {type: Function as PropType<(receipt: FinBridgeThreeWayReceipt) => void>, required: true},
    onOpenDiffFact: {type: Function as PropType<(diff: FinBridgeExposureDiff) => void>, required: true},
    onOpenOpeningFact: {type: Function as PropType<(opening: FinBridgeOpeningItem) => void>, required: true},
    onCloseFact: {type: Function as PropType<() => void>, required: true},
    onDraftChange: {type: Function as PropType<(patch: {assignee?: string; note?: string}) => void>, required: true},
    onAssignCase: {type: Function as PropType<() => void>, required: true},
    onCheckAttemptOutcome: {type: Function as PropType<() => void>, required: true},
    onBackToExchange: {type: Function as PropType<() => void>, required: true},
  },
  setup(props) {
    const rowButtons = new Map<string, HTMLButtonElement>();
    const setRowRef = (key: string) => (el: unknown) => {
      if (el instanceof HTMLButtonElement) rowButtons.set(key, el);
      else rowButtons.delete(key);
    };
    const streamInput = ref(props.streamId);
    const cursorInput = ref(props.cursor);

    watch(() => props.streamId, v => { streamInput.value = v; });
    watch(() => props.cursor, v => { cursorInput.value = v; });
    watch(
      () => props.focusFactRef,
      async refKey => {
        if (!refKey) return;
        await nextTick();
        rowButtons.get(refKey)?.focus();
      },
      {flush: 'post'},
    );

    const renderThreeWayTable = (snap: FinBridgeEffectsSnapshot) => {
      const tw = snap.threeWay;
      const cp = snap.checkpoint;
      if (!tw) {
        return h('p', {role: 'status', 'data-af-fb-no-receipt': 'true'}, FINBRIDGE_EMPTY_MESSAGE);
      }
      const cur = tw.currency || snap.currency;
      const verdict = evaluateFinBridgeVerdict(snap);
      const localAr = cp ? formatSignedMinor(cp.glAr, cur) : '—';
      const donorAr = cp ? formatSignedMinor(cp.openAr, cur) : '—';
      const localCash = cp ? formatSignedMinor(cp.glCash, cur) : '—';
      const donorCash = cp ? formatSignedMinor(cp.unappliedCash, cur) : '—';
      const localExp = formatSignedMinor(tw.localOpenExposuresTotal, cur);
      const donorExp = tw.donorOpenExposuresTotal !== null ? formatSignedMinor(tw.donorOpenExposuresTotal, cur) : '—';

      return h('div', {'data-af-fb-three-way': 'true'}, [
        h('div', {
          role: 'status',
          'data-af-fb-verdict': verdict.status,
          'data-af-fb-cutover-allowed': String(verdict.cutoverAllowed),
        }, [
          h('strong', {'data-af-fb-completeness-label': 'true'}, verdict.label),
          h('span', null, ` · Версия правила: ${tw.ruleVersion}`),
          h('span', null, ` · Версия расчёта: ${tw.effectVersion}`),
          h('span', null, ` · Методолог: ${tw.methodologistApproved ? 'утверждено' : 'ожидает утверждения'}`),
          h('span', {'data-af-fb-cutover-badge': 'true'}, verdict.cutoverAllowed ? ' · Переход разрешён' : ' · Передача остановлена'),
        ]),
        tw.legacyTwoOfThree
          ? h('p', {role: 'alert', 'data-af-fb-legacy-banner': 'true'},
              'Старая квитанция проверила только две суммы из трёх. Переход по ней запрещён.')
          : null,
        h('table', {'data-af-fb-pairs-table': 'true'}, [
          h('thead', null, [
            h('tr', null, [
              h('th', null, 'Показатель'),
              h('th', null, 'Локально (Aifina)'),
              h('th', null, 'Источник (Billium)'),
              h('th', null, 'Дельта (локально − Billium)'),
            ]),
          ]),
          h('tbody', null, [
            h('tr', {'data-af-fb-pair': 'receivables'}, [
              h('td', null, 'Долг (62.01)'),
              h('td', null, localAr),
              h('td', null, donorAr),
              h('td', {'data-af-fb-delta-6201': tw.deltaReceivables}, `${formatSignedKopecks(tw.deltaReceivables)} коп.`),
            ]),
            h('tr', {'data-af-fb-pair': 'cash'}, [
              h('td', null, 'Нераспределённая оплата (62.02)'),
              h('td', null, localCash),
              h('td', null, donorCash),
              h('td', {'data-af-fb-delta-6202': tw.deltaUnappliedCash}, `${formatSignedKopecks(tw.deltaUnappliedCash)} коп.`),
            ]),
            h('tr', {'data-af-fb-pair': 'exposures'}, [
              h('td', null, 'Открытые расхождения (openExposuresMinor, 76)'),
              h('td', {'data-af-fb-local-exp': tw.localOpenExposuresTotal}, localExp),
              h('td', {'data-af-fb-donor-exp': tw.donorOpenExposuresTotal ?? ''}, donorExp),
              h(
                'td',
                {'data-af-fb-delta-exposures': tw.deltaExposures ?? 'null'},
                tw.deltaExposures === null
                  ? 'не проверено (2/3)'
                  : `${formatSignedKopecks(tw.deltaExposures)} коп.`,
              ),
            ]),
          ]),
        ]),
        tw.adjustments.length > 0
          ? h('section', {'data-af-fb-adjustments': 'true'}, [
              h('h4', null, 'Объяснённые поправки 62 ↔ 76'),
              h('ul', null, tw.adjustments.map((adj, idx) =>
                h('li', {key: `${adj.sourceFactRef}:${idx}`},
                  `${adj.sourceFactRef} · Дт ${adj.debitAccount} Кт ${adj.creditAccount} · ${formatSignedMinor(adj.amount, cur)} · ${EXPOSURE_KIND_LABELS[adj.exposureKind] ?? adj.exposureKind}`),
              )),
            ])
          : null,
        tw.exposureDiffs.length > 0
          ? h('section', {'data-af-fb-diff-preview': 'true'}, [
              h('h4', null, `Расхождения по основаниям (${tw.exposureDiffs.length})`),
              h('ul', null, tw.exposureDiffs.map(diff =>
                h('li', {
                  key: `preview:${diff.sourceFactRef}:${diff.kind}`,
                  'data-af-fb-diff-row': diff.sourceFactRef,
                  'data-af-fb-diff-delta': diff.delta,
                }, [
                  h('span', null, `${diff.sourceFactRef} · ${EXPOSURE_KIND_LABELS[diff.kind] ?? diff.kind} · лок. ${diff.localAmount} / ист. ${diff.donorAmount} / дельта ${formatSignedKopecks(diff.delta)} коп. `),
                  h('button', {
                    ref: setRowRef(diff.sourceFactRef),
                    type: 'button',
                    'data-af-fb-open-fact': diff.sourceFactRef,
                    onClick: () => props.onOpenDiffFact(diff),
                  }, 'К основанию'),
                ]),
              )),
            ])
          : null,
      ]);
    };

    const renderExposuresTab = (snap: FinBridgeEffectsSnapshot) => {
      const tw = snap.threeWay;
      const filtered = tw ? filterFinBridgeDiffs(tw.exposureDiffs, props.searchQuery) : [];
      return h('section', {'data-af-fb-tab-content': 'exposures'}, [
        filtered.length === 0
          ? h('p', {role: 'status'}, 'По текущему фильтру построчных расхождений не найдено.')
          : h('table', {'data-af-fb-diffs-table': 'true'}, [
              h('thead', null, [
                h('tr', null, [
                  h('th', null, 'Основание'),
                  h('th', null, 'Вид'),
                  h('th', null, 'Локально (коп.)'),
                  h('th', null, 'Billium (коп.)'),
                  h('th', null, 'Дельта (коп.)'),
                  h('th', null, 'Действие'),
                ]),
              ]),
              h('tbody', null, filtered.map(diff =>
                h('tr', {
                  key: `${diff.sourceFactRef}:${diff.kind}`,
                  'data-af-fb-diff-row': diff.sourceFactRef,
                  'data-af-fb-diff-delta': diff.delta,
                }, [
                  h('td', null, diff.sourceFactRef),
                  h('td', null, EXPOSURE_KIND_LABELS[diff.kind] ?? diff.kind),
                  h('td', null, diff.localAmount),
                  h('td', null, diff.donorAmount),
                  h('td', null, formatSignedKopecks(diff.delta)),
                  h('td', null, [
                    h('button', {
                      ref: setRowRef(diff.sourceFactRef),
                      type: 'button',
                      'data-af-fb-open-fact': diff.sourceFactRef,
                      onClick: () => props.onOpenDiffFact(diff),
                    }, 'К основанию'),
                  ]),
                ]),
              )),
            ]),
      ]);
    };

    const renderOpeningsTab = (snap: FinBridgeEffectsSnapshot) => {
      const filtered = filterFinBridgeOpenings(snap.openings, props.reasonFilter, props.searchQuery);
      return h('section', {'data-af-fb-tab-content': 'openings'}, [
        h('div', {'data-af-fb-filters': 'true'}, [
          h('label', null, [
            'Причина: ',
            h('select', {
              'data-af-fb-reason-filter': 'true',
              value: props.reasonFilter || 'all',
              onChange: (ev: Event) => props.onChangeReason((ev.target as HTMLSelectElement).value),
            }, [
              h('option', {value: 'all'}, 'Все причины'),
              ...QUARANTINE_REASONS.map(code =>
                h('option', {key: code, value: code}, QUARANTINE_REASON_LABELS[code] ?? code),
              ),
            ]),
          ]),
          h('label', null, [
            ' Поиск: ',
            h('input', {
              type: 'search',
              'data-af-fb-search': 'true',
              value: props.searchQuery,
              placeholder: 'fact ref, причина, позиция',
              onInput: (ev: Event) => props.onChangeQuery((ev.target as HTMLInputElement).value),
            }),
          ]),
          h('button', {type: 'button', 'data-af-fb-reset-filters': 'true', onClick: props.onResetFilters}, 'Сбросить фильтры'),
        ]),
        filtered.length === 0
          ? h('p', {role: 'status'}, 'По выбранным фильтрам дел в карантине нет.')
          : h('table', {'data-af-fb-openings-table': 'true'}, [
              h('thead', null, [
                h('tr', null, [
                  h('th', null, 'Основание'),
                  h('th', null, 'Позиция'),
                  h('th', null, 'Причина'),
                  h('th', null, 'Ответственный'),
                  h('th', null, 'Статус'),
                  h('th', null, 'Действие'),
                ]),
              ]),
              h('tbody', null, filtered.map(item =>
                h('tr', {
                  key: item.id,
                  'data-af-fb-opening-row': item.sourceFactRef,
                  'data-af-fb-reason': item.quarantineReasonCode,
                }, [
                  h('td', null, item.sourceFactRef),
                  h('td', null, item.cursor),
                  h('td', null, QUARANTINE_REASON_LABELS[item.quarantineReasonCode] ?? item.quarantineReasonCode),
                  h('td', null, RESPONSIBLE_ROLE_LABELS[item.responsibleRole] ?? item.responsibleRole),
                  h('td', null, item.assignedTo ? `Назначено: ${item.assignedTo}` : 'Не назначено'),
                  h('td', null, [
                    h('button', {
                      ref: setRowRef(item.sourceFactRef),
                      type: 'button',
                      'data-af-fb-open-fact': item.sourceFactRef,
                      onClick: () => props.onOpenOpeningFact(item),
                    }, 'К основанию'),
                  ]),
                ]),
              )),
            ]),
      ]);
    };

    const renderReceiptsTab = (snap: FinBridgeEffectsSnapshot) => {
      return h('section', {'data-af-fb-tab-content': 'receipts'}, [
        snap.receipts.length === 0
          ? h('p', {role: 'status'}, 'Сохранённых квитанций для выбранного среза нет.')
          : h('ul', {'data-af-fb-receipts-list': 'true'}, snap.receipts.map((rec, idx) =>
              h('li', {
                key: `${rec.reconId ?? rec.schemaVersion}:${rec.cutoffCursor}:${rec.effectVersion}:${idx}`,
                'data-af-fb-receipt-item': rec.schemaVersion,
                'data-af-fb-receipt-version': rec.effectVersion,
                'data-af-fb-receipt-cutover': String(rec.cutoverAllowed),
              }, [
                h('strong', null, rec.completenessLabel),
                h('span', null, ` · H=${rec.cutoffCursor} · v${rec.effectVersion} · правило ${rec.ruleVersion}`),
                h('span', null, ` · переход: ${rec.cutoverAllowed ? 'разрешён' : 'запрещён'}`),
                h('button', {
                  type: 'button',
                  'data-af-fb-select-receipt': `${rec.cutoffCursor}:${rec.effectVersion}:${rec.legacyTwoOfThree ? 'legacy' : 'v1'}`,
                  onClick: () => props.onSelectReceiptVersion(rec),
                }, 'Открыть квитанцию'),
              ]),
            )),
      ]);
    };

    const renderFactDetail = (fact: FinBridgeSelectedFact) => {
      const attempt = props.pendingAttempt;
      const attemptMatches = attempt && attempt.sourceFactRef === fact.factRef;
      const lockNewSubmit =
        props.assignBusy ||
        Boolean(attemptMatches && (attempt.status === 'submitting' || attempt.status === 'unknown_outcome'));

      return h('aside', {
        role: 'region',
        'aria-label': 'Детали основания',
        'data-af-fb-fact-detail': fact.factRef,
      }, [
        h('button', {type: 'button', 'data-af-fb-back-from-fact': 'true', onClick: props.onCloseFact}, '← Назад к сверке'),
        h('h3', null, `Основание: ${fact.factRef}`),
        fact.kind === 'diff'
          ? h('div', {'data-af-fb-diff-detail': 'true'}, [
              h('p', null, `Вид: ${EXPOSURE_KIND_LABELS[fact.item.kind] ?? fact.item.kind}`),
              h('p', null, `Локальная сумма: ${fact.item.localAmount} коп.`),
              h('p', null, `Сумма Billium: ${fact.item.donorAmount} коп.`),
              h('p', null, `Дельта (локально − Billium): ${formatSignedKopecks(fact.item.delta)} коп.`),
            ])
          : h('div', {'data-af-fb-opening-detail': 'true'}, [
              h('p', null, `Позиция: ${fact.item.cursor}`),
              h('p', null, `Причина: ${QUARANTINE_REASON_LABELS[fact.item.quarantineReasonCode] ?? fact.item.quarantineReasonCode}`),
              h('p', null, `Ответственная роль: ${RESPONSIBLE_ROLE_LABELS[fact.item.responsibleRole] ?? fact.item.responsibleRole}`),
              h('p', null, `Влияние 62.01 / 62.02: ${fact.item.arDeltaMinor} / ${fact.item.cashDeltaMinor} коп.`),
              fact.item.assignedTo ? h('p', {'data-af-fb-assigned-to': fact.item.assignedTo}, `Назначено: ${fact.item.assignedTo}`) : null,
              fact.item.caseId ? h('p', {'data-af-fb-case-id': fact.item.caseId}, `Дело: ${fact.item.caseId}`) : null,
            ]),
        h('section', {'data-af-fb-assign-box': 'true'}, [
          h('h4', null, 'Назначить на разбор'),
          !props.canManage
            ? h('p', {role: 'status', 'data-af-fb-assign-forbidden': 'true'}, FINBRIDGE_ASSIGN_FORBIDDEN_MESSAGE)
            : h('form', {
                onSubmit: (ev: Event) => {
                  ev.preventDefault();
                  if (!lockNewSubmit) props.onAssignCase();
                },
              }, [
                h('label', null, [
                  'Ответственный: ',
                  h('input', {
                    type: 'text',
                    'data-af-fb-assignee-input': 'true',
                    value: props.draftAssignee,
                    disabled: lockNewSubmit,
                    placeholder: 'например, methodologist / Иванов',
                    onInput: (ev: Event) => props.onDraftChange({
                      assignee: (ev.target as HTMLInputElement).value,
                    }),
                  }),
                ]),
                h('label', null, [
                  ' Комментарий: ',
                  h('input', {
                    type: 'text',
                    'data-af-fb-note-input': 'true',
                    value: props.draftNote,
                    disabled: lockNewSubmit,
                    placeholder: 'основание решения',
                    onInput: (ev: Event) => props.onDraftChange({
                      note: (ev.target as HTMLInputElement).value,
                    }),
                  }),
                ]),
                h('button', {
                  type: 'submit',
                  'data-af-fb-assign-submit': 'true',
                  disabled: lockNewSubmit || !props.draftAssignee.trim(),
                }, props.assignBusy ? 'Назначение…' : 'Назначить на разбор'),
              ]),
          attemptMatches && attempt
            ? h('div', {
                role: 'status',
                'data-af-fb-attempt-status': attempt.status,
                'data-af-fb-attempt-key': attempt.idempotencyKey,
              }, [
                h('p', null, attempt.status === 'unknown_outcome' ? FINBRIDGE_UNKNOWN_OUTCOME_MESSAGE : attempt.message),
                attempt.caseId ? h('p', {'data-af-fb-receipt-case-id': attempt.caseId}, `Дело: ${attempt.caseId}`) : null,
                attempt.cmdReceiptId ? h('p', {'data-af-fb-receipt-id': attempt.cmdReceiptId}, `Квитанция: ${attempt.cmdReceiptId}`) : null,
                attempt.effects ? h('p', {'data-af-fb-receipt-effects': attempt.effects}, `Эффектов: ${attempt.effects}`) : null,
                attempt.status === 'unknown_outcome'
                  ? h('button', {
                      type: 'button',
                      'data-af-fb-check-outcome': 'true',
                      onClick: props.onCheckAttemptOutcome,
                    }, 'Проверить исход команды')
                  : null,
              ])
            : null,
        ]),
      ]);
    };

    return () => {
      const snap = props.snapshot;
      const verdict = snap ? evaluateFinBridgeVerdict(snap) : null;

      return h('section', {'data-af-finbridge-panel': 'true', 'data-af-fb-status': props.status}, [
        h('header', {'data-af-fb-header': 'true'}, [
          h('button', {type: 'button', 'data-af-fb-back-exchange': 'true', onClick: props.onBackToExchange}, '← Обмен'),
          h('h2', null, 'Обмен → Сверка с Billium'),
          h('p', {role: 'note', 'data-af-fb-b3-banner': 'true'}, FINBRIDGE_B3_READONLY_NOTICE),
        ]),
        h('form', {
          'data-af-fb-controls': 'true',
          onSubmit: (ev: Event) => {
            ev.preventDefault();
            props.onChangeStream(streamInput.value.trim());
            props.onChangeCursor(cursorInput.value.trim());
            props.onRereadSlice();
          },
        }, [
          h('label', null, [
            'Подписка: ',
            h('input', {
              type: 'text',
              'data-af-fb-stream-input': 'true',
              value: streamInput.value,
              onInput: (ev: Event) => { streamInput.value = (ev.target as HTMLInputElement).value; },
            }),
          ]),
          h('label', null, [
            ' Валюта: ',
            h('select', {
              'data-af-fb-currency-select': 'true',
              value: props.currency,
              onChange: (ev: Event) => props.onChangeCurrency((ev.target as HTMLSelectElement).value),
            }, [
              h('option', {value: 'RUB'}, 'RUB'),
              h('option', {value: 'EUR'}, 'EUR'),
              h('option', {value: 'USD'}, 'USD'),
            ]),
          ]),
          h('label', null, [
            ' Срез H: ',
            h('input', {
              type: 'text',
              'data-af-fb-cursor-input': 'true',
              value: cursorInput.value,
              placeholder: 'последний',
              onInput: (ev: Event) => { cursorInput.value = (ev.target as HTMLInputElement).value; },
            }),
          ]),
          h('button', {type: 'submit', 'data-af-fb-reread': 'true'}, 'Сверить повторно'),
        ]),
        props.notice ? h('p', {role: 'status', 'data-af-fb-notice': 'true'}, props.notice) : null,
        props.status === 'unconfigured'
          ? h('p', {role: 'status', 'data-af-fb-unconfigured': 'true'}, FINBRIDGE_UNCONFIGURED_MESSAGE)
          : null,
        props.status === 'forbidden'
          ? h('div', {role: 'alert', 'data-af-fb-forbidden': 'true'}, [
              h('p', null, props.error || FINBRIDGE_FORBIDDEN_MESSAGE),
              props.supportRef ? h('small', null, `Код обращения: ${props.supportRef}`) : null,
            ])
          : null,
        props.status === 'error'
          ? h('div', {role: 'alert', 'data-af-fb-error': 'true'}, [
              h('p', null, props.error || 'Не удалось загрузить сверку с Billium.'),
              props.supportRef ? h('small', null, `Код обращения: ${props.supportRef}`) : null,
            ])
          : null,
        props.missingFactRef
          ? h('p', {role: 'alert', 'data-af-fb-missing-fact': props.missingFactRef}, FINBRIDGE_MISSING_FACT_MESSAGE)
          : null,
        snap && props.status !== 'forbidden'
          ? h('div', {'data-af-fb-body': 'true'}, [
              h('div', {'data-af-fb-progress': 'true'}, [
                h('span', null, `Подписка: ${snap.streamId}`),
                h('span', null, ` · Валюта: ${snap.currency}`),
                h('span', {'data-af-fb-cutoff': snap.cutoffCursor}, ` · Срез H=${snap.cutoffCursor}`),
                h('span', {'data-af-fb-processed': snap.processed}, ` · Сохранено до: ${snap.processed}`),
                h('span', {'data-af-fb-confirmed': snap.confirmed}, ` · Подтверждено: ${snap.confirmed}`),
                h('span', {'data-af-fb-pending': snap.pending}, ` · Ожидает ACK: ${snap.pending}`),
                h('span', {'data-af-fb-lag': snap.lag}, ` · Отставание: ${snap.lag}`),
                h('span', {'data-af-fb-acks-sent': snap.acksSent}, ` · ACK отправлено: ${snap.acksSent}`),
                h('span', {'data-af-fb-writes-sent': snap.workingWrites}, ` · Записей: ${snap.workingWrites}`),
                verdict ? h('span', {'data-af-fb-disputed-count': String(verdict.disputedCount)}, ` · Спорных: ${verdict.disputedCount}`) : null,
              ]),
              snap.correctiveFactsAfterCutoff && snap.correctiveFactsAfterCutoff.length > 0
                ? h('div', {role: 'status', 'data-af-fb-after-cutoff': 'true'}, [
                    `Доступен корректирующий факт после H=${snap.cutoffCursor}: `,
                    ...snap.correctiveFactsAfterCutoff.map(cf =>
                      h('button', {
                        key: cf.sourceFactRef,
                        type: 'button',
                        'data-af-fb-open-cutoff': cf.cursor,
                        onClick: () => {
                          cursorInput.value = cf.cursor;
                          props.onChangeCursor(cf.cursor);
                          props.onRereadSlice();
                        },
                      }, `Открыть срез H=${cf.cursor} (${cf.sourceFactRef})`),
                    ),
                  ])
                : null,
              h('nav', {'aria-label': 'Вкладки сверки', 'data-af-fb-tabs': 'true'}, TAB_ITEMS.map(([key, label]) =>
                h('button', {
                  key,
                  type: 'button',
                  'data-af-fb-tab': key,
                  'aria-pressed': props.activeTab === key,
                  onClick: () => props.onChangeTab(key),
                }, label),
              )),
              props.activeTab === 'overview' ? renderThreeWayTable(snap) : null,
              props.activeTab === 'exposures' ? renderExposuresTab(snap) : null,
              props.activeTab === 'openings' ? renderOpeningsTab(snap) : null,
              props.activeTab === 'receipts' ? renderReceiptsTab(snap) : null,
              props.selectedFact ? renderFactDetail(props.selectedFact) : null,
            ])
          : null,
      ]);
    };
  },
});
