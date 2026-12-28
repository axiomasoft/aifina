// @vitest-environment happy-dom
import { createApp, h, nextTick, ref } from 'vue';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  PersonaProblem,
  personaTransport,
  type Destination,
  type Draft,
  type DraftHandoffState,
  type DraftHandoffSubmitInput,
  type DraftSaveInput,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import { clearAllStoredSupplierAttempts } from '../workbench/supplierPicker';
import { clearAllDraftSnapshots } from '../transport/sessionDraftRecovery';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const DOC_203 = 'doc_01J000000000000000000203';
const DOC_204 = 'doc_01J000000000000000000204';

const PRIMARY_DEST: Destination = {
  role: 'primary_accountant',
  title: 'Бухгалтер по первичке',
  screenKey: 'primary_accountant',
  navSections: ['primary_docs', 'edo', 'bank_statements', 'parties', 'recon'],
};

function makePrimarySchema() {
  return {
    schemaVersion: 'aifina.ui/v2',
    schemaId: 'primary_accountant',
    title: 'Бухгалтер по первичке',
    root: {
      component: 'AfPage',
      id: 'page_root',
      children: [
        {
          component: 'AfSection',
          id: 'detail_pane',
          title: 'Primary document',
          children: [
            {
              component: 'AfForm',
              id: 'header',
              columns: 2,
              children: [
                { component: 'AfField', id: 'doc_date', fieldKind: 'date', label: 'Document date' },
                { component: 'AfField', id: 'doc_number', fieldKind: 'text', label: 'Document number' },
              ],
            },
          ],
        },
      ],
    },
  };
}

function makePrimaryPage(opts: {
  orgId?: string;
  drafts?: Draft[];
  canCreateDraft?: boolean;
  queueCount?: number;
  queueComplete?: boolean;
  queueEmptyConfirmed?: boolean;
  nextCursor?: string | null;
  permissionsVersion?: string;
} = {}): Page {
  const drafts = opts.drafts ?? [];
  return {
    orgId: opts.orgId ?? ORG_A,
    orgTitle: opts.orgId === ORG_B ? 'ООО Бета' : 'ООО Альфа',
    actorId: 'usr_primary_1',
    role: 'primary_accountant',
    permissionsVersion: opts.permissionsVersion ?? 'p7',
    period: '2026-12',
    freshness: '2026-12-20T10:00:00Z',
    canCreateDraft: opts.canCreateDraft ?? true,
    queueCount: opts.queueCount ?? drafts.length,
    queueComplete: opts.queueComplete ?? true,
    queueEmptyConfirmed: opts.queueEmptyConfirmed ?? drafts.length === 0,
    ...(opts.nextCursor !== undefined ? { nextCursor: opts.nextCursor } : {}),
    navigation: {
      screenId: 'aifina.primary_accountant.primary_docs',
      routeKey: 'primary_docs',
      content: 'Входящие, исходящие, мои черновики',
      primary: {
        actionId: 'new_receipt',
        label: 'Создать поступление',
        scope: 'view_or_prepare',
      },
      whenEmpty: 'Ввести первый документ',
    },
    screen: {
      document: {
        schemaJson: makePrimarySchema(),
      },
      bindings: {},
    },
    drafts,
    dimensions: [
      { warehouse: 'wh_1', variant: 'sku_1' },
      { warehouse: 'wh_2', variant: 'sku_2' },
    ],
  } as unknown as Page;
}

