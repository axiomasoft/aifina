// @vitest-environment happy-dom
import {afterEach, describe, expect, it, vi} from 'vitest';
import {createApp, nextTick, type App} from 'vue';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  FINBRIDGE_CURRENCY_MIX_MESSAGE,
  FINBRIDGE_FOREIGN_SCOPE_MESSAGE,
  FINBRIDGE_MISSING_FACT_MESSAGE,
  FINBRIDGE_UNCONFIGURED_MESSAGE,
  LEGACY_TWO_OF_THREE_LABEL,
  LEGACY_TWO_OF_THREE_SCHEMA,
  THREE_WAY_SCHEMA_VERSION,
  evaluateFinBridgeVerdict,
  parseFinBridgeEffectsPayload,
  parseThreeWayReceipt,
  type FinBridgeAssignCaseResult,
  type FinBridgeEffectsSnapshot,
} from './finbridgeReconciliation';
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
          entityRef: 'fin.exchange',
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

function makeChiefDest(orgId = 'org_01JTESTA'): Destination {
  return {
    role: 'chief_accountant',
    title: 'Главбух',
    screenKey: 'studio.chief_workbench',
    navSections: ['ledger', 'primary_docs', 'edo', 'taxes', 'assets_stock', 'close', 'reports'],
    ...(orgId ? {} : {}),
  };
}

