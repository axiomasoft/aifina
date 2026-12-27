// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import WormReversalWizard, {type ReversalSourceCheck} from './WormReversalWizard.vue';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import type {Draft, Page, PersonaTransport} from '../shell/personaTransport';
import fixture from '../generated/schemas/dual_persona.json';

const ENTRY_1 = 'jrn_01J00000000000000000000001';

function jsonResponse(body: unknown, status = 200, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {'content-type': 'application/json', ...headers},
  });
}

describe('F15a WormReversalWizard comparison and negative paths (K16, K17)', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('shows 240,50 -> 235,50, total 340,50 -> 335,50, delta -5,00 RUB, blocks unbacked partial storno, sends partial[] when provided, and full storno sends full payload', async () => {
    const fetchSpy = vi.fn(async () => jsonResponse({data: null}, 201));
    vi.stubGlobal('fetch', fetchSpy);

    const host = document.createElement('div');
    document.body.append(host);
    const onClose = vi.fn();
    const onReversed = vi.fn();
    const app = createApp(WormReversalWizard, {
      entryId: ENTRY_1,
      sourceVersion: 3,
      sourceCurrency: 'RUB',
      originalTotalMinor: '34050',
      originalLineMinor: '24050',
      proposedLineMinor: '23550',
      onClose,
      onReversed,
    });
    app.mount(host);
    try {
      const diff = host.querySelector('[data-af-reversal-diff]')?.textContent ?? '';
      expect(diff).toContain('240,50 RUB → 235,50 RUB');
      expect(diff).toContain('340,50 RUB → 335,50 RUB');
      expect(diff).toContain('−5,00 RUB');

      // Switch to full storno and verify full 340,50 RUB volume.
      host.querySelector<HTMLButtonElement>('[data-af-reversal-mode="full"]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-reversal-delta]')?.textContent).toContain('340,50 RUB');
      expect(host.querySelector('[data-af-reversal-delta]')?.textContent).toContain('−340,50 RUB');

      // Switch back to partial and cancel — zero network requests.
      host.querySelector<HTMLButtonElement>('[data-af-reversal-mode="partial"]')!.click();
      await nextTick();
      host.querySelector<HTMLButtonElement>('[data-af-reversal-cancel]')!.click();
      await nextTick();
      expect(onClose).toHaveBeenCalledTimes(1);
      expect(onReversed).not.toHaveBeenCalled();
      expect(fetchSpy).not.toHaveBeenCalled();

      // Enter date + reason and confirm in partial mode WITHOUT partial[] -> HARD BLOCK (never sends full storno!).
      const dateInput = host.querySelector<HTMLInputElement>('input[type="date"]')!;
      dateInput.value = '2026-10-20';
      dateInput.dispatchEvent(new Event('input'));
      const reasonInput = host.querySelector<HTMLInputElement>('input:not([type="date"])')!;
      reasonInput.value = 'Скидка по соглашению';
      reasonInput.dispatchEvent(new Event('input'));
      await nextTick();

      host.querySelector<HTMLButtonElement>('[data-af-reversal-submit]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-reversal-submit]')?.textContent).toContain('Подтвердить сторно');
      });
      host.querySelector<HTMLButtonElement>('[data-af-reversal-submit]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-reversal-error="validation"]')?.textContent).toContain('partial[]');
      });
      expect(fetchSpy).not.toHaveBeenCalled();
      expect(onReversed).not.toHaveBeenCalled();

      // Switching to full storno (after resetting review by rebuilding) sends strict full payload.
    } finally {
      app.unmount();
      host.remove();
    }

    // Partial mode WITH buildPartialPayload sends mode='red_negative' + partial[].
    const partialEmission = {entry: {bookCode: 'RSBU', lines: [{amountMinor: '-500', currency: 'RUB'}]}, originalLines: [2]};
    const buildPartialPayload = vi.fn(() => [partialEmission]);
    const hostPartial = document.createElement('div');
    document.body.append(hostPartial);
    const onReversedPartial = vi.fn();
    const appPartial = createApp(WormReversalWizard, {
      entryId: ENTRY_1,
      sourceVersion: 3,
      sourceCurrency: 'RUB',
      originalTotalMinor: '34050',
      originalLineMinor: '24050',
      proposedLineMinor: '23550',
      buildPartialPayload,
      onReversed: onReversedPartial,
    });
    appPartial.mount(hostPartial);
    try {
      const dateInput = hostPartial.querySelector<HTMLInputElement>('input[type="date"]')!;
      dateInput.value = '2026-10-20';
      dateInput.dispatchEvent(new Event('input'));
      const reasonInput = hostPartial.querySelector<HTMLInputElement>('input:not([type="date"])')!;
      reasonInput.value = 'Скидка −5,00 RUB';
      reasonInput.dispatchEvent(new Event('input'));
      await nextTick();
      hostPartial.querySelector<HTMLButtonElement>('[data-af-reversal-submit]')!.click();
      await vi.waitFor(() => {
        expect(hostPartial.querySelector('[data-af-reversal-submit]')?.textContent).toContain('Подтвердить сторно');
      });
      hostPartial.querySelector<HTMLButtonElement>('[data-af-reversal-submit]')!.click();
      await vi.waitFor(() => expect(onReversedPartial).toHaveBeenCalledTimes(1));
      expect(buildPartialPayload).toHaveBeenCalledWith('-500', 'RUB');
      expect(fetchSpy).toHaveBeenCalledTimes(1);
      const [pUrl, pInit] = fetchSpy.mock.calls[0]! as unknown as [string, RequestInit];
      expect(pUrl).toContain(`/api/v1/ledger/entries/${ENTRY_1}/red-storno`);
      expect(JSON.parse(String(pInit.body))).toEqual({
        occurredOn: '2026-10-20',
        reason: 'Скидка −5,00 RUB',
        mode: 'red_negative',
        partial: [partialEmission],
      });
    } finally {
      appPartial.unmount();
      hostPartial.remove();
    }

    // Full mode sends strict full ReverseCommand without partial[].
    const hostFull = document.createElement('div');
    document.body.append(hostFull);
    const onReversedFull = vi.fn();
    const appFull = createApp(WormReversalWizard, {
      entryId: ENTRY_1,
      sourceVersion: 3,
      sourceCurrency: 'RUB',
      originalTotalMinor: '34050',
      originalLineMinor: '24050',
      proposedLineMinor: '23550',
      initialMode: 'full',
      onReversed: onReversedFull,
    });
    appFull.mount(hostFull);
    try {
      const dateInput = hostFull.querySelector<HTMLInputElement>('input[type="date"]')!;
      dateInput.value = '2026-10-20';
      dateInput.dispatchEvent(new Event('input'));
      const reasonInput = hostFull.querySelector<HTMLInputElement>('input:not([type="date"])')!;
      reasonInput.value = 'Полное сторно';
      reasonInput.dispatchEvent(new Event('input'));
      await nextTick();
      hostFull.querySelector<HTMLButtonElement>('[data-af-reversal-submit]')!.click();
      await vi.waitFor(() => {
        expect(hostFull.querySelector('[data-af-reversal-submit]')?.textContent).toContain('Подтвердить сторно');
      });
      hostFull.querySelector<HTMLButtonElement>('[data-af-reversal-submit]')!.click();
      await vi.waitFor(() => expect(onReversedFull).toHaveBeenCalledTimes(1));
      expect(fetchSpy).toHaveBeenCalledTimes(2);
      const [, fInit] = fetchSpy.mock.calls[1]! as unknown as [string, RequestInit];
      expect(JSON.parse(String(fInit.body))).toEqual({
        occurredOn: '2026-10-20',
        reason: 'Полное сторно',
      });
    } finally {
      appFull.unmount();
      hostFull.remove();
    }
  });

  it('rejects no-op partial amount equal to original line amount', async () => {
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(WormReversalWizard, {
      entryId: ENTRY_1,
      sourceCurrency: 'RUB',
      originalTotalMinor: '34050',
      originalLineMinor: '24050',
      proposedLineMinor: '24050',
    });
    app.mount(host);
    try {
      expect(host.querySelector<HTMLButtonElement>('[data-af-reversal-submit]')!.disabled).toBe(true);
    } finally {
      app.unmount();
      host.remove();
    }
  });

  it('blocks closed period, revoked authority, and stale version independently (K17)', async () => {
    const fetchSpy = vi.fn();
    vi.stubGlobal('fetch', fetchSpy);

    const checkState = vi.fn(async (): Promise<ReversalSourceCheck> => ({
      status: 'period_closed',
      periodLabel: '2026-10',
      allowedFallbackPeriod: '2026-11',
    }));

    const host = document.createElement('div');
    document.body.append(host);
    const onEscalate = vi.fn();
    const onRefreshSource = vi.fn();
    const app = createApp(WormReversalWizard, {
      entryId: ENTRY_1,
      sourceVersion: 1,
      originalTotalMinor: '34050',
      originalLineMinor: '24050',
      proposedLineMinor: '23550',
      checkSourceState: checkState,
      onEscalate,
      onRefreshSource,
    });
    app.mount(host);
    try {
      const dateInput = host.querySelector<HTMLInputElement>('input[type="date"]')!;
      dateInput.value = '2026-10-20';
      dateInput.dispatchEvent(new Event('input'));
      const reasonInput = host.querySelector<HTMLInputElement>('input:not([type="date"])')!;
      reasonInput.value = 'Корректировка цены';
      reasonInput.dispatchEvent(new Event('input'));
      await nextTick();

      // 1) Closed period -> shows fallback open period & handoff button, no POST.
      host.querySelector<HTMLButtonElement>('[data-af-reversal-submit]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-reversal-error="period_closed"]')).toBeTruthy();
      });
      expect(host.querySelector('[data-af-reversal-fallback-period]')?.textContent).toContain('2026-11');
      host.querySelector<HTMLButtonElement>('[data-af-reversal-escalate="period_closed"]')!.click();
      expect(onEscalate).toHaveBeenCalledWith('period_closed');
      expect(fetchSpy).not.toHaveBeenCalled();

      // 2) Stale version -> prompts re-compare instead of competing storno.
      checkState.mockResolvedValueOnce({status: 'stale_version', currentVersion: 2});
      host.querySelector<HTMLButtonElement>('[data-af-reversal-submit]')?.click();
      // Reset by recreating wizard for clean stale-version check.
      app.unmount();
      host.remove();
    } catch (e) {
      app.unmount();
      host.remove();
      throw e;
    }

    const host2 = document.createElement('div');
    document.body.append(host2);
    const app2 = createApp(WormReversalWizard, {
      entryId: ENTRY_1,
      sourceVersion: 1,
      originalTotalMinor: '34050',
      originalLineMinor: '24050',
      proposedLineMinor: '23550',
      checkSourceState: async (): Promise<ReversalSourceCheck> => ({status: 'stale_version', currentVersion: 2}),
      onRefreshSource,
    });
    app2.mount(host2);
    try {
      const dateInput = host2.querySelector<HTMLInputElement>('input[type="date"]')!;
      dateInput.value = '2026-10-20';
      dateInput.dispatchEvent(new Event('input'));
      const reasonInput = host2.querySelector<HTMLInputElement>('input:not([type="date"])')!;
      reasonInput.value = 'Корректировка цены';
      reasonInput.dispatchEvent(new Event('input'));
      await nextTick();
      host2.querySelector<HTMLButtonElement>('[data-af-reversal-submit]')!.click();
      await vi.waitFor(() => {
        expect(host2.querySelector('[data-af-reversal-error="stale_version"]')).toBeTruthy();
      });
      host2.querySelector<HTMLButtonElement>('[data-af-reversal-recompare]')!.click();
      expect(onRefreshSource).toHaveBeenCalledTimes(1);
      expect(fetchSpy).not.toHaveBeenCalled();
    } finally {
      app2.unmount();
      host2.remove();
    }

    // 3) Revoked authority -> 403 alert with escalate button, no POST.
    const host3 = document.createElement('div');
    document.body.append(host3);
    const app3 = createApp(WormReversalWizard, {
      entryId: ENTRY_1,
      sourceVersion: 2,
      originalTotalMinor: '34050',
      originalLineMinor: '24050',
      proposedLineMinor: '23550',
      checkSourceState: async (): Promise<ReversalSourceCheck> => ({
        status: 'forbidden',
        requestId: 'req_rev_403',
      }),
      onEscalate,
    });
    app3.mount(host3);
    try {
      const dateInput = host3.querySelector<HTMLInputElement>('input[type="date"]')!;
      dateInput.value = '2026-10-20';
      dateInput.dispatchEvent(new Event('input'));
      const reasonInput = host3.querySelector<HTMLInputElement>('input:not([type="date"])')!;
      reasonInput.value = 'Корректировка цены';
      reasonInput.dispatchEvent(new Event('input'));
      await nextTick();
      host3.querySelector<HTMLButtonElement>('[data-af-reversal-submit]')!.click();
      await vi.waitFor(() => {
        expect(host3.querySelector('[data-af-reversal-error="forbidden"]')?.textContent).toContain('req_rev_403');
      });
      host3.querySelector<HTMLButtonElement>('[data-af-reversal-escalate="authority_revoked"]')!.click();
      expect(onEscalate).toHaveBeenCalledWith('authority_revoked');
      expect(fetchSpy).not.toHaveBeenCalled();
    } finally {
      app3.unmount();
      host3.remove();
    }
  });

  it('reuses the exact same Idempotency-Key when retrying after uncertain 503 failure', async () => {
    const keys: string[] = [];
    let call = 0;
    vi.stubGlobal('fetch', vi.fn(async (_url: RequestInfo | URL, init?: RequestInit) => {
      call += 1;
      const headers = new Headers(init?.headers);
      keys.push(headers.get('Idempotency-Key') ?? '');
      if (call === 1) {
        return jsonResponse({code: 'aifina.infra.network_unavailable', retryable: true}, 503, {'x-request-id': 'req_storno_503'});
      }
      return jsonResponse({data: null}, 201);
    }));

    const host = document.createElement('div');
    document.body.append(host);
    const onReversed = vi.fn();
    const app = createApp(WormReversalWizard, {entryId: ENTRY_1, onReversed});
    app.mount(host);
    try {
      const dateInput = host.querySelector<HTMLInputElement>('input[type="date"]')!;
      dateInput.value = '2026-10-20';
      dateInput.dispatchEvent(new Event('input'));
      const reasonInput = host.querySelector<HTMLInputElement>('input:not([type="date"])')!;
      reasonInput.value = 'Полная отмена';
      reasonInput.dispatchEvent(new Event('input'));
      await nextTick();

      host.querySelector<HTMLButtonElement>('[data-af-reversal-submit]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-reversal-submit]')?.textContent).toContain('Подтвердить сторно');
      });
      host.querySelector<HTMLButtonElement>('[data-af-reversal-submit]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-reversal-error="uncertain"]')?.textContent).toContain('req_storno_503');
      });
      expect(host.querySelector('[data-af-reversal-submit]')?.textContent).toContain('Повторить с тем же ключом');

      host.querySelector<HTMLButtonElement>('[data-af-reversal-submit]')!.click();
      await vi.waitFor(() => expect(onReversed).toHaveBeenCalledTimes(1));
      expect(keys).toHaveLength(2);
      expect(keys[0]).toBeTruthy();
      expect(keys[1]).toBe(keys[0]);
    } finally {
      app.unmount();
      host.remove();
    }
  });

  it('forwards comparison props, checkSourceState, and escalate from AfPersonaShell into WormReversalWizard', async () => {
    const ORG_1 = 'org_01J00000000000000000000001';
    const DOC_1 = 'doc_01J00000000000000000000001';
    const CMD_1 = 'cmd_01J00000000000000000000001';
    const CHIEF = {role: 'chief_accountant', title: 'Главбух', screenKey: 'studio.chief_workbench', navSections: ['primary_docs', 'ledger', 'reports']};
    const draft: Draft = {
      id: DOC_1,
      orgId: ORG_1,
      cmdId: CMD_1,
      revision: 1,
      idempotencyKey: `post-${CMD_1}`,
      date: '2026-10-15',
      number: 'УПД-340',
      ocrBoxes: [],
      lines: [
        {id: 'l1', amount: {minor: '10000', currency: 'RUB'}},
        {id: 'l2', amount: {minor: '24050', currency: 'RUB'}},
      ],
      resources: {
        l1: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_1'},
        l2: {scopeKind: 'STOCK_SKU', warehouseId: 'wh_1', itemVariantId: 'sku_2'},
      },
    };
    const page: Page = {
      orgId: ORG_1,
      screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
      drafts: [draft],
      queueCount: 1,
    };
    const api: PersonaTransport = {
      shell: async () => ({active: CHIEF, destinations: [CHIEF], orgId: ORG_1}),
      activate: async () => {},
      screen: async () => page,
      search: async () => [],
      post: async () => ({
        aggregateId: DOC_1,
        cmdReceiptId: CMD_1,
        orgId: ORG_1,
        revision: 1,
        journalEntryId: ENTRY_1,
        journalReadStatus: 'found',
        journalEntries: [{journalEntryId: ENTRY_1, bookCode: 'RSBU'}],
      }),
    };
    const checkReversalSourceState = vi.fn(async (): Promise<ReversalSourceCheck> => ({
      status: 'period_closed',
      periodLabel: '2026-10',
      allowedFallbackPeriod: '2026-11',
    }));
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_1,
      reversalContext: {
        sourceVersion: 3,
        sourceCurrency: 'RUB',
        originalTotalMinor: '34050',
        originalLineMinor: '24050',
        proposedLineMinor: '23550',
      },
      checkReversalSourceState,
    });
    app.mount(host);
    try {
      const postBtn = await vi.waitFor(() => {
        const btn = Array.from(host.querySelectorAll('button')).find(b => b.textContent === 'Post document');
        expect(btn).toBeTruthy();
        return btn!;
      });
      postBtn.click();
      const reverseBtn = await vi.waitFor(() => {
        const btn = Array.from(host.querySelectorAll('button')).find(b => b.textContent?.includes('Исправить документ'));
        expect(btn).toBeTruthy();
        return btn!;
      });
      reverseBtn.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-reversal-diff]')?.textContent).toContain('240,50 RUB → 235,50 RUB');
      });
      expect(host.querySelector('[data-af-reversal-diff]')?.textContent).toContain('−5,00 RUB');

      const dateInput = host.querySelector<HTMLInputElement>('[data-af-reversal-wizard] input[type="date"]')!;
      dateInput.value = '2026-10-20';
      dateInput.dispatchEvent(new Event('input'));
      const reasonInput = host.querySelector<HTMLInputElement>('[data-af-reversal-wizard] input:not([type="date"])')!;
      reasonInput.value = 'Проверка периода через оболочку';
      reasonInput.dispatchEvent(new Event('input'));
      await nextTick();

      host.querySelector<HTMLButtonElement>('[data-af-reversal-submit]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-reversal-error="period_closed"]')).toBeTruthy();
      });
      expect(checkReversalSourceState).toHaveBeenCalledWith(ENTRY_1, 3);
      host.querySelector<HTMLButtonElement>('[data-af-reversal-escalate="period_closed"]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-reversal-wizard]')).toBeNull();
      });
    } finally {
      app.unmount();
      host.remove();
    }
  });
});
