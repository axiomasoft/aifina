// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {
  PersonaProblem,
  personaTransport,
  type Destination,
  type Draft,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import {clearAllStoredAttempts, loadStoredAttempts, saveStoredAttempts} from '../workbench/postAttempts';
import type {SeatLeaseApi, SeatLeaseGrant} from '../transport/seatLease';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const ACTOR_A = 'act_01J00000000000000000000001';
const ACTOR_B = 'act_01J00000000000000000000002';
const DOC_17 = 'doc_01J00000000000000000000017';
const DOC_99 = 'doc_01J00000000000000000000099';
const CMD_RECEIPT = 'cmd_01J00000000000000000000017';
const JRN_17 = 'jrn_01J00000000000000000000017';
const LEASE_1 = 'lse_01J00000000000000000000001';

const CHIEF: Destination = {role: 'chief_accountant', screenKey: 'studio.chief_workbench', title: 'Главбух'};

function makeDraft(overrides: Partial<Draft> = {}): Draft {
  return {
    id: DOC_17,
    orgId: ORG_A,
    cmdId: CMD_RECEIPT,
    revision: 1,
    idempotencyKey: 'idem-a09-doc17-r1',
    date: '2026-12-20',
    number: 'СЕКРЕТНЫЙ-СЧЁТ-А-17',
    ocrBoxes: [],
    lines: [{id: 'l1', amount: {minor: '987654', currency: 'RUB'}, description: 'Позиция А'}],
    resources: {l1: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1'}},
    ...overrides,
  };
}

function makePage(orgId: string, drafts: Draft[]): Page {
  return {
    orgId,
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    drafts,
    queueCount: drafts.length,
    queueComplete: true,
    queueEmptyConfirmed: drafts.length === 0,
    dimensions: [
      {warehouse: 'wh_1', variant: 'sku_1'},
      {warehouse: 'wh_2', variant: 'sku_2'},
    ],
  };
}

function makeGrant(): SeatLeaseGrant {
  return {
    leaseId: LEASE_1,
    leaseToken: 'tok_secret_a09_hidden',
    fencingSeq: 1,
    poolEpoch: 1,
    placementEpoch: 1,
    heartbeatAfterSec: 30,
    expiresAtSecs: Math.floor(Date.now() / 1000) + 180,
  };
}

async function problem(status: number, code: string, requestId: string): Promise<PersonaProblem> {
  return PersonaProblem.from(new Response(JSON.stringify({code, status, detail: 'СЕКРЕТНЫЙ-СЧЁТ-А-17 987654'}), {
    status,
    headers: {'content-type': 'application/problem+json', 'x-request-id': requestId},
  }));
}

afterEach(() => {
  document.body.innerHTML = '';
  try { sessionStorage?.clear(); } catch { /* ignore */ }
  clearAllStoredAttempts();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('A09 return command reconciliation (F8/F9)', () => {
  it('parses real action_results envelope fields, verifies recipient/org/doc/key, and reads document before showing result', async () => {
    const draft = makeDraft();
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes('/api/v1/actions/idem-a09-doc17-r1/result')) {
        return Response.json({
          contractVersion: '1',
          envelopeKind: 'action_result',
          orgId: ORG_A,
          subjectId: ACTOR_A,
          objectId: DOC_17,
          attemptKey: draft.idempotencyKey,
          receiptId: CMD_RECEIPT,
          result: 'accepted',
          effects: 1,
          revision: 1,
        });
      }
      if (url.includes(`/api/v1/docs/primary/${DOC_17}`)) {
        return Response.json({data: draft});
      }
      if (url.includes('/api/v1/ui/screens/studio.journal')) {
        return Response.json({data: {entries: [{journalEntryId: JRN_17, bookCode: 'RSBU', orgId: ORG_A, cmdReceiptId: CMD_RECEIPT}]}});
      }
      return Response.json({code: 'not_found'}, {status: 404, headers: {'content-type': 'application/problem+json'}});
    });
    vi.stubGlobal('fetch', fetchMock);

    const rec = await personaTransport.reconcilePost!(DOC_17, 1, draft.idempotencyKey);
    expect(rec.outcome).toBe('posted');
    if (rec.outcome === 'posted') {
      expect(rec.orgId).toBe(ORG_A);
      expect(rec.subjectId).toBe(ACTOR_A);
      expect(rec.cmdReceiptId).toBe(CMD_RECEIPT);
      expect(rec.journalEntryId).toBe(JRN_17);
      expect(rec.draft?.id).toBe(DOC_17);
    }

    // Now test mismatched subjectId (wrong recipient) in DetailSplitDocWorkbench -> hides content, locks retry!
    saveStoredAttempts(ORG_A, {
      [DOC_17]: {
        docId: DOC_17,
        orgId: ORG_A,
        actorId: ACTOR_A,
        revision: 1,
        idempotencyKey: draft.idempotencyKey,
        cmdId: CMD_RECEIPT,
        state: 'uncertain',
        cmdReceiptId: '',
        journalEntryId: null,
        reason: 'Оборван ответ',
        requestId: '',
      },
    });
    const post = vi.fn(async () => ({aggregateId: DOC_17, cmdReceiptId: CMD_RECEIPT}));
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(ORG_A, []),
      search: async () => [],
      post,
      reconcilePost: vi.fn(async () => ({
        outcome: 'posted' as const,
        orgId: ORG_A,
        subjectId: ACTOR_B,
        docId: DOC_17,
        idempotencyKey: draft.idempotencyKey,
        cmdReceiptId: CMD_RECEIPT,
        journalEntryId: JRN_17,
        draft,
      })),
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage(ORG_A, []),
      api,
      active: true,
      orgId: ORG_A,
      actorId: ACTOR_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await nextTick();
      [...host.querySelectorAll('button')].find(b => b.textContent?.includes('Проверить результат'))!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="auth"]')).toBeTruthy());
      expect(host.textContent).not.toContain('СЕКРЕТНЫЙ-СЧЁТ-А-17');
      expect(host.textContent).not.toContain('9 876,54');
      expect(post).not.toHaveBeenCalled();
    } finally {
      app.unmount();
    }
  });

  it('keeps input and retry locked on mismatched docId/key and on outcome=draft without re-reading server document', async () => {
    const draft = makeDraft();
    let reconcileMode: 'wrong_doc' | 'wrong_key' | 'draft_unread' | 'draft_read' = 'wrong_doc';
    const post = vi.fn(async () => {
      throw new TypeError('network cut');
    });
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(ORG_A, [draft]),
      search: async () => [],
      post,
      reconcilePost: vi.fn(async () => {
        if (reconcileMode === 'wrong_doc') {
          return {outcome: 'posted' as const, orgId: ORG_A, subjectId: ACTOR_A, docId: DOC_99, idempotencyKey: draft.idempotencyKey, cmdReceiptId: CMD_RECEIPT};
        }
        if (reconcileMode === 'wrong_key') {
          return {outcome: 'posted' as const, orgId: ORG_A, subjectId: ACTOR_A, docId: DOC_17, idempotencyKey: 'idem-other', cmdReceiptId: CMD_RECEIPT};
        }
        if (reconcileMode === 'draft_unread') {
          return {outcome: 'draft' as const, orgId: ORG_A, subjectId: ACTOR_A, docId: DOC_17, idempotencyKey: draft.idempotencyKey, revision: 1};
        }
        return {outcome: 'draft' as const, orgId: ORG_A, subjectId: ACTOR_A, docId: DOC_17, idempotencyKey: draft.idempotencyKey, revision: 1, draft};
      }),
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage(ORG_A, [draft]),
      api,
      active: true,
      orgId: ORG_A,
      actorId: ACTOR_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await nextTick();
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-attempt-doc="${DOC_17}"]`)?.getAttribute('data-af-attempt-state')).toBe('uncertain'));
      expect(post).toHaveBeenCalledTimes(1);

      const checkBtn = () => [...host.querySelectorAll('button')].find(b => b.textContent?.includes('Проверить результат'))!;

      // 1) Wrong objectId -> stays uncertain, retry locked.
      checkBtn().click();
      await vi.waitFor(() => expect(host.textContent).toContain('другому документу'));
      expect(host.querySelector(`[data-af-attempt-doc="${DOC_17}"]`)?.getAttribute('data-af-attempt-state')).toBe('uncertain');
      expect(host.querySelector('#axf-doc_number')).toBeNull();

      // 2) Wrong idempotencyKey -> stays uncertain, retry locked.
      reconcileMode = 'wrong_key';
      checkBtn().click();
      await vi.waitFor(() => expect(host.textContent).toContain('Ключ квитанции не совпадает'));
      expect(host.querySelector(`[data-af-attempt-doc="${DOC_17}"]`)?.getAttribute('data-af-attempt-state')).toBe('uncertain');

      // 3) Rejected without reading server draft -> MUST NOT unlock input yet!
      reconcileMode = 'draft_unread';
      checkBtn().click();
      await vi.waitFor(() => expect(host.textContent).toContain('ещё не прочитан с сервера'));
      expect(host.querySelector(`[data-af-attempt-doc="${DOC_17}"]`)?.getAttribute('data-af-attempt-state')).toBe('uncertain');
      expect(host.querySelector('#axf-doc_number')).toBeNull();

      // 4) Server draft IS read with matching org/rev -> restores input with original idempotencyKey.
      reconcileMode = 'draft_read';
      checkBtn().click();
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('СЕКРЕТНЫЙ-СЧЁТ-А-17'));
      expect(post).toHaveBeenCalledTimes(1);
    } finally {
      app.unmount();
    }
  });

  it('on membership loss (403) during reconciliation shows support reference without any document content and blocks retry', async () => {
    const draft = makeDraft();
    const post = vi.fn(async () => {
      throw new TypeError('network cut');
    });
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(ORG_A, [draft]),
      search: async () => [],
      post,
      reconcilePost: vi.fn(async () => {
        throw await problem(403, 'aifina.auth.permission_denied', 'req-a09-revoked-403');
      }),
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage(ORG_A, [draft]),
      api,
      active: true,
      orgId: ORG_A,
      actorId: ACTOR_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await nextTick();
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-attempt-doc="${DOC_17}"]`)).toBeTruthy());

      [...host.querySelectorAll('button')].find(b => b.textContent?.includes('Проверить результат'))!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="auth"]')).toBeTruthy());

      // Support reference present, ZERO document title/number/amounts/lines leaked, request-access visible!
      const errText = host.querySelector('[data-af-workbench-error="auth"]')?.textContent ?? '';
      expect(errText).toContain('req-a09-revoked-403');
      expect(errText).not.toContain('СЕКРЕТНЫЙ-СЧЁТ-А-17');
      expect(errText).not.toContain('987654');
      expect(host.textContent).not.toContain('СЕКРЕТНЫЙ-СЧЁТ-А-17');
      expect(host.textContent).not.toContain('9 876,54');
      expect(host.textContent).not.toContain('Позиция А');
      expect(host.querySelector('[data-af-request-access]')).toBeTruthy();
      expect(host.querySelector(`[data-af-attempt-doc="${DOC_17}"]`)).toBeNull();
      expect(post).toHaveBeenCalledTimes(1);
    } finally {
      app.unmount();
    }
  });

  it('isolates Company B from Company A attempts and recovers receipt in A with seat lease without repeating post (F8/F9)', async () => {
    const draft = makeDraft();
    saveStoredAttempts(ORG_A, {
      [DOC_17]: {
        docId: DOC_17,
        orgId: ORG_A,
        actorId: ACTOR_A,
        revision: 1,
        idempotencyKey: draft.idempotencyKey,
        cmdId: CMD_RECEIPT,
        state: 'uncertain',
        cmdReceiptId: '',
        journalEntryId: null,
        reason: 'Оборван ответ',
        requestId: '',
      },
    });

    // Company B sees zero attempts from Company A.
    expect(loadStoredAttempts(ORG_B, undefined, ACTOR_B)).toEqual({});

    const seats: SeatLeaseApi = {
      active: vi.fn(async () => []),
      acquire: vi.fn(async () => makeGrant()),
      heartbeat: vi.fn(async g => g),
      release: vi.fn(async () => {}),
    };
    const post = vi.fn(async () => ({aggregateId: DOC_17, cmdReceiptId: CMD_RECEIPT}));
    const reconcilePost = vi.fn(async () => ({
      outcome: 'posted' as const,
      orgId: ORG_A,
      subjectId: ACTOR_A,
      docId: DOC_17,
      idempotencyKey: draft.idempotencyKey,
      cmdReceiptId: CMD_RECEIPT,
      journalEntryId: JRN_17,
      draft,
    }));
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(ORG_A, []),
      search: async () => [],
      post,
      reconcilePost,
      seats,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage(ORG_A, []),
      api,
      active: true,
      orgId: ORG_A,
      actorId: ACTOR_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await nextTick();
      [...host.querySelectorAll('button')].find(b => b.textContent?.includes('Проверить результат'))!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-attempt-doc="${DOC_17}"]`)?.getAttribute('data-af-attempt-state')).toBe('posted'));
      expect(reconcilePost).toHaveBeenCalledTimes(1);
      expect(post).not.toHaveBeenCalled();
      expect(host.textContent).toContain(CMD_RECEIPT);
      expect(host.textContent).toContain(JRN_17);
    } finally {
      app.unmount();
    }
  });
});