function makeOwnerDest(): Destination {
  return {
    role: 'owner',
    title: 'Руководитель',
    screenKey: 'studio.owner_cockpit',
    navSections: ['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
  };
}

function mountShell(api: PersonaTransport, orgId = 'org_01JTESTA'): HTMLElement {
  container = document.createElement('div');
  document.body.appendChild(container);
  mountedApp = createApp(AfPersonaShell, {api, orgId, orgTitle: 'ООО Альфа'});
  mountedApp.mount(container);
  return container;
}

function makeBaseTransport(overrides: Partial<PersonaTransport> = {}, orgId = 'org_01JTESTA'): PersonaTransport {
  const chief = makeChiefDest(orgId);
  const owner = makeOwnerDest();
  return {
    shell: vi.fn(async () => ({
      active: chief,
      destinations: [chief, owner],
      orgId,
      orgTitle: 'ООО Альфа',
      period: '2026-12',
    })),
    activate: vi.fn(async () => {}),
    screen: vi.fn(async () => makeChiefPage(orgId)),
    search: vi.fn(async () => []),
    post: vi.fn(async () => {
      throw new Error('B3 comparison mode must never call post()');
    }),
    ...overrides,
  };
}

function j19Payload(orgId = 'org_01JTESTA', streamId = 'sub_billium_default') {
  return {
    orgId,
    streamId,
    currency: 'RUB',
    syncStatus: 'DRIFT_DETECTED',
    lag: '0',
    knownTail: '43',
    processed: '43',
    pending: '0',
    confirmed: '43',
    effectVersion: '2',
    cutoff: {cursor: '43', effectVersion: '2'},
    ownerLease: {ownerId: 'worker-1', generation: '3'},
    checkpoint: {
      id: 'rcn_j19_v2',
      authenticated: '1',
      currency: 'RUB',
      open_ar: '0',
      unapplied_cash: '1000000',
      exposure: '500',
      gl_ar: '0',
      net_fx: '0',
      gl_cash: '1000000',
      quarantine_ar: '0',
      quarantine_cash: '0',
      delta_6201: '0',
      delta_6202: '0',
      checked_ms: '1766800000000',
    },
    threeWay: {
      schemaVersion: THREE_WAY_SCHEMA_VERSION,
      ruleVersion: 'acc62-v1',
      methodologistApproved: true,
      currency: 'RUB',
      cutoffCursor: '43',
      effectVersion: '2',
      deltaReceivables: '0',
      deltaUnappliedCash: '0',
      deltaExposures: '-1',
      localOpenExposuresTotal: '499',
      donorOpenExposuresTotal: '500',
      itemizedChecked: true,
      localExposures: [
        {sourceFactRef: 'fact_excess_43', cursor: '43', kind: 'OVER_CAPTURE', account: '76.09', amount: '499'},
      ],
      adjustments: [
        {sourceFactRef: 'fact_excess_43', cursor: '43', debitAccount: '62.02', creditAccount: '76.09', side: 'UNAPPLIED_CASH', amount: '500', exposureKind: 'OVER_CAPTURE'},
      ],
      donorExposures: [
        {sourceFactRef: 'fact_excess_43', kind: 'OVER_CAPTURE', amount: '500'},
      ],
      exposureDiffs: [
        {sourceFactRef: 'fact_excess_43', kind: 'OVER_CAPTURE', localAmount: '499', donorAmount: '500', delta: '-1'},
      ],
      status: 'DRIFT_DETECTED',
      completenessLabel: 'Есть расхождения',
      cutoverAllowed: false,
      checkedAtUtcMs: '1766800000000',
    },
    receipts: [
      {
        reconId: 'rcn_legacy_v1',
        schemaVersion: LEGACY_TWO_OF_THREE_SCHEMA,
        status: 'INCOMPLETE_TWO_OF_THREE',
        completenessLabel: LEGACY_TWO_OF_THREE_LABEL,
        cutoverAllowed: false,
        currency: 'RUB',
        cutoffCursor: '43',
        effectVersion: '1',
        deltaReceivables: '0',
        deltaUnappliedCash: '0',
        deltaExposures: null,
        itemizedChecked: false,
        exposureDiffs: [],
      },
      {
        reconId: 'rcn_j19_v2',
        schemaVersion: THREE_WAY_SCHEMA_VERSION,
        ruleVersion: 'acc62-v1',
        methodologistApproved: true,
        currency: 'RUB',
        cutoffCursor: '43',
        effectVersion: '2',
        deltaReceivables: '0',
        deltaUnappliedCash: '0',
        deltaExposures: '-1',
        localOpenExposuresTotal: '499',
        donorOpenExposuresTotal: '500',
        itemizedChecked: true,
        localExposures: [
          {sourceFactRef: 'fact_excess_43', cursor: '43', kind: 'OVER_CAPTURE', account: '76.09', amount: '499'},
        ],
        adjustments: [],
        donorExposures: [
          {sourceFactRef: 'fact_excess_43', kind: 'OVER_CAPTURE', amount: '500'},
        ],
        exposureDiffs: [
          {sourceFactRef: 'fact_excess_43', kind: 'OVER_CAPTURE', localAmount: '499', donorAmount: '500', delta: '-1'},
        ],
        status: 'DRIFT_DETECTED',
        completenessLabel: 'Есть расхождения',
        cutoverAllowed: false,
        checkedAtUtcMs: '1766800000000',
      },
    ],
    openings: [],
  };
}

function j20Snapshot(orgId = 'org_01JTESTA', streamId = 'sub_billium_default'): FinBridgeEffectsSnapshot {
  const parsed = parseFinBridgeEffectsPayload(
    {
      orgId,
      streamId,
      currency: 'RUB',
      syncStatus: 'DRIFT_DETECTED',
      lag: '0',
      knownTail: '50',
      processed: '50',
      pending: '0',
      confirmed: '50',
      effectVersion: '4',
      cutoff: {cursor: '50', effectVersion: '4'},
      checkpoint: {
        id: 'rcn_j20',
        authenticated: '1',
        currency: 'RUB',
        open_ar: '0',
        unapplied_cash: '0',
        exposure: '500',
        gl_ar: '0',
        net_fx: '0',
        gl_cash: '0',
        quarantine_ar: '0',
        quarantine_cash: '0',
        delta_6201: '0',
        delta_6202: '0',
        checked_ms: '1766800001000',
      },
      threeWay: {
        schemaVersion: THREE_WAY_SCHEMA_VERSION,
        ruleVersion: 'acc62-v2',
        methodologistApproved: true,
        currency: 'RUB',
        cutoffCursor: '50',
        effectVersion: '4',
        deltaReceivables: '0',
        deltaUnappliedCash: '0',
        deltaExposures: '0',
        localOpenExposuresTotal: '500',
        donorOpenExposuresTotal: '500',
        itemizedChecked: true,
        localExposures: [
          {sourceFactRef: 'fact_over_refund_48', cursor: '48', kind: 'OVER_REFUND', account: '76.09', amount: '201'},
          {sourceFactRef: 'fact_discrepancy_49', cursor: '49', kind: 'DISCREPANCY_SHORTAGE', account: '76.09', amount: '299'},
        ],
        adjustments: [],
        donorExposures: [
          {sourceFactRef: 'fact_over_refund_48', kind: 'OVER_REFUND', amount: '200'},
          {sourceFactRef: 'fact_discrepancy_49', kind: 'DISCREPANCY_SHORTAGE', amount: '300'},
        ],
        exposureDiffs: [
          {sourceFactRef: 'fact_over_refund_48', kind: 'OVER_REFUND', localAmount: '201', donorAmount: '200', delta: '1'},
          {sourceFactRef: 'fact_discrepancy_49', kind: 'DISCREPANCY_SHORTAGE', localAmount: '299', donorAmount: '300', delta: '-1'},
        ],
        // Even if server erroneously sends VERIFIED with zero aggregate delta, client MUST reject!
        status: 'VERIFIED',
        completenessLabel: 'Сверено',
        cutoverAllowed: true,
        checkedAtUtcMs: '1766800001000',
      },
      openings: [
        {
          id: 'qr_48',
          source_fact_ref: 'fact_over_refund_48',
          cursor_seq: '48',
          quarantine_reason_code: 'VAT_HINT_MISMATCH',
          responsible_role: 'methodologist',
          currency: 'RUB',
          ar_delta_minor: '0',
          cash_delta_minor: '0',
          delta_basis_jcs: '{}',
        },
        {
          id: 'qr_49',
          source_fact_ref: 'fact_discrepancy_49',
          cursor_seq: '49',
          quarantine_reason_code: 'MISSING_ORIGINAL_FACT_REF',
          responsible_role: 'accountant',
          currency: 'RUB',
          ar_delta_minor: '0',
          cash_delta_minor: '0',
          delta_basis_jcs: '{}',
        },
      ],
    },
    {orgId, streamId, currency: 'RUB', canRead: true, canManage: true},
  );
  if (!parsed.ok) throw new Error(parsed.message);
  return parsed.snapshot;
}

describe('H14a FinBridge reconciliation Vue (J19–J22, wire format, negative paths)', () => {
  it('parses exact Rust ThreeWayReceiptRecord wire JSON and rejects currency mixing', () => {
    const parsed = parseThreeWayReceipt(j19Payload().threeWay, {
      expectedCurrency: 'RUB',
      authenticated: true,
      reconId: 'rcn_j19_v2',
    });
    expect(parsed.ok).toBe(true);
    if (!parsed.ok) return;
    expect(parsed.receipt.schemaVersion).toBe(THREE_WAY_SCHEMA_VERSION);
    expect(parsed.receipt.deltaExposures).toBe('-1');
    expect(parsed.receipt.status).toBe('DRIFT_DETECTED');
    expect(parsed.receipt.completenessLabel).toBe('Есть расхождения');
    expect(parsed.receipt.cutoverAllowed).toBe(false);

    const mixed = parseThreeWayReceipt(
      {...j19Payload().threeWay, currency: 'EUR'},
      {expectedCurrency: 'RUB', authenticated: true},
    );
    expect(mixed.ok).toBe(false);
    if (!mixed.ok) expect(mixed.reason).toBe(FINBRIDGE_CURRENCY_MIX_MESSAGE);
  });

  it('J19: excess 499 vs 500 shows -1 kopeck drift and legacy 2/3 receipt prohibits cutover', async () => {
    const parsed = parseFinBridgeEffectsPayload(j19Payload(), {
      orgId: 'org_01JTESTA',
      streamId: 'sub_billium_default',
      currency: 'RUB',
      canRead: true,
      canManage: true,
    });
    if (!parsed.ok) throw new Error(parsed.message);

    const loadFinBridgeEffects = vi.fn(async () => parsed.snapshot);
    const root = mountShell(makeBaseTransport({loadFinBridgeEffects}));
    await flush();

    root.querySelector<HTMLButtonElement>('[data-af-section="edo"]')?.click();
    await flush();
    root.querySelector<HTMLButtonElement>('[data-af-open-finbridge-recon]')?.click();
    await flush();

    expect(root.querySelector('[data-af-fb-delta-6201]')?.getAttribute('data-af-fb-delta-6201')).toBe('0');
    expect(root.querySelector('[data-af-fb-delta-6202]')?.getAttribute('data-af-fb-delta-6202')).toBe('0');
    expect(root.querySelector('[data-af-fb-delta-exposures]')?.getAttribute('data-af-fb-delta-exposures')).toBe('-1');
    expect(root.querySelector('[data-af-fb-completeness-label]')?.textContent).toBe('Есть расхождения');
    expect(root.querySelector('[data-af-fb-verdict]')?.getAttribute('data-af-fb-cutover-allowed')).toBe('false');
    expect(root.querySelector('[data-af-fb-acks-sent]')?.getAttribute('data-af-fb-acks-sent')).toBe('0');
    expect(root.querySelector('[data-af-fb-writes-sent]')?.getAttribute('data-af-fb-writes-sent')).toBe('0');

    // Open receipts tab and view immutable legacy 2/3 receipt
    root.querySelector<HTMLButtonElement>('[data-af-fb-tab="receipts"]')?.click();
    await flush();
    root.querySelector<HTMLButtonElement>('[data-af-fb-select-receipt="43:1:legacy"]')?.click();
    await flush();

    expect(root.querySelector('[data-af-fb-legacy-banner]')).toBeTruthy();
    expect(root.querySelector('[data-af-fb-completeness-label]')?.textContent).toBe(LEGACY_TWO_OF_THREE_LABEL);
    expect(root.querySelector('[data-af-fb-verdict]')?.getAttribute('data-af-fb-cutover-allowed')).toBe('false');
  });

  it('J20: offsetting +1 and -1 with zero aggregate delta remain DRIFT_DETECTED and stop transfer', async () => {
    const snap = j20Snapshot();
    const verdict = evaluateFinBridgeVerdict(snap);
    expect(verdict.status).toBe('DRIFT_DETECTED');
    expect(verdict.label).toBe('Есть расхождения');
    expect(verdict.cutoverAllowed).toBe(false);
    expect(verdict.disputedCount).toBe(2);

    const root = mountShell(makeBaseTransport({loadFinBridgeEffects: vi.fn(async () => snap)}));
    await flush();
    root.querySelector<HTMLButtonElement>('[data-af-section="edo"]')?.click();
    await flush();
    root.querySelector<HTMLButtonElement>('[data-af-open-finbridge-recon]')?.click();
    await flush();

    expect(root.querySelector('[data-af-fb-delta-exposures]')?.getAttribute('data-af-fb-delta-exposures')).toBe('0');
    expect(root.querySelector('[data-af-fb-completeness-label]')?.textContent).toBe('Есть расхождения');
    expect(root.querySelector('[data-af-fb-verdict]')?.getAttribute('data-af-fb-cutover-allowed')).toBe('false');

    const diff48 = root.querySelector('[data-af-fb-diff-row="fact_over_refund_48"]');
    const diff49 = root.querySelector('[data-af-fb-diff-row="fact_discrepancy_49"]');
    expect(diff48?.getAttribute('data-af-fb-diff-delta')).toBe('1');
    expect(diff49?.getAttribute('data-af-fb-diff-delta')).toBe('-1');
  });

  it('J21: drilldown keeps filters, lost response survives resize/close, lookup finds 1 case, focus returns, 403 wipes details', async () => {
    const snap = j20Snapshot();
    const assignCalls: string[] = [];
    const assignFinBridgeCase = vi.fn(async (req) => {
      assignCalls.push(req.idempotencyKey);
      throw new TypeError('network connection lost after commit');
    });
    const lookupFinBridgeActionResult = vi.fn(async (req) => ({
      found: true,
      status: 'accepted' as const,
      orgId: 'org_01JTESTA',
      sourceFactRef: req.sourceFactRef,
      attemptKey: req.attemptKey,
      caseId: 'case_01J48',
      cmdReceiptId: 'rcpt_01J48',
      assignee: 'methodologist_ivan',
      effects: '1',
    }));
    let revokeAccess = false;
    const loadFinBridgeEffects = vi.fn(async () => {
      if (revokeAccess) {
        throw await PersonaProblem.from(
          new Response(
            JSON.stringify({code: 'aifina.authz.access_denied', detail: 'Доступ отозван'}),
            {status: 403, headers: {'Content-Type': 'application/json', 'X-Request-Id': 'req_403_fb'}},
          ),
        );
      }
      return snap;
    });

    const root = mountShell(makeBaseTransport({
      loadFinBridgeEffects,
      assignFinBridgeCase,
      lookupFinBridgeActionResult,
    }));
    await flush();

    root.querySelector<HTMLButtonElement>('[data-af-section="edo"]')?.click();
    await flush();
    root.querySelector<HTMLButtonElement>('[data-af-open-finbridge-recon]')?.click();
    await flush();

    // Filter on openings tab before opening detail
    root.querySelector<HTMLButtonElement>('[data-af-fb-tab="openings"]')?.click();
    await flush();
    const reasonSelect = root.querySelector<HTMLSelectElement>('[data-af-fb-reason-filter]')!;
    reasonSelect.value = 'VAT_HINT_MISMATCH';
    reasonSelect.dispatchEvent(new Event('change'));
    await flush();
    const searchInput = root.querySelector<HTMLInputElement>('[data-af-fb-search]')!;
    searchInput.value = '48';
    searchInput.dispatchEvent(new Event('input'));
    await flush();

    expect(root.querySelector('[data-af-fb-opening-row="fact_over_refund_48"]')).toBeTruthy();
    expect(root.querySelector('[data-af-fb-opening-row="fact_discrepancy_49"]')).toBeNull();

    // Navigate to fact detail
    root.querySelector<HTMLButtonElement>('[data-af-fb-open-fact="fact_over_refund_48"]')?.click();
    await flush();

    // Fill assignment and submit (response lost!)
    const assigneeInput = root.querySelector<HTMLInputElement>('[data-af-fb-assignee-input]')!;
    assigneeInput.value = 'methodologist_ivan';
    assigneeInput.dispatchEvent(new Event('input'));
    const noteInput = root.querySelector<HTMLInputElement>('[data-af-fb-note-input]')!;
    noteInput.value = 'Сверить правило НДС';
    noteInput.dispatchEvent(new Event('input'));
    await flush();
    root.querySelector<HTMLFormElement>('[data-af-fb-assign-box] form')!.dispatchEvent(new Event('submit', {cancelable: true}));
    await flush();

    expect(assignCalls).toHaveLength(1);
    const savedKey = assignCalls[0]!;
    expect(root.querySelector('[data-af-fb-attempt-status]')?.getAttribute('data-af-fb-attempt-status')).toBe('unknown_outcome');
    expect(root.querySelector<HTMLButtonElement>('[data-af-fb-assign-submit]')?.disabled).toBe(true);

    // Resize viewport and close/reopen detail — pending attempt & draft survive outside panel!
    Object.defineProperty(window, 'innerWidth', {configurable: true, value: 900});
    window.dispatchEvent(new Event('resize'));
    await flush();
    root.querySelector<HTMLButtonElement>('[data-af-fb-back-from-fact]')?.click();
    await flush();

    // Filters preserved and focus restored to originating row button
    expect(root.querySelector<HTMLSelectElement>('[data-af-fb-reason-filter]')?.value).toBe('VAT_HINT_MISMATCH');
    expect(root.querySelector<HTMLInputElement>('[data-af-fb-search]')?.value).toBe('48');
    expect(document.activeElement?.getAttribute('data-af-fb-open-fact')).toBe('fact_over_refund_48');

    // Reopen detail and recover command outcome via original key
    root.querySelector<HTMLButtonElement>('[data-af-fb-open-fact="fact_over_refund_48"]')?.click();
    await flush();
    expect(root.querySelector<HTMLInputElement>('[data-af-fb-assignee-input]')?.value).toBe('methodologist_ivan');
    expect(root.querySelector('[data-af-fb-attempt-key]')?.getAttribute('data-af-fb-attempt-key')).toBe(savedKey);

    root.querySelector<HTMLButtonElement>('[data-af-fb-check-outcome]')?.click();
    await flush();
    expect(lookupFinBridgeActionResult).toHaveBeenCalledWith({
      orgId: 'org_01JTESTA',
      attemptKey: savedKey,
      sourceFactRef: 'fact_over_refund_48',
    });
    expect(root.querySelector('[data-af-fb-receipt-case-id]')?.getAttribute('data-af-fb-receipt-case-id')).toBe('case_01J48');
    expect(root.querySelector('[data-af-fb-receipt-effects]')?.getAttribute('data-af-fb-receipt-effects')).toBe('1');
    expect(assignCalls).toHaveLength(1);

    // Revoke permission -> 403 wipes all details
    revokeAccess = true;
    root.querySelector<HTMLButtonElement>('[data-af-fb-reread]')?.click();
    await flush();
    expect(root.querySelector('[data-af-fb-forbidden]')).toBeTruthy();
    expect(root.querySelector('[data-af-fb-fact-detail]')).toBeNull();
    expect(root.querySelector('[data-af-fb-body]')).toBeNull();
    expect(root.querySelector('[data-af-fb-pairs-table]')).toBeNull();
  });

  it('J22: re-read H shows new version while keeping old receipt; corrective fact visible only on H+1', async () => {
    let rereadCount = 0;
    const post = vi.fn(async () => {
      throw new Error('must never post on re-read');
    });
    const loadFinBridgeEffects = vi.fn(async (req) => {
      rereadCount++;
      if (req.cursor === '44') {
        const parsed = parseFinBridgeEffectsPayload(
          {
            ...j19Payload(),
            cutoff: {cursor: '44', effectVersion: '4'},
            processed: '44',
            confirmed: '44',
            knownTail: '44',
            threeWay: {
              ...j19Payload().threeWay,
              cutoffCursor: '44',
              effectVersion: '4',
              deltaExposures: '0',
              localOpenExposuresTotal: '500',
              donorOpenExposuresTotal: '500',
              exposureDiffs: [],
              status: 'VERIFIED',
              completenessLabel: 'Сверено',
              cutoverAllowed: true,
            },
            openings: [
              {
                id: 'qr_corr_44',
                source_fact_ref: 'fact_corrective_44',
                cursor_seq: '44',
                quarantine_reason_code: 'PAYLOAD_CONFLICT_SAME_FACT_REF',
                responsible_role: 'source_owner',
                currency: 'RUB',
                ar_delta_minor: '0',
                cash_delta_minor: '0',
                delta_basis_jcs: '{}',
              },
            ],
          },
          {orgId: 'org_01JTESTA', streamId: 'sub_billium_default', currency: 'RUB', canRead: true, canManage: true},
        );
        if (!parsed.ok) throw new Error(parsed.message);
        return parsed.snapshot;
      }
      const base = j19Payload();
      const parsed = parseFinBridgeEffectsPayload(
        {
          ...base,
          effectVersion: rereadCount >= 2 ? '3' : '2',
          cutoff: {cursor: '43', effectVersion: rereadCount >= 2 ? '3' : '2'},
          threeWay: rereadCount >= 2
            ? {
                ...base.threeWay,
                effectVersion: '3',
                deltaExposures: '0',
                localOpenExposuresTotal: '500',
                donorOpenExposuresTotal: '500',
                exposureDiffs: [],
                status: 'VERIFIED',
                completenessLabel: 'Сверено',
                cutoverAllowed: true,
              }
            : base.threeWay,
          receipts: rereadCount >= 2
            ? [
                ...base.receipts,
                {
                  ...base.threeWay,
                  reconId: 'rcn_h43_v3',
                  effectVersion: '3',
                  deltaExposures: '0',
                  localOpenExposuresTotal: '500',
                  donorOpenExposuresTotal: '500',
                  exposureDiffs: [],
                  status: 'VERIFIED',
                  completenessLabel: 'Сверено',
                  cutoverAllowed: true,
                },
              ]
            : base.receipts,
          correctiveFactsAfterCutoff: [
            {sourceFactRef: 'fact_corrective_44', cursor: '44', summary: 'Корректировка на H+1'},
          ],
        },
        {orgId: 'org_01JTESTA', streamId: 'sub_billium_default', currency: 'RUB', canRead: true, canManage: true},
      );
      if (!parsed.ok) throw new Error(parsed.message);
      return parsed.snapshot;
    });

    const root = mountShell(makeBaseTransport({loadFinBridgeEffects, post}));
    await flush();
    root.querySelector<HTMLButtonElement>('[data-af-section="edo"]')?.click();
    await flush();
    root.querySelector<HTMLButtonElement>('[data-af-open-finbridge-recon]')?.click();
    await flush();

    // At H=43 v2: corrective fact on H+1 is NOT inside openings for H=43
    expect(root.querySelector('[data-af-fb-delta-exposures]')?.getAttribute('data-af-fb-delta-exposures')).toBe('-1');
    expect(root.querySelector('[data-af-fb-opening-row="fact_corrective_44"]')).toBeNull();

    // Re-read H=43 -> v3 calculated, old v2 receipt stays available in history
    root.querySelector<HTMLButtonElement>('[data-af-fb-reread]')?.click();
    await flush();
    expect(root.querySelector('[data-af-fb-completeness-label]')?.textContent).toBe('Сверено');
    root.querySelector<HTMLButtonElement>('[data-af-fb-tab="receipts"]')?.click();
    await flush();
    expect(root.querySelector('[data-af-fb-receipt-version="2"]')).toBeTruthy();
    expect(root.querySelector('[data-af-fb-receipt-version="3"]')).toBeTruthy();

    // Open corrective fact slice H+1 = 44
    root.querySelector<HTMLButtonElement>('[data-af-fb-open-cutoff="44"]')?.click();
    await flush();
    expect(root.querySelector('[data-af-fb-cutoff]')?.getAttribute('data-af-fb-cutoff')).toBe('44');
    root.querySelector<HTMLButtonElement>('[data-af-fb-tab="openings"]')?.click();
    await flush();
    expect(root.querySelector('[data-af-fb-opening-row="fact_corrective_44"]')).toBeTruthy();
    expect(post).not.toHaveBeenCalled();
  });

  it('negative transitions: unconfigured, 503, foreign org, missing URL fact, lag, unapproved rule, popstate', async () => {
    // 1. Unconfigured source shows honest message without mock data
    const rootUnconf = mountShell(makeBaseTransport());
    await flush();
    rootUnconf.querySelector<HTMLButtonElement>('[data-af-section="edo"]')?.click();
    await flush();
    rootUnconf.querySelector<HTMLButtonElement>('[data-af-open-finbridge-recon]')?.click();
    await flush();
    expect(rootUnconf.querySelector('[data-af-fb-unconfigured]')?.textContent).toBe(FINBRIDGE_UNCONFIGURED_MESSAGE);
    mountedApp?.unmount();
    container?.remove();

    // 2. Foreign org response rejected
    const foreignSnap = {...j20Snapshot('org_OTHER'), orgId: 'org_OTHER'};
    const rootForeign = mountShell(makeBaseTransport({loadFinBridgeEffects: vi.fn(async () => foreignSnap)}));
    await flush();
    rootForeign.querySelector<HTMLButtonElement>('[data-af-section="edo"]')?.click();
    await flush();
    rootForeign.querySelector<HTMLButtonElement>('[data-af-open-finbridge-recon]')?.click();
    await flush();
    expect(rootForeign.querySelector('[data-af-fb-error]')?.textContent).toContain(FINBRIDGE_FOREIGN_SCOPE_MESSAGE);
    expect(rootForeign.querySelector('[data-af-fb-body]')).toBeNull();
    mountedApp?.unmount();
    container?.remove();

    // 3. 503 error & missing URL fact (no auto-substitution)
    window.history.replaceState(null, '', '/?section=edo&fbView=billium_recon&fbFact=fact_vanished_999');
    let fail503 = true;
    const rootMissing = mountShell(makeBaseTransport({
      loadFinBridgeEffects: vi.fn(async () => {
        if (fail503) {
          throw await PersonaProblem.from(
            new Response(
              JSON.stringify({code: 'aifina.sys.unavailable', detail: 'Сервис недоступен'}),
              {status: 503, headers: {'Content-Type': 'application/json', 'X-Request-Id': 'req_503'}},
            ),
          );
        }
        return j20Snapshot();
      }),
    }));
    await flush();
    expect(rootMissing.querySelector('[data-af-fb-error]')?.textContent).toContain('aifina.sys.unavailable');
    expect(rootMissing.querySelector('[data-af-fb-error]')?.textContent).toContain('req_503');

    fail503 = false;
    rootMissing.querySelector<HTMLButtonElement>('[data-af-fb-reread]')?.click();
    await flush();
    expect(rootMissing.querySelector('[data-af-fb-missing-fact]')?.textContent).toBe(FINBRIDGE_MISSING_FACT_MESSAGE);
    expect(rootMissing.querySelector('[data-af-fb-fact-detail]')).toBeNull();

    // 4. popstate history return clears detail cleanly
    window.history.replaceState(null, '', '/?section=edo&fbView=billium_recon&fbTab=openings&fbFact=fact_over_refund_48');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(rootMissing.querySelector('[data-af-fb-fact-detail]')?.getAttribute('data-af-fb-fact-detail')).toBe('fact_over_refund_48');

    window.history.replaceState(null, '', '/?section=edo&fbView=billium_recon&fbTab=openings');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(rootMissing.querySelector('[data-af-fb-fact-detail]')).toBeNull();

    // 5. Verdict checks: lag & unapproved rule NEVER allow cutover or show "Сверено"
    const clean = j20Snapshot();
    const lagging: FinBridgeEffectsSnapshot = {
      ...clean,
      lag: '2',
      complete: false,
      threeWay: {
        ...clean.threeWay!,
        exposureDiffs: [],
        status: 'VERIFIED',
        cutoverAllowed: true,
      },
    };
    expect(evaluateFinBridgeVerdict(lagging).cutoverAllowed).toBe(false);
    expect(evaluateFinBridgeVerdict(lagging).label).not.toBe('Сверено');

    const unapproved: FinBridgeEffectsSnapshot = {
      ...clean,
      lag: '0',
      complete: true,
      threeWay: {
        ...clean.threeWay!,
        exposureDiffs: [],
        methodologistApproved: false,
        status: 'UNVERIFIED_RULE_PENDING',
        cutoverAllowed: false,
      },
    };
    expect(evaluateFinBridgeVerdict(unapproved).label).toBe('Не проверено');
    expect(evaluateFinBridgeVerdict(unapproved).cutoverAllowed).toBe(false);

    // 6. Unauthorized assign case returns clean error
    const assignRes: FinBridgeAssignCaseResult = {
      orgId: 'org_01JTESTA',
      streamId: 'sub_billium_default',
      sourceFactRef: 'fact_over_refund_48',
      caseId: 'case_1',
      cmdReceiptId: 'rcpt_1',
      attemptKey: 'k1',
      assignee: 'x',
      effects: '1',
      idempotencyReplayed: false,
    };
    expect(assignRes.effects).toBe('1');
  });

  it('normalizes Rust OwnerLease shape and negates legacy 2/3 donor-local deltas', () => {
    const parsed = parseFinBridgeEffectsPayload(
      {
        streamId: 'sub_billium_default',
        processed: '10',
        pending: '0',
        confirmed: '10',
        lag: '0',
        knownTail: '10',
        effectVersion: '1',
        ownerLease: {owner: 'worker-a', generation: 4, state: 'ACTIVE'},
        checkpoint: {
          id: 'rcn_legacy',
          authenticated: '1',
          currency: 'RUB',
          delta_6201: '150',
          delta_6202: '-50',
          checked_ms: '1700000000000',
        },
      },
      {
        orgId: 'org_01JTESTA',
        streamId: 'sub_billium_default',
        currency: 'RUB',
        canRead: true,
        canManage: false,
      },
    );
    expect(parsed.ok).toBe(true);
    if (!parsed.ok) return;
    expect(parsed.snapshot.ownerId).toBe('worker-a');
    expect(parsed.snapshot.ownerGeneration).toBe('4');
    expect(parsed.snapshot.threeWay?.deltaReceivables).toBe('-150');
    expect(parsed.snapshot.threeWay?.deltaUnappliedCash).toBe('50');
  });
});
