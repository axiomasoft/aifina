// @vitest-environment happy-dom
import { createApp, h, nextTick } from 'vue';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {
  SUPPORT_ALLOWED_FIELDS,
  SupportCodeRecoveryController,
  buildSanitizedSupportReport,
  formatSupportClipboardText,
} from './supportCodeRecovery';
import {
  PersonaProblem,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';
import fixture from '../generated/schemas/dual_persona.json';
import { clearAllStoredAttempts } from '../workbench/postAttempts';

async function flush(ticks = 6): Promise<void> {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

describe('SupportCodeRecoveryController (L82b / Z247)', () => {
  it('emits strictly allowed 4 fields and strips requisites/tokens/urls/queryText', () => {
    const clean = buildSanitizedSupportReport({
      code: 'req-503-safe_1',
      phase: 'pre_menu',
      version: 'help-v1',
      errorClass: 'network_error',
    });
    expect(Object.keys(clean)).toEqual([...SUPPORT_ALLOWED_FIELDS]);
    expect(formatSupportClipboardText(clean)).toBe(
      'code=req-503-safe_1\nphase=pre_menu\nversion=help-v1\nerrorClass=network_error',
    );

    const dirty = buildSanitizedSupportReport({
      code: 'ИНН 7701234567 р/с 40702810000000000001 Bearer eyJ.tok',
      phase: 'https://host/?token=secret',
      version: '№184 Поставка ООО Ромашка',
      errorClass: '34050 RUB',
    });
    expect(dirty.code).toBe('unavailable');
    expect(dirty.phase).toBe('unknown');
    expect(dirty.version).toBe('unknown');
    expect(dirty.errorClass).toBe('unknown');
  });

  it('copies strictly previewed text without auto-sending', async () => {
    const ctrl = new SupportCodeRecoveryController();
    ctrl.prepareReport({
      code: 'sup_k_184',
      phase: 'post_submit_unknown',
      version: 'help-v1',
      errorClass: 'unknown_outcome',
    });
    const clipboard = vi.fn(async (_text: string) => undefined);
    const ok = await ctrl.copyPreparedReport(clipboard);
    expect(ok).toBe(true);
    expect(clipboard).toHaveBeenCalledTimes(1);
    expect(clipboard.mock.calls[0]![0]).toBe(ctrl.lastCopied);
    expect(ctrl.autoSendCount).toBe(0);
    expect(ctrl.lastCopied.split('\n').map((l) => l.split('=')[0])).toEqual([...SUPPORT_ALLOWED_FIELDS]);
  });

  it('isolates attempt outcome lookup by (orgId, actorId), rejects stale responses, and falls back with contact', async () => {
    const ctrl = new SupportCodeRecoveryController();

    // Unconfigured lookup returns unavailable + contact fallback.
    const unconf = await ctrl.lookupAttemptOutcome(
      { orgId: 'org_a', actorId: 'usr_1', attemptKey: 'k_184' },
      null,
    );
    expect(unconf?.status).toBe('unavailable');
    expect(ctrl.notice).toContain('службу поддержки');

    // Cross-org response is hidden.
    const foreign = await ctrl.lookupAttemptOutcome(
      { orgId: 'org_a', actorId: 'usr_1', attemptKey: 'k_184' },
      async () => ({
        orgId: 'org_b',
        actorId: 'usr_1',
        attemptKey: 'k_184',
        status: 'committed',
        receiptId: 'rcpt_b',
        amountMinor: '34050',
        currency: 'RUB',
      }),
    );
    expect(foreign?.status).toBe('unavailable');
    expect(foreign?.reason).toBe('scope_mismatch');

    // Stale late response after org switch is ignored.
    let finishSlow!: (v: {
      orgId: string;
      actorId: string;
      attemptKey: string;
      status: 'committed';
      receiptId: string;
    }) => void;
    const slow = ctrl.lookupAttemptOutcome(
      { orgId: 'org_a', actorId: 'usr_1', attemptKey: 'k_184' },
      () => new Promise((resolve) => { finishSlow = resolve; }),
    );
    ctrl.bindContext('org_b', 'usr_2');
    finishSlow({
      orgId: 'org_a',
      actorId: 'usr_1',
      attemptKey: 'k_184',
      status: 'committed',
      receiptId: 'rcpt_a_late',
    });
    expect(await slow).toBeNull();
    expect(ctrl.outcome).toBeNull();

    // Authorized read-only lookup for original author returns committed receipt k with 34050 minor RUB.
    const found = await ctrl.lookupAttemptOutcome(
      { orgId: 'org_a', actorId: 'usr_1', attemptKey: 'k_184' },
      async () => ({
        orgId: 'org_a',
        actorId: 'usr_1',
        attemptKey: 'k_184',
        status: 'committed',
        receiptId: 'k_184',
        postingGroupId: 'grp_184',
        amountMinor: '34050',
        currency: 'RUB',
      }),
    );
    expect(found?.status).toBe('committed');
    expect(found?.receiptId).toBe('k_184');
    expect(found?.postingGroupId).toBe('grp_184');
    expect(found?.amountMinor).toBe('34050');
  });
});

describe('AfPersonaShell support code preview & copy DOM (L82b / Z247)', () => {
  let host: HTMLDivElement;

  beforeEach(() => {
    clearAllStoredAttempts();
    sessionStorage.clear();
    host = document.createElement('div');
    document.body.appendChild(host);
  });

  afterEach(() => {
    clearAllStoredAttempts();
    sessionStorage.clear();
    host.remove();
    vi.restoreAllMocks();
  });

  it('previews and copies strictly 4 safe fields on pre-menu 503 failure with zero document info', async () => {
    const writeText = vi.fn(async (_text: string) => undefined);
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    });

    const api: PersonaTransport = {
      shell: async () => {
        throw await PersonaProblem.from(
          new Response(
            JSON.stringify({
              code: 'aifina.infra.upstream_unavailable',
              retryable: true,
              detail: 'ИНН 7701234567 Счёт 184 34050 RUB секрет',
            }),
            {
              status: 503,
              headers: { 'content-type': 'application/problem+json', 'x-request-id': 'sup_pre_503_ok' },
            },
          ),
        );
      },
      activate: async () => undefined,
      screen: async () => {
        throw new Error('should not load screen');
      },
      search: async () => [],
      post: async () => {
        throw new Error('should not post');
      },
    };

    const app = createApp({ render: () => h(AfPersonaShell, { api, orgId: 'org_a', orgTitle: 'Фирма А' }) });
    app.mount(host);
    await flush();

    // No document data before menu.
    expect(host.textContent).not.toContain('7701234567');
    expect(host.textContent).not.toContain('34050');

    host.querySelector<HTMLButtonElement>('[data-af-error-help-btn]')!.click();
    await flush(3);

    const preview = host.querySelector('[data-af-support-preview]')?.textContent ?? '';
    expect(preview).toContain('code=sup_pre_503_ok');
    expect(preview).toContain('phase=pre_menu');
    expect(preview).toContain('version=help-v1');
    expect(preview).toContain('errorClass=request_failed');
    expect(preview).not.toContain('7701234567');
    expect(preview).not.toContain('34050');

    host.querySelector<HTMLButtonElement>('[data-af-support-copy]')!.click();
    await flush(3);

    expect(writeText).toHaveBeenCalledTimes(1);
    expect(writeText.mock.calls[0]![0]).toBe(preview);
    expect(host.querySelector('[data-af-support-copy-status]')?.textContent).toContain('Автоматическая отправка не выполняется');
    app.unmount();
  });

  it('handles lost post response on №184, copies sanitized code, reconciles k_184 with 0 re-posts, and isolates org/unavailable outcomes', async () => {
    const RECEIPT_K184 = 'cmd_01J00000000000000000000184';
    const makeBaseApi = (overrides: Partial<PersonaTransport> = {}): PersonaTransport => ({
      shell: async (): Promise<Navigation> => ({
        orgId: 'org_a',
        orgTitle: 'Фирма А',
        actorId: 'usr_1',
        permissionsVersion: 'p7',
        serverTimeSecs: 1_766_000_000,
        validToSecs: 1_766_003_600,
        active: { role: 'chief_accountant', title: 'Главбух', screenKey: 'studio.chief_workbench', navSections: ['primary_docs'] },
        destinations: [{ role: 'chief_accountant', title: 'Главбух', screenKey: 'studio.chief_workbench', navSections: ['primary_docs'] }],
      }),
      activate: async () => undefined,
      screen: async (): Promise<Page> => ({
        orgId: 'org_a',
        actorId: 'usr_1',
        role: 'chief_accountant',
        permissionsVersion: 'p7',
        drafts: [{
          id: 'doc_184_a',
          orgId: 'org_a',
          cmdId: RECEIPT_K184,
          revision: 1,
          idempotencyKey: 'k_184',
          date: '2026-12-01',
          number: '184',
          ocrBoxes: [],
          lines: [{ id: 'l1', amount: { minor: '34050', currency: 'RUB' } }],
          resources: {},
        }],
        screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
      }),
      search: async () => [],
      post: async () => {
        throw new TypeError('Failed to fetch');
      },
      ...overrides,
    });

    // Scenario 1: post fails with network drop -> unknown_outcome -> copy safe code -> reconcile authorized org_a receipt.
    const writeText = vi.fn(async (_text: string) => undefined);
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    });

    let postCalls = 0;
    let reconcileCalls = 0;
    const apiOk = makeBaseApi({
      post: async () => {
        postCalls++;
        throw new TypeError('Failed to fetch');
      },
      reconcilePost: async (docId, _rev, key) => {
        reconcileCalls++;
        expect(docId).toBe('doc_184_a');
        expect(key).toBe('k_184');
        return { outcome: 'posted', cmdReceiptId: RECEIPT_K184, journalEntryId: 'jrn_184', orgId: 'org_a' };
      },
    });

    const app1 = createApp({ render: () => h(AfPersonaShell, { api: apiOk, orgId: 'org_a', orgTitle: 'Фирма А' }) });
    app1.mount(host);
    await flush();

    const postBtn1 = [...host.querySelectorAll('button')].find((b) => b.textContent?.trim() === 'Post document');
    expect(postBtn1).toBeTruthy();
    postBtn1!.click();
    await flush(8);
    expect(postCalls).toBe(1);
    expect(reconcileCalls).toBe(0);

    host.querySelector<HTMLButtonElement>('[data-af-help-toggle]')!.click();
    await flush(4);
    expect(host.querySelector('[data-af-contextual-help="unknown_outcome.any"]')).not.toBeNull();
    const preview = host.querySelector('[data-af-support-preview]')?.textContent ?? '';
    expect(preview.split('\n').map((l) => l.split('=')[0])).toEqual([...SUPPORT_ALLOWED_FIELDS]);
    expect(preview).toContain('phase=post_submit_unknown');
    expect(preview).toContain('version=help-v1');
    expect(preview).toContain('errorClass=unknown_outcome');
    expect(preview).not.toContain('34050');
    expect(preview).not.toContain('doc_184_a');

    host.querySelector<HTMLButtonElement>('[data-af-support-copy]')!.click();
    await flush(4);
    expect(writeText).toHaveBeenCalledTimes(1);
    expect(writeText.mock.calls[0]![0]).toBe(preview);

    host.querySelector<HTMLButtonElement>('[data-af-help-reconcile]')!.click();
    await flush(8);
    expect(postCalls).toBe(1);
    expect(reconcileCalls).toBe(1);
    const afterSummary = host.querySelector('[data-af-help-last-action]')?.textContent ?? '';
    expect(afterSummary).toContain('Подтверждено');
    expect(afterSummary).toContain(RECEIPT_K184);
    expect(afterSummary).toContain('jrn_184');
    app1.unmount();

    // Scenario 2: foreign org_b outcome is rejected and support contact fallback is shown.
    clearAllStoredAttempts();
    sessionStorage.clear();
    host.innerHTML = '';
    postCalls = 0;
    reconcileCalls = 0;
    const apiForeign = makeBaseApi({
      post: async () => {
        postCalls++;
        throw new TypeError('Failed to fetch');
      },
      reconcilePost: async () => {
        reconcileCalls++;
        return { outcome: 'posted', cmdReceiptId: 'cmd_01J00000000000000000000999', journalEntryId: 'jrn_foreign_b', orgId: 'org_b' };
      },
    });
    const app2 = createApp({ render: () => h(AfPersonaShell, { api: apiForeign, orgId: 'org_a', orgTitle: 'Фирма А' }) });
    app2.mount(host);
    await flush();

    [...host.querySelectorAll('button')].find((b) => b.textContent?.trim() === 'Post document')!.click();
    await flush(8);
    host.querySelector<HTMLButtonElement>('[data-af-help-toggle]')!.click();
    await flush(4);
    host.querySelector<HTMLButtonElement>('[data-af-help-reconcile]')!.click();
    await flush(8);

    expect(postCalls).toBe(1);
    expect(reconcileCalls).toBe(1);
    expect(host.textContent).not.toContain('jrn_foreign_b');
    expect(host.querySelector('[data-af-help-last-action]')?.textContent).toContain('Проверяем результат');
    expect(host.querySelector('[data-af-support-copy-status]')?.textContent).toContain('службу поддержки');
    app2.unmount();

    // Scenario 3: unconfigured status source shows unavailable notice + support contact without re-posting.
    clearAllStoredAttempts();
    sessionStorage.clear();
    host.innerHTML = '';
    postCalls = 0;
    const apiNoLookup = makeBaseApi({
      post: async () => {
        postCalls++;
        throw new TypeError('Failed to fetch');
      },
    });
    const app3 = createApp({ render: () => h(AfPersonaShell, { api: apiNoLookup, orgId: 'org_a', orgTitle: 'Фирма А' }) });
    app3.mount(host);
    await flush();

    [...host.querySelectorAll('button')].find((b) => b.textContent?.trim() === 'Post document')!.click();
    await flush(8);
    host.querySelector<HTMLButtonElement>('[data-af-help-toggle]')!.click();
    await flush(4);
    const reconcileBtn3 = host.querySelector<HTMLButtonElement>('[data-af-help-reconcile]');
    expect(reconcileBtn3).not.toBeNull();
    reconcileBtn3!.click();
    await flush(6);

    expect(postCalls).toBe(1);
    expect(host.querySelector('[data-af-support-copy-status]')?.textContent).toContain('не подключён');
    expect(host.querySelector('[data-af-support-copy-status]')?.textContent).toContain('службу поддержки');
    app3.unmount();
  });
});
