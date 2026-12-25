// @vitest-environment happy-dom
import {afterEach, describe, expect, it, vi} from 'vitest';
import {createApp, nextTick, type App} from 'vue';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  MONTH_CLOSE_BLOCKED_WITH_ACK_MESSAGE,
  MONTH_CLOSE_OLD_CLIENT_READONLY_MESSAGE,
  MONTH_CLOSE_RECONCILE_CHANGED_MESSAGE,
  MONTH_CLOSE_RUN_NOT_FOUND_MESSAGE,
  MONTH_CLOSE_STALE_POLICY_MESSAGE,
  MONTH_CLOSE_WRITE_DISABLED_MESSAGE,
  buildMonthCloseRunPayload,
  computeBudgetVariance,
  parseMonthCloseRunsPayload,
  parseRunSubmitResponse,
  resolveRoleCapabilities,
  validateConsentBeforeSubmit,
  type McConsentDraft,
  type McRunRecord,
  type McRunSubmitResponse,
} from './monthCloseConsent';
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

function makePage(role: string, orgId = 'org_01JTESTA'): Page {
  return {
    orgId,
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

    // Mount as chief_accountant: confirm button hidden, ack input allowed.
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
  });

  it('Z161: verifies BigInt variance -4000000, Jan plan 12000000, lost reply + idempotent C1 replay', async () => {
    const draft = makeDraft();
    expect(computeBudgetVariance(draft.budget)).toEqual({minor: '-4000000', currency: 'RUB'});

    const payload = buildMonthCloseRunPayload('mc-intent-c1', draft);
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
          budgetVariance: {minor: '-4000000', currency: 'RUB'},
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
        budgetVariance: {minor: '-4000000', currency: 'RUB'},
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
          budgetVariance: {minor: '-4000000', currency: 'RUB'},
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

    // Budget variance & Jan 2027 plan rendered.
    const budgetText = el.querySelector('[data-af-mc-budget-summary]')?.textContent ?? '';
    expect(budgetText).toMatch(/[−-]40\s?000,00/);
    expect(budgetText).toContain('2027-01');

    // Confirm C1 -> simulated 503 lost reply -> state becomes unknown_outcome preserving key!
    el.querySelector<HTMLButtonElement>('[data-af-mc-confirm-btn]')?.click();
    await flush();
    expect(el.querySelector('[data-af-mc-attempt="unknown_outcome"]')).not.toBeNull();
    const firstKey = seenKeys[0];

    // Replay with SAME intentKey -> committed M1, idempotencyReplayed=true!
    el.querySelector<HTMLButtonElement>('[data-af-mc-replay-btn]')?.click();
    await flush();
    expect(seenKeys[1]).toBe(firstKey);
    expect(el.querySelector('[data-af-mc-attempt="committed"]')).not.toBeNull();
    expect(el.querySelector('[data-af-mc-attempt-receipt]')?.textContent).toContain('Повтор без новых проводок');
  });

  it('Z164 & Z167: rejects equal-fingerprint reconciliation change, old client v0.9 read-only, legacy v1 run, missing closeRunId 404', async () => {
    // Z167: same financialFingerprint, changed reconciliationDigest stops stale action before replay!
    const changedRec = validateConsentBeforeSubmit(
      makeDraft(),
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
    window.history.replaceState(null, '', '/?section=close&book=RSBU&period=2026-12&mcTab=consent&mcRun=mcr_missing');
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
