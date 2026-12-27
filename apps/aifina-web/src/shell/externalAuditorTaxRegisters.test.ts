// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import type {Destination, Navigation, Page, PersonaTransport} from './personaTransport';

const ORG_A = 'org_01J00000000000000000000001';
const DOC_184 = 'doc_01J00000000000000000000184';
const DOC_CLOSED = 'doc_01J00000000000000000099999';
const BASE_SECS = 1_796_000_000;
const EXPIRY_T = BASE_SECS + 60;

const AUDITOR: Destination = {
  role: 'external_auditor',
  title: 'External Auditor Read-Only',
  screenKey: 'external_auditor',
  navSections: ['trial_balance', 'primary_docs', 'tax_registers', 'audit_trail'],
};

function makeAuditorPage(opts: {
  validToSecs?: number;
  serverTimeSecs?: number;
  permissionsVersion?: string;
} = {}): Page {
  return {
    orgId: ORG_A,
    orgTitle: 'ООО «Север»',
    role: 'external_auditor',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-10T10:00:00Z',
    ...(opts.validToSecs !== undefined ? {validToSecs: opts.validToSecs} : {}),
    ...(opts.serverTimeSecs !== undefined ? {serverTimeSecs: opts.serverTimeSecs} : {}),
    ...(opts.permissionsVersion !== undefined ? {permissionsVersion: opts.permissionsVersion} : {}),
    screen: {
      document: {
        formKey: 'external_auditor',
        version: 1,
        schemaSha256: '0'.repeat(64),
        schemaJson: {
          schemaVersion: 'aifina.ui/v2',
          schemaId: 'external_auditor',
          title: 'External Auditor Read-Only',
          root: {component: 'AfPage', id: 'page_root', children: []},
        },
      },
      bindings: {},
    } as unknown as Page['screen'],
  };
}

function jsonResponse(body: unknown, status = 200, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {'content-type': 'application/json', ...headers},
  });
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return {promise, resolve, reject};
}

async function flush(ticks = 8) {
  for (let i = 0; i < ticks; i++) {
    await nextTick();
    await Promise.resolve();
  }
}

