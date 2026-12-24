// @vitest-environment happy-dom
import {createApp, h, nextTick, ref} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import {DetailSplitDocWorkbench} from './DetailSplitDocWorkbench';
import {
  PersonaProblem,
  type Ack,
  type Draft,
  type Page,
  type PersonaTransport,
} from '../shell/personaTransport';
import {clearAllStoredAttempts} from './postAttempts';
import {
  matchOcrBoxForLine,
  ocrBoxTargetLineId,
  parseAndValidateDimensionTsv,
  parseDecimalMoneyInput,
  sumLineAmounts,
} from './lineDimensions';
import fixture from '../generated/schemas/dual_persona.json';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const DOC_1 = 'doc_01J00000000000000000000001';
const CMD_1 = 'cmd_01J00000000000000000000001';
const JRN_1 = 'jrn_01J00000000000000000000001';

function makeTwoLineDraft(overrides: Partial<Draft> = {}): Draft {
  return {
    id: DOC_1,
    orgId: ORG_A,
    cmdId: CMD_1,
    revision: 1,
    idempotencyKey: `post-${CMD_1}`,
    date: '2026-12-24',
    number: 'ПТ-101',
    docKind: 'Поступление',
    // Reverse order intentionally to prove matching is by lineId, never by index.
    ocrBoxes: [
      {field: 'line_2', lineId: 'line_2', label: 'Скан: Позиция 2'},
      {field: 'line_1', lineId: 'line_1', label: 'Скан: Позиция 1'},
    ],
    lines: [
      {id: 'line_1', lineNo: 1, description: 'Товар А', amount: {minor: '10000', currency: 'RUB'}},
      {id: 'line_2', lineNo: 2, description: 'Товар Б', amount: {minor: '24050', currency: 'RUB'}},
    ],
    resources: {
      line_1: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1'},
    },
    ...overrides,
  };
}

function makePage(draft: Draft, overrides: Partial<Page> = {}): Page {
  return {
    orgId: draft.orgId,
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    drafts: [draft],
    dimensions: [
      {warehouse: 'wh_1', variant: 'sku_1'},
      {warehouse: 'wh_2', variant: 'sku_2'},
      {warehouse: 'wh_9', variant: 'sku_9'},
    ],
    ...overrides,
  };
}

async function problem(
  status: number,
  code: string,
  violations: Array<{field: string; code: string; message: string}> = [],
  retryable = false,
): Promise<PersonaProblem> {
  return PersonaProblem.from(
    new Response(JSON.stringify({code, status, retryable, violations}), {
      status,
      headers: {'content-type': 'application/problem+json', 'x-request-id': 'req-f03b-1'},
    }),
  );
}

async function flush(): Promise<void> {
  await nextTick();
  await Promise.resolve();
  await nextTick();
}

beforeEach(() => {
  clearAllStoredAttempts();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
});

afterEach(() => {
  document.body.innerHTML = '';
  clearAllStoredAttempts();
  sessionStorage.clear();
  vi.restoreAllMocks();
});

