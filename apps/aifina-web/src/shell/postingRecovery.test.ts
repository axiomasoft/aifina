// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {
  PersonaProblem,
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
    expect(isDefinitivePostRejection(await problem(403, 'aifina.auth.permission_denied', false))).toBe(true);
    expect(isDefinitivePostRejection(await problem(409, 'aifina.docs.revision_conflict', false))).toBe(true);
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
});
