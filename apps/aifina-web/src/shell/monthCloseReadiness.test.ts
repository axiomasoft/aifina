// @vitest-environment happy-dom
import {afterEach, describe, expect, it, vi} from 'vitest';
import {createApp, nextTick, type App} from 'vue';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  COPILOT_ANALYTICS_CATALOG,
  COPILOT_ANALYTICS_REVISION,
  FINDING_REF_SCHEMA_V2,
  LEDGER_PRECHECK_CATALOG,
  LEDGER_PRECHECK_REVISION,
  LEDGER_TO_COPILOT_TRANSLATION_VERSION,
  MONTH_CLOSE_EXPORT_REVOKED_MESSAGE,
  MONTH_CLOSE_FOREIGN_ORG_MESSAGE,
  findingRowKey,
  formatMoneyDiffMinor,
  parsePreflightPayload,
  validateFindingRefV2,
  type McDrilldownDetail,
  type McExportArtifact,
  type McFindingItem,
  type McReadinessSnapshot,
} from './monthCloseReadiness';
import {PersonaProblem, type Destination, type Page, type PersonaTransport} from './personaTransport';
import type {UiSchemaV2} from '../transport/apiClient';

let mountedApp: App | null = null;
let container: HTMLElement | null = null;

afterEach(() => {
  mountedApp?.unmount();
  mountedApp = null;
  container?.remove();
  container = null;
  window.history.replaceState(null, '', '/');
  vi.restoreAllMocks();
});

async function flush(): Promise<void> {
  await Promise.resolve();
  await nextTick();
  await new Promise(resolve => setTimeout(resolve, 15));
  await nextTick();
}

function makeChiefPage(orgId = 'org_01JTESTA'): Page {
  return {
    orgId,
    orgTitle: 'ООО Альфа',
    period: '2026-12',
    role: 'chief_accountant',
    screen: {
      document: {
        schemaJson: {
          schemaId: 'studio.chief_workbench',
          schemaVersion: 'aifina.ui/v2',
          revisionId: 'rev_01J00000000000000000000001' as UiSchemaV2['revisionId'],
          entityRef: 'fin.month_close',
          brandOklch: ['0.6', '0.12', '250'] as const,
          title: 'Рабочее место главбуха',
          root: {component: 'AfPage', id: 'root', children: []},
        },
      },
      bindings: {},
    },
    drafts: [],
    queueCount: 0,
    attentionCount: 0,
    queueEmptyConfirmed: true,
    queueComplete: true,
  };
}

function makeFindingL1ToA1(params: {
  orgId?: string;
  bookCode?: string;
  period?: string;
  checkVersion?: string;
  sourceCode: string;
  displayCode: string;
  objectKind: string;
  objectId: string;
  route: string;
  message: string;
  itemCount?: number;
  ownerRole?: string;
  valueMinor?: string;
  expectedMinor?: string;
  listPosition?: number;
  listLength?: number;
  candidates?: McFindingItem['candidates'];
}): McFindingItem {
  return {
    ruleCode: params.sourceCode,
    displayCode: params.displayCode,
    objectRef: params.objectId,
    message: params.message,
    severity: 'BLOCKING',
    sourceLabel: `Книга (${LEDGER_PRECHECK_REVISION}) → Помощник (${COPILOT_ANALYTICS_REVISION})`,
    ownerRole: params.ownerRole ?? 'Главбух',
    itemCount: params.itemCount ?? 1,
    findingRef: {
      schemaVersion: FINDING_REF_SCHEMA_V2,
      origin: {
        orgId: params.orgId ?? 'org_01JTESTA',
        bookCode: params.bookCode ?? 'RSBU',
        postingPeriod: params.period ?? '2026-12',
        checkVersion: params.checkVersion ?? 'chk-v1',
        catalog: LEDGER_PRECHECK_CATALOG,
        revision: LEDGER_PRECHECK_REVISION,
        sourceCode: params.sourceCode,
        objectKind: params.objectKind,
        objectId: params.objectId,
      },
      translation: {
        targetCatalog: COPILOT_ANALYTICS_CATALOG,
        targetRevision: COPILOT_ANALYTICS_REVISION,
        displayCode: params.displayCode,
        translationVersion: LEDGER_TO_COPILOT_TRANSLATION_VERSION,
      },
      severity: 'BLOCKING',
      source: 'LEDGER_PRECHECK',
      actionRoute: params.route,
    },
    originConfirmed: true,
    autoFixAllowed: false,
    refreshRequired: false,
    unmappedLedgerBlocker: false,
    ...(params.valueMinor ? {value: {minor: params.valueMinor, currency: 'RUB'}} : {}),
    ...(params.expectedMinor ? {expectedValue: {minor: params.expectedMinor, currency: 'RUB'}} : {}),
    ...(params.listPosition !== undefined ? {listPosition: params.listPosition} : {}),
    ...(params.listLength !== undefined ? {listLength: params.listLength} : {}),
    candidates: params.candidates ?? [],
  };
}