describe('F03b second-line warehouse fix in Vue workbench (K4)', () => {
  it('computes exact BigInt totals and validates TSV atomically without partial updates', () => {
    const draft = makeTwoLineDraft();
    expect(sumLineAmounts(draft.lines)).toEqual({minor: '34050', currency: 'RUB'});
    expect(sumLineAmounts([
      {id: 'a', amount: {minor: '10000', currency: 'RUB'}},
      {id: 'b', amount: {minor: '24050', currency: 'USD'}},
    ])).toBeNull();

    const missingWh = parseAndValidateDimensionTsv(
      'line_1\twh_9\tsku_9\nline_2\t\tsku_2',
      draft.lines,
    );
    expect(missingWh.ok).toBe(false);
    if (!missingWh.ok) {
      expect(missingWh.focusLineId).toBe('line_2');
      expect(missingWh.rowErrors['line_2']).toBe('Не указан склад');
      expect(missingWh.rowErrors['line_1']).toBeUndefined();
    }

    const unknownLine = parseAndValidateDimensionTsv(
      'line_1\twh_1\tsku_1\nline_999\twh_2\tsku_2',
      draft.lines,
    );
    expect(unknownLine.ok).toBe(false);

    const valid = parseAndValidateDimensionTsv(
      'line_1\twh_1\tsku_1\nline_2\twh_2\tsku_2',
      draft.lines,
    );
    expect(valid.ok).toBe(true);
    if (valid.ok) {
      expect(valid.updates['line_1']).toEqual({scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1'});
      expect(valid.updates['line_2']).toEqual({scopeKind: 'STOCK_SKU', warehouseId: 'wh_2', itemVariantId: 'sku_2'});
    }
  });

  it('K4: jumps to scan by lineId, returns focus to line 2, fixes warehouse via F4 keeping line 1 and 340,50 total', async () => {
    const draft = makeTwoLineDraft();
    const api: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(draft),
      search: async () => [],
      post: vi.fn(async () => ({aggregateId: DOC_1, cmdReceiptId: CMD_1, journalEntryId: JRN_1})),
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
    await flush();

    // Exact total 340,50 RUB; freshly loaded server draft shows its revision until edited.
    expect(host.querySelector('[data-af-detail-total]')?.getAttribute('data-af-detail-total')).toBe('34050');
    expect(host.querySelector('[data-af-detail-total]')?.textContent).toContain('340,50 RUB');
    expect(host.querySelector('[data-af-detail-draft-status]')?.getAttribute('data-af-detail-draft-status')).toBe('loaded');
    expect(host.querySelector('[data-af-detail-draft-status]')?.textContent).toBe('Черновик r1');

    // Line 2 has warehouse error while line 1 keeps wh_1 / sku_1.
    expect(host.querySelector('[data-af-line-error="line_2"]')?.textContent).toContain('Не указан склад');
    expect(host.querySelector('[data-af-line-error="line_1"]')).toBeNull();
    expect(host.querySelector('[data-af-line-id="line_1"]')?.textContent).toContain('wh_1 / sku_1');

    // Jump from line 2 to matching OCR box (matched by lineId, NOT index!).
    const openSrc2 = host.querySelector<HTMLButtonElement>('[data-af-open-source="line_2"]');
    expect(openSrc2).not.toBeNull();
    openSrc2!.click();
    await flush();
    const ocrBox2 = host.querySelector<HTMLButtonElement>('[data-af-ocr-box="line_2"]');
    expect(ocrBox2?.getAttribute('aria-current')).toBe('true');
    expect(document.activeElement).toBe(ocrBox2);

    // Return to line 2 by Escape — focus returns strictly to line_2, line 1 resource preserved.
    const section = host.querySelector<HTMLElement>('section[aria-label]')!;
    section.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape', bubbles: true}));
    await flush();
    expect(document.activeElement).toBe(host.querySelector('[data-af-line-id="line_2"]'));
    expect(host.querySelector('[data-af-line-id="line_1"]')?.textContent).toContain('wh_1 / sku_1');

    // Open F4 lookup — missing line_2 select value must be "" (not "undefined/undefined").
    section.dispatchEvent(new KeyboardEvent('keydown', {key: 'F4', bubbles: true}));
    await flush();
    const select1 = host.querySelector<HTMLSelectElement>('[data-af-dim-select="line_1"]')!;
    const select2 = host.querySelector<HTMLSelectElement>('[data-af-dim-select="line_2"]')!;
    expect(select1.value).toBe('wh_1/sku_1');
    expect(select2.value).toBe('');
    expect(document.activeElement).toBe(select2);

    // Fix line 2 only.
    select2.value = 'wh_2/sku_2';
    select2.dispatchEvent(new Event('change', {bubbles: true}));
    await flush();

    // Clearing line 2 back to empty raises error on line 2 only, keeping line 1 untouched.
    select2.value = '';
    select2.dispatchEvent(new Event('change', {bubbles: true}));
    await flush();
    expect(host.querySelector('[data-af-line-error="line_2"]')?.textContent).toContain('Не указан склад');
    expect(host.querySelector('[data-af-line-id="line_1"]')?.textContent).toContain('wh_1 / sku_1');

    // Re-select wh_2/sku_2 and close F4 with Escape -> focus returns to line_2.
    select2.value = 'wh_2/sku_2';
    select2.dispatchEvent(new Event('change', {bubbles: true}));
    await flush();
    section.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape', bubbles: true}));
    await flush();
    expect(document.activeElement).toBe(host.querySelector('[data-af-line-id="line_2"]'));
    expect(host.querySelector('[data-af-line-error="line_2"]')).toBeNull();
    expect(host.querySelector('[data-af-line-id="line_1"]')?.textContent).toContain('wh_1 / sku_1');
    expect(host.querySelector('[data-af-line-id="line_2"]')?.textContent).toContain('wh_2 / sku_2');
    expect(host.querySelector('[data-af-detail-total]')?.textContent).toContain('340,50 RUB');
    expect(host.querySelector('[data-af-detail-draft-status]')?.getAttribute('data-af-detail-draft-status')).toBe('unsaved');
    expect(host.querySelector('[data-af-detail-draft-status]')?.textContent).toBe('Не сохранено');

    app.unmount();
  });

  it('F03b-01: K4 from empty queue new receipt form enters two lines, fixes line 2 via F4 and TSV', async () => {
    const emptyPage: Page = {
      orgId: ORG_A,
      screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
      drafts: [],
      queueCount: 0,
      queueEmptyConfirmed: true,
      canCreateDraft: true,
      dimensions: [
        {warehouse: 'wh_1', variant: 'sku_1'},
        {warehouse: 'wh_2', variant: 'sku_2'},
        {warehouse: 'wh_9', variant: 'sku_9'},
      ],
    };
    const api: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => emptyPage,
      search: async () => [],
      post: vi.fn(async () => ({aggregateId: DOC_1, cmdReceiptId: CMD_1})),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(DetailSplitDocWorkbench, {
      page: emptyPage,
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app.mount(host);
    await flush();

    // Start new receipt from confirmed empty queue.
    host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
    await flush();
    expect(host.querySelector('[data-af-unsaved-draft="true"]')).not.toBeNull();
    expect(host.querySelector('[data-af-unsaved-badge="true"]')?.textContent).toBe('Не сохранено');

    // Enter 100,00 and 240,50 RUB on two lines (zero-float BigInt parsing).
    expect(parseDecimalMoneyInput('100,00')).toEqual({minor: '10000', currency: 'RUB'});
    expect(parseDecimalMoneyInput('240.50')).toEqual({minor: '24050', currency: 'RUB'});
    expect(parseDecimalMoneyInput('100.123')).toBeNull();
    expect(parseDecimalMoneyInput('-5')).toBeNull();

    const amt1 = host.querySelector<HTMLInputElement>('[data-af-unsaved-line-amount="line_1"]')!;
    const amt2 = host.querySelector<HTMLInputElement>('[data-af-unsaved-line-amount="line_2"]')!;
    amt1.value = '100,00';
    amt1.dispatchEvent(new Event('input', {bubbles: true}));
    amt2.value = '240,50';
    amt2.dispatchEvent(new Event('input', {bubbles: true}));
    await flush();

    expect(host.querySelector('[data-af-unsaved-total]')?.getAttribute('data-af-unsaved-total')).toBe('34050');
    expect(host.querySelector('[data-af-unsaved-total]')?.textContent).toContain('340,50 RUB');

    // Open F4 inside new receipt form, assign line 1 only -> error strictly on line 2.
    const section = host.querySelector<HTMLElement>('section[aria-label]')!;
    section.dispatchEvent(new KeyboardEvent('keydown', {key: 'F4', bubbles: true}));
    await flush();
    const sel1 = host.querySelector<HTMLSelectElement>('[data-af-unsaved-dim-select="line_1"]')!;
    const sel2 = host.querySelector<HTMLSelectElement>('[data-af-unsaved-dim-select="line_2"]')!;
    sel1.value = 'wh_1/sku_1';
    sel1.dispatchEvent(new Event('change', {bubbles: true}));
    await flush();
    expect(host.querySelector('[data-af-unsaved-line-error="line_2"]')?.textContent).toContain('Не указан склад');
    expect(host.querySelector('[data-af-unsaved-line-error="line_1"]')).toBeNull();
    expect(host.querySelector('[data-af-unsaved-line-resource="line_1"]')?.textContent).toBe('wh_1 / sku_1');

    // Fix line 2 via F4 and close lookup with Escape -> focus returns to line_2.
    sel2.value = 'wh_2/sku_2';
    sel2.dispatchEvent(new Event('change', {bubbles: true}));
    await flush();
    section.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape', bubbles: true}));
    await flush();
    expect(host.querySelector('[data-af-unsaved-lookup-panel]')).toBeNull();
    expect(host.querySelector('[data-af-unsaved-line-error="line_2"]')).toBeNull();
    expect(host.querySelector('[data-af-unsaved-line-resource="line_1"]')?.textContent).toBe('wh_1 / sku_1');
    expect(host.querySelector('[data-af-unsaved-line-resource="line_2"]')?.textContent).toBe('wh_2 / sku_2');
    expect(document.activeElement).toBe(host.querySelector('[data-af-unsaved-line="line_2"]'));

    // Repeat via TSV: atomic rejection preserves line 1, valid TSV applies both.
    host.querySelector<HTMLButtonElement>('[data-af-unsaved-tsv-toggle]')!.click();
    await flush();
    const tsv = host.querySelector<HTMLTextAreaElement>('[data-af-unsaved-tsv-input]')!;
    tsv.value = 'line_1\twh_9\tsku_9\nline_2\t\tsku_2';
    tsv.dispatchEvent(new Event('input', {bubbles: true}));
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-unsaved-tsv-apply]')!.click();
    await flush();
    expect(host.querySelector('[data-af-unsaved-tsv-error]')?.textContent).toContain('line_2');
    expect(host.querySelector('[data-af-unsaved-line-resource="line_1"]')?.textContent).toBe('wh_1 / sku_1');
    expect(host.querySelector('[data-af-unsaved-line-error="line_2"]')?.textContent).toContain('Не указан склад');

    tsv.value = 'line_1\twh_1\tsku_1\nline_2\twh_2\tsku_2';
    tsv.dispatchEvent(new Event('input', {bubbles: true}));
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-unsaved-tsv-apply]')!.click();
    await flush();
    expect(host.querySelector('[data-af-unsaved-tsv-panel]')).toBeNull();
    expect(host.querySelector('[data-af-unsaved-line-error="line_2"]')).toBeNull();
    expect(host.querySelector('[data-af-unsaved-line-resource="line_1"]')?.textContent).toBe('wh_1 / sku_1');
    expect(host.querySelector('[data-af-unsaved-line-resource="line_2"]')?.textContent).toBe('wh_2 / sku_2');
    expect(host.querySelector('[data-af-unsaved-total]')?.textContent).toContain('340,50 RUB');

    app.unmount();
  });

  it('F03b-02: matches OCR boxes consistently when field and lineId contradict or are reversed', () => {
    const lines = makeTwoLineDraft().lines;
    const conflicting = [
      {field: 'line_2', lineId: 'line_1', label: 'Box for L1'},
      {field: 'line_1', lineId: 'line_2', label: 'Box for L2'},
    ];
    const m2 = matchOcrBoxForLine(conflicting, 'line_2');
    expect(m2?.box.label).toBe('Box for L2');
    expect(m2?.key).toBe('line_2');
    expect(ocrBoxTargetLineId(m2!.box, lines)).toBe('line_2');

    const m1 = matchOcrBoxForLine(conflicting, 'line_1');
    expect(m1?.box.label).toBe('Box for L1');
    expect(m1?.key).toBe('line_1');
    expect(ocrBoxTargetLineId(m1!.box, lines)).toBe('line_1');

    // Reversed order yields the exact same binding.
    const reversed = [conflicting[1]!, conflicting[0]!];
    expect(matchOcrBoxForLine(reversed, 'line_2')?.box.label).toBe('Box for L2');
    expect(matchOcrBoxForLine(reversed, 'line_1')?.box.label).toBe('Box for L1');

    // Legacy box without lineId falls back to field; explicit foreign lineId never falls back to field.
    const legacyAndForeign = [
      {field: 'line_2', lineId: 'line_999', label: 'Foreign explicit'},
      {field: 'line_2', label: 'Legacy L2'},
    ];
    expect(ocrBoxTargetLineId(legacyAndForeign[0]!, lines)).toBe('');
    expect(matchOcrBoxForLine(legacyAndForeign, 'line_2')?.box.label).toBe('Legacy L2');
  });

  it('F03b-03: recovers posted outcome, receipt and both lines after session expiry before reconcile, isolating other users', async () => {
    const draft = makeTwoLineDraft({
      resources: {
        line_1: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1'},
        line_2: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_2', itemVariantId: 'sku_2'},
      },
    });
    const committedSnapshot: Draft = structuredClone(draft);
    let serverPosted = false;
    let offline503 = false;
    let activeSessionOrg = ORG_A;
    let sessionForbidden = false;
    const post = vi.fn(async (): Promise<Ack> => {
      serverPosted = true;
      throw await problem(503, 'aifina.infra.upstream_unavailable', [], true);
    });
    const reconcilePost = vi.fn(async (docId: string, _rev: number, key: string) => {
      if (offline503) throw await problem(503, 'aifina.infra.upstream_unavailable', [], true);
      if (sessionForbidden) throw await problem(403, 'aifina.auth.permission_denied', [], false);
      expect(docId).toBe(DOC_1);
      if (key) expect(key).toBe(draft.idempotencyKey);
      if (activeSessionOrg !== ORG_A) {
        return {
          outcome: 'posted' as const,
          cmdReceiptId: CMD_1,
          journalEntryId: JRN_1,
          draft: committedSnapshot,
        };
      }
      return serverPosted
        ? {
            outcome: 'posted' as const,
            cmdReceiptId: CMD_1,
            journalEntryId: JRN_1,
            draft: committedSnapshot,
          }
        : {outcome: 'draft' as const, revision: 1, draft: committedSnapshot};
    });
    const makeEmptyScreen = () => ({
      ...makePage(draft),
      drafts: [],
      queueCount: 0,
      queueEmptyConfirmed: true,
      queueComplete: true,
    });
    const api: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: activeSessionOrg}),
      activate: async () => {},
      screen: async () => {
        if (offline503) throw await problem(503, 'aifina.infra.upstream_unavailable', [], true);
        return serverPosted ? makeEmptyScreen() : makePage(draft);
      },
      search: async () => [],
      post,
      reconcilePost,
    };

    window.history.replaceState(null, '', `/docs/primary/${DOC_1}`);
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
    await flush();

    // Post hits 503 after commit -> uncertain attempt persists in sessionStorage.
    Array.from(host.querySelectorAll('button')).find(b => b.textContent === 'Post document')!.click();
    await vi.waitFor(() => expect(host.querySelector('[data-af-attempt-state="uncertain"]')).not.toBeNull());
    expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toContain(draft.idempotencyKey);
    expect(reconcilePost).not.toHaveBeenCalled();

    // Refresh while still 503 keeps stored attempt intact.
    offline503 = true;
    host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
    await vi.waitFor(() => expect(host.querySelector('[data-af-workbench-error="server"]')).not.toBeNull());
    expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toContain(draft.idempotencyKey);

    // Session expires BEFORE reconciling the uncertain attempt -> clears sensitive client state.
    offline503 = false;
    window.dispatchEvent(new Event('aifina:session-expired'));
    await flush();
    expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toBeNull();
    expect(host.querySelector('[data-af-detail-pane]')).toBeNull();
    expect(host.querySelector('[data-af-attempt-doc]')).toBeNull();
    expect(host.querySelector('[data-af-post-result]')).toBeNull();
    expect(reconcilePost).not.toHaveBeenCalled();
    app.unmount();

    // Negative check 1: another organization MUST NOT see ORG_A's receipt or lines.
    activeSessionOrg = ORG_B;
    const hostOtherOrg = document.createElement('div');
    document.body.append(hostOtherOrg);
    const appOtherOrg = createApp(DetailSplitDocWorkbench, {
      page: {...makeEmptyScreen(), orgId: ORG_B},
      api,
      active: true,
      orgId: ORG_B,
      bookmark: () => {},
    });
    appOtherOrg.mount(hostOtherOrg);
    await vi.waitFor(() => expect(hostOtherOrg.querySelector('[data-af-workbench-error="auth"]')).not.toBeNull());
    expect(hostOtherOrg.querySelector('[data-af-post-result]')).toBeNull();
    expect(hostOtherOrg.textContent).not.toContain(CMD_1);
    expect(hostOtherOrg.textContent).not.toContain(JRN_1);
    expect(hostOtherOrg.textContent).not.toContain('wh_2 / sku_2');
    appOtherOrg.unmount();

    // Negative check 2: unauthorized user in same org gets 403 -> zero leak.
    activeSessionOrg = ORG_A;
    sessionForbidden = true;
    const hostForbidden = document.createElement('div');
    document.body.append(hostForbidden);
    const appForbidden = createApp(DetailSplitDocWorkbench, {
      page: makeEmptyScreen(),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    appForbidden.mount(hostForbidden);
    await vi.waitFor(() => expect(hostForbidden.querySelector('[data-af-workbench-error="auth"]')).not.toBeNull());
    expect(hostForbidden.querySelector('[data-af-post-result]')).toBeNull();
    expect(hostForbidden.textContent).not.toContain(CMD_1);
    expect(hostForbidden.textContent).not.toContain('wh_2 / sku_2');
    appForbidden.unmount();

    // Re-login as the authorized user in ORG_A: server queue is EMPTY (already posted).
    // Workbench reconciles route docId from server, shows receipt, journal, and both lines without re-posting.
    sessionForbidden = false;
    const host3 = document.createElement('div');
    document.body.append(host3);
    const app3 = createApp(DetailSplitDocWorkbench, {
      page: makeEmptyScreen(),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app3.mount(host3);
    await vi.waitFor(() => expect(host3.querySelector('[data-af-attempt-state="posted"]')).not.toBeNull());
    expect(host3.querySelector('[data-af-doc-missing]')).toBeNull();
    const resultEl = host3.querySelector(`[data-af-post-result="${DOC_1}"]`);
    expect(resultEl).not.toBeNull();
    expect(resultEl?.textContent).toContain(CMD_1);
    expect(resultEl?.textContent).toContain(JRN_1);
    expect(resultEl?.querySelector('[data-af-posted-line-id="line_1"]')?.textContent).toContain('wh_1 / sku_1');
    expect(resultEl?.querySelector('[data-af-posted-line-id="line_2"]')?.textContent).toContain('wh_2 / sku_2');
    expect(resultEl?.querySelector('[data-af-posted-total]')?.textContent).toContain('340,50 RUB');
    expect(post).toHaveBeenCalledTimes(1);
    expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toBeNull();
    app3.unmount();
  });

  it('K4 TSV: rejects empty second warehouse atomically without overwriting line 1, then accepts valid TSV', async () => {
    const draft = makeTwoLineDraft();
    const api: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(draft),
      search: async () => [],
      post: vi.fn(async () => ({aggregateId: DOC_1, cmdReceiptId: CMD_1})),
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
    await flush();

    host.querySelector<HTMLButtonElement>('[data-af-tsv-toggle]')!.click();
    await flush();
    const input = host.querySelector<HTMLTextAreaElement>('[data-af-tsv-input]')!;
    input.value = 'line_1\twh_9\tsku_9\nline_2\t\tsku_2';
    input.dispatchEvent(new Event('input', {bubbles: true}));
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-tsv-apply]')!.click();
    await flush();

    // Atomic reject: line_1 MUST stay wh_1 / sku_1, focus returns to line_2.
    expect(host.querySelector('[data-af-tsv-error]')?.textContent).toContain('line_2');
    expect(host.querySelector('[data-af-line-id="line_1"]')?.textContent).toContain('wh_1 / sku_1');
    expect(host.querySelector('[data-af-line-id="line_1"]')?.textContent).not.toContain('wh_9');
    expect(host.querySelector('[data-af-line-error="line_2"]')?.textContent).toContain('Не указан склад');
    expect(document.activeElement).toBe(host.querySelector('[data-af-line-id="line_2"]'));

    // Valid TSV applies both rows cleanly.
    input.value = 'line_1\twh_1\tsku_1\nline_2\twh_2\tsku_2';
    input.dispatchEvent(new Event('input', {bubbles: true}));
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-tsv-apply]')!.click();
    await flush();

    expect(host.querySelector('[data-af-tsv-panel]')).toBeNull();
    expect(host.querySelector('[data-af-line-error="line_2"]')).toBeNull();
    expect(host.querySelector('[data-af-line-id="line_1"]')?.textContent).toContain('wh_1 / sku_1');
    expect(host.querySelector('[data-af-line-id="line_2"]')?.textContent).toContain('wh_2 / sku_2');
    expect(host.querySelector('[data-af-detail-total]')?.textContent).toContain('340,50 RUB');

    app.unmount();
  });

  it('handles server 422 /resources/line_2 by focusing line 2, preserving line 1, and rotating idempotencyKey after edit', async () => {
    const draft = makeTwoLineDraft();
    const sentKeys: string[] = [];
    const post = vi.fn(async (d: Draft): Promise<Ack> => {
      sentKeys.push(d.idempotencyKey);
      if (sentKeys.length === 1) {
        throw await problem(422, 'aifina.validation.invalid_dimension', [
          {field: '/resources/line_2', code: 'invalid_dimension', message: 'resource required for every line'},
        ]);
      }
      return {aggregateId: DOC_1, cmdReceiptId: CMD_1, journalEntryId: JRN_1};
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
    await flush();

    const postBtn = Array.from(host.querySelectorAll('button')).find(b => b.textContent === 'Post document')!;
    postBtn.click();
    await vi.waitFor(() => {
      expect(host.querySelector('[data-af-line-error="line_2"]')?.textContent).toContain('resource required for every line');
    });
    await flush();

    // Error strictly on line_2, line_1 intact, focus on line_2.
    expect(host.querySelector('[data-af-line-error="line_2"]')?.textContent).toContain('resource required for every line');
    expect(host.querySelector('[data-af-line-error="line_1"]')).toBeNull();
    expect(host.querySelector('[data-af-line-id="line_1"]')?.textContent).toContain('wh_1 / sku_1');
    expect(document.activeElement).toBe(host.querySelector('[data-af-line-id="line_2"]'));

    // Fix line_2 via F4 and re-post -> MUST send a fresh idempotencyKey!
    host.querySelector<HTMLButtonElement>('[data-af-open-lookup]')!.click();
    await flush();
    const select2 = host.querySelector<HTMLSelectElement>('[data-af-dim-select="line_2"]')!;
    select2.value = 'wh_2/sku_2';
    select2.dispatchEvent(new Event('change', {bubbles: true}));
    await flush();

    const postBtn2 = Array.from(host.querySelectorAll('button')).find(b => b.textContent === 'Post document')!;
    postBtn2.click();
    await flush();
    await flush();

    expect(sentKeys).toHaveLength(2);
    expect(sentKeys[1]).not.toBe(sentKeys[0]);
    expect(host.querySelector('[data-af-attempt-state="posted"]')).not.toBeNull();

    app.unmount();
  });

  it('negative transitions & rollback: legacy response without lineId/resources, org switch, and 403 wipe', async () => {
    const legacyDraft = {
      id: DOC_1,
      orgId: ORG_A,
      cmdId: CMD_1,
      revision: 1,
      idempotencyKey: `post-${CMD_1}`,
      date: '2026-12-24',
      number: 'ПТ-LEGACY',
      ocrBoxes: [{field: 'doc_number', label: 'Номер'}],
      lines: [
        {id: 'line_1', amount: {minor: '10000', currency: 'RUB'}},
        {id: 'line_2', amount: {minor: '24050', currency: 'RUB'}},
      ],
      resources: undefined as unknown as Draft['resources'],
    } satisfies Draft;

    let fail403 = false;
    const legacyPage = makePage(legacyDraft);
    delete legacyPage.dimensions;
    const api: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => {
        if (fail403) throw await problem(403, 'aifina.auth.permission_denied');
        return legacyPage;
      },
      search: async () => [],
      post: vi.fn(async () => {
        throw await problem(503, 'aifina.infra.upstream_unavailable', [], true);
      }),
    };

    const orgRef = ref(ORG_A);
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp({
      render: () => h(DetailSplitDocWorkbench, {
        page: legacyPage,
        api,
        active: true,
        orgId: orgRef.value,
        bookmark: () => {},
      }),
    });
    app.mount(host);
    await flush();

    // Renders safely without crashing on legacy shape.
    expect(host.querySelector('[data-af-detail-total]')?.textContent).toContain('340,50 RUB');
    expect(host.querySelector('[data-af-tsv-toggle]')).not.toBeNull();
    host.querySelector<HTMLButtonElement>('[data-af-tsv-toggle]')!.click();
    await flush();
    expect(host.querySelector('[data-af-tsv-panel]')).not.toBeNull();

    // 403 on refresh clears scoped panel and hides draft data.
    fail403 = true;
    host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
    await flush();
    await flush();
    expect(host.querySelector('[data-af-workbench-error="auth"]')).not.toBeNull();
    expect(host.querySelector('[data-af-detail-pane]')).toBeNull();
    expect(host.querySelector('[data-af-tsv-panel]')).toBeNull();

    // Switching org clears error & keeps isolated state.
    orgRef.value = ORG_B;
    await flush();
    expect(host.querySelector('[data-af-workbench-error]')).toBeNull();

    app.unmount();
  });
});