describe('L63b external_auditor tax_registers read-only view (Z229)', () => {
  beforeEach(() => {
    window.history.replaceState(null, '', '/?role=external_auditor&section=trial_balance');
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    document.body.innerHTML = '';
  });

  it('Z229: opens row Р with source #184 and closed sibling without link, cancels in-flight load on period change, hides all rows after p8 even when returning to Dec, zero mutations', async () => {
    const nowMs = BASE_SECS * 1000;
    let perms = 'p7';
    let revoked = false;
    let delayedDec: ReturnType<typeof deferred<Response>> | null = null;
    const calls: string[] = [];

    vi.stubGlobal('fetch', vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      calls.push(url);
      if (revoked) {
        return jsonResponse(
          {code: 'aifina.auth.permission_denied', detail: 'Audit grant revoked'},
          403,
          {'x-request-id': 'req_p8_403'},
        );
      }
      if (url.includes('/api/v1/docs/primary/' + DOC_184)) {
        return jsonResponse({
          header: {
            id: DOC_184,
            number: 'УПД №184',
            version: 'v1',
            economic_date: '2026-12-10',
            totals: {gross: {minor: '34050', currency: 'RUB'}},
          },
          lines: [],
        });
      }
      if (url.includes('/api/v1/tax/vat/books') && url.includes('period=2026-12')) {
        if (delayedDec) return delayedDec.promise;
        return jsonResponse({
          data: {
            rows: [
              {
                rowId: 'Р',
                period: '2026-12',
                version: 'v1',
                description: 'НДС по УПД №184',
                amount: {minor: '34050', currency: 'RUB'},
                sourceAccessible: true,
                sourceDocId: DOC_184,
                sourceLabel: 'УПД №184',
              },
              {
                rowId: 'С',
                period: '2026-12',
                version: 'v1',
                description: 'SECRET_CLOSED_TAX_BASIS',
                sourceAccessible: false,
                sourceDocId: DOC_CLOSED,
              },
            ],
          },
        });
      }
      if (url.includes('/api/v1/tax/vat/books') && url.includes('period=2026-11')) {
        return jsonResponse({data: {rows: []}});
      }
      return jsonResponse({data: {rows: []}});
    }));

    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        orgId: ORG_A,
        active: AUDITOR,
        destinations: [AUDITOR],
        permissionsVersion: perms,
        serverTimeSecs: BASE_SECS,
        validToSecs: EXPIRY_T,
      })),
      screen: vi.fn(async () => makeAuditorPage({
        validToSecs: EXPIRY_T,
        serverTimeSecs: BASE_SECS,
        permissionsVersion: perms,
      })),
      activate: vi.fn(async () => {}),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: '', cmdReceiptId: ''})),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      clock: () => nowMs,
    });
    app.mount(host);
    try {
      await flush();
      const regBtn = Array.from(host.querySelectorAll<HTMLButtonElement>('nav button')).find(b => b.textContent?.trim() === 'Налоговые регистры')!;
      regBtn.click();
      await flush();

      expect(host.querySelector('[data-af-auditor-tax-registers]')).toBeTruthy();

      // Load Dec register: row Р has matching version/period and source link; row С has no link and no secret description.
      host.querySelector<HTMLButtonElement>('[data-af-tax-reg-open]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-tax-reg-row="Р"]')).toBeTruthy();
      });
      const rowR = host.querySelector('[data-af-tax-reg-row="Р"]')!;
      expect(rowR.textContent).toContain('2026-12');
      expect(rowR.textContent).toContain('v1');
      expect(host.querySelector('[data-af-tax-reg-source="Р"]')).toBeTruthy();

      const rowS = host.querySelector('[data-af-tax-reg-row="С"]')!;
      expect(host.querySelector('[data-af-tax-reg-source="С"]')).toBeNull();
      expect(rowS.textContent).not.toContain('SECRET_CLOSED_TAX_BASIS');
      expect(rowS.textContent).not.toContain(DOC_CLOSED);

      // Click source link for Р -> navigates to read-only primary_docs with doc #184.
      host.querySelector<HTMLButtonElement>('[data-af-tax-reg-source="Р"]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-auditor-doc-title]')?.textContent).toBe('УПД №184');
      });

      // Return to Налоговые регистры, start delayed Dec load, change period to 2026-11 -> empty state "Сменить период".
      const regBtn2 = Array.from(host.querySelectorAll<HTMLButtonElement>('nav button')).find(b => b.textContent?.trim() === 'Налоговые регистры')!;
      regBtn2.click();
      await flush();
      delayedDec = deferred<Response>();
      host.querySelector<HTMLButtonElement>('[data-af-tax-reg-open]')!.click();
      await flush(3);

      const periodInput = host.querySelector<HTMLInputElement>('[data-af-tax-reg-period]')!;
      periodInput.value = '2026-11';
      periodInput.dispatchEvent(new Event('input', {bubbles: true}));
      delayedDec.resolve(jsonResponse({
        data: {rows: [{rowId: 'Р', period: '2026-12', version: 'v1', description: 'STALE_DEC', sourceAccessible: true, sourceDocId: DOC_184}]},
      }));
      await flush();
      expect(host.textContent).not.toContain('STALE_DEC');

      host.querySelector<HTMLButtonElement>('[data-af-tax-reg-open]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-tax-reg-empty]')).toBeTruthy();
      });
      host.querySelector<HTMLButtonElement>('[data-af-tax-reg-change-period]')!.click();
      expect(document.activeElement).toBe(periodInput);

      // Revoke grant (p8) and return to December -> zero rows, locked view, zero mutation endpoints called.
      revoked = true;
      perms = 'p8';
      delayedDec = null;
      periodInput.value = '2026-12';
      periodInput.dispatchEvent(new Event('input', {bubbles: true}));
      host.querySelector<HTMLButtonElement>('[data-af-tax-reg-open]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelectorAll('[data-af-tax-reg-row]')).toHaveLength(0);
      });
      expect(calls.some(u => u.includes('/generate') || u.includes('/submit'))).toBe(false);
    } finally {
      app.unmount();
      host.remove();
    }
  });
});
