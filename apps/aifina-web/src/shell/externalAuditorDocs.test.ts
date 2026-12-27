// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import type {Destination, Navigation, Page, PersonaTransport} from './personaTransport';

const ORG_A = 'org_01J00000000000000000000001';
const DOC_184 = 'doc_01J00000000000000000000184';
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

describe('L62b external_auditor primary_docs read-only view (Z228)', () => {
  beforeEach(() => {
    window.history.replaceState(null, '', '/?role=external_auditor&section=trial_balance');
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    document.body.innerHTML = '';
  });

  it('Z228: renders read-only allow-listed UPD #184 v1 without salary/edit/OCR panel, denies closed attachment, clears title/preview/history at T even on late response, and re-verifies after p9', async () => {
    let nowMs = BASE_SECS * 1000;
    let perms = 'p7';
    let validTo = EXPIRY_T;
    let rereadDeferred: ReturnType<typeof deferred<Response>> | null = null;
    const requestedUrls: string[] = [];

    vi.stubGlobal('fetch', vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      requestedUrls.push(url);
      if (url.endsWith('/attachments/restricted')) {
        return jsonResponse(
          {code: 'aifina.auth.permission_denied', detail: 'Attachment outside audit scope'},
          403,
          {'x-request-id': 'req_att_403'},
        );
      }
      if (url.endsWith(`/api/v1/docs/primary/${DOC_184}`)) {
        if (rereadDeferred) return rereadDeferred.promise;
        return jsonResponse({
          header: {
            id: DOC_184,
            number: 'УПД №184',
            doc_kind: 'receipt',
            version: 'v1',
            status: 'posted',
            economic_date: '2026-12-10',
            totals: {gross: {minor: '34050', currency: 'RUB'}},
            salary: {minor: '999900', currency: 'RUB'},
          },
          lines: [
            {
              id: 'line_1',
              line_no: 1,
              description: 'Поставка Кедр',
              amount: {minor: '34050', currency: 'RUB'},
              payrollSensitive: 'SECRET_SALARY_FIELD',
            },
          ],
          attachments: [{id: 'att_secret', name: 'payroll_scan.pdf'}],
        });
      }
      return jsonResponse({data: {rows: []}}, 200);
    }));

    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        orgId: ORG_A,
        active: AUDITOR,
        destinations: [AUDITOR],
        permissionsVersion: perms,
        serverTimeSecs: Math.floor(nowMs / 1000),
        validToSecs: validTo,
      })),
      screen: vi.fn(async () => makeAuditorPage({
        validToSecs: validTo,
        serverTimeSecs: Math.floor(nowMs / 1000),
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

      // Open Документы via menu -> renders strictly read-only AuditorPrimaryDocsPanel (NOT AfOcrMatchPanel).
      const docsBtn = Array.from(host.querySelectorAll<HTMLButtonElement>('nav button')).find(b => b.textContent?.trim() === 'Документы')!;
      docsBtn.click();
      await flush();
      expect(host.querySelector('[data-af-auditor-docs]')).toBeTruthy();
      expect(host.querySelector('[data-af-ocr-match-panel]')).toBeNull();

      // Empty state CTA "Проверить границы задания" focuses document input.
      const checkScopeBtn = host.querySelector<HTMLButtonElement>('[data-af-auditor-doc-check-scope]')!;
      expect(checkScopeBtn.textContent).toContain('Проверить границы задания');
      checkScopeBtn.click();
      const input = host.querySelector<HTMLInputElement>('[data-af-auditor-doc-input]')!;
      expect(document.activeElement).toBe(input);

      // Inspect UPD #184 v1 before T.
      input.value = DOC_184;
      input.dispatchEvent(new Event('input', {bubbles: true}));
      host.querySelector<HTMLButtonElement>('[data-af-auditor-doc-inspect]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-auditor-doc-title]')?.textContent).toBe('УПД №184');
      });
      expect(host.querySelector('[data-af-auditor-doc-meta]')?.textContent).toContain('v1');
      expect(host.querySelector('[data-af-auditor-doc-meta]')?.textContent).toContain('340,50 RUB');
      // Salary and closed attachment metadata MUST NOT leak.
      expect(host.textContent).not.toContain('9999');
      expect(host.textContent).not.toContain('SECRET_SALARY_FIELD');
      expect(host.textContent).not.toContain('payroll_scan.pdf');
      // History copy exists before T.
      expect(host.querySelector(`[data-af-auditor-doc-history-item="${DOC_184}"]`)).toBeTruthy();

      // Request closed attachment -> 403 denied safely without hiding allowed doc or leaking attachment bytes/name.
      host.querySelector<HTMLButtonElement>('[data-af-auditor-doc-attachment-btn]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-auditor-doc-error="attachment_denied"]')).toBeTruthy();
      });
      expect(host.textContent).not.toContain('payroll_scan.pdf');

      // Start re-read at T-1, then advance to T and resolve late response.
      nowMs = (EXPIRY_T - 1) * 1000;
      rereadDeferred = deferred<Response>();
      host.querySelector<HTMLButtonElement>('[data-af-auditor-doc-inspect]')!.click();
      await flush(3);

      nowMs = EXPIRY_T * 1000;
      rereadDeferred.resolve(jsonResponse({
        header: {
          id: DOC_184,
          number: 'УПД №184',
          version: 'v1',
          totals: {gross: {minor: '34050', currency: 'RUB'}},
        },
        lines: [],
      }));
      await flush();

      // At T, title, preview, and history copy MUST ALL be cleared.
      expect(host.querySelector('[data-af-auditor-doc-title]')).toBeNull();
      expect(host.querySelector('[data-af-auditor-doc-preview]')).toBeNull();
      expect(host.querySelector('[data-af-auditor-doc-history]')).toBeNull();
      expect(host.textContent).not.toContain('УПД №184');
      expect(host.textContent).not.toContain('340,50 RUB');

      // Re-grant p9 and navigate via old URL -> re-fetches document cleanly from backend (no stale cache).
      app.unmount();
      host.innerHTML = '';
      perms = 'p9';
      validTo = EXPIRY_T + 120;
      rereadDeferred = null;
      const callsBeforeP9 = requestedUrls.filter(u => u.endsWith(`/api/v1/docs/primary/${DOC_184}`)).length;
      window.history.replaceState(null, '', `/?role=external_auditor&section=primary_docs&docId=${DOC_184}`);

      const app2 = createApp(AfPersonaShell, {
        api,
        orgId: ORG_A,
        clock: () => nowMs,
      });
      app2.mount(host);
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-auditor-doc-title]')?.textContent).toBe('УПД №184');
      });
      const callsAfterP9 = requestedUrls.filter(u => u.endsWith(`/api/v1/docs/primary/${DOC_184}`)).length;
      expect(callsAfterP9).toBeGreaterThan(callsBeforeP9);
      app2.unmount();
    } finally {
      app.unmount();
      host.remove();
    }
  });
});
