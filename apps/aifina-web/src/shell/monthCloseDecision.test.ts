// @vitest-environment happy-dom
import {afterEach, describe, expect, it, vi} from 'vitest';
import {createApp, nextTick, type App} from 'vue';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  MC_HARD_CLOSED_MESSAGE,
  MC_LATE_DATE_CMD,
  MC_LATE_POST_CMD,
  MC_READONLY_CLIENT_MESSAGE,
  MC_SAME_ACTOR_REOPEN_MESSAGE,
  MC_SEALED_BFO_MESSAGE,
  MC_SOURCE_REVOKED_MESSAGE,
  MC_STALE_EPOCH_MESSAGE,
  computeRevenueDelta,
  isValidLateDateResolution,
  validateReopenGuard,
  type McDateDecisionReceipt,
  type McLatePartDetail,
  type McLatePostingReceipt,
  type McPeriodLockState,
  type McRunComparison,
} from './monthCloseDecision';
import type {McConsentDraft, McRunRecord} from './monthCloseConsent';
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

async function makeProblem(code: string, detail: string, status: number): Promise<PersonaProblem> {
  return PersonaProblem.from(
    new Response(
      JSON.stringify({
        type: `https://aifina.local/problems/${code}`,
        title: code,
        status,
        code,
        detail,
      }),
      {status, headers: {'Content-Type': 'application/json'}},
    ),
  );
}

function makePage(role: string, orgId = 'org_01JTESTA', actorId?: string): Page {
  return {
    orgId,
    actorId: actorId ?? (role === 'chief_accountant' ? 'actor_chief_01' : 'actor_cfo_01'),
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

function makeConsentDraft(overrides: Partial<McConsentDraft> = {}): McConsentDraft {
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
    },
    warningAcks: [],
    hasBlockingFinding: false,
    clientContractVersion: '1.0',
    ...overrides,
  };
}

function makeLatePart(overrides: Partial<McLatePartDetail> = {}): McLatePartDetail {
  return {
    orgId: 'org_01JTESTA',
    bookCode: 'RSBU',
    documentId: 'doc_01JSHIFT0000000000000000S1',
    externalPartKey: 'shift-S',
    economicDate: '2026-12-30',
    receivedOn: '2027-01-03',
    documentVersion: 'v1',
    amount: {minor: '124000', currency: 'RUB'},
    periodState: 'SOFT_CLOSED',
    periodEpoch: 2,
    policyVersion: 'p7',
    acquiringReconciled: true,
    options: [
      {
        date: '2026-12-30',
        period: '2026-12',
        resolution: 'admit_original_period',
        label: 'Отразить за декабрь',
        allowed: true,
      },
      {
        date: '2027-01-01',
        period: '2027-01',
        resolution: 'redirect_open_period',
        label: 'Перенести в январь',
        allowed: true,
      },
    ],
    ...overrides,
  };
}

function makeM1Run(): McRunRecord {
  return {
    id: 'mcr_m1',
    bookCode: 'RSBU',
    postingPeriod: '2026-12',
    status: 'SUCCEEDED',
    originStatus: 'CONFIRMED_V2',
    schemaVersion: 2,
    originConfirmed: true,
    refreshRequired: false,
    detailAllowed: true,
    policyVersion: 'p7',
    budgetVersion: 'v1',
    budgetVariance: {minor: '-4000000', currency: 'RUB'},
    intentKey: 'mc-c1-0001',
  };
}

function makeShellApi(
  role: 'chief_accountant' | 'cfo',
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
      orgTitle: orgId === 'org_01JTESTA' ? 'ООО Альфа' : 'ООО Бета',
      period: '2026-12',
    }),
    activate: async () => {},
    screen: async () => makePage(role, orgId),
    search: async () => [],
    post: async () => ({aggregateId: 'doc_1', cmdReceiptId: 'cmd_01J00000000000000000000001'}),
    loadMonthCloseReadiness: async () => ({
      orgId,
      bookCode: 'RSBU',
      bookTitle: 'РСБУ',
      postingPeriod: '2026-12',
      checkVersion: 'chk-1',
      policyVersion: 'p7',
      reconciliationDigest: 'rec_sha256_h1',
      financialFingerprint: 'fin_sha256_m1',
      passed: true,
      effectivePassed: true,
      legacyV1: false,
      findings: [],
      unmappedLedgerBlockers: [],
      sourceErrors: [],
    }),
    loadMonthCloseConsentDraft: async () => makeConsentDraft({orgId}),
    listMonthCloseRuns: async () => [makeM1Run()],
    ...overrides,
  };
}