function makeZ203Draft(orgId = ORG_A, id = DOC_203, number = 'УПД-203'): Draft {
  return {
    id,
    orgId,
    cmdId: 'cmd_z203',
    revision: 1,
    idempotencyKey: 'idem_z203_1',
    date: '2026-12-20',
    number,
    ocrBoxes: [],
    lines: [
      { id: 'line_1', lineNo: 1, description: 'Позиция 1', amount: { minor: '10000', currency: 'RUB' } },
      { id: 'line_2', lineNo: 2, description: 'Позиция 2', amount: { minor: '24050', currency: 'RUB' } },
    ],
    resources: {
      line_1: { scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1' },
      line_2: { scopeKind: 'STOCK_SKU', warehouseId: 'wh_2', itemVariantId: 'sku_2' },
    },
  };
}

async function problem(status: number, code: string, reqId = 'req-l37b'): Promise<PersonaProblem> {
  return PersonaProblem.from(
    new Response(JSON.stringify({ code, status, detail: code }), {
      status,
      headers: { 'content-type': 'application/problem+json', 'x-request-id': reqId },
    }),
  );
}

async function flush(times = 8): Promise<void> {
  for (let i = 0; i < times; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

beforeEach(() => {
  clearAllStoredSupplierAttempts();
  clearAllDraftSnapshots();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => new Response(JSON.stringify({ data: { items: [] } }), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    })),
  );
});