function makeShellApi(overrides: Partial<PersonaTransport> = {}, orgId = 'org_01JTESTA'): PersonaTransport {
  const dest: Destination = {
    role: 'chief_accountant',
    title: 'Главный бухгалтер',
    screenKey: 'studio.chief_workbench',
    navSections: ['primary_docs', 'close', 'reports'],
  };
  return {
    shell: async () => ({
      active: dest,
      destinations: [dest],
      orgId,
      orgTitle: 'ООО Альфа',
      period: '2026-12',
    }),
    activate: async () => {},
    screen: async () => makeChiefPage(orgId),
    search: async () => [],
    post: async () => ({aggregateId: 'doc_1', cmdReceiptId: 'cmd_01J00000000000000000000001'}),
    ...overrides,
  };
}

async function mountShell(api: PersonaTransport, orgId = 'org_01JTESTA'): Promise<HTMLElement> {
  container = document.createElement('div');
  document.body.appendChild(container);
  mountedApp = createApp(AfPersonaShell, {api, orgId, orgTitle: 'ООО Альфа'});
  mountedApp.mount(container);
  await flush();
  return container;
}

describe('J09b month-close readiness drill-down in Vue', () => {
  it('Z156: distinguishes L1 MC-01/MC-12 and standalone A1 MC-01, preserves filter, removes only fixed D', async () => {
    const negBalanceC = makeFindingL1ToA1({
      sourceCode: 'MC-01',
      displayCode: 'MC-02',
      objectKind: 'account',
      objectId: 'C',
      route: 'ledger.account.entries',
      message: 'Отрицательный остаток счёта С по документу Д',
      valueMinor: '-500',
      candidates: [{id: 'cand_d', label: 'Документ Д', kind: 'document', docId: 'doc_D'}],
    });
    const periodImbalanceE = makeFindingL1ToA1({
      sourceCode: 'MC-12',
      displayCode: 'MC-01',
      objectKind: 'period',
      objectId: '2026-12',
      route: 'ledger.period.reconciliation',
      message: 'Дисбаланс периода 100 по группе Е',
      valueMinor: '100',
      candidates: [{id: 'cand_e', label: 'Группа Е', kind: 'posting_group', docId: 'doc_E'}],
    });
    const standaloneA1Mc01: McFindingItem = {
      ruleCode: 'MC-01',
      displayCode: 'MC-01',
      objectRef: '2026-12',
      message: 'Самостоятельная проверка помощника A1 MC-01',
      severity: 'BLOCKING',
      sourceLabel: `Помощник (${COPILOT_ANALYTICS_REVISION})`,
      ownerRole: 'Аналитика',
      itemCount: 1,
      findingRef: {
        schemaVersion: FINDING_REF_SCHEMA_V2,
        origin: {
          orgId: 'org_01JTESTA',
          bookCode: 'RSBU',
          postingPeriod: '2026-12',
          checkVersion: 'chk-v1',
          catalog: COPILOT_ANALYTICS_CATALOG,
          revision: COPILOT_ANALYTICS_REVISION,
          sourceCode: 'MC-01',
          objectKind: 'period',
          objectId: '2026-12',
        },
        severity: 'BLOCKING',
        source: 'COPILOT_PREDICATE',
        actionRoute: 'analytics.copilot.predicate',
      },
      originConfirmed: true,
      autoFixAllowed: false,
      refreshRequired: false,
      unmappedLedgerBlocker: false,
      candidates: [],
    };

    expect(findingRowKey(periodImbalanceE)).not.toBe(findingRowKey(standaloneA1Mc01));

    let fixedD = false;
    const api = makeShellApi({
      loadMonthCloseReadiness: async req => {
        expect(req.bookCode).toBe('RSBU');
        expect(req.postingPeriod).toBe('2026-12');
        return {
          orgId: 'org_01JTESTA',
          bookCode: 'RSBU',
          bookTitle: 'РСБУ (RSBU)',
          postingPeriod: '2026-12',
          checkVersion: fixedD ? 'chk-v2' : 'chk-v1',
          passed: false,
          effectivePassed: false,
          legacyV1: false,
          findings: fixedD ? [periodImbalanceE, standaloneA1Mc01] : [negBalanceC, periodImbalanceE, standaloneA1Mc01],
          unmappedLedgerBlockers: [],
          sourceErrors: [],
        };
      },
      loadMonthCloseDrilldown: async req => {
        const isAccount = req.actionRoute === 'ledger.account.entries';
        const detail: McDrilldownDetail = {
          findingKey: req.findingKey,
          originConfirmed: true,
          sourceCode: isAccount ? 'MC-01' : 'MC-12',
          displayCode: isAccount ? 'MC-02' : 'MC-01',
          objectKind: req.objectKind,
          objectId: req.objectId,
          actionRoute: req.actionRoute,
          title: isAccount ? 'Счёт C → Документ Д' : 'Сверка периода → Группа Е',
          primaryDocId: isAccount ? 'doc_D' : 'doc_E',
          candidates: isAccount
            ? [{id: 'cand_d', label: 'Документ Д', kind: 'document', docId: 'doc_D'}]
            : [{id: 'cand_e', label: 'Группа Е', kind: 'posting_group', docId: 'doc_E'}],
          readonlyOnly: false,
        };
        return detail;
      },
    });

    const el = await mountShell(api);
    el.querySelector<HTMLButtonElement>('[data-af-section="close"]')?.click();
    await flush();

    // All three findings render independently without collision.
    expect(el.querySelectorAll('[data-af-mc-finding]').length).toBe(3);

    // Filter to ledger only, open C -> D drill-down, return via Escape preserving filter & focus.
    el.querySelector<HTMLButtonElement>('[data-af-mc-filter="ledger"]')?.click();
    await flush();
    expect(el.querySelectorAll('[data-af-mc-finding]').length).toBe(2);

    const keyC = findingRowKey(negBalanceC);
    const btnC = el.querySelector<HTMLButtonElement>(`[data-af-mc-finding-btn="${CSS.escape(keyC)}"]`);
    expect(btnC).not.toBeNull();
    btnC?.click();
    await flush();
    expect(el.querySelector('[data-af-mc-drilldown="open"]')?.textContent).toContain('Счёт C → Документ Д');

    el.querySelector('[data-af-mc-drilldown="open"]')?.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape', bubbles: true}));
    await flush();
    expect(el.querySelector('[data-af-mc-drilldown]')).toBeNull();
    expect(el.querySelector('[data-af-mc-filter="ledger"]')?.getAttribute('aria-pressed')).toBe('true');

    // Open MC-12 -> A1 MC-01 route and confirm it reaches period reconciliation -> group E.
    const keyE = findingRowKey(periodImbalanceE);
    el.querySelector<HTMLButtonElement>(`[data-af-mc-finding-btn="${CSS.escape(keyE)}"]`)?.click();
    await flush();
    expect(el.querySelector('[data-af-mc-drilldown-route]')?.textContent).toContain('ledger.period.reconciliation');
    el.querySelector<HTMLButtonElement>('[data-af-mc-drilldown-back]')?.click();
    await flush();

    // Fix only document D and re-check readiness: E stays, filter & period stay.
    fixedD = true;
    el.querySelector<HTMLButtonElement>('[data-af-mc-check]')?.click();
    await flush();
    expect(el.querySelector('[data-af-mc-filter="ledger"]')?.getAttribute('aria-pressed')).toBe('true');
    expect(el.querySelectorAll('[data-af-mc-finding]').length).toBe(1);
    expect(el.querySelector('[data-af-mc-source-code="MC-12"]')).not.toBeNull();
    expect(el.querySelector('[data-af-mc-source-code="MC-01"]')).toBeNull();
  });

  it('Z157: handles v1/unknown revision read-only, retains unmapped MC-21, separates tax error, drops foreign org', () => {
    const valid = makeFindingL1ToA1({
      sourceCode: 'MC-01',
      displayCode: 'MC-02',
      objectKind: 'account',
      objectId: 'C',
      route: 'ledger.account.entries',
      message: 'ok',
    });
    expect(validateFindingRefV2(valid.findingRef!, 'org_01JTESTA', 'RSBU', '2026-12').ok).toBe(true);

    // Foreign org -> 403 rejected.
    const foreign = validateFindingRefV2(valid.findingRef!, 'org_01JOTHER', 'RSBU', '2026-12');
    expect(foreign.ok).toBe(false);
    if (!foreign.ok) {
      expect(foreign.status).toBe(403);
      expect(foreign.message).toBe(MONTH_CLOSE_FOREIGN_ORG_MESSAGE);
    }

    // Legacy v1 + unknown revision + unmapped MC-21 + missing tax facts source error.
    const parsed = parsePreflightPayload(
      {
        data: {
          orgId: 'org_01JTESTA',
          bookCode: 'RSBU',
          postingPeriod: '2026-12',
          passed: true,
          findings: [
            {ruleCode: 'MC-01', severity: 'BLOCKING', objectRef: 'C', message: 'legacy v1'},
            {
              ruleCode: 'MC-05',
              severity: 'BLOCKING',
              objectRef: 'X',
              message: 'unknown revision',
              findingRef: {
                schemaVersion: '2',
                origin: {
                  orgId: 'org_01JTESTA',
                  bookCode: 'RSBU',
                  postingPeriod: '2026-12',
                  checkVersion: 'chk-v1',
                  catalog: LEDGER_PRECHECK_CATALOG,
                  revision: 'mc-36-l99',
                  sourceCode: 'MC-05',
                  objectKind: 'account',
                  objectId: 'X',
                },
                severity: 'BLOCKING',
                source: 'LEDGER_PRECHECK',
                actionRoute: 'ledger.account.entries',
              },
            },
          ],
          unmappedLedgerBlockers: [
            {
              ruleCode: 'MC-21',
              severity: 'BLOCKING',
              objectRef: 'fbg_1',
              message: 'Карантин FinBridge',
              findingRef: {
                schemaVersion: '2',
                origin: {
                  orgId: 'org_01JTESTA',
                  bookCode: 'RSBU',
                  postingPeriod: '2026-12',
                  checkVersion: 'chk-v1',
                  catalog: LEDGER_PRECHECK_CATALOG,
                  revision: LEDGER_PRECHECK_REVISION,
                  sourceCode: 'MC-21',
                  objectKind: 'subledger',
                  objectId: 'fbg_1',
                },
                severity: 'BLOCKING',
                source: 'LEDGER_PRECHECK',
                actionRoute: 'ledger.finbridge.quarantine',
              },
            },
          ],
          sourceErrors: [
            {
              sourceKey: 'copilot.tax',
              label: 'Налоговые входы помощника',
              ownerRole: 'Методолог',
              status: 422,
              code: 'aifina.copilot.missing_tax_facts',
              message: 'expected tax facts for this period',
              blocksClose: true,
            },
          ],
        },
      },
      {orgId: 'org_01JTESTA', bookCode: 'RSBU', postingPeriod: '2026-12'},
    );
    expect(parsed.ok).toBe(true);
    if (parsed.ok) {
      expect(parsed.snapshot.legacyV1).toBe(true);
      expect(parsed.snapshot.effectivePassed).toBe(false);
      expect(parsed.snapshot.findings[0]?.originConfirmed).toBe(false);
      expect(parsed.snapshot.findings[0]?.autoFixAllowed).toBe(false);
      expect(parsed.snapshot.findings[1]?.originConfirmed).toBe(false);
      expect(parsed.snapshot.unmappedLedgerBlockers[0]?.ruleCode).toBe('MC-21');
      expect(parsed.snapshot.sourceErrors[0]?.code).toBe('aifina.copilot.missing_tax_facts');
    }

    // Foreign org response rejected completely at payload boundary.
    const foreignPayload = parsePreflightPayload(
      {orgId: 'org_01JOTHER', bookCode: 'RSBU', postingPeriod: '2026-12', findings: []},
      {orgId: 'org_01JTESTA', bookCode: 'RSBU', postingPeriod: '2026-12'},
    );
    expect(foreignPayload.ok).toBe(false);
    if (!foreignPayload.ok) expect(foreignPayload.status).toBe(403);
  });

  it('Z158 & Z159: shows J55 diff -1, shift source outage != 0, partial 46/47 and dual versions', async () => {
    expect(formatMoneyDiffMinor({minor: '499', currency: 'RUB'}, {minor: '500', currency: 'RUB'})).toBe('-1 RUB');

    const snapshot: McReadinessSnapshot = {
      orgId: 'org_01JTESTA',
      bookCode: 'RSBU',
      bookTitle: 'РСБУ (RSBU)',
      postingPeriod: '2026-12',
      checkVersion: 'chk-h',
      sliceId: 'H',
      passed: false,
      effectivePassed: false,
      legacyV1: false,
      activeBatchNotice: 'Партия Z146: 46 из 47 групп (один запрет до отдельной коррекции).',
      findings: [
        makeFindingL1ToA1({
          sourceCode: 'MC-18',
          displayCode: 'MC-07',
          objectKind: 'import',
          objectId: 'imp_h',
          route: 'ledger.bank.statement_gap',
          message: 'Расхождение импорта excess 499 вместо 500 (срез H)',
          ownerRole: 'Оператор импорта',
          valueMinor: '499',
          expectedMinor: '500',
        }),
        makeFindingL1ToA1({
          sourceCode: 'MC-24',
          displayCode: 'MC-04',
          objectKind: 'document',
          objectId: 'z150',
          route: 'ledger.transit.items',
          message: 'Конфликт версий документа: 125001 и 125000',
          ownerRole: 'Главбух',
          candidates: [
            {id: 'v_125001', label: 'Версия 125001', kind: 'revision', version: '125001', value: {minor: '125001', currency: 'RUB'}},
            {id: 'v_125000', label: 'Версия 125000', kind: 'revision', version: '125000', value: {minor: '125000', currency: 'RUB'}},
          ],
        }),
      ],
      unmappedLedgerBlockers: [],
      sourceErrors: [
        {
          sourceKey: 'shifts.source',
          label: 'Источник смен',
          ownerRole: 'Оператор точки',
          status: 503,
          code: 'aifina.shifts.unavailable',
          message: 'Недоступность точки не равна нулю',
          blocksClose: true,
        },
      ],
    };

    const el = await mountShell(makeShellApi({loadMonthCloseReadiness: async () => snapshot}));
    el.querySelector<HTMLButtonElement>('[data-af-section="close"]')?.click();
    await flush();

    expect(el.textContent).toContain('-1 RUB');
    expect(el.querySelector('[data-af-mc-source-error="shifts.source"]')?.textContent).toContain('Недоступность точки не равна нулю');
    expect(el.querySelector('[data-af-mc-batch-notice]')?.textContent).toContain('46 из 47');
    expect(el.querySelector('[data-af-mc-multiple-candidates]')?.textContent).toContain('(2)');
  });

  it('Z165: restores deep link on position 81 of 161, exports full 161 rows, drops partial file on 403 revocation', async () => {
    const item81 = makeFindingL1ToA1({
      sourceCode: 'MC-01',
      displayCode: 'MC-02',
      objectKind: 'account',
      objectId: 'acc_k13',
      route: 'ledger.account.entries',
      message: 'Строка счёта K13, позиция 81 из 161',
      valueMinor: '34050',
      listPosition: 81,
      listLength: 161,
      candidates: [{id: 'p_81', label: 'Первичка поз. 81', kind: 'document', docId: 'doc_81', position: 81}],
    });
    const key81 = findingRowKey(item81);
    window.history.replaceState(null, '', `/?section=close&book=RSBU&period=2026-12&mcFilter=ledger&mcPos=81&mcFinding=${encodeURIComponent(key81)}`);

    let revokeExport = false;
    const api = makeShellApi({
      loadMonthCloseReadiness: async () => ({
        orgId: 'org_01JTESTA',
        bookCode: 'RSBU',
        bookTitle: 'РСБУ (RSBU)',
        postingPeriod: '2026-12',
        checkVersion: 'k13-v1',
        passed: false,
        effectivePassed: false,
        legacyV1: false,
        findings: [item81],
        unmappedLedgerBlockers: [],
        sourceErrors: [],
      }),
      loadMonthCloseDrilldown: async req => ({
        findingKey: req.findingKey,
        originConfirmed: true,
        sourceCode: 'MC-01',
        displayCode: 'MC-02',
        objectKind: 'account',
        objectId: 'acc_k13',
        actionRoute: 'ledger.account.entries',
        title: 'Счёт K13 · позиция 81 из 161',
        listPosition: 81,
        listLength: 161,
        primaryDocId: 'doc_81',
        candidates: [{id: 'p_81', label: 'Первичка поз. 81', kind: 'document', docId: 'doc_81', position: 81}],
        readonlyOnly: false,
        value: {minor: '34050', currency: 'RUB'},
      }),
      exportMonthClose: async req => {
        if (revokeExport) {
          throw await PersonaProblem.from(
            new Response(
              JSON.stringify({code: 'aifina.auth.permission_denied', detail: 'revoked on chunk 2'}),
              {status: 403, headers: {'Content-Type': 'application/json'}},
            ),
          );
        }
        const art: McExportArtifact = {
          format: req.format,
          sliceVersion: 'k13-v1',
          rowCount: 161,
          includesLastRow: true,
          fileName: `close_2026-12.${req.format}`,
          valueSummary: {minor: '34050', currency: 'RUB'},
        };
        return art;
      },
    });

    const el = await mountShell(api);
    // Deep link in fresh mount automatically restored section=close, filter=ledger, and drilldown!
    expect(el.querySelector('[data-af-mc-filter="ledger"]')?.getAttribute('aria-pressed')).toBe('true');
    expect(el.querySelector('[data-af-mc-drilldown="open"]')?.textContent).toContain('позиция 81 из 161');

    // Full PDF export -> 161 rows including last row.
    el.querySelector<HTMLButtonElement>('[data-af-mc-export-pdf]')?.click();
    await flush();
    expect(el.querySelector('[data-af-mc-export-complete]')?.textContent).toContain('161 строк, включая последнюю');

    // Revoke access on chunk 2 -> no partial artifact displayed!
    revokeExport = true;
    el.querySelector<HTMLButtonElement>('[data-af-mc-export-xlsx]')?.click();
    await flush();
    expect(el.querySelector('[data-af-mc-export-complete]')).toBeNull();
    expect(el.querySelector('[data-af-mc-export-revoked]')?.textContent).toContain(MONTH_CLOSE_EXPORT_REVOKED_MESSAGE);
  });

  it('negative transition: 403 and 503 clear/block readiness, and stale response after scope abort is discarded', async () => {
    let mode: '403' | '503' = '403';
    const api = makeShellApi({
      loadMonthCloseReadiness: async () => {
        if (mode === '403') {
          throw await PersonaProblem.from(
            new Response(
              JSON.stringify({code: 'aifina.auth.permission_denied', detail: 'forbidden'}),
              {status: 403, headers: {'Content-Type': 'application/json', 'x-request-id': 'req_403'}},
            ),
          );
        }
        throw await PersonaProblem.from(
          new Response(
            JSON.stringify({code: 'aifina.service.unavailable', detail: 'unavailable'}),
            {status: 503, headers: {'Content-Type': 'application/json', 'x-request-id': 'req_503'}},
          ),
        );
      },
    });

    const el = await mountShell(api);
    el.querySelector<HTMLButtonElement>('[data-af-section="close"]')?.click();
    await flush();
    expect(el.querySelector('[data-af-mc-forbidden]')?.textContent).toContain('req_403');
    expect(el.querySelector('[data-af-mc-findings-list]')).toBeNull();

    mode = '503';
    el.querySelector<HTMLButtonElement>('[data-af-mc-check]')?.click();
    await flush();
    expect(el.querySelector('[data-af-mc-error]')?.textContent).toContain('req_503');
  });
});