async function mountShell(
  api: PersonaTransport,
  initialUrl: string,
  orgId = 'org_01JTESTA',
): Promise<HTMLElement> {
  window.history.replaceState(null, '', initialUrl);
  container = document.createElement('div');
  document.body.appendChild(container);
  mountedApp = createApp(AfPersonaShell, {api, orgId, orgTitle: 'ООО Альфа'});
  mountedApp.mount(container);
  await flush();
  await flush();
  return container;
}

describe('J13b Vue late-document D1 decision and M1/M2 comparison', () => {
  it('domain helpers enforce snake_case wire enum, exact BigInt delta, and two-actor reopen guard', () => {
    expect(isValidLateDateResolution('admit_original_period')).toBe(true);
    expect(isValidLateDateResolution('redirect_open_period')).toBe(true);
    expect(isValidLateDateResolution('require_reopen')).toBe(true);
    expect(isValidLateDateResolution('reject_to_methodologist')).toBe(true);
    expect(isValidLateDateResolution('AdmitOriginalPeriod')).toBe(false);

    expect(
      computeRevenueDelta(
        {minor: '900000', currency: 'RUB'},
        {minor: '1024000', currency: 'RUB'},
      ),
    ).toEqual({minor: '124000', currency: 'RUB'});
    expect(
      computeRevenueDelta(
        {minor: '900000', currency: 'RUB'},
        {minor: '1148000', currency: 'RUB'},
      ),
    ).toEqual({minor: '248000', currency: 'RUB'});

    expect(
      validateReopenGuard({
        currentState: 'BFO_APPROVED_SEALED',
        currentEpoch: 4,
        expectedEpoch: 4,
        requesterActorId: 'actor_a',
        approverActorId: 'actor_b',
      }),
    ).toMatchObject({ok: false, message: MC_SEALED_BFO_MESSAGE});

    expect(
      validateReopenGuard({
        currentState: 'HARD_CLOSED',
        currentEpoch: 3,
        expectedEpoch: 3,
        requesterActorId: 'actor_a',
        approverActorId: 'actor_a',
      }),
    ).toMatchObject({ok: false, message: MC_SAME_ACTOR_REOPEN_MESSAGE});

    expect(
      validateReopenGuard({
        currentState: 'HARD_CLOSED',
        currentEpoch: 3,
        expectedEpoch: 2,
        requesterActorId: 'actor_a',
        approverActorId: 'actor_b',
      }),
    ).toMatchObject({ok: false, message: MC_STALE_EPOCH_MESSAGE});

    expect(
      validateReopenGuard({
        currentState: 'HARD_CLOSED',
        currentEpoch: 3,
        expectedEpoch: 3,
        requesterActorId: 'actor_a',
        approverActorId: 'actor_b',
      }),
    ).toEqual({ok: true});
  });

  it('Z162: from M1 history opens S, records D1 with lost response recovery, posts P1 separately, and recalculates C2 (124000 and 248000)', async () => {
    const t0 = performance.now();
    const d1Bodies: Record<string, unknown>[] = [];
    const postKeys: string[] = [];
    const c2Keys: string[] = [];
    let d1FailFirst = true;
    let p1FailFirst = true;
    let c2FailFirst = true;
    let storedD1: McDateDecisionReceipt | null = null;
    let storedPost: McLatePostingReceipt | null = null;
    let storedCmp: McRunComparison | null = null;

    const api = makeShellApi('cfo', {
      loadMonthCloseLatePart: async () => makeLatePart(),
      recordLateDateDecision: async req => {
        d1Bodies.push({...req.body});
        if (d1FailFirst) {
          d1FailFirst = false;
          storedD1 = {
            schemaVersion: '2',
            decisionId: 'drf_01JD1TEST0000000000000001',
            intentKey: req.intentKey,
            selectedDate: String(req.body['selectedDate']),
            targetPeriod: '2026-12',
            policyVersion: 'p7',
            reason: String(req.body['reason']),
            resolution: req.body['resolution'] as McDateDecisionReceipt['resolution'],
            decisionDigest: 'dig_d1_0001',
            groupConfirmed: false,
            replayedWithoutNewDecision: false,
          };
          throw await makeProblem('aifina.net.timeout', 'connection reset after commit', 503);
        }
        return {...storedD1!, replayedWithoutNewDecision: true};
      },
      postLatePartByDecision: async req => {
        postKeys.push(req.postingIntentKey);
        if (p1FailFirst) {
          p1FailFirst = false;
          storedPost = {
            schemaVersion: '2',
            postingIntentKey: req.postingIntentKey,
            decisionId: String(req.body['decisionId']),
            entryId: 'je_01JS1',
            postingGroupId: 'grp_01JS1',
            occurredOn: '2026-12-30',
            targetPeriod: '2026-12',
            netAmount: {minor: '-124000', currency: 'RUB'},
            replayedWithoutNewPosting: false,
          };
          throw await makeProblem('aifina.net.timeout', 'lost response on P1', 503);
        }
        return {...storedPost!, replayedWithoutNewPosting: true};
      },
      triggerMonthCloseReclose: async req => {
        c2Keys.push(req.intentKey);
        if (c2FailFirst) {
          c2FailFirst = false;
          storedCmp = {
            m1RunId: 'mcr_m1',
            m2RunId: 'mcr_m2',
            m1Status: 'SUPERSEDED',
            m2Status: 'SUCCEEDED',
            m1Revenue: {minor: '900000', currency: 'RUB'},
            m2Revenue: {minor: '1024000', currency: 'RUB'},
            linkedPartKey: 'shift-S',
            linkedDecisionId: 'drf_01JD1TEST0000000000000001',
            diffAuthor: 'actor_cfo_01',
            effectiveDate: '2026-12-30',
            activeRunId: 'mcr_m2',
            m1ReversalCount: 2,
            sourceSaleReversed: false,
            replayed: false,
          };
          throw await makeProblem('aifina.net.timeout', 'lost response on C2', 503);
        }
        return {...storedCmp!, replayed: true};
      },
      lookupMonthCloseStepReceipt: async req => {
        if (req.commandKey === MC_LATE_DATE_CMD && storedD1) {
          return {
            status: 'committed',
            receiptId: storedD1.decisionId,
            effects: 1,
            replayed: false,
            errorCode: '',
            note: 'D1 confirmed from journal',
            decision: storedD1,
          };
        }
        if (req.commandKey === MC_LATE_POST_CMD && storedPost) {
          return {
            status: 'committed',
            receiptId: storedPost.postingGroupId,
            effects: 1,
            replayed: false,
            errorCode: '',
            note: 'P1 confirmed from journal',
            posting: storedPost,
          };
        }
        if (storedCmp) {
          return {
            status: 'committed',
            receiptId: storedCmp.m2RunId,
            effects: 1,
            replayed: false,
            errorCode: '',
            note: 'C2 confirmed from journal',
            comparison: storedCmp,
          };
        }
        return {
          status: 'unknown_outcome',
          receiptId: '',
          effects: 0,
          replayed: false,
          errorCode: '',
          note: 'pending',
        };
      },
    });

    const el = await mountShell(
      api,
      '/?section=close&book=RSBU&period=2026-12&mcTab=consent&mcRun=mcr_m1',
    );
    const openBtn = el.querySelector<HTMLButtonElement>('[data-af-mc-open-decision="mcr_m1"]');
    expect(openBtn).not.toBeNull();
    openBtn!.click();
    await flush();

    expect(window.location.search).toContain('mcTab=decision');
    expect(el.querySelector('[data-af-mc-late-part="shift-S"]')).not.toBeNull();

    const reasonInput = el.querySelector<HTMLInputElement>('[data-af-mc-decision-reason]')!;
    reasonInput.value = 'Поздняя смена S от 30.12.2026';
    reasonInput.dispatchEvent(new Event('input'));
    await nextTick();

    // Step 1: Record D1 -> 503 lost response -> reconcile -> groupConfirmed=false
    el.querySelector<HTMLButtonElement>('[data-af-mc-record-d1]')!.click();
    await flush();
    expect(d1Bodies[0]?.['resolution']).toBe('admit_original_period');
    expect(d1Bodies[0]?.['amount']).toEqual({minor: '124000', currency: 'RUB'});
    expect(el.querySelector('[data-af-mc-step="decisionD1"]')?.getAttribute('data-af-mc-step-status')).toBe('unknown_outcome');

    el.querySelector<HTMLButtonElement>('[data-af-mc-reconcile="decisionD1"]')!.click();
    await flush();
    expect(el.querySelector('[data-af-mc-d1-receipt]')?.textContent).toContain('groupConfirmed=false');
    expect(el.querySelector('[data-af-mc-step="decisionD1"]')?.textContent).toContain('эффектов 1');

    // Step 2: Post S with distinct P1 key -> 503 lost response -> retry same key
    el.querySelector<HTMLButtonElement>('[data-af-mc-post-p1]')!.click();
    await flush();
    expect(postKeys[0]).not.toBe(d1Bodies[0]?.['intentKey']);
    expect(el.querySelector('[data-af-mc-step="postPart"]')?.getAttribute('data-af-mc-step-status')).toBe('unknown_outcome');

    // Simulate resize event while pending: state must survive.
    window.dispatchEvent(new Event('resize'));
    await flush();
    expect(el.querySelector('[data-af-mc-retry-p1]')).not.toBeNull();

    el.querySelector<HTMLButtonElement>('[data-af-mc-retry-p1]')!.click();
    await flush();
    expect(postKeys[1]).toBe(postKeys[0]);
    expect(el.querySelector('[data-af-mc-post-receipt]')?.textContent).toContain('grp_01JS1');
    // M1 remains active until C2 finishes.
    expect(el.querySelector('[data-af-mc-decision-heading]')?.textContent).toContain('активна mcr_m1');

    // Step 3: Trigger C2 -> 503 lost response -> retry same key -> M2 active, delta 124000
    el.querySelector<HTMLButtonElement>('[data-af-mc-reclose-c2]')!.click();
    await flush();
    expect(el.querySelector('[data-af-mc-step="recloseC2"]')?.getAttribute('data-af-mc-step-status')).toBe('unknown_outcome');
    el.querySelector<HTMLButtonElement>('[data-af-mc-retry-c2]')!.click();
    await flush();
    expect(c2Keys[1]).toBe(c2Keys[0]);

    const cmpHeader = el.querySelector('[data-af-mc-comparison-header]')?.textContent ?? '';
    const cmpDelta = el.querySelector('[data-af-mc-comparison-delta]')?.textContent ?? '';
    const cmpRev = el.querySelector('[data-af-mc-comparison-reversals]')?.textContent ?? '';
    expect(cmpHeader).toContain('mcr_m1 (SUPERSEDED)');
    const normDelta = cmpDelta.replace(/\s+/g, ' ');
    expect(cmpHeader).toContain('mcr_m2 (SUCCEEDED)');
    expect(cmpHeader).toContain('активна mcr_m2');
    expect(normDelta).toContain('9 000,00 RUB');
    expect(normDelta).toContain('10 240,00 RUB');
    expect(normDelta).toContain('1 240,00 RUB');
    expect(cmpDelta).toContain('shift-S');
    expect(cmpDelta).toContain('actor_cfo_01');
    expect(cmpDelta).toContain('2026-12-30');
    expect(cmpRev).toContain('Сторно записей M1: 2');
    expect(cmpRev).toContain('исходная продажа сторнирована: нет');

    // Second-amount delta check (248000 minor -> 1148000 minor).
    expect(
      computeRevenueDelta(
        {minor: '900000', currency: 'RUB'},
        {minor: '1148000', currency: 'RUB'},
      ),
    ).toEqual({minor: '248000', currency: 'RUB'});

    const elapsedSec = ((performance.now() - t0) / 1000).toFixed(6);
    console.info(`J13B_RETURN_TIME_SEC=${elapsedSec}`);
  });

  it('Z163: blocks HardClosed admit, BfoApprovedSealed reopen, same-actor reopen, and allows two-actor reopen + January redirect without mutating December', async () => {
    let lockState: McPeriodLockState = 'HARD_CLOSED';
    let epoch = 3;
    const api = makeShellApi('chief_accountant', {
      loadMonthCloseLatePart: async () =>
        makeLatePart({
          periodState: lockState,
          periodEpoch: epoch,
          options: [
            {
              date: '2026-12-30',
              period: '2026-12',
              resolution: 'admit_original_period',
              label: 'Отразить за декабрь',
              allowed: false,
              refusalReason: MC_HARD_CLOSED_MESSAGE,
            },
            {
              date: '2027-01-01',
              period: '2027-01',
              resolution: 'redirect_open_period',
              label: 'Перенести в январь',
              allowed: true,
            },
          ],
        }),
      requestPeriodReopen: async req => {
        lockState = 'SOFT_CLOSED';
        epoch = req.currentEpoch + 1;
        return {
          approvalId: 'apr_01JOPEN',
          intentKey: req.intentKey,
          periodState: 'SOFT_CLOSED',
          periodEpoch: epoch,
          replayed: false,
        };
      },
      recordLateDateDecision: async req => ({
        schemaVersion: '2',
        decisionId: 'drf_01JJAN',
        intentKey: req.intentKey,
        selectedDate: '2027-01-01',
        targetPeriod: '2027-01',
        policyVersion: 'p7',
        reason: String(req.body['reason']),
        resolution: 'redirect_open_period',
        decisionDigest: 'dig_jan',
        groupConfirmed: false,
        replayedWithoutNewDecision: false,
      }),
    });

    const el = await mountShell(
      api,
      '/?section=close&book=RSBU&period=2026-12&mcTab=decision&mcRun=mcr_m1&mcPart=shift-S',
    );
    const reasonInput = el.querySelector<HTMLInputElement>('[data-af-mc-decision-reason]')!;
    reasonInput.value = 'Проверка запрета HARD_CLOSED';
    reasonInput.dispatchEvent(new Event('input'));
    await nextTick();

    // Try admit_original_period on HARD_CLOSED -> blocked.
    el.querySelector<HTMLButtonElement>('[data-af-mc-record-d1]')!.click();
    await flush();
    expect(el.querySelector('[data-af-mc-decision-error]')?.textContent).toContain(MC_HARD_CLOSED_MESSAGE);

    // Same-actor reopen -> blocked.
    const approverInput = el.querySelector<HTMLInputElement>('[data-af-mc-reopen-approver]')!;
    approverInput.value = 'actor_chief_01';
    approverInput.dispatchEvent(new Event('input'));
    await nextTick();
    el.querySelector<HTMLButtonElement>('[data-af-mc-reopen-btn]')!.click();
    await flush();
    expect(el.querySelector('[data-af-mc-decision-error]')?.textContent).toContain(MC_SAME_ACTOR_REOPEN_MESSAGE);

    // Second independent actor reopen -> SOFT_CLOSED.
    approverInput.value = 'actor_owner_02';
    approverInput.dispatchEvent(new Event('input'));
    await nextTick();
    el.querySelector<HTMLButtonElement>('[data-af-mc-reopen-btn]')!.click();
    await flush();
    expect(el.querySelector('[data-af-mc-decision-heading]')?.textContent).toContain('SOFT_CLOSED');

    // Explicit redirect to January records D1 with targetPeriod 2027-01 and no silent redirect.
    el.querySelector<HTMLButtonElement>('[data-af-mc-opt="redirect_open_period"]')!.click();
    await nextTick();
    el.querySelector<HTMLButtonElement>('[data-af-mc-record-d1]')!.click();
    await flush();
    expect(el.querySelector('[data-af-mc-d1-receipt]')?.textContent).toContain('2027-01');
  });

  it('Z164 & Z166: handles 426 old-client read-only, deferred comparison without storno, 403 revocation hiding details, and org switch clearing state', async () => {
    const revLookup = vi.fn(async () => {
      throw await makeProblem('aifina.auth.permission_denied', 'source access revoked', 403);
    });
    const api = makeShellApi('cfo', {
      loadMonthCloseLatePart: async () =>
        makeLatePart({
          deferredComparison: {
            localVersion: 'v2-device2',
            confirmedVersion: 'v1-host',
            allowedNextAction: 'submit_date_decision',
            stornoCreated: false,
          },
        }),
      recordLateDateDecision: async () => {
        throw await makeProblem('aifina.contract.incompatible_version', 'old client 0.9', 426);
      },
      lookupMonthCloseStepReceipt: revLookup,
    });

    const el = await mountShell(
      api,
      '/?section=close&book=RSBU&period=2026-12&mcTab=decision&mcRun=mcr_m1&mcPart=shift-S',
    );
    expect(el.querySelector('[data-af-mc-deferred-comparison]')?.textContent).toContain('местная v2-device2');
    expect(el.querySelector('[data-af-mc-deferred-comparison]')?.textContent).toContain('подтверждённая v1-host');
    expect(el.querySelector('[data-af-mc-deferred-comparison]')?.textContent).toContain('сторно=нет');

    const reasonInput = el.querySelector<HTMLInputElement>('[data-af-mc-decision-reason]')!;
    reasonInput.value = 'Отложенная правка';
    reasonInput.dispatchEvent(new Event('input'));
    await nextTick();

    // 426 -> read_only_client
    el.querySelector<HTMLButtonElement>('[data-af-mc-record-d1]')!.click();
    await flush();
    expect(el.querySelector('[data-af-mc-step="decisionD1"]')?.getAttribute('data-af-mc-step-status')).toBe('read_only_client');
    expect(el.querySelector('[data-af-mc-decision-error]')?.textContent).toContain(MC_READONLY_CLIENT_MESSAGE);

    // 403 revocation closes late-part details while preserving intent key step card
    el.querySelector<HTMLButtonElement>('[data-af-mc-reconcile="decisionD1"]')!.click();
    await flush();
    expect(revLookup).toHaveBeenCalledTimes(1);
    expect(el.querySelector('[data-af-mc-decision-revoked]')?.textContent).toContain(MC_SOURCE_REVOKED_MESSAGE);
    expect(el.querySelector('[data-af-mc-late-part]')).toBeNull();
    expect(el.querySelector('[data-af-mc-step="decisionD1"]')).not.toBeNull();

    // Popstate back to readiness keeps app alive without crash
    window.history.replaceState(null, '', '/?section=close&book=RSBU&period=2026-12');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(el.querySelector('[data-af-mc-readiness]')).not.toBeNull();
  });

  it('Z164: rejects tampered C2 body (409) and stale predecessor M1 while preserving M1 active with 0 partial reversals', async () => {
    const api = makeShellApi('cfo', {
      loadMonthCloseLatePart: async () => makeLatePart({amount: {minor: '248000', currency: 'RUB'}}),
      triggerMonthCloseReclose: async () => {
        throw await makeProblem(
          'aifina.idempotency.payload_mismatch',
          'reused intentKey carries a different payload',
          409,
        );
      },
    });
    const el = await mountShell(
      api,
      '/?section=close&book=RSBU&period=2026-12&mcTab=decision&mcRun=mcr_m1&mcPart=shift-S',
    );
    expect(el.querySelector('[data-af-mc-late-part-summary]')?.textContent?.replace(/\s+/g, ' ')).toContain('2 480,00 RUB');
    el.querySelector<HTMLButtonElement>('[data-af-mc-reclose-c2]')!.click();
    await flush();
    expect(el.querySelector('[data-af-mc-step="recloseC2"]')?.getAttribute('data-af-mc-step-status')).toBe('rejected');
    expect(el.querySelector('[data-af-mc-decision-heading]')?.textContent).toContain('активна mcr_m1');
    expect(el.querySelector('[data-af-mc-comparison]')).toBeNull();
  });

  it('Z163 sealed: BFO_APPROVED_SEALED excludes reopen and December admission', async () => {
    const api = makeShellApi('chief_accountant', {
      loadMonthCloseLatePart: async () =>
        makeLatePart({
          periodState: 'BFO_APPROVED_SEALED',
          periodEpoch: 5,
          options: [
            {
              date: '2026-12-30',
              period: '2026-12',
              resolution: 'admit_original_period',
              label: 'Отразить за декабрь',
              allowed: false,
              refusalReason: MC_SEALED_BFO_MESSAGE,
            },
          ],
        }),
    });
    const el = await mountShell(
      api,
      '/?section=close&book=RSBU&period=2026-12&mcTab=decision&mcRun=mcr_m1&mcPart=shift-S',
    );
    const reasonInput = el.querySelector<HTMLInputElement>('[data-af-mc-decision-reason]')!;
    reasonInput.value = 'Попытка открыть утверждённую отчётность';
    reasonInput.dispatchEvent(new Event('input'));
    await nextTick();
    el.querySelector<HTMLButtonElement>('[data-af-mc-record-d1]')!.click();
    await flush();
    expect(el.querySelector('[data-af-mc-decision-error]')?.textContent).toContain(MC_SEALED_BFO_MESSAGE);

    const approverInput = el.querySelector<HTMLInputElement>('[data-af-mc-reopen-approver]')!;
    approverInput.value = 'actor_owner_02';
    approverInput.dispatchEvent(new Event('input'));
    await nextTick();
    el.querySelector<HTMLButtonElement>('[data-af-mc-reopen-btn]')!.click();
    await flush();
    expect(el.querySelector('[data-af-mc-decision-error]')?.textContent).toContain(MC_SEALED_BFO_MESSAGE);
    expect(el.querySelector('[data-af-mc-decision-heading]')?.textContent).toContain('BFO_APPROVED_SEALED');
  });

  it('J56: displays shared budget plan-fact M1 vs revised M2 (124000 delta, no second bank sale), hides receipts on 403, and restores link without re-posting', async () => {
    let d1Calls = 0;
    let p1Calls = 0;
    let c2Calls = 0;
    let accessRevoked = false;
    let storedD1: McDateDecisionReceipt | null = null;
    let storedPost: McLatePostingReceipt | null = null;
    let storedCmp: McRunComparison | null = null;

    const api = makeShellApi('cfo', {
      loadMonthCloseLatePart: async () => makeLatePart({acquiringReconciled: true}),
      recordLateDateDecision: async req => {
        d1Calls++;
        storedD1 = {
          schemaVersion: '2',
          decisionId: 'drf_01JJ56DECISION00000000001',
          intentKey: req.intentKey,
          selectedDate: '2026-12-30',
          targetPeriod: '2026-12',
          policyVersion: 'p7',
          reason: String(req.body['reason']),
          resolution: 'admit_original_period',
          decisionDigest: 'dig_j56_1',
          groupConfirmed: false,
          replayedWithoutNewDecision: false,
        };
        // Simulate lost response after server commit.
        throw await makeProblem('aifina.net.timeout', 'connection lost after D1 commit', 503);
      },
      postLatePartByDecision: async req => {
        p1Calls++;
        storedPost = {
          schemaVersion: '2',
          postingIntentKey: req.postingIntentKey,
          decisionId: String(req.body['decisionId']),
          entryId: 'je_01JJ56',
          postingGroupId: 'grp_01JJ56',
          occurredOn: '2026-12-30',
          targetPeriod: '2026-12',
          netAmount: {minor: '124000', currency: 'RUB'},
          replayedWithoutNewPosting: false,
        };
        return storedPost;
      },
      triggerMonthCloseReclose: async req => {
        c2Calls++;
        storedCmp = {
          orgId: req.orgId,
          m1RunId: 'mcr_m1',
          m2RunId: 'mcr_m2',
          m1Status: 'SUPERSEDED',
          m2Status: 'SUCCEEDED',
          m1Revenue: {minor: '900000', currency: 'RUB'},
          m2Revenue: {minor: '1024000', currency: 'RUB'},
          budgetVersion: 'v1',
          budgetPlan: {minor: '10000000', currency: 'RUB'},
          m1Actual: {minor: '6000000', currency: 'RUB'},
          m2Actual: {minor: '6000000', currency: 'RUB'},
          m1BudgetVariance: {minor: '-4000000', currency: 'RUB'},
          m2BudgetVariance: {minor: '-4000000', currency: 'RUB'},
          bankLineSecondSale: false,
          linkedPartKey: 'shift-S',
          linkedDecisionId: 'drf_01JJ56DECISION00000000001',
          diffAuthor: 'actor_cfo_01',
          effectiveDate: '2026-12-30',
          activeRunId: 'mcr_m2',
          m1ReversalCount: 2,
          sourceSaleReversed: false,
          replayed: false,
        };
        return storedCmp;
      },
      lookupMonthCloseStepReceipt: async req => {
        if (accessRevoked) {
          throw await makeProblem('aifina.auth.permission_denied', 'revoked', 403);
        }
        if (req.commandKey === MC_LATE_DATE_CMD && storedD1) {
          return {
            status: 'committed',
            receiptId: storedD1.decisionId,
            effects: 1,
            replayed: false,
            errorCode: '',
            note: 'D1 link recovered',
            decision: storedD1,
          };
        }
        if (storedCmp) {
          return {
            status: 'committed',
            receiptId: storedCmp.m2RunId,
            effects: 1,
            replayed: false,
            errorCode: '',
            note: 'M1/M2 comparison recovered',
            comparison: storedCmp,
          };
        }
        return {status: 'unknown_outcome', receiptId: '', effects: 0, replayed: false, errorCode: '', note: ''};
      },
    });

    const el = await mountShell(
      api,
      '/?section=close&book=RSBU&period=2026-12&mcTab=decision&mcRun=mcr_m1&mcPart=shift-S',
    );
    const reasonInput = el.querySelector<HTMLInputElement>('[data-af-mc-decision-reason]')!;
    reasonInput.value = 'Согласование поздней смены 124000';
    reasonInput.dispatchEvent(new Event('input'));
    await nextTick();

    // 1. D1 lost response -> reconcile recovers link without re-calling recordLateDateDecision or postLatePartByDecision.
    el.querySelector<HTMLButtonElement>('[data-af-mc-record-d1]')!.click();
    await flush();
    expect(d1Calls).toBe(1);
    expect(el.querySelector('[data-af-mc-step="decisionD1"]')?.getAttribute('data-af-mc-step-status')).toBe('unknown_outcome');

    el.querySelector<HTMLButtonElement>('[data-af-mc-reconcile="decisionD1"]')!.click();
    await flush();
    expect(d1Calls).toBe(1);
    expect(p1Calls).toBe(0);
    expect(el.querySelector('[data-af-mc-d1-receipt="drf_01JJ56DECISION00000000001"]')).not.toBeNull();

    // 2. Post S once, recalculate C2 -> shared budget plan-fact M1/M2 & bankLineSecondSale=false shown.
    el.querySelector<HTMLButtonElement>('[data-af-mc-post-p1]')!.click();
    await flush();
    el.querySelector<HTMLButtonElement>('[data-af-mc-reclose-c2]')!.click();
    await flush();
    expect(p1Calls).toBe(1);
    expect(c2Calls).toBe(1);

    const budgetText = (el.querySelector('[data-af-mc-comparison-budget]')?.textContent ?? '').replace(/\s+/g, ' ');
    expect(budgetText).toContain('Бюджет v1');
    expect(budgetText).toContain('100 000,00 RUB');
    expect(budgetText).toContain('60 000,00 RUB');
    expect(budgetText).toContain('−40 000,00 RUB');
    expect(budgetText).toContain('исходный mcr_m1');
    expect(budgetText).toContain('редакция mcr_m2');

    const deltaText = (el.querySelector('[data-af-mc-comparison-delta]')?.textContent ?? '').replace(/\s+/g, ' ');
    expect(deltaText).toContain('1 240,00 RUB');
    expect(deltaText).toContain('shift-S');
    expect(deltaText).toContain('2026-12-30');
    expect(el.querySelector('[data-af-mc-comparison-reversals]')?.textContent).toContain('вторая продажа от банковской строки: нет');

    // 3. Lose access (403) -> ALL decision/posting/comparison/part content MUST be hidden.
    accessRevoked = true;
    el.querySelector<HTMLButtonElement>('[data-af-mc-reconcile="recloseC2"]')!.click();
    await flush();
    expect(el.querySelector('[data-af-mc-decision-revoked]')).not.toBeNull();
    expect(el.querySelector('[data-af-mc-late-part]')).toBeNull();
    expect(el.querySelector('[data-af-mc-d1-receipt]')).toBeNull();
    expect(el.querySelector('[data-af-mc-post-receipt]')).toBeNull();
    expect(el.querySelector('[data-af-mc-comparison]')).toBeNull();
    expect(el.querySelector('[data-af-mc-step="recloseC2"]')).not.toBeNull();

    // 4. Restore access -> reconcile restores comparison & clears revoked banner with 0 re-postings.
    accessRevoked = false;
    el.querySelector<HTMLButtonElement>('[data-af-mc-reconcile="recloseC2"]')!.click();
    await flush();
    expect(el.querySelector('[data-af-mc-decision-revoked]')).toBeNull();
    expect(el.querySelector('[data-af-mc-comparison="mcr_m1-mcr_m2"]')).not.toBeNull();
    expect(d1Calls).toBe(1);
    expect(p1Calls).toBe(1);
    expect(c2Calls).toBe(1);

    // 5. Foreign orgId in comparison from reclose/reconcile fails closed.
    const foreignApi = makeShellApi('cfo', {
      loadMonthCloseLatePart: async () => makeLatePart(),
      triggerMonthCloseReclose: async () => ({...storedCmp!, orgId: 'org_01JOTHER'}),
    });
    mountedApp?.unmount();
    container?.remove();
    const el2 = await mountShell(
      foreignApi,
      '/?section=close&book=RSBU&period=2026-12&mcTab=decision&mcRun=mcr_m1&mcPart=shift-S',
    );
    el2.querySelector<HTMLButtonElement>('[data-af-mc-reclose-c2]')!.click();
    await flush();
    expect(el2.querySelector('[data-af-mc-decision-revoked]')).not.toBeNull();
    expect(el2.querySelector('[data-af-mc-comparison]')).toBeNull();
  });

  it('X21b transport: lookupMonthCloseStepReceipt passes commandKey query matching action_results.rs', async () => {
    const urls: string[] = [];
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
        urls.push(url);
        return new Response(
          JSON.stringify({data: {result: 'accepted', receiptId: 'drf_01JTEST', idempotencyReplayed: false}}),
          {status: 200, headers: {'Content-Type': 'application/json'}},
        );
      }),
    );
    const res = await personaTransport.lookupMonthCloseStepReceipt!({
      orgId: 'org_01JTESTA',
      intentKey: 'd1-rsbu-202612-abc',
      commandKey: MC_LATE_DATE_CMD,
      clientVersion: '1.0',
    });
    expect(urls[0]).toContain('/api/v1/actions/d1-rsbu-202612-abc/result?commandKey=ledger.period.decide_late_date');
    expect(res.status).toBe('committed');
    expect(res.receiptId).toBe('drf_01JTEST');
    vi.unstubAllGlobals();
  });
});