afterEach(() => {
  document.body.innerHTML = '';
  clearAllStoredSupplierAttempts();
  clearAllDraftSnapshots();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('L37b primary_accountant primary_docs route in AfPersonaShell', () => {
  it('completes Z203 round-trip: save with lost response, preserve key across close/reopen, reconcile to single DRAFT, and handoff with HANDOFF_ACK', async () => {
    const postSpy = vi.fn(async () => {
      throw new Error('primary_accountant must never post directly');
    });
    const savedKeys: string[] = [];
    const savedPayloads: DraftSaveInput[] = [];
    let handoffCallCount = 0;

    const saveDraft = vi.fn(async (draft: DraftSaveInput, key: string) => {
      savedKeys.push(key);
      savedPayloads.push(draft);
      // Simulate lost HTTP response after server committed the draft.
      throw new TypeError('Failed to fetch');
    });

    const reconcileDraft = vi.fn(async (_docId: string, key: string) => {
      expect(key).toBe(savedKeys[0]);
      return {
        outcome: 'posted' as const,
        cmdReceiptId: 'rcpt_z203_01',
        docId: DOC_203,
        orgId: ORG_A,
        revision: 1,
        draft: { ...makeZ203Draft(ORG_A), idempotencyKey: key },
      };
    });

    const submitDraftHandoff = vi.fn(async (
      docId: string,
      input: DraftHandoffSubmitInput,
      key: string,
    ): Promise<DraftHandoffState> => {
      handoffCallCount += 1;
      expect(docId).toBe(DOC_203);
      expect(key).toBe(input.deliveryKey);
      expect(input.total).toEqual({ minor: '34050', currency: 'RUB' });
      expect(input.lineWarehouses).toEqual({ '1': 'wh_1', '2': 'wh_2' });
      expect(input.receiptKind).toBe('HANDOFF_ACK');
      // First attempt returns a bogus POSTED_RECEIPT to verify fail-closed rejection.
      if (handoffCallCount === 1) {
        return {
          caseKey: input.caseKey,
          docId,
          orgId: ORG_A,
          currentRevision: 1,
          status: 'submitted',
          recipientRole: 'chief_accountant',
          receiptKind: 'POSTED_RECEIPT',
          documentStatus: 'DRAFT',
          total: input.total,
          lineWarehouses: input.lineWarehouses,
          submittedAt: input.submittedAt,
        };
      }
      return {
        caseKey: input.caseKey,
        docId,
        orgId: ORG_A,
        currentRevision: 1,
        status: 'submitted',
        recipientRole: 'chief_accountant',
        receiptKind: 'HANDOFF_ACK',
        documentStatus: 'DRAFT',
        total: input.total,
        lineWarehouses: input.lineWarehouses,
        submittedAt: input.submittedAt,
      };
    });

    const api: PersonaTransport = {
      shell: async () => ({
        active: PRIMARY_DEST,
        destinations: [PRIMARY_DEST],
        orgId: ORG_A,
        orgTitle: 'ООО Альфа',
        permissionsVersion: 'p7',
      }),
      activate: async () => {},
      screen: async () => makePrimaryPage({ orgId: ORG_A, drafts: [], queueEmptyConfirmed: true, queueCount: 0 }),
      search: async () => [],
      post: postSpy,
      saveDraft,
      reconcileDraft,
      submitDraftHandoff,
      matchSuppliers: async () => ({
        duplicateFound: true,
        matches: [{ partyId: 'pty_existing_1', name: 'ООО Поставщик' }],
      }),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, { api, orgId: ORG_A, orgTitle: 'ООО Альфа' });
    app.mount(host);
    try {
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-screen-id="aifina.primary_accountant.primary_docs"]')).not.toBeNull();
      });

      // Workbench mounted directly (no AfOcrMatchPanel hijack, no read-only posting_toolbar).
      expect(host.querySelector('[data-af-ocr-match-panel]')).toBeNull();
      expect(host.querySelector('[data-af-screen-content="1"]')?.textContent).toContain('Входящие, исходящие, мои черновики');
      expect(host.querySelector('[data-af-empty-queue]')?.textContent).toContain('Ввести первый документ');
      expect(host.textContent).not.toContain('Post document');

      // Open Z203 receipt form via «Создать поступление».
      const createBtn = host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!;
      expect(createBtn.textContent).toContain('Создать поступление');
      createBtn.click();
      await flush();

      const numInput = host.querySelector<HTMLInputElement>('[data-af-unsaved-field="number"]')!;
      numInput.value = 'УПД-203';
      numInput.dispatchEvent(new Event('input'));

      const l1 = host.querySelector<HTMLInputElement>('[data-af-unsaved-line-amount="line_1"]')!;
      const l2 = host.querySelector<HTMLInputElement>('[data-af-unsaved-line-amount="line_2"]')!;
      l1.value = '100,00';
      l1.dispatchEvent(new Event('input'));
      l2.value = '240,50';
      l2.dispatchEvent(new Event('input'));
      await flush();

      // Exact minor-unit sum: 10000 + 24050 = 34050 kop.
      expect(host.querySelector('[data-af-unsaved-total]')?.getAttribute('data-af-unsaved-total')).toBe('34050');

      // Fix warehouses for line_1 and line_2 via F4 lookup.
      host.querySelector<HTMLButtonElement>('[data-af-unsaved-open-lookup="1"]')!.click();
      await flush();
      const s1 = host.querySelector<HTMLSelectElement>('[data-af-unsaved-dim-select="line_1"]')!;
      const s2 = host.querySelector<HTMLSelectElement>('[data-af-unsaved-dim-select="line_2"]')!;
      s1.value = 'wh_1/sku_1';
      s1.dispatchEvent(new Event('change'));
      s2.value = 'wh_2/sku_2';
      s2.dispatchEvent(new Event('change'));
      await flush();
      expect(host.querySelector('[data-af-unsaved-line-resource="line_1"]')?.textContent).toContain('wh_1 / sku_1');
      expect(host.querySelector('[data-af-unsaved-line-resource="line_2"]')?.textContent).toContain('wh_2 / sku_2');

      // Duplicate check stays available before writing.
      host.querySelector<HTMLButtonElement>('[data-af-open-supplier-picker]')!.click();
      await flush();
      expect(host.querySelector('[data-af-supplier-picker]')).not.toBeNull();

      // Save draft -> lost response locks duplicate creation with preserved key.
      host.querySelector<HTMLButtonElement>('[data-af-unsaved-save="1"]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-draft-save-uncertain="1"]')).not.toBeNull();
      });
      expect(saveDraft).toHaveBeenCalledTimes(1);
      expect(savedPayloads[0]?.sumText).toBe('340.50');
      expect(savedPayloads[0]?.resources?.line_1?.warehouseId).toBe('wh_1');
      expect(savedPayloads[0]?.resources?.line_2?.warehouseId).toBe('wh_2');
      const preservedKey = host.querySelector('[data-af-draft-save-key]')?.getAttribute('data-af-draft-save-key');
      expect(preservedKey).toBe(savedKeys[0]);

      // Close form and reopen via empty-queue button: uncertain banner & key persist, duplicate save stays disabled.
      host.querySelector<HTMLButtonElement>('[data-af-unsaved-back]')!.click();
      await flush();
      expect(host.querySelector('[data-af-draft-save-uncertain="1"]')).not.toBeNull();
      expect(host.querySelector('[data-af-draft-save-key]')?.getAttribute('data-af-draft-save-key')).toBe(preservedKey);
      expect(host.querySelector('[data-af-create-receipt]')?.textContent).toContain('Сверить попытку создания');

      host.querySelector<HTMLButtonElement>('[data-af-create-receipt]')!.click();
      await flush();
      expect(host.querySelector<HTMLButtonElement>('[data-af-unsaved-save="1"]')!.disabled).toBe(true);

      // Reconcile by key -> opens single DRAFT with creation receipt, 34050 kop., both warehouses, and zero post controls.
      host.querySelector<HTMLButtonElement>('[data-af-draft-save-reconcile="1"]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector(`[data-af-detail-pane="${DOC_203}"]`)).not.toBeNull();
      });
      expect(saveDraft).toHaveBeenCalledTimes(1);
      expect(reconcileDraft).toHaveBeenCalledTimes(1);
      expect(host.querySelectorAll(`[data-af-queue-row="${DOC_203}"]`).length).toBe(1);
      expect(host.querySelector('[data-af-detail-receipt="rcpt_z203_01"]')).not.toBeNull();
      expect(host.querySelector('[data-af-detail-total="34050"]')).not.toBeNull();
      expect(host.querySelector('[data-af-line-resource="wh_1 / sku_1"]')).not.toBeNull();
      expect(host.querySelector('[data-af-line-resource="wh_2 / sku_2"]')).not.toBeNull();
      expect(window.location.search).toContain(`doc=${DOC_203}`);
      expect(host.textContent).not.toContain('Post document');

      // Handoff rejects bogus POSTED_RECEIPT, then confirms HANDOFF_ACK with zero postings.
      const handoffBtn = host.querySelector<HTMLButtonElement>(`[data-af-handoff-submit="${DOC_203}"]`)!;
      expect(host.querySelector('[data-af-handoff-no-posting="1"]')?.textContent).toContain('Новых движений нет');
      handoffBtn.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-handoff-error="1"]')).not.toBeNull();
      });
      expect(host.querySelector('[data-af-handoff-ack]')).toBeNull();

      handoffBtn.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-handoff-ack="HANDOFF_ACK"]')).not.toBeNull();
      });
      expect(host.querySelector('[data-af-handoff-status="submitted"]')).not.toBeNull();
      expect(host.querySelector('[data-af-handoff-recipient="chief_accountant"]')).not.toBeNull();
      expect(host.querySelector('[data-af-handoff-case="P"]')).not.toBeNull();
      expect(host.querySelector('[data-af-handoff-doc-status="DRAFT"]')).not.toBeNull();
      expect(postSpy).not.toHaveBeenCalled();
    } finally {
      app.unmount();
    }
  });

  it('hides draft creation when canCreateDraft is false or last page is incomplete, and shows single DRAFT on recovery', async () => {
    let mode: 'readonly' | 'incomplete' | 'recovered' = 'readonly';
    const api: PersonaTransport = {
      shell: async () => ({
        active: PRIMARY_DEST,
        destinations: [PRIMARY_DEST],
        orgId: ORG_A,
        permissionsVersion: 'p7',
      }),
      activate: async () => {},
      screen: async () => {
        if (mode === 'readonly') {
          return makePrimaryPage({ drafts: [], canCreateDraft: false, queueEmptyConfirmed: true, queueCount: 0 });
        }
        if (mode === 'incomplete') {
          return makePrimaryPage({
            drafts: [],
            canCreateDraft: true,
            queueEmptyConfirmed: false,
            queueComplete: false,
            queueCount: 4,
            nextCursor: 'cur_page_2',
          });
        }
        return makePrimaryPage({
          drafts: [makeZ203Draft(ORG_A)],
          canCreateDraft: true,
          queueEmptyConfirmed: false,
          queueComplete: true,
          queueCount: 1,
        });
      },
      search: async () => [],
      post: async () => {
        throw new Error('unexpected post');
      },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, { api, orgId: ORG_A });
    app.mount(host);
    try {
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-create-denied="1"]')).not.toBeNull();
      });
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();

      // Incomplete last page: empty creation must stay hidden.
      mode = 'incomplete';
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-queue-unconfirmed="1"]')).not.toBeNull();
      });
      expect(host.querySelector('[data-af-create-receipt]')).toBeNull();

      // Recovered queue shows one DRAFT on 34050 kop. with both warehouses and handoff notice.
      mode = 'recovered';
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector(`[data-af-queue-row="${DOC_203}"]`)).not.toBeNull();
      });
      host.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_203}"]`)!.click();
      await flush();
      expect(host.querySelector('[data-af-detail-total="34050"]')).not.toBeNull();
      expect(host.querySelector('[data-af-line-resource="wh_1 / sku_1"]')).not.toBeNull();
      expect(host.querySelector('[data-af-line-resource="wh_2 / sku_2"]')).not.toBeNull();
      expect(host.querySelector('[data-af-handoff-no-posting="1"]')).not.toBeNull();
      expect(host.textContent).not.toContain('Post document');
    } finally {
      app.unmount();
    }
  });

  it('handles direct link, reload, and real popstate while dropping stale responses from previous tab', async () => {
    let resolveLateTabDoc: ((p: Page) => void) | null = null;
    const draft203 = makeZ203Draft(ORG_A, DOC_203, 'УПД-203');
    const draft204 = makeZ203Draft(ORG_A, DOC_204, 'УПД-СТАРЫЙ');

    const api: PersonaTransport = {
      shell: async () => ({
        active: PRIMARY_DEST,
        destinations: [PRIMARY_DEST],
        orgId: ORG_A,
        orgTitle: 'ООО Альфа',
        permissionsVersion: 'p7',
      }),
      activate: async () => {},
      screen: async (_key, after) => {
        if (after === `=${DOC_204}`) {
          return new Promise<Page>(resolve => {
            resolveLateTabDoc = resolve;
          });
        }
        return makePrimaryPage({
          orgId: ORG_A,
          drafts: [draft203, draft204],
          queueEmptyConfirmed: false,
          queueCount: 2,
        });
      },
      search: async () => [],
      post: async () => {
        throw new Error('unexpected post');
      },
    };

    // 1. Direct link opens DOC_203 directly with matching heading, URL, and data.
    window.history.replaceState(null, '', `/?doc=${DOC_203}`);
    const host1 = document.createElement('div');
    document.body.append(host1);
    const app1 = createApp(AfPersonaShell, { api, orgId: ORG_A, orgTitle: 'ООО Альфа' });
    app1.mount(host1);
    try {
      await vi.waitFor(() => {
        expect(host1.querySelector(`[data-af-detail-pane="${DOC_203}"]`)).not.toBeNull();
      });
      expect(host1.querySelector('h2')?.textContent).toContain('Бухгалтер по первичке');
      expect(host1.querySelector('[data-af-screen-id="aifina.primary_accountant.primary_docs"]')).not.toBeNull();
      expect(window.location.search).toContain(`doc=${DOC_203}`);
      expect(host1.querySelector('[data-af-detail-total="34050"]')).not.toBeNull();
    } finally {
      app1.unmount();
      host1.remove();
    }

    // 2. Simulated reload (fresh mount at same URL) restores DOC_203 cleanly.
    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(AfPersonaShell, { api, orgId: ORG_A, orgTitle: 'ООО Альфа' });
    app2.mount(host2);
    try {
      await vi.waitFor(() => {
        expect(host2.querySelector(`[data-af-detail-pane="${DOC_203}"]`)).not.toBeNull();
      });
      expect(window.location.search).toContain(`doc=${DOC_203}`);
      expect(host2.querySelector(`[data-af-detail-pane="${DOC_203}"]`)?.getAttribute('data-af-detail-number')).toBe('УПД-203');

      // 3. Start hanging read on DOC_204, then popstate back to DOC_203, then resolve late DOC_204 response.
      host2.querySelector<HTMLButtonElement>(`[data-af-queue-row="${DOC_204}"]`)!.click();
      await flush();
      expect(resolveLateTabDoc).not.toBeNull();

      window.history.replaceState({ afQueueDoc: DOC_203 }, '', `/?doc=${DOC_203}`);
      window.dispatchEvent(new PopStateEvent('popstate'));
      await vi.waitFor(() => {
        expect(host2.querySelector(`[data-af-detail-pane="${DOC_203}"]`)).not.toBeNull();
      });

      // Late response from old tab must NOT overwrite DOC_203 or URL.
      (resolveLateTabDoc as unknown as ((p: Page) => void) | null)?.(makePrimaryPage({ orgId: ORG_A, drafts: [draft204], queueCount: 1 }));
      await flush();
      expect(window.location.search).toContain(`doc=${DOC_203}`);
      expect(host2.querySelector(`[data-af-detail-pane="${DOC_203}"]`)).not.toBeNull();
      expect(host2.querySelector(`[data-af-detail-pane="${DOC_204}"]`)).toBeNull();

      // 4. Navigate to parties and return via real popstate -> URL, heading, and screenId restored.
      host2.querySelector<HTMLButtonElement>('[data-af-section="parties"]')!.click();
      await flush();
      expect(window.location.search).toContain('section=parties');

      window.history.replaceState({ afQueueDoc: DOC_203 }, '', `/?doc=${DOC_203}`);
      window.dispatchEvent(new PopStateEvent('popstate'));
      await vi.waitFor(() => {
        expect(host2.querySelector('[data-af-screen-id="aifina.primary_accountant.primary_docs"]')).not.toBeNull();
      });
      expect(window.location.search).not.toContain('section=parties');
      expect(window.location.search).toContain(`doc=${DOC_203}`);
      expect(host2.querySelector('h2')?.textContent).toContain('Бухгалтер по первичке');
      expect(host2.querySelector(`[data-af-detail-pane="${DOC_203}"]`)).not.toBeNull();
    } finally {
      app2.unmount();
    }
  });

  it('drops stale Org A responses across org switch and enforces p8 revocation (403 -> 503)', async () => {
    const orgIdRef = ref(ORG_A);
    let resolveLateOrgA: ((p: Page) => void) | null = null;
    let screenMode: 'ok' | 'hang_a' | '403' | '503' = 'ok';

    const api: PersonaTransport = {
      shell: async () => ({
        active: PRIMARY_DEST,
        destinations: [PRIMARY_DEST],
        orgId: orgIdRef.value,
        orgTitle: orgIdRef.value === ORG_B ? 'ООО Бета' : 'ООО Альфа',
        permissionsVersion: screenMode === '403' ? 'p8' : 'p7',
      }),
      activate: async () => {},
      screen: async () => {
        if (screenMode === 'hang_a') {
          return new Promise<Page>(resolve => {
            resolveLateOrgA = resolve;
          });
        }
        if (screenMode === '403') throw await problem(403, 'aifina.auth.permission_denied', 'req-p8-403');
        if (screenMode === '503') throw await problem(503, 'aifina.infra.upstream_unavailable', 'req-p8-503');
        return makePrimaryPage({
          orgId: orgIdRef.value,
          drafts: orgIdRef.value === ORG_A ? [makeZ203Draft(ORG_A)] : [],
          queueEmptyConfirmed: orgIdRef.value === ORG_B,
          queueCount: orgIdRef.value === ORG_A ? 1 : 0,
        });
      },
      search: async () => [],
      post: async () => {
        throw new Error('unexpected post');
      },
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp({
      render: () => h(AfPersonaShell, { api, orgId: orgIdRef.value }),
    });
    app.mount(host);
    try {
      await vi.waitFor(() => {
        expect(host.querySelector(`[data-af-queue-row="${DOC_203}"]`)).not.toBeNull();
      });

      // Start an Org A refresh that hangs, then switch to Org B and resolve stale Org A payload.
      screenMode = 'hang_a';
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await flush();

      screenMode = 'ok';
      orgIdRef.value = ORG_B;
      await flush();

      if (resolveLateOrgA) {
        (resolveLateOrgA as (p: Page) => void)(makePrimaryPage({ orgId: ORG_A, drafts: [makeZ203Draft(ORG_A)] }));
      }
      await flush();

      // Org A draft must never leak into Org B.
      expect(host.textContent).not.toContain('УПД-203');
      expect(host.querySelector('[data-af-empty-queue]')?.textContent).toContain('Ввести первый документ');

      // Revocation 403 hides fields and blocks retry recovery on 503.
      screenMode = '403';
      host.querySelector<HTMLButtonElement>('[data-af-queue-refresh]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-workbench-error="auth"]')).not.toBeNull();
      });
      expect(host.textContent).not.toContain('Ввести первый документ');

      screenMode = '503';
      host.querySelector<HTMLButtonElement>('[data-af-workbench-retry]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-workbench-error="server"]')).not.toBeNull();
      });
      expect(host.textContent).not.toContain('Ввести первый документ');
    } finally {
      app.unmount();
    }
  });

  it('wires personaTransport.submitDraftHandoff and getDraftHandoff to real /docs/primary/{docId}/handoff endpoints', async () => {
    const calls: Array<{ url: string; method: string; idemKey: string | null }> = [];
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        const method = init?.method ?? 'GET';
        const headers = new Headers(init?.headers);
        calls.push({ url, method, idemKey: headers.get('idempotency-key') });
        return new Response(
          JSON.stringify({
            data: {
              caseKey: 'P',
              docId: DOC_203,
              orgId: ORG_A,
              currentRevision: 1,
              handoffStatus: 'submitted',
              recipientRole: 'chief_accountant',
              receiptKind: 'HANDOFF_ACK',
              documentStatus: 'DRAFT',
              total: { minor: '34050', currency: 'RUB' },
              lineWarehouses: { '1': 'wh_1', '2': 'wh_2' },
              submittedAt: '2026-12-20',
            },
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }),
    );

    const submitted = await personaTransport.submitDraftHandoff!(
      DOC_203,
      {
        caseKey: 'P',
        revision: 1,
        recipientRole: 'chief_accountant',
        total: { minor: '34050', currency: 'RUB' },
        lineWarehouses: { '1': 'wh_1', '2': 'wh_2' },
        submittedAt: '2026-12-20',
        deliveryKey: 'dlv_z203_1',
        receiptKind: 'HANDOFF_ACK',
      },
      'dlv_z203_1',
    );
    expect(submitted.receiptKind).toBe('HANDOFF_ACK');
    expect(submitted.documentStatus).toBe('DRAFT');
    expect(calls[0]?.method).toBe('POST');
    expect(calls[0]?.url).toContain(`/docs/primary/${DOC_203}/handoff`);
    expect(calls[0]?.idemKey).toBe('dlv_z203_1');

    const fetched = await personaTransport.getDraftHandoff!(DOC_203, 1);
    expect(fetched?.status).toBe('submitted');
    expect(calls[1]?.method).toBe('GET');
    expect(calls[1]?.url).toContain(`/docs/primary/${DOC_203}/handoff?revision=1`);
  });
});
