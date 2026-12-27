// @vitest-environment happy-dom
import {createApp, h, nextTick, ref} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import {DetailSplitDocWorkbench} from './DetailSplitDocWorkbench';
import {
  PersonaProblem,
  personaTransport,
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

  it('F03b-03: exercises real personaTransport.reconcilePost on live, same-session, and enriched backend shapes with 403/org isolation', async () => {
    const draft = makeTwoLineDraft({
      resources: {
        line_1: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1'},
        line_2: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_2', itemVariantId: 'sku_2'},
      },
    });
    const jsonRes = (body: unknown, status = 200) =>
      new Response(JSON.stringify(body), {
        status,
        headers: {'content-type': 'application/json', 'x-request-id': 'req-f03b-rec'},
      });
    const makePrimaryDocEnvelope = (includeExtResources: boolean, orgId?: string) => ({
      data: {
        ...(orgId ? {orgId} : {}),
        header: {
          id: DOC_1,
          kind: 'UPD_503',
          economic_date: '2026-12-24',
          doc_signed_on: '2026-12-24',
          edo_received_on: null,
          accepted_on: null,
          buyer_accept_code: null,
          minor_exponent: 2,
          totals: {
            net: {minor: '34050', currency: 'RUB'},
            vat: {minor: '0', currency: 'RUB'},
            gross: {minor: '34050', currency: 'RUB'},
          },
        },
        lines: [
          {
            id: 'line_1',
            qty_scaled_11: '100000000000',
            price_scaled_11: '10000000000000',
            accepted_qty_scaled_11: null,
            vat_rate: {num: 0, den: 1},
            rounding: 'HALF_UP',
            totals: {
              net: {minor: '10000', currency: 'RUB'},
              vat: {minor: '0', currency: 'RUB'},
              gross: {minor: '10000', currency: 'RUB'},
            },
            traces: [],
          },
          {
            id: 'line_2',
            qty_scaled_11: '100000000000',
            price_scaled_11: '24050000000000',
            accepted_qty_scaled_11: null,
            vat_rate: {num: 0, den: 1},
            rounding: 'HALF_UP',
            totals: {
              net: {minor: '24050', currency: 'RUB'},
              vat: {minor: '0', currency: 'RUB'},
              gross: {minor: '24050', currency: 'RUB'},
            },
            traces: [],
          },
        ],
        advance_invoices: [],
        ...(includeExtResources ? {ext: {sellerTitle: {number: 'ПТ-101'}, resources: draft.resources}} : {}),
      },
      meta: {
        requestId: 'req-f03b-doc',
        cmdReceiptId: null,
        idempotencyReplayed: false,
        policyEpoch: 1,
        nextCursor: null,
      },
    });
    const makeEmptyScreen = (orgId = ORG_A): Page => ({
      ...makePage(draft, {orgId}),
      drafts: [],
      queueCount: 0,
      queueEmptyConfirmed: true,
      queueComplete: true,
    });

    let mode: 'live-minimal' | 'same-session-action' | 'studio-journal-draft' | 'enriched' | 'doc-meta-receipt' | 'doc-403' | 'action-403' | 'journal-403' | 'foreign-org' = 'live-minimal';
    let serverPosted = false;
    let offline503 = false;

    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (offline503) {
        return new Response(JSON.stringify({code: 'aifina.infra.upstream_unavailable', status: 503, retryable: true}), {
          status: 503,
          headers: {'content-type': 'application/problem+json'},
        });
      }
      if (url.includes('/api/v1/ui/screens/studio.journal')) {
        if (mode === 'journal-403') {
          return new Response(JSON.stringify({code: 'aifina.auth.permission_denied', status: 403}), {
            status: 403,
            headers: {'content-type': 'application/problem+json'},
          });
        }
        if (mode === 'studio-journal-draft') {
          // Strict PrimaryDocument contract on GET /api/v1/docs/primary/{docId} (no data.ext),
          // while studio.journal supplies cmdReceiptId + safe posted draft snapshot with resources.
          return jsonRes({
            journalEntryId: JRN_1,
            cmdReceiptId: CMD_1,
            draft: makePrimaryDocEnvelope(true, ORG_A).data,
          });
        }
        if (mode === 'enriched' || mode === 'foreign-org') {
          return jsonRes({
            postingGroupId: 'grp_01J00000000000000000000001',
            cmdReceiptId: CMD_1,
            entries: [{journalEntryId: JRN_1, bookCode: 'RSBU'}],
          });
        }
        // Live backend shape from crates/aifina-docs/src/workbench.rs:112
        return jsonRes({journalEntryId: serverPosted ? JRN_1 : null});
      }
      if (url.includes('/api/v1/actions/')) {
        if (mode === 'action-403') {
          return new Response(JSON.stringify({code: 'aifina.auth.permission_denied', status: 403}), {
            status: 403,
            headers: {'content-type': 'application/problem+json'},
          });
        }
        // Live flat shape from crates/aifina-api/src/routes/action_results.rs:413-595
        return jsonRes({
          contractVersion: '1',
          envelopeKind: 'action_result',
          orgId: ORG_A,
          objectId: DOC_1,
          attemptKey: draft.idempotencyKey,
          receiptId: CMD_1,
          result: 'accepted',
          effects: 1,
          idempotencyReplayed: true,
        });
      }
      if (url.includes(`/api/v1/docs/primary/${DOC_1}`) && !url.endsWith('/post')) {
        if (mode === 'doc-403') {
          return new Response(JSON.stringify({code: 'aifina.auth.permission_denied', status: 403}), {
            status: 403,
            headers: {'content-type': 'application/problem+json'},
          });
        }
        if (mode === 'studio-journal-draft') {
          // Strict PrimaryDocument contract on GET /api/v1/docs/primary/{docId} (no data.ext),
          // while studio.journal supplies cmdReceiptId + safe posted draft snapshot with resources.
          return jsonRes({
            journalEntryId: JRN_1,
            cmdReceiptId: CMD_1,
            draft: makePrimaryDocEnvelope(true, ORG_A).data,
          });
        }
        if (mode === 'enriched' || mode === 'foreign-org') {
          return jsonRes(makePrimaryDocEnvelope(true, ORG_A));
        }
        if (mode === 'doc-meta-receipt') {
          return jsonRes({...makePrimaryDocEnvelope(true, ORG_A), meta: {cmdReceiptId: CMD_1}});
        }
        // Live backend shape from crates/aifina-api/src/routes/primary_docs.rs:133-147
        return jsonRes(makePrimaryDocEnvelope(false));
      }
      if (url.includes('/api/v1/ui/screens/studio.chief_workbench')) {
        return jsonRes(serverPosted ? makeEmptyScreen() : makePage(draft));
      }
      return jsonRes({code: 'not_found'}, 404);
    });
    vi.stubGlobal('fetch', fetchMock);

    const post = vi.fn(async (): Promise<Ack> => {
      serverPosted = true;
      throw await problem(503, 'aifina.infra.upstream_unavailable', [], true);
    });
    const api: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => {
        if (offline503) throw await problem(503, 'aifina.infra.upstream_unavailable', [], true);
        return serverPosted ? makeEmptyScreen() : makePage(draft);
      },
      search: async () => [],
      post,
      reconcilePost: personaTransport.reconcilePost!,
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
    expect(fetchMock).not.toHaveBeenCalled();

    // Session expires before reconcile -> clears sensitive state.
    window.dispatchEvent(new Event('aifina:session-expired'));
    await flush();
    expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toBeNull();
    expect(host.querySelector('[data-af-detail-pane]')).toBeNull();
    expect(host.querySelector('[data-af-post-result]')).toBeNull();
    app.unmount();

    // Direct real-transport check A: current live backend after session expiry (no idempotencyKey).
    // Honestly recovers journalEntryId + lines + exact 340,50 total WITHOUT fabricating cmdReceiptId or warehouses.
    mode = 'live-minimal';
    const liveRec = await personaTransport.reconcilePost!(DOC_1, 0, '');
    expect(liveRec.outcome).toBe('posted');
    if (liveRec.outcome === 'posted') {
      expect(liveRec.journalEntryId).toBe(JRN_1);
      expect(liveRec.cmdReceiptId).toBeUndefined();
      expect(liveRec.draft?.lines).toHaveLength(2);
      expect(liveRec.draft?.resources).toEqual({});
    }

    // Re-login on empty queue with live minimal shape: UI displays journalEntryId, both lines, 340,50 RUB, and honestly "без склада".
    const hostLive = document.createElement('div');
    document.body.append(hostLive);
    const appLive = createApp(DetailSplitDocWorkbench, {
      page: makeEmptyScreen(ORG_A),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    appLive.mount(hostLive);
    await vi.waitFor(() => expect(hostLive.querySelector('[data-af-attempt-state="posted"]')).not.toBeNull());
    const liveResultEl = hostLive.querySelector(`[data-af-post-result="${DOC_1}"]`);
    expect(liveResultEl?.textContent).toContain(JRN_1);
    expect(liveResultEl?.textContent).not.toContain(CMD_1);
    expect(liveResultEl?.querySelector('[data-af-posted-line-id="line_1"]')?.textContent).toContain('без склада');
    expect(liveResultEl?.querySelector('[data-af-posted-line-id="line_2"]')?.textContent).toContain('без склада');
    expect(liveResultEl?.querySelector('[data-af-posted-total]')?.textContent).toContain('340,50 RUB');
    expect(post).toHaveBeenCalledTimes(1);
    expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toBeNull();
    appLive.unmount();

    // Direct real-transport check B: same-session recovery with idempotencyKey hits GET /api/v1/actions/{key}/result.
    mode = 'same-session-action';
    const actionRec = await personaTransport.reconcilePost!(DOC_1, 1, draft.idempotencyKey);
    expect(actionRec.outcome).toBe('posted');
    if (actionRec.outcome === 'posted') {
      expect(actionRec.cmdReceiptId).toBe(CMD_1);
      expect(actionRec.journalEntryId).toBe(JRN_1);
      expect(actionRec.draft?.lines).toHaveLength(2);
    }

    // Direct real-transport check B2: meta.cmdReceiptId fallback on docs/primary/{docId} when studio.journal lacks cmdReceiptId.
    mode = 'doc-meta-receipt';
    const metaReceiptRec = await personaTransport.reconcilePost!(DOC_1, 0, '');
    expect(metaReceiptRec.outcome).toBe('posted');
    if (metaReceiptRec.outcome === 'posted') {
      expect(metaReceiptRec.cmdReceiptId).toBe(CMD_1);
      expect(metaReceiptRec.journalEntryId).toBe(JRN_1);
      expect(metaReceiptRec.draft?.resources['line_1']?.warehouseId).toBe('wh_1');
      expect(metaReceiptRec.draft?.resources['line_2']?.warehouseId).toBe('wh_2');
    }

    // Direct real-transport check B3: strict GET /api/v1/docs/primary/{docId} (no data.ext) +
    // studio.journal draft snapshot recovers cmdReceiptId, lines, both warehouses, and 340,50 RUB
    // in BOTH post-session-expiry (empty key) AND same-session (idempotencyKey) paths.
    mode = 'studio-journal-draft';
    const journalDraftEmptyKey = await personaTransport.reconcilePost!(DOC_1, 0, '');
    expect(journalDraftEmptyKey.outcome).toBe('posted');
    if (journalDraftEmptyKey.outcome === 'posted') {
      expect(journalDraftEmptyKey.cmdReceiptId).toBe(CMD_1);
      expect(journalDraftEmptyKey.journalEntryId).toBe(JRN_1);
      expect(journalDraftEmptyKey.draft?.resources['line_1']?.warehouseId).toBe('wh_1');
      expect(journalDraftEmptyKey.draft?.resources['line_2']?.warehouseId).toBe('wh_2');
      expect(sumLineAmounts(journalDraftEmptyKey.draft?.lines ?? [])).toEqual({minor: '34050', currency: 'RUB'});
    }
    const journalDraftSameSession = await personaTransport.reconcilePost!(DOC_1, 1, draft.idempotencyKey);
    expect(journalDraftSameSession.outcome).toBe('posted');
    if (journalDraftSameSession.outcome === 'posted') {
      expect(journalDraftSameSession.cmdReceiptId).toBe(CMD_1);
      expect(journalDraftSameSession.journalEntryId).toBe(JRN_1);
      expect(journalDraftSameSession.draft?.resources['line_1']?.warehouseId).toBe('wh_1');
      expect(journalDraftSameSession.draft?.resources['line_2']?.warehouseId).toBe('wh_2');
      expect(sumLineAmounts(journalDraftSameSession.draft?.lines ?? [])).toEqual({minor: '34050', currency: 'RUB'});
    }

    // Negative check 1: 403 on journal, docs/primary, or actions/{key}/result MUST reject fail-closed.
    mode = 'journal-403';
    await expect(personaTransport.reconcilePost!(DOC_1, 0, '')).rejects.toMatchObject({status: 403});
    mode = 'doc-403';
    await expect(personaTransport.reconcilePost!(DOC_1, 0, '')).rejects.toMatchObject({status: 403});
    mode = 'action-403';
    await expect(personaTransport.reconcilePost!(DOC_1, 1, draft.idempotencyKey)).rejects.toMatchObject({status: 403});

    // Negative check 2: foreign ORG_B MUST NOT see ORG_A's enriched receipt or warehouses.
    mode = 'foreign-org';
    const hostOtherOrg = document.createElement('div');
    document.body.append(hostOtherOrg);
    const appOtherOrg = createApp(DetailSplitDocWorkbench, {
      page: makeEmptyScreen(ORG_B),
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

    // Direct real-transport check C: enriched contract returns receipt, journal, both lines, both warehouses, 340,50 RUB.
    mode = 'enriched';
    const hostEnriched = document.createElement('div');
    document.body.append(hostEnriched);
    const appEnriched = createApp(DetailSplitDocWorkbench, {
      page: makeEmptyScreen(ORG_A),
      api,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    appEnriched.mount(hostEnriched);
    await vi.waitFor(() => expect(hostEnriched.querySelector('[data-af-attempt-state="posted"]')).not.toBeNull());
    expect(hostEnriched.querySelector('[data-af-doc-missing]')).toBeNull();
    const enrichedEl = hostEnriched.querySelector(`[data-af-post-result="${DOC_1}"]`);
    expect(enrichedEl?.textContent).toContain(CMD_1);
    expect(enrichedEl?.textContent).toContain(JRN_1);
    expect(enrichedEl?.querySelector('[data-af-posted-line-id="line_1"]')?.textContent).toContain('wh_1 / sku_1');
    expect(enrichedEl?.querySelector('[data-af-posted-line-id="line_2"]')?.textContent).toContain('wh_2 / sku_2');
    expect(enrichedEl?.querySelector('[data-af-posted-total]')?.textContent).toContain('340,50 RUB');
    expect(post).toHaveBeenCalledTimes(1);
    expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toBeNull();
    appEnriched.unmount();
  });

  it('F03b-04: drops late reconcilePost success/error and lookupJournal after session expiry on the same orgId', async () => {
    const draft = makeTwoLineDraft({
      resources: {
        line_1: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1'},
        line_2: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_2', itemVariantId: 'sku_2'},
      },
    });
    const deferred = <T,>() => {
      let resolve!: (v: T) => void;
      let reject!: (e: unknown) => void;
      const promise = new Promise<T>((res, rej) => {
        resolve = res;
        reject = rej;
      });
      return {promise, resolve, reject};
    };

    // Case 1: late posted result after session expiry (same orgId, mounted component).
    const lateSuccess = deferred<import('../shell/personaTransport').ReconcileResult>();
    const api1: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(draft),
      search: async () => [],
      post: vi.fn(async () => {
        throw await problem(503, 'aifina.infra.upstream_unavailable', [], true);
      }),
      reconcilePost: vi.fn(() => lateSuccess.promise),
    };
    const host1 = document.createElement('div');
    document.body.append(host1);
    const app1 = createApp(DetailSplitDocWorkbench, {
      page: makePage(draft),
      api: api1,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app1.mount(host1);
    await flush();

    Array.from(host1.querySelectorAll('button')).find(b => b.textContent === 'Post document')!.click();
    await vi.waitFor(() => expect(host1.querySelector('[data-af-attempt-state="uncertain"]')).not.toBeNull());
    Array.from(host1.querySelectorAll('button')).find(b => b.textContent === 'Проверить результат')!.click();
    await flush();

    // Session expires (401 re-login path: detail.reason === 'expired') while reconcilePost is in flight.
    // In-memory state is cleared; sessionStorage keeps only the original uncertain identity (never overwritten by late response).
    const beforeLateResolve = sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`);
    expect(beforeLateResolve).toContain(draft.idempotencyKey);
    window.dispatchEvent(new CustomEvent('aifina:session-expired', {detail: {reason: 'expired'}}));
    await flush();
    expect(host1.querySelector('[data-af-attempt-doc]')).toBeNull();

    // Late success resolves -> MUST be completely discarded.
    lateSuccess.resolve({
      outcome: 'posted',
      cmdReceiptId: CMD_1,
      journalEntryId: JRN_1,
      draft: structuredClone(draft),
    });
    await flush();
    await flush();
    expect(host1.querySelector('[data-af-attempt-doc]')).toBeNull();
    expect(host1.querySelector('[data-af-post-result]')).toBeNull();
    expect(host1.textContent).not.toContain(CMD_1);
    expect(host1.textContent).not.toContain(JRN_1);
    expect(host1.textContent).not.toContain('wh_2 / sku_2');
    expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toBe(beforeLateResolve);
    expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toContain('"cmdReceiptId":""');
    app1.unmount();
    sessionStorage.clear();

    // Case 1b: full session clear (logout) wipes sessionStorage; late success MUST NOT restore anything.
    const lateSuccessLogout = deferred<import('../shell/personaTransport').ReconcileResult>();
    const api1b: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(draft),
      search: async () => [],
      post: vi.fn(async () => {
        throw await problem(503, 'aifina.infra.upstream_unavailable', [], true);
      }),
      reconcilePost: vi.fn(() => lateSuccessLogout.promise),
    };
    const host1b = document.createElement('div');
    document.body.append(host1b);
    const app1b = createApp(DetailSplitDocWorkbench, {
      page: makePage(draft),
      api: api1b,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app1b.mount(host1b);
    await flush();
    Array.from(host1b.querySelectorAll('button')).find(b => b.textContent === 'Post document')!.click();
    await vi.waitFor(() => expect(host1b.querySelector('[data-af-attempt-state="uncertain"]')).not.toBeNull());
    Array.from(host1b.querySelectorAll('button')).find(b => b.textContent === 'Проверить результат')!.click();
    await flush();
    window.dispatchEvent(new Event('aifina:session-expired'));
    await flush();
    expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toBeNull();
    lateSuccessLogout.resolve({
      outcome: 'posted',
      cmdReceiptId: CMD_1,
      journalEntryId: JRN_1,
      draft: structuredClone(draft),
    });
    await flush();
    await flush();
    expect(host1b.querySelector('[data-af-attempt-doc]')).toBeNull();
    expect(host1b.querySelector('[data-af-post-result]')).toBeNull();
    expect(host1b.textContent).not.toContain(CMD_1);
    expect(host1b.textContent).not.toContain(JRN_1);
    expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toBeNull();
    app1b.unmount();
    sessionStorage.clear();

    // Case 2: late error (503) after session expiry MUST NOT resurrect attempt key or clobber new user's reconcile state.
    const lateError = deferred<import('../shell/personaTransport').ReconcileResult>();
    const secondUserPending = deferred<import('../shell/personaTransport').ReconcileResult>();
    let reconcileCall = 0;
    const api2: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(draft),
      search: async () => [],
      post: vi.fn(async () => {
        throw await problem(503, 'aifina.infra.upstream_unavailable', [], true);
      }),
      reconcilePost: vi.fn(() => {
        reconcileCall += 1;
        return reconcileCall === 1 ? lateError.promise : secondUserPending.promise;
      }),
    };
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(DetailSplitDocWorkbench, {
      page: makePage(draft),
      api: api2,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app2.mount(host2);
    await flush();

    Array.from(host2.querySelectorAll('button')).find(b => b.textContent === 'Post document')!.click();
    await vi.waitFor(() => expect(host2.querySelector('[data-af-attempt-state="uncertain"]')).not.toBeNull());
    Array.from(host2.querySelectorAll('button')).find(b => b.textContent === 'Проверить результат')!.click();
    await flush();

    // Logout/re-login as another user of the SAME orgId while first reconcile is in flight.
    window.dispatchEvent(new Event('aifina:session-expired'));
    await flush();
    expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toBeNull();

    // Late 503 rejects -> MUST NOT write old attempt back to state or sessionStorage!
    lateError.reject(await problem(503, 'aifina.infra.upstream_unavailable', [], true));
    await flush();
    await flush();
    expect(host2.querySelector('[data-af-attempt-doc]')).toBeNull();
    expect(host2.querySelector('[data-af-workbench-error]')).toBeNull();
    expect(sessionStorage.getItem(`aifina:pending-posts:${ORG_A}`)).toBeNull();
    app2.unmount();
    sessionStorage.clear();

    // Case 3: late openResult lookupJournal after session expiry MUST NOT resurrect posted state.
    const lateJournal = deferred<string | null>();
    const api3: PersonaTransport = {
      shell: async () => ({active: null, destinations: [], orgId: ORG_A}),
      activate: async () => {},
      screen: async () => makePage(draft),
      search: async () => [],
      post: vi.fn(async () => ({aggregateId: DOC_1, cmdReceiptId: CMD_1, journalEntryId: null})),
      lookupJournal: vi.fn(() => lateJournal.promise),
    };
    const host3 = document.createElement('div');
    document.body.append(host3);
    const app3 = createApp(DetailSplitDocWorkbench, {
      page: makePage(draft),
      api: api3,
      active: true,
      orgId: ORG_A,
      bookmark: () => {},
    });
    app3.mount(host3);
    await flush();

    Array.from(host3.querySelectorAll('button')).find(b => b.textContent === 'Post document')!.click();
    await vi.waitFor(() => expect(host3.querySelector('[data-af-attempt-state="posted"]')).not.toBeNull());
    Array.from(host3.querySelectorAll('button')).find(b => b.textContent === 'Открыть результат')!.click();
    await flush();

    window.dispatchEvent(new Event('aifina:session-expired'));
    await flush();
    lateJournal.resolve(JRN_1);
    await flush();
    await flush();
    expect(host3.querySelector('[data-af-attempt-doc]')).toBeNull();
    expect(host3.querySelector('[data-af-post-result]')).toBeNull();
    expect(host3.textContent).not.toContain(JRN_1);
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
