// @vitest-environment happy-dom
import {afterEach, describe, expect, it, vi} from 'vitest';
import {createApp, nextTick, type App} from 'vue';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  MONTH_CLOSE_BLOCKED_WITH_ACK_MESSAGE,
  MONTH_CLOSE_CLIENT_VERSION,
  MONTH_CLOSE_FOREIGN_CONSENT_MESSAGE,
  MONTH_CLOSE_OLD_CLIENT_READONLY_MESSAGE,
  MONTH_CLOSE_RECONCILE_CHANGED_MESSAGE,
  MONTH_CLOSE_RUN_NOT_FOUND_MESSAGE,
  MONTH_CLOSE_STALE_POLICY_MESSAGE,
  MONTH_CLOSE_WRITE_DISABLED_MESSAGE,
  buildMonthCloseRunPayload,
  computeBudgetVariance,
  parseMonthCloseConsentDraft,
  parseMonthCloseRunsPayload,
  parseRunSubmitResponse,
  resolveRoleCapabilities,
  toCloseConfirmationV2Wire,
  validateConsentBeforeSubmit,
  type McConsentDraft,
  type McRunRecord,
  type McRunSubmitResponse,
} from './monthCloseConsent';
import {
  PersonaProblem,
  personaTransport,
  type Destination,
  type Page,
  type PersonaTransport,
} from './personaTransport';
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

