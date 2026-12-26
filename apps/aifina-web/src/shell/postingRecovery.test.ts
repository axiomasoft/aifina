// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {
  PersonaProblem,
  personaTransport,
  type Ack,
  type Draft,
  type Page,
  type PersonaTransport,
  type ReconcileResult,
} from './personaTransport';
import {
  clearAllStoredAttempts,
  isDefinitivePostRejection,
  isValidPostReceipt,
  loadStoredAttempts,
  saveStoredAttempts,
} from '../workbench/postAttempts';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const DOC_D = 'doc_01J00000000000000000000001';
const CMD_1 = 'cmd_01J00000000000000000000001';
const JRN_1 = 'jrn_01J00000000000000000000001';

function makeDraft(revision = 1, orgId = ORG_A): Draft {
  return {
    id: DOC_D,
    orgId,
    cmdId: CMD_1,
    revision,
    idempotencyKey: `post-${CMD_1}`,
    date: '2026-04-15',
    number: 'Счёт Д-340',
    ocrBoxes: [],
    lines: [{id: 'l1', amount: {minor: '34050', currency: 'RUB'}}],
    resources: {l1: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1'}},
  };
}

function makePage(draft: Draft): Page {
  return {
    orgId: draft.orgId,
    screen: fixture.chiefAccountant as unknown as Page['screen'],
    drafts: [draft],
    dimensions: [
      {warehouse: 'wh_1', variant: 'sku_1'},
      {warehouse: 'wh_2', variant: 'sku_2'},
    ],
  };
}

async function problem(status: number, code: string, retryable = false, requestId = 'req-w10-1'): Promise<PersonaProblem> {
  return PersonaProblem.from(new Response(JSON.stringify({code, status, retryable}), {
    status,
    headers: {'content-type': 'application/problem+json', 'x-request-id': requestId},
  }));
}

beforeEach(() => {
  clearAllStoredAttempts();
  sessionStorage.clear();
});

afterEach(() => {
  document.body.innerHTML = '';
  clearAllStoredAttempts();
  sessionStorage.clear();
  vi.restoreAllMocks();
});

describe('W10 posting outcome recovery (V7)', () => {
  it('validates receipts strictly and classifies definitive vs uncertain errors', async () => {
    const draft = makeDraft(1, ORG_A);
    expect(isValidPostReceipt(draft, {aggregateId: DOC_D, cmdReceiptId: CMD_1})).toBe(true);
    expect(isValidPostReceipt(draft, {aggregateId: DOC_D, cmdReceiptId: CMD_1, orgId: ORG_A, revision: 1})).toBe(true);
    expect(isValidPostReceipt(draft, {aggregateId: 'other', cmdReceiptId: CMD_1})).toBe(false);
    expect(isValidPostReceipt(draft, {aggregateId: DOC_D, cmdReceiptId: 'bad-id'})).toBe(false);
    expect(isValidPostReceipt(draft, {aggregateId: DOC_D, cmdReceiptId: CMD_1, orgId: ORG_B})).toBe(false);
    expect(isValidPostReceipt(draft, {aggregateId: DOC_D, cmdReceiptId: CMD_1, revision: 2})).toBe(false);
    expect(isValidPostReceipt(draft, null)).toBe(false);

    expect(isDefinitivePostRejection(await problem(422, 'aifina.validation.invalid_payload', false))).toBe(true);
    expect(isDefinitivePostRejection(await problem(426, 'aifina.contract.incompatible_version', false))).toBe(true);
    expect(isDefinitivePostRejection(await problem(403, 'aifina.auth.permission_denied', false))).toBe(true);
    expect(isDefinitivePostRejection(await problem(409, 'aifina.docs.revision_conflict', false))).toBe(true);
    expect(isDefinitivePostRejection(await problem(409, 'aifina.ledger.draft_revision_conflict', false))).toBe(true);
    expect(isDefinitivePostRejection(await problem(409, 'aifina.ledger.missing_posting_group', false))).toBe(true);
    expect(isDefinitivePostRejection(await problem(409, 'aifina.idempotency.command_in_progress', false))).toBe(false);
    expect(isDefinitivePostRejection(await problem(409, 'aifina.idempotency.fingerprint_mismatch', false))).toBe(false);
    expect(isDefinitivePostRejection(await problem(409, 'aifina.idempotency.payload_mismatch', false))).toBe(false);
    expect(isDefinitivePostRejection(await problem(409, 'aifina.sys.placement_fenced', false))).toBe(false);
    expect(isDefinitivePostRejection(await problem(409, 'aifina.unknown.conflict', false))).toBe(false);
    expect(isDefinitivePostRejection(await problem(422, 'aifina.validation.invalid_payload', true))).toBe(false);
    expect(isDefinitivePostRejection(await problem(503, 'aifina.infra.upstream_unavailable', true))).toBe(false);
    expect(isDefinitivePostRejection(await problem(401, 'aifina.auth.session_expired', false))).toBe(false);
    expect(isDefinitivePostRejection(new TypeError('Failed to fetch'))).toBe(false);
    expect(isDefinitivePostRejection(new DOMException('Timeout', 'AbortError'))).toBe(false);
  });

  it('V7: drop after acceptance enters uncertain state, blocks retry, reconciles to one posted entry and opens result', async () => {
    const draft = makeDraft(1, ORG_A);
    const post = vi.fn(async (_d: Draft): Promise<Ack> => {
      throw new TypeError('Network dropped after commit');
    });
    const reconcilePost = vi.fn(async (): Promise<ReconcileResult> => ({
      outcome: 'posted',
      cmdReceiptId: CMD_1,
      journalEntryId: JRN_1,
    }));
    const lookupJournal = vi.fn(async () => JRN_1);
    const api: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(draft),
      search: async () => [],
      post,
      reconcilePost,
      lookupJournal,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage(draft),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await nextTick();
      expect(host.textContent?.replaceAll('\u00a0', ' ')).toContain('340,50 RUB');

      const postBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!;
      postBtn.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)?.getAttribute('data-af-attempt-state')).toBe('uncertain'));

      // Stored metadata has attempt key only — NO document body, NO amount, NO lines.
      const rawStored = sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`) ?? '';
      expect(rawStored).toContain(draft.idempotencyKey);
      expect(rawStored).not.toContain('34050');
      expect(rawStored).not.toContain('Счёт Д-340');
      expect(rawStored).not.toContain('resources');

      // Retry is NOT offered; duplicate post is impossible.
      expect(post).toHaveBeenCalledTimes(1);
      expect(host.textContent).toContain('Исход уточняется');
      expect(host.textContent).not.toContain('POSTED');
      expect([...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')).toBeUndefined();

      // Reconcile confirms committed operation and single journal entry.
      const checkBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Проверить результат')!;
      checkBtn.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)?.getAttribute('data-af-attempt-state')).toBe('posted'));
      expect(reconcilePost).toHaveBeenCalledWith(DOC_D, 1, draft.idempotencyKey);
      expect(host.textContent).toContain('Принято');
      expect(host.textContent).toContain(JRN_1);
      expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toBeNull();
      expect(post).toHaveBeenCalledTimes(1);

      // Result view remains accessible while posting stays disabled.
      const openBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Открыть результат')!;
      openBtn.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-post-result="${DOC_D}"]`)?.textContent).toContain(`Проводка: ${JRN_1}`));
      expect(lookupJournal).toHaveBeenCalledWith(DOC_D);
    } finally {
      app.unmount();
    }
  });

  it('V7: drop before acceptance stays uncertain until server proves DRAFT, then restores input with same idempotencyKey', async () => {
    const draft = makeDraft(1, ORG_A);
    let callNum = 0;
    const post = vi.fn(async (_d: Draft): Promise<Ack> => {
      callNum++;
      if (callNum === 1) throw new DOMException('Request timed out', 'AbortError');
      return {aggregateId: DOC_D, cmdReceiptId: CMD_1, journalEntryId: JRN_1};
    });
    let outcome: ReconcileResult = {outcome: 'unknown', reason: 'Временная недоступность чтения'};
    const reconcilePost = vi.fn(async (): Promise<ReconcileResult> => outcome);
    const api: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(draft),
      search: async () => [],
      post,
      reconcilePost,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage(draft),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await nextTick();
      // Edit line dimension before posting.
      const section = host.querySelector<HTMLElement>('section')!;
      section.dispatchEvent(new KeyboardEvent('keydown', {key: 'F4', bubbles: true}));
      await nextTick();
      const select = host.querySelector<HTMLSelectElement>('select[aria-label="Stock dimension l1"]')!;
      select.value = 'wh_2/sku_2';
      select.dispatchEvent(new Event('change'));
      await nextTick();

      [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)?.getAttribute('data-af-attempt-state')).toBe('uncertain'));

      // Unknown reconciliation keeps retry locked.
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Проверить результат')!.click();
      await vi.waitFor(() => expect(host.textContent).toContain('Временная недоступность чтения'));
      expect(host.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)?.getAttribute('data-af-attempt-state')).toBe('uncertain');
      expect(post).toHaveBeenCalledTimes(1);

      // Now server proves document is still DRAFT -> restores input with preserved edits and exact same idempotencyKey.
      outcome = {outcome: 'draft', revision: 1, draft};
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Проверить результат')!.click();
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Счёт Д-340'));
      expect(host.textContent).toContain('прежним ключом попытки');

      // Explicit retry reuses exact same idempotencyKey and preserved resources.
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)?.getAttribute('data-af-attempt-state')).toBe('posted'));
      expect(post).toHaveBeenCalledTimes(2);
      expect(post.mock.calls[1]?.[0].idempotencyKey).toBe(draft.idempotencyKey);
      expect(post.mock.calls[1]?.[0].resources.l1).toEqual({scopeKind: 'STOCK_SKU', warehouseId: 'wh_2', itemVariantId: 'sku_2'});
    } finally {
      app.unmount();
    }
  });

  it('V7: incomplete or foreign receipt never marks POSTED and stays locked in uncertain state', async () => {
    const draft = makeDraft(1, ORG_A);
    const post = vi.fn(async (): Promise<Ack> => ({aggregateId: DOC_D, cmdReceiptId: 'incomplete-receipt'}));
    const api: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(draft),
      search: async () => [],
      post,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage(draft),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await nextTick();
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)?.getAttribute('data-af-attempt-state')).toBe('uncertain'));
      expect(host.textContent).not.toContain('POSTED');
      expect(host.textContent).toContain('неполная или несогласованная квитанция');
      expect([...host.querySelectorAll('button')].find(b => b.textContent === 'Проверить результат')).toBeTruthy();
    } finally {
      app.unmount();
    }
  });

  it('prevents double submission while pending and restores pending attempt as uncertain after tab reload', async () => {
    const draft = makeDraft(1, ORG_A);
    let resolvePost: ((ack: Ack) => void) | undefined;
    const post = vi.fn(() => new Promise<Ack>(r => { resolvePost = r; }));
    const api: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(draft),
      search: async () => [],
      post,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage(draft),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await nextTick();
      const postBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!;
      postBtn.click();
      postBtn.click();
      host.querySelector<HTMLElement>('section')!.dispatchEvent(new KeyboardEvent('keydown', {key: 'Enter', ctrlKey: true, bubbles: true}));
      await nextTick();
      expect(post).toHaveBeenCalledTimes(1);
      expect(host.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)?.getAttribute('data-af-attempt-state')).toBe('pending');
      expect(host.textContent).toContain('Проверяем проведение');
    } finally {
      app.unmount();
    }

    // Simulate reload while pending: restored strictly as uncertain; company B stays isolated.
    expect(loadStoredAttempts(ORG_B)).toEqual({});
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(DetailSplitDocWorkbench, {
      page: makePage(draft),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app2.mount(host2);
    try {
      await nextTick();
      expect(host2.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)?.getAttribute('data-af-attempt-state')).toBe('uncertain');
      expect(host2.textContent).toContain('Вкладка была восстановлена');
      expect(host2.querySelector<HTMLInputElement>('#axf-doc_number')).toBeNull();
      // Session expiry clears stored attempt metadata.
      window.dispatchEvent(new Event('aifina:session-expired'));
      expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toBeNull();
    } finally {
      resolvePost?.({aggregateId: DOC_D, cmdReceiptId: CMD_1});
      app2.unmount();
    }
  });

  it('handles definitive 422/409/403 rejections and legacy responses with null journalEntryId', async () => {
    const draft = makeDraft(1, ORG_A);
    saveStoredAttempts(ORG_B, {
      [DOC_D]: {
        docId: DOC_D,
        orgId: ORG_B,
        revision: 1,
        idempotencyKey: 'post-b',
        cmdId: CMD_1,
        state: 'uncertain',
        cmdReceiptId: '',
        journalEntryId: null,
        reason: '',
        requestId: '',
      },
    });
    let mode: '422' | '409' | '403' | 'ok-null-journal' = '422';
    const post = vi.fn(async (): Promise<Ack> => {
      if (mode === '422') throw await problem(422, 'aifina.validation.invalid_payload', false, 'req-422');
      if (mode === '409') throw await problem(409, 'aifina.docs.revision_conflict', false, 'req-409');
      if (mode === '403') throw await problem(403, 'aifina.auth.permission_denied', false, 'req-403');
      return {aggregateId: DOC_D, cmdReceiptId: CMD_1, journalEntryId: null};
    });
    const api: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(draft),
      search: async () => [],
      post,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: makePage(draft),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    try {
      await nextTick();
      // Company B's stored attempt does not leak into Company A.
      expect(host.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)).toBeNull();

      const clickPost = () => [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!.click();
      clickPost();
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain('req-422'));
      expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Счёт Д-340');
      expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toBeNull();

      mode = '409';
      clickPost();
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain('Конфликт редакции документа'));

      mode = '403';
      clickPost();
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain('Недостаточно прав для проведения'));
      expect(host.querySelector<HTMLInputElement>('#axf-doc_number')).toBeNull();

      mode = 'ok-null-journal';
      host.querySelector<HTMLButtonElement>('[data-af-workbench-retry]')!.click();
      await vi.waitFor(() => expect(host.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_D}"]`)).toBeTruthy());
      host.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_D}"]`)!.click();
      await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('#axf-doc_number')?.value).toBe('Счёт Д-340'));
      clickPost();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)?.getAttribute('data-af-attempt-state')).toBe('posted'));
      expect(host.textContent).toContain('проводки обновляются');
      // Company B metadata stayed isolated and untouched.
      expect(loadStoredAttempts(ORG_B)[DOC_D]?.idempotencyKey).toBe('post-b');
    } finally {
      app.unmount();
    }
  });

  it('W10-01: real reconcilePost requires matching attempt receipt and never confirms posted from journal alone', async () => {
    const key1 = 'idem-w10-key-1';
    const key2 = 'idem-w10-key-2';
    const jsonRes = (body: unknown, status = 200) => new Response(JSON.stringify(body), {
      status,
      headers: {'content-type': 'application/json'},
    });
    let actionMode: 'valid' | 'not_found' | 'bad_receipt' | 'wrong_doc' | 'wrong_key' | 'unknown_outcome' | 'conflict_409' = 'valid';
    let journalReceipt: string | undefined;

    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes('/api/v1/ui/screens/studio.journal')) {
        return jsonRes(journalReceipt
          ? {journalEntryId: JRN_1, cmdReceiptId: journalReceipt}
          : {journalEntryId: JRN_1});
      }
      if (url.includes(`/api/v1/docs/primary/${DOC_D}`)) {
        return jsonRes({
          data: {
            header: {id: DOC_D, orgId: ORG_A, economic_date: '2026-04-15'},
            lines: [{id: 'l1', amount: {minor: '34050', currency: 'RUB'}}],
          },
        });
      }
      if (url.includes('/api/v1/actions/')) {
        if (actionMode === 'not_found') return jsonRes({code: 'aifina.action_result.not_found'}, 404);
        if (actionMode === 'conflict_409') return jsonRes({code: 'aifina.idempotency.payload_mismatch'}, 409);
        if (actionMode === 'bad_receipt') {
          return jsonRes({envelopeKind: 'action_result', orgId: ORG_A, objectId: DOC_D, attemptKey: key1, receiptId: 'bad', result: 'accepted', effects: 1});
        }
        if (actionMode === 'wrong_doc') {
          return jsonRes({envelopeKind: 'action_result', orgId: ORG_A, objectId: 'doc_01J00000000000000000000099', attemptKey: key1, receiptId: CMD_1, result: 'accepted', effects: 1});
        }
        if (actionMode === 'wrong_key') {
          return jsonRes({envelopeKind: 'action_result', orgId: ORG_A, objectId: DOC_D, attemptKey: key1, receiptId: CMD_1, result: 'accepted', effects: 1});
        }
        if (actionMode === 'unknown_outcome') {
          return jsonRes({envelopeKind: 'action_result', orgId: ORG_A, objectId: DOC_D, attemptKey: key1, receiptId: null, result: 'unknown_outcome', effects: 0});
        }
        return jsonRes({envelopeKind: 'action_result', orgId: ORG_A, objectId: DOC_D, attemptKey: key1, receiptId: CMD_1, result: 'accepted', effects: 1});
      }
      return jsonRes({code: 'not_found'}, 404);
    });
    vi.stubGlobal('fetch', fetchMock);

    // Exact matching attempt receipt + journal + independent doc read -> posted.
    const ok = await personaTransport.reconcilePost!(DOC_D, 1, key1);
    expect(ok.outcome).toBe('posted');
    if (ok.outcome === 'posted') {
      expect(ok.cmdReceiptId).toBe(CMD_1);
      expect(ok.journalEntryId).toBe(JRN_1);
      expect(ok.draft?.id).toBe(DOC_D);
    }

    // Second key with no matching receipt -> MUST stay unknown despite journal entry presence.
    actionMode = 'not_found';
    const other = await personaTransport.reconcilePost!(DOC_D, 1, key2);
    expect(other.outcome).toBe('unknown');

    // Invalid receipt / foreign doc / mismatched key / unknown_outcome / 409 conflict / journal receipt mismatch -> MUST stay unknown.
    for (const [mode, k, jrnCmd] of [
      ['bad_receipt', key1, undefined],
      ['wrong_doc', key1, undefined],
      ['wrong_key', key2, undefined],
      ['unknown_outcome', key1, undefined],
      ['conflict_409', key1, undefined],
      ['valid', key1, 'cmd_01J00000000000000000000099'],
    ] as const) {
      actionMode = mode;
      journalReceipt = jrnCmd;
      const res = await personaTransport.reconcilePost!(DOC_D, 1, k);
      expect(res.outcome, `mode=${mode} jrnCmd=${jrnCmd}`).toBe('unknown');
    }
  });

  it('W10-02: never treats DRAFT queue presence or changed revision as proof of no effect', async () => {
    const draftR1 = makeDraft(1, ORG_A);
    const draftR2 = makeDraft(2, ORG_A);
    const jsonRes = (body: unknown, status = 200) => new Response(JSON.stringify(body), {
      status,
      headers: {'content-type': 'application/json'},
    });
    let actionResp: {status: number; body: unknown} = {status: 404, body: {code: 'aifina.action_result.not_found'}};
    let queueDraft: Draft = draftR2;
    vi.stubGlobal('fetch', vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes('/api/v1/ui/screens/studio.journal')) return jsonRes({journalEntryId: null});
      if (url.includes('/api/v1/actions/')) return jsonRes(actionResp.body, actionResp.status);
      if (url.includes(`/api/v1/docs/primary/${DOC_D}`)) return jsonRes({data: {header: {id: DOC_D, orgId: ORG_A}, lines: draftR1.lines}});
      if (url.includes('/api/v1/ui/screens/studio.chief_workbench')) return jsonRes(makePage(queueDraft));
      return jsonRes({code: 'not_found'}, 404);
    }));

    // 404 action + doc present in queue (r2 vs expected r1) -> MUST stay unknown.
    expect((await personaTransport.reconcilePost!(DOC_D, 1, draftR1.idempotencyKey)).outcome).toBe('unknown');

    // Queued action + doc present in queue (same r1) -> MUST stay unknown.
    queueDraft = draftR1;
    actionResp = {status: 200, body: {envelopeKind: 'action_result', orgId: ORG_A, objectId: DOC_D, attemptKey: draftR1.idempotencyKey, result: 'queued', effects: 0}};
    expect((await personaTransport.reconcilePost!(DOC_D, 1, draftR1.idempotencyKey)).outcome).toBe('unknown');

    // Terminal rejected_no_effect with changed revision (r2 vs expected r1) -> MUST stay unknown.
    queueDraft = draftR2;
    actionResp = {status: 200, body: {envelopeKind: 'action_result', orgId: ORG_A, objectId: DOC_D, attemptKey: draftR1.idempotencyKey, result: 'rejected_no_effect', effects: 0}};
    expect((await personaTransport.reconcilePost!(DOC_D, 1, draftR1.idempotencyKey)).outcome).toBe('unknown');

    // Terminal rejected_no_effect with matching revision r1 -> safe to return draft.
    queueDraft = draftR1;
    const confirmedDraft = await personaTransport.reconcilePost!(DOC_D, 1, draftR1.idempotencyKey);
    expect(confirmedDraft.outcome).toBe('draft');

    // UI guard: even if an adapter returns {outcome:'draft', draft: r2} for attempt r1, workbench keeps attempt locked.
    const post = vi.fn(async (): Promise<Ack> => { throw new DOMException('Timeout', 'AbortError'); });
    const api: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(draftR2),
      search: async () => [],
      post,
      reconcilePost: vi.fn(async (): Promise<ReconcileResult> => ({outcome: 'draft', revision: 2, draft: draftR2})),
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {page: makePage(draftR1), api, active: true, orgId: ORG_A, bookmark: () => {}});
    app.mount(host);
    try {
      await nextTick();
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!.click();
      await vi.waitFor(() => expect(host.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)?.getAttribute('data-af-attempt-state')).toBe('uncertain'));
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Проверить результат')!.click();
      await vi.waitFor(() => expect(host.textContent).toContain('Исход прежней попытки не доказан'));
      expect(host.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)?.getAttribute('data-af-attempt-state')).toBe('uncertain');
      expect(post).toHaveBeenCalledTimes(1);
    } finally {
      app.unmount();
    }
  });

  it('W10-03: preserves uncertain attempt across 401 session expiry between send and response while isolating Company B', async () => {
    const draft = makeDraft(1, ORG_A);
    let rejectPost: ((e: unknown) => void) | undefined;
    const post = vi.fn(() => new Promise<Ack>((_res, rej) => { rejectPost = rej; }));
    const reconcilePost = vi.fn(async (): Promise<ReconcileResult> => ({
      outcome: 'posted',
      cmdReceiptId: CMD_1,
      journalEntryId: JRN_1,
    }));
    const api: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(draft),
      search: async () => [],
      post,
      reconcilePost,
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {page: makePage(draft), api, active: true, orgId: ORG_A, bookmark: () => {}});
    app.mount(host);
    try {
      await nextTick();
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!.click();
      await nextTick();
      expect(post).toHaveBeenCalledTimes(1);

      // Session expires while post is in flight -> UI clears, minimal attempt key stays in sessionStorage.
      window.dispatchEvent(new CustomEvent('aifina:session-expired', {detail: {reason: 'expired'}}));
      await nextTick();
      expect(host.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)).toBeNull();
      const stored = sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`) ?? '';
      expect(stored).toContain(draft.idempotencyKey);
      expect(stored).not.toContain('34050');
      expect(stored).not.toContain('Счёт Д-340');

      // Late error from expired session is ignored.
      rejectPost?.(new TypeError('Dropped during 401'));
      await nextTick();
      expect(host.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)).toBeNull();
    } finally {
      app.unmount();
    }

    // Company B does not see Company A's pending attempt.
    expect(loadStoredAttempts(ORG_B)).toEqual({});

    // Re-login into Company A restores attempt strictly as uncertain and reconciles with 0 duplicate posts.
    const hostA = document.createElement('div');
    document.body.append(hostA);
    const appA = createApp(DetailSplitDocWorkbench, {page: makePage(draft), api, active: true, orgId: ORG_A, bookmark: () => {}});
    appA.mount(hostA);
    try {
      await nextTick();
      expect(hostA.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)?.getAttribute('data-af-attempt-state')).toBe('uncertain');
      [...hostA.querySelectorAll('button')].find(b => b.textContent === 'Проверить результат')!.click();
      await vi.waitFor(() => expect(hostA.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)?.getAttribute('data-af-attempt-state')).toBe('posted'));
      expect(reconcilePost).toHaveBeenCalledWith(DOC_D, 1, draft.idempotencyKey);
      expect(post).toHaveBeenCalledTimes(1);
    } finally {
      appA.unmount();
    }
  });

  it('V8: HTTP 426 rejects post definitively before commit, keeps draft in queue, and requests upgrade', async () => {
    const draft = makeDraft(1, ORG_A);
    const post = vi.fn(async (): Promise<Ack> => {
      throw await problem(426, 'aifina.contract.incompatible_version', false);
    });
    const api: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(draft),
      search: async () => [],
      post,
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {page: makePage(draft), api, active: true, orgId: ORG_A, bookmark: () => {}});
    app.mount(host);
    try {
      await nextTick();
      const postBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Post document')!;
      postBtn.click();
      await vi.waitFor(() => {
        expect(host.textContent).toContain('Требуется обновление клиента');
        expect(host.textContent).toContain('aifina.contract.incompatible_version');
      });
      expect(host.querySelector(`[data-af-attempt-doc="${DOC_D}"]`)).toBeNull();
      expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toBeNull();
      expect(host.textContent).toContain('Счёт Д-340');
      expect(post).toHaveBeenCalledTimes(1);
    } finally {
      app.unmount();
    }
  });
});