function makePage(role: string, orgId = 'org_01JTESTA'): Page {
  return {
    orgId,
    actorId: role === 'chief_accountant' ? 'actor_chief_01' : 'actor_cfo_01',
    orgTitle: 'ООО Альфа',
    period: '2026-12',
    role,
    screen: {
      document: {
        schemaJson: {
          schemaId: role === 'chief_accountant' ? 'studio.chief_workbench' : 'studio.cfo_home',
          schemaVersion: 'aifina.ui/v2',
          revisionId: 'rev_01J00000000000000000000001' as UiSchemaV2['revisionId'],
          entityRef: 'fin.month_close',
          brandOklch: ['0.6', '0.12', '250'] as const,
          title: role === 'chief_accountant' ? 'Рабочее место главбуха' : 'Рабочее место CFO',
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

function makeDraft(overrides: Partial<McConsentDraft> = {}): McConsentDraft {
  return {
    orgId: 'org_01JTESTA',
    bookCode: 'RSBU',
    postingPeriod: '2026-12',
    expectedPolicyVersion: 'p7',
    expectedReconciliationDigest: 'rec_sha256_h1',
    expectedFinancialFingerprint: 'fin_sha256_m1',
    budget: {
      budgetVersion: 'v1',
      planAmount: {minor: '10000000', currency: 'RUB'},
      actualAmount: {minor: '6000000', currency: 'RUB'},
      nextPeriodPlan: {minor: '12000000', currency: 'RUB'},
      nextPeriodLabel: '2027-01',
    },
    warningAcks: [],
    hasBlockingFinding: false,
    clientContractVersion: '1.0',
    ...overrides,
  };
}

function makeShellApi(
  role: 'cfo' | 'chief_accountant',
  overrides: Partial<PersonaTransport> = {},
  orgId = 'org_01JTESTA',
): PersonaTransport {
  const dest: Destination = {
    role,
    title: role === 'cfo' ? 'CFO' : 'Главный бухгалтер',
    screenKey: role === 'chief_accountant' ? 'studio.chief_workbench' : 'studio.cfo_home',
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
    screen: async () => makePage(role, orgId),
    search: async () => [],
    post: async () => ({aggregateId: 'doc_1', cmdReceiptId: 'cmd_01J00000000000000000000001'}),
    loadMonthCloseReadiness: async () => ({
      orgId,
      bookCode: 'RSBU',
      bookTitle: 'РСБУ (RSBU)',
      postingPeriod: '2026-12',
      checkVersion: 'chk-v1',
      policyVersion: 'p7',
      passed: true,
      effectivePassed: true,
      legacyV1: false,
      findings: [],
      unmappedLedgerBlockers: [],
      sourceErrors: [],
    }),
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

describe('J12b month-close consent and receipt verification in Vue', () => {
  it('Z160: enforces chief vs cfo permissions, records MC-36 ack, rejects stale p7->p8 and blocking finding', async () => {
    const chiefCaps = resolveRoleCapabilities('chief_accountant');
    const cfoCaps = resolveRoleCapabilities('cfo');
    expect(chiefCaps.canViewReadiness).toBe(true);
    expect(chiefCaps.canConfirmSoftClose).toBe(false);
    expect(cfoCaps.canConfirmSoftClose).toBe(true);

    // Policy changed p7 -> p8 invalidates consent.
    const draftP7 = makeDraft({
      warningAcks: [{ruleCode: 'MC-36', authorId: 'actor_cfo', policyVersion: 'p7', reason: 'approved variance'}],
    });
    const stale = validateConsentBeforeSubmit(
      draftP7,
      {
        policyVersion: 'p8',
        reconciliationDigest: 'rec_sha256_h1',
        financialFingerprint: 'fin_sha256_m1',
        hasBlockingFinding: false,
      },
      cfoCaps,
    );
    expect(stale.ok).toBe(false);
    if (!stale.ok) {
      expect(stale.code).toBe('aifina.ledger.policy_version_stale');
      expect(stale.message).toContain(MONTH_CLOSE_STALE_POLICY_MESSAGE);
    }

    // Blocking finding prevents close even with accepted MC-36 warning ack!
    const blocked = validateConsentBeforeSubmit(
      draftP7,
      {
        policyVersion: 'p7',
        reconciliationDigest: 'rec_sha256_h1',
        financialFingerprint: 'fin_sha256_m1',
        hasBlockingFinding: true,
      },
      cfoCaps,
    );
    expect(blocked.ok).toBe(false);
    if (!blocked.ok) expect(blocked.message).toBe(MONTH_CLOSE_BLOCKED_WITH_ACK_MESSAGE);

    // Mount as chief_accountant: confirm button hidden, ack input allowed with real actorId.
    const el = await mountShell(
      makeShellApi('chief_accountant', {
        loadMonthCloseConsentDraft: async () => makeDraft(),
        listMonthCloseRuns: async () => [],
      }),
    );
    el.querySelector<HTMLButtonElement>('[data-af-section="close"]')?.click();
    await flush();
    el.querySelector<HTMLButtonElement>('[data-af-mc-go-consent]')?.click();
    await flush();
    expect(el.querySelector('[data-af-mc-confirm-btn]')).toBeNull();
    expect(el.querySelector('[data-af-mc-role-note]')?.textContent).toContain('CFO');
    const ackInput = el.querySelector<HTMLInputElement>('[data-af-mc-ack-reason]');
    expect(ackInput).not.toBeNull();
    if (ackInput) {
      ackInput.value = 'approved MC-36 variance';
      ackInput.dispatchEvent(new Event('input', {bubbles: true}));
    }
    el.querySelector<HTMLButtonElement>('[data-af-mc-ack-btn]')?.click();
    await flush();
    const ackText = el.querySelector('[data-af-mc-warning-ack="MC-36"]')?.textContent ?? '';
    expect(ackText).toContain('actor_chief_01');
    expect(ackText).toContain('p7');
    expect(ackText).toContain('approved MC-36 variance');

    // Second amount & DOM stale policy check inside AfPersonaShell: p7 draft vs p8 live snapshot.
    mountedApp?.unmount();
    container?.remove();
    let staleSubmitCalls = 0;
    const secondDraft = makeDraft({
      budget: {
        budgetVersion: 'v1',
        planAmount: {minor: '15000000', currency: 'RUB'},
        actualAmount: {minor: '9500000', currency: 'RUB'},
        nextPeriodPlan: {minor: '18000000', currency: 'RUB'},
        nextPeriodLabel: '2027-01',
      },
    });
    expect(computeBudgetVariance(secondDraft.budget)).toEqual({minor: '-5500000', currency: 'RUB'});
    const el2 = await mountShell(
      makeShellApi('cfo', {
        loadMonthCloseReadiness: async () => ({
          orgId: 'org_01JTESTA',
          bookCode: 'RSBU',
          bookTitle: 'РСБУ (RSBU)',
          postingPeriod: '2026-12',
          checkVersion: 'chk-v2',
          policyVersion: 'p8',
          reconciliationDigest: 'rec_sha256_h1',
          financialFingerprint: 'fin_sha256_m1',
          passed: true,
          effectivePassed: true,
          legacyV1: false,
          findings: [],
          unmappedLedgerBlockers: [],
          sourceErrors: [],
        }),
        loadMonthCloseConsentDraft: async () => secondDraft,
        submitMonthCloseRun: async () => {
          staleSubmitCalls++;
          throw new Error('must not dispatch stale policy confirmation');
        },
        listMonthCloseRuns: async () => [],
      }),
    );
    el2.querySelector<HTMLButtonElement>('[data-af-section="close"]')?.click();
    await flush();
    el2.querySelector<HTMLButtonElement>('[data-af-mc-go-consent]')?.click();
    await flush();
    el2.querySelector<HTMLButtonElement>('[data-af-mc-confirm-btn]')?.click();
    await flush();
    expect(staleSubmitCalls).toBe(0);
    expect(el2.querySelector('[data-af-mc-attempt="rejected"]')?.textContent).toContain(MONTH_CLOSE_STALE_POLICY_MESSAGE);
  });

  it('Z161: verifies BigInt variance -4000000 and second amount -6500000, Jan plans, lost reply + idempotent C1 replay', async () => {
    const scenarios = [
      {
        plan: '10000000',
        actual: '6000000',
        variance: '-4000000',
        nextPlan: '12000000',
        varianceRe: /[−-]40\s?000,00/,
      },
      {
        plan: '20000000',
        actual: '13500000',
        variance: '-6500000',
        nextPlan: '24000000',
        varianceRe: /[−-]65\s?000,00/,
      },
    ] as const;

    for (const s of scenarios) {
      mountedApp?.unmount();
      mountedApp = null;
      container?.remove();
      container = null;

      const draft = makeDraft({
        budget: {
          budgetVersion: 'v1',
          planAmount: {minor: s.plan, currency: 'RUB'},
          actualAmount: {minor: s.actual, currency: 'RUB'},
          nextPeriodPlan: {minor: s.nextPlan, currency: 'RUB'},
          nextPeriodLabel: '2027-01',
        },
      });
      expect(computeBudgetVariance(draft.budget)).toEqual({minor: s.variance, currency: 'RUB'});

      const payload = buildMonthCloseRunPayload('mc-intent-c1', draft, 'actor_cfo_01');
      expect(payload.schemaVersion).toBe('2');
      expect(payload.intentKey).toBe('mc-intent-c1');

      let calls = 0;
      const seenKeys: string[] = [];
      const api = makeShellApi('cfo', {
        loadMonthCloseConsentDraft: async () => draft,
        submitMonthCloseRun: async req => {
          calls++;
          seenKeys.push(req.intentKey);
          if (calls === 1) {
            throw await PersonaProblem.from(
              new Response(
                JSON.stringify({code: 'aifina.service.unavailable', detail: 'reply lost after commit'}),
                {status: 503, headers: {'Content-Type': 'application/json', 'x-request-id': 'req_lost_c1'}},
              ),
            );
          }
          const res: McRunSubmitResponse = {
            closeRunId: 'mcr_01J00000000000000000000001',
            supersededRunId: null,
            intentKey: req.intentKey,
            cmdReceiptId: 'cmd_01J00000000000000000000001',
            status: 'SUCCEEDED',
            outcome: 'EXECUTED_FRESH',
            idempotencyReplayed: true,
            budgetVariance: {minor: s.variance, currency: 'RUB'},
            emittedEntryIds: ['ent_01J00000000000000000000001'],
            policyVersion: 'p7',
          };
          return res;
        },
        lookupMonthCloseActionResult: async req => ({
          found: true,
          status: 'SUCCEEDED',
          closeRunId: 'mcr_01J00000000000000000000001',
          cmdReceiptId: 'cmd_01J00000000000000000000001',
          intentKey: req.intentKey,
          idempotencyReplayed: true,
          budgetVariance: {minor: s.variance, currency: 'RUB'},
        }),
        listMonthCloseRuns: async () => [
          {
            id: 'mcr_01J00000000000000000000001',
            bookCode: 'RSBU',
            postingPeriod: '2026-12',
            status: 'SUCCEEDED',
            originStatus: 'CONFIRMED_V2',
            schemaVersion: 2,
            originConfirmed: true,
            refreshRequired: false,
            detailAllowed: true,
            budgetVersion: 'v1',
            budgetVariance: {minor: s.variance, currency: 'RUB'},
            policyVersion: 'p7',
            intentKey: seenKeys[0] ?? 'mc-intent-c1',
          },
        ],
      });

      const el = await mountShell(api);
      el.querySelector<HTMLButtonElement>('[data-af-section="close"]')?.click();
      await flush();
      el.querySelector<HTMLButtonElement>('[data-af-mc-go-consent]')?.click();
      await flush();

      const budgetText = el.querySelector('[data-af-mc-budget-summary]')?.textContent ?? '';
      expect(budgetText).toMatch(s.varianceRe);
      expect(budgetText).toContain('2027-01');

      el.querySelector<HTMLButtonElement>('[data-af-mc-confirm-btn]')?.click();
      await flush();
      expect(el.querySelector('[data-af-mc-attempt="unknown_outcome"]')).not.toBeNull();
      const firstKey = seenKeys[0];

      el.querySelector<HTMLButtonElement>('[data-af-mc-replay-btn]')?.click();
      await flush();
      expect(seenKeys[1]).toBe(firstKey);
      expect(el.querySelector('[data-af-mc-attempt="committed"]')).not.toBeNull();
      expect(el.querySelector('[data-af-mc-attempt-receipt]')?.textContent).toContain('Повтор без новых проводок');
    }
  });

  it('Z164 & Z167: DOM stops equal-fingerprint reconciliation drift, maps HTTP 426 to read_only_client, restores mcTab/mcRun on popstate', async () => {
    // Second amount in Z167 check: plan 25000000, actual 17500000 -> variance -7500000.
    const driftDraft = makeDraft({
      budget: {
        budgetVersion: 'v1',
        planAmount: {minor: '25000000', currency: 'RUB'},
        actualAmount: {minor: '17500000', currency: 'RUB'},
      },
    });
    expect(computeBudgetVariance(driftDraft.budget)).toEqual({minor: '-7500000', currency: 'RUB'});

    const changedRec = validateConsentBeforeSubmit(
      driftDraft,
      {
        policyVersion: 'p7',
        reconciliationDigest: 'rec_sha256_h2',
        financialFingerprint: 'fin_sha256_m1',
        hasBlockingFinding: false,
      },
      resolveRoleCapabilities('cfo'),
    );
    expect(changedRec.ok).toBe(false);
    if (!changedRec.ok) {
      expect(changedRec.code).toBe('aifina.ledger.reconciliation_changed');
      expect(changedRec.message).toBe(MONTH_CLOSE_RECONCILE_CHANGED_MESSAGE);
    }

    // Z167 DOM path: AfPersonaShell stops submit BEFORE calling API when live snapshot reconciliation changed.
    let driftSubmitCalls = 0;
    const elDrift = await mountShell(
      makeShellApi('cfo', {
        loadMonthCloseReadiness: async () => ({
          orgId: 'org_01JTESTA',
          bookCode: 'RSBU',
          bookTitle: 'РСБУ (RSBU)',
          postingPeriod: '2026-12',
          checkVersion: 'chk-v2',
          policyVersion: 'p7',
          reconciliationDigest: 'rec_sha256_h2',
          financialFingerprint: 'fin_sha256_m1',
          passed: true,
          effectivePassed: true,
          legacyV1: false,
          findings: [],
          unmappedLedgerBlockers: [],
          sourceErrors: [],
        }),
        loadMonthCloseConsentDraft: async () => driftDraft,
        submitMonthCloseRun: async () => {
          driftSubmitCalls++;
          throw new Error('must not dispatch stale reconciliation confirmation');
        },
        listMonthCloseRuns: async () => [],
      }),
    );
    elDrift.querySelector<HTMLButtonElement>('[data-af-section="close"]')?.click();
    await flush();
    elDrift.querySelector<HTMLButtonElement>('[data-af-mc-go-consent]')?.click();
    await flush();
    elDrift.querySelector<HTMLButtonElement>('[data-af-mc-confirm-btn]')?.click();
    await flush();
    expect(driftSubmitCalls).toBe(0);
    expect(elDrift.querySelector('[data-af-mc-attempt="rejected"]')?.textContent).toContain(MONTH_CLOSE_RECONCILE_CHANGED_MESSAGE);

    // Z164: HTTP 426 from backend maps to read_only_client while history remains readable.
    mountedApp?.unmount();
    container?.remove();
    const runs: McRunRecord[] = [
      {
        id: 'mcr_active',
        bookCode: 'RSBU',
        postingPeriod: '2026-12',
        status: 'SUCCEEDED',
        originStatus: 'CONFIRMED_V2',
        schemaVersion: 2,
        originConfirmed: true,
        refreshRequired: false,
        detailAllowed: true,
      },
    ];
    const el426 = await mountShell(
      makeShellApi('cfo', {
        loadMonthCloseConsentDraft: async () => makeDraft(),
        submitMonthCloseRun: async () => {
          throw await PersonaProblem.from(
            new Response(
              JSON.stringify({code: 'aifina.contract.incompatible_version', detail: 'upgrade client'}),
              {status: 426, headers: {'Content-Type': 'application/json', 'x-request-id': 'req_426'}},
            ),
          );
        },
        listMonthCloseRuns: async () => runs,
      }),
    );
    el426.querySelector<HTMLButtonElement>('[data-af-section="close"]')?.click();
    await flush();
    el426.querySelector<HTMLButtonElement>('[data-af-mc-go-consent]')?.click();
    await flush();
    el426.querySelector<HTMLButtonElement>('[data-af-mc-confirm-btn]')?.click();
    await flush();
    expect(el426.querySelector('[data-af-mc-attempt="read_only_client"]')?.textContent).toContain(MONTH_CLOSE_OLD_CLIENT_READONLY_MESSAGE);
    expect(el426.querySelector('[data-af-mc-run="mcr_active"]')).not.toBeNull();

    // Popstate restores mcTab=consent & mcRun=mcr_active AND preserves pending attempt across tab switch.
    el426.querySelector<HTMLButtonElement>('[data-af-mc-select-run="mcr_active"]')?.click();
    await flush();
    expect(window.location.search).toContain('mcRun=mcr_active');
    el426.querySelector<HTMLButtonElement>('[data-af-mc-back-readiness]')?.click();
    await flush();
    expect(el426.querySelector('[data-af-mc-consent]')).toBeNull();
    window.history.replaceState(null, '', '/?section=close&book=RSBU&period=2026-12&mcTab=consent&mcRun=mcr_active');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(el426.querySelector('[data-af-mc-consent]')).not.toBeNull();
    expect(el426.querySelector('[data-af-mc-selected-run="mcr_active"]')).not.toBeNull();
    expect(el426.querySelector('[data-af-mc-attempt="read_only_client"]')).not.toBeNull();

    // Z164: old client 0.9 is read-only.
    const oldCaps = resolveRoleCapabilities('cfo', '0.9');
    expect(oldCaps.canConfirmSoftClose).toBe(false);
    expect(oldCaps.canViewReadiness).toBe(true);
    expect(oldCaps.readOnlyReason).toBe(MONTH_CLOSE_OLD_CLIENT_READONLY_MESSAGE);

    // Z167: legacy run without metadata parsed as LEGACY_V1_UNKNOWN with refreshRequired=true.
    const parsedRuns = parseMonthCloseRunsPayload(
      {
        data: {
          runs: [
            {id: 'mcr_legacy', bookCode: 'RSBU', postingPeriod: '2026-12', status: 'SUCCEEDED'},
            {
              id: 'mcr_m2',
              bookCode: 'RSBU',
              postingPeriod: '2026-12',
              status: 'SUCCEEDED',
              supersededRunId: 'mcr_m1',
              originStatus: 'CONFIRMED_V2',
              schemaVersion: 2,
              reversalCount: 1,
            },
          ],
        },
      },
      {orgId: 'org_01JTESTA', bookCode: 'RSBU', postingPeriod: '2026-12'},
    );
    expect(parsedRuns.ok).toBe(true);
    if (parsedRuns.ok) {
      expect(parsedRuns.runs[0]?.originStatus).toBe('LEGACY_V1_UNKNOWN');
      expect(parsedRuns.runs[0]?.refreshRequired).toBe(true);
      expect(parsedRuns.runs[1]?.reversalCount).toBe(1);
    }

    // Deep link with missing closeRunId shows 404 without substituting active run!
    mountedApp?.unmount();
    container?.remove();
    window.history.replaceState(null, '', '/?section=close&book=RSBU&period=2026-12&mcTab=consent&mcRun=mcr_missing');
    const el = await mountShell(
      makeShellApi('cfo', {
        loadMonthCloseConsentDraft: async () => makeDraft(),
        listMonthCloseRuns: async req => {
          if (req.closeRunId === 'mcr_missing') {
            throw await PersonaProblem.from(
              new Response(
                JSON.stringify({code: 'aifina.ledger.close_run_not_found', detail: 'missing'}),
                {status: 404, headers: {'Content-Type': 'application/json'}},
              ),
            );
          }
          return runs;
        },
      }),
    );
    expect(el.querySelector('[data-af-mc-history-missing]')?.textContent).toContain(MONTH_CLOSE_RUN_NOT_FOUND_MESSAGE);
    expect(el.querySelector('[data-af-mc-selected-run]')).toBeNull();
  });

  it('personaTransport: sends X-Aifina-Client-Version, strict CloseConfirmationV2 wire, and fails closed on incomplete preflight or foreign org', async () => {
    const calls: {url: string; headers: Headers; body: string | undefined}[] = [];
    vi.stubGlobal('fetch', async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
      calls.push({url, headers: new Headers(init?.headers), body: typeof init?.body === 'string' ? init.body : undefined});
      if (url.includes('/preflight?')) {
        return new Response(
          JSON.stringify({
            data: {
              orgId: 'org_01JTESTA',
              bookCode: 'RSBU',
              postingPeriod: '2026-12',
              policyVersion: 'p7',
              reconciliationDigest: 'rec_h1',
              financialFingerprint: 'fin_m1',
              budget: {
                budgetVersion: 'v1',
                planAmount: {minor: '10000000', currency: 'RUB'},
                actualAmount: {minor: '6000000', currency: 'RUB'},
              },
              warningAcks: [],
              findings: [],
              unmappedLedgerBlockers: [],
              sourceErrors: [],
            },
          }),
          {status: 200, headers: {'Content-Type': 'application/json'}},
        );
      }
      if (url.includes('/month-close/runs?')) {
        return new Response(
          JSON.stringify({
            data: {
              runs: [{id: 'mcr_prev', bookCode: 'RSBU', postingPeriod: '2026-12', status: 'SUCCEEDED', originStatus: 'CONFIRMED_V2', schemaVersion: 2}],
            },
          }),
          {status: 200, headers: {'Content-Type': 'application/json'}},
        );
      }
      if (url.includes('/month-close/run')) {
        return new Response(
          JSON.stringify({
            meta: {cmdReceiptId: 'cmd_01J00000000000000000000011', idempotencyReplayed: false},
            data: {closeRunId: 'mcr_m2', intentKey: 'mc-key-v2', status: 'SUCCEEDED', outcome: 'EXECUTED_FRESH', emittedEntryIds: ['ent_2']},
          }),
          {status: 201, headers: {'Content-Type': 'application/json', 'x-idempotency-replayed': 'false'}},
        );
      }
      return new Response(
        JSON.stringify({result: 'accepted', receiptId: 'cmd_01J00000000000000000000011', attemptKey: 'mc-key-v2', objectId: 'mcr_m2', idempotencyReplayed: true}),
        {status: 200, headers: {'Content-Type': 'application/json'}},
      );
    });

    const draft = await personaTransport.loadMonthCloseConsentDraft?.({
      orgId: 'org_01JTESTA',
      bookCode: 'RSBU',
      postingPeriod: '2026-12',
    });
    expect(draft?.expectedPolicyVersion).toBe('p7');
    expect(draft?.expectedPredecessorRunId).toBe('mcr_prev');
    expect(calls[0]?.headers.get('X-Aifina-Client-Version')).toBe(MONTH_CLOSE_CLIENT_VERSION);
    expect(calls[1]?.headers.get('X-Aifina-Client-Version')).toBe(MONTH_CLOSE_CLIENT_VERSION);

    const wireReq = buildMonthCloseRunPayload('mc-key-v2', draft!, 'actor_cfo_01');
    await personaTransport.submitMonthCloseRun?.(wireReq);
    const runCall = calls.find(c => c.url.endsWith('/ledger/month-close/run'));
    expect(runCall?.headers.get('X-Aifina-Client-Version')).toBe('1.0');
    expect(runCall?.headers.get('Idempotency-Key')).toBe('mc-key-v2');
    const parsedBody = JSON.parse(runCall?.body ?? '{}') as Record<string, unknown>;
    expect(parsedBody['readinessSnapshotDigest']).toBe('rec_h1');
    expect(parsedBody['expectedPredecessorRunId']).toBe('mcr_prev');
    expect(parsedBody['warningAcknowledgements']).toEqual([]);
    expect(parsedBody['requireSoftCloseRole']).toBeUndefined();
    expect(parsedBody['warningAcks']).toBeUndefined();
    expect(parsedBody['clientContractVersion']).toBeUndefined();

    // Direct helper check matches strict CloseConfirmationV2 keys.
    expect(Object.keys(toCloseConfirmationV2Wire(wireReq))).not.toContain('supersededRunId');

    await personaTransport.lookupMonthCloseActionResult?.({
      orgId: 'org_01JTESTA',
      intentKey: 'mc-key-v2',
      clientVersion: '0.9',
    });
    const lookupCall = calls.find(c => c.url.includes('/actions/mc-key-v2/result'));
    expect(lookupCall?.headers.get('X-Aifina-Client-Version')).toBe('0.9');

    // Negative cases: incomplete v1 preflight fails closed (422), foreign org rejected (403).
    const incomplete = parseMonthCloseConsentDraft(
      {data: {orgId: 'org_01JTESTA', bookCode: 'RSBU', postingPeriod: '2026-12'}},
      {data: {runs: []}},
      {orgId: 'org_01JTESTA', bookCode: 'RSBU', postingPeriod: '2026-12'},
    );
    expect(incomplete.ok).toBe(false);
    if (!incomplete.ok) expect(incomplete.status).toBe(422);

    const foreign = parseMonthCloseConsentDraft(
      {data: {orgId: 'org_FOREIGN', bookCode: 'RSBU', postingPeriod: '2026-12'}},
      {data: {runs: []}},
      {orgId: 'org_01JTESTA', bookCode: 'RSBU', postingPeriod: '2026-12'},
    );
    expect(foreign.ok).toBe(false);
    if (!foreign.ok) {
      expect(foreign.status).toBe(403);
      expect(foreign.message).toBe(MONTH_CLOSE_FOREIGN_CONSENT_MESSAGE);
    }

    vi.unstubAllGlobals();
  });

  it('rollback write-gate 503 disables new writes while keeping receipt lookup and history readable', async () => {
    const parsedSubmit = parseRunSubmitResponse(
      {
        meta: {cmdReceiptId: 'cmd_01J00000000000000000000009', idempotencyReplayed: true},
        data: {closeRunId: 'mcr_09', intentKey: 'k_09', status: 'SUCCEEDED', outcome: 'EXECUTED_FRESH', emittedEntryIds: ['ent_9']},
      },
      'k_09',
    );
    expect(parsedSubmit?.idempotencyReplayed).toBe(true);

    const el = await mountShell(
      makeShellApi('cfo', {
        loadMonthCloseConsentDraft: async () => makeDraft(),
        submitMonthCloseRun: async () => {
          throw await PersonaProblem.from(
            new Response(
              JSON.stringify({code: 'aifina.ledger.close_intake_disabled', detail: 'disabled'}),
              {status: 503, headers: {'Content-Type': 'application/json'}},
            ),
          );
        },
        lookupMonthCloseActionResult: async req => ({
          found: true,
          status: 'SUCCEEDED',
          closeRunId: 'mcr_01J00000000000000000000001',
          cmdReceiptId: 'cmd_01J00000000000000000000001',
          intentKey: req.intentKey,
          idempotencyReplayed: true,
        }),
        listMonthCloseRuns: async () => [],
      }),
    );
    el.querySelector<HTMLButtonElement>('[data-af-section="close"]')?.click();
    await flush();
    el.querySelector<HTMLButtonElement>('[data-af-mc-go-consent]')?.click();
    await flush();

    el.querySelector<HTMLButtonElement>('[data-af-mc-confirm-btn]')?.click();
    await flush();
    expect(el.querySelector('[data-af-mc-attempt="write_disabled"]')?.textContent).toContain(MONTH_CLOSE_WRITE_DISABLED_MESSAGE);

    // Receipt lookup still succeeds under write-gate rollback!
    el.querySelector<HTMLButtonElement>('[data-af-mc-check-receipt]')?.click();
    await flush();
    expect(el.querySelector('[data-af-mc-attempt="committed"]')).not.toBeNull();
  });
});
