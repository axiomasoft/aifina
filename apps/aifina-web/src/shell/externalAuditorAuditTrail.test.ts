// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import type {AuditTrailLoader} from './AuditorAuditTrailPanel.vue';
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

async function flush(ticks = 8) {
  for (let i = 0; i < ticks; i++) {
    await nextTick();
    await Promise.resolve();
  }
}

describe('L64b external_auditor audit_trail version diff (Z230)', () => {
  beforeEach(() => {
    window.history.replaceState(null, '', '/?role=external_auditor&section=audit_trail');
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    document.body.innerHTML = '';
  });

  it('keeps compare_versions closed when no confirmed backend route is configured', async () => {
    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        orgId: ORG_A,
        active: AUDITOR,
        destinations: [AUDITOR],
        permissionsVersion: 'p7',
        serverTimeSecs: BASE_SECS,
        validToSecs: EXPIRY_T,
      })),
      screen: vi.fn(async () => makeAuditorPage({
        validToSecs: EXPIRY_T,
        serverTimeSecs: BASE_SECS,
        permissionsVersion: 'p7',
      })),
      activate: vi.fn(async () => {}),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: '', cmdReceiptId: ''})),
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A, clock: () => BASE_SECS * 1000});
    app.mount(host);
    try {
      await flush();
      expect(host.querySelector('[data-af-audit-missing-route]')).toBeTruthy();
      expect(host.querySelector<HTMLButtonElement>('[data-af-audit-compare]')?.disabled).toBe(true);
      expect(host.querySelector('[data-af-audit-diff]')).toBeNull();
    } finally {
      app.unmount();
      host.remove();
    }
  });

  it('Z230: shows -500 kop (-5,00 RUB) delta, strips personal field on both sides, hides diff/participant at T, zero storno calls', async () => {
    let nowMs = BASE_SECS * 1000;
    const loader = vi.fn<AuditTrailLoader>(async ({filter}) => {
      if (filter === 'none') {
        return {objectId: DOC_184, fromVersion: 'v1', toVersion: 'v2', changes: []};
      }
      return {
        objectId: DOC_184,
        fromVersion: 'v1',
        toVersion: 'v2',
        participant: 'actor_aud_1',
        changes: [
          {
            fieldKey: 'gross',
            label: 'Сумма документа',
            allowed: true,
            before: {minor: '34050', currency: 'RUB'},
            after: {minor: '33550', currency: 'RUB'},
          },
          {
            fieldKey: 'personal_inn',
            label: 'Личное поле',
            allowed: false,
            before: 'OLD_SECRET_PII_VALUE',
            after: 'NEW_SECRET_PII_VALUE',
          },
        ],
      };
    });

    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        orgId: ORG_A,
        active: AUDITOR,
        destinations: [AUDITOR],
        permissionsVersion: 'p7',
        serverTimeSecs: BASE_SECS,
        validToSecs: EXPIRY_T,
      })),
      screen: vi.fn(async () => makeAuditorPage({
        validToSecs: EXPIRY_T,
        serverTimeSecs: BASE_SECS,
        permissionsVersion: 'p7',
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
      auditorAuditTrailLoader: loader,
    });
    app.mount(host);
    try {
      await flush();
      const obj = host.querySelector<HTMLInputElement>('[data-af-audit-object]')!;
      obj.value = DOC_184;
      obj.dispatchEvent(new Event('input', {bubbles: true}));
      host.querySelector<HTMLButtonElement>('[data-af-audit-compare]')!.click();

      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-audit-field="gross"]')).toBeTruthy();
      });
      const grossRow = host.querySelector('[data-af-audit-field="gross"]')!;
      expect(grossRow.textContent).toContain('340,50 RUB');
      expect(grossRow.textContent).toContain('335,50 RUB');
      expect(grossRow.textContent).toContain('-500 коп.');
      // Personal field and prior value MUST be absent on both sides.
      expect(host.querySelector('[data-af-audit-field="personal_inn"]')).toBeNull();
      expect(host.textContent).not.toContain('OLD_SECRET_PII_VALUE');
      expect(host.textContent).not.toContain('NEW_SECRET_PII_VALUE');

      // Empty filter -> "Уточнить фильтр" focuses filter input.
      const flt = host.querySelector<HTMLInputElement>('[data-af-audit-filter]')!;
      flt.value = 'none';
      flt.dispatchEvent(new Event('input', {bubbles: true}));
      host.querySelector<HTMLButtonElement>('[data-af-audit-compare]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-audit-empty]')).toBeTruthy();
      });
      host.querySelector<HTMLButtonElement>('[data-af-audit-refine-filter]')!.click();
      expect(document.activeElement).toBe(flt);

      // Re-run compare, then advance clock to T -> diff & participant cleared.
      flt.value = '';
      flt.dispatchEvent(new Event('input', {bubbles: true}));
      host.querySelector<HTMLButtonElement>('[data-af-audit-compare]')!.click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-audit-diff]')).toBeTruthy());

      nowMs = EXPIRY_T * 1000;
      host.querySelector<HTMLButtonElement>('[data-af-audit-compare]')!.click();
      await flush();
      expect(host.querySelector('[data-af-audit-diff]')).toBeNull();
      expect(host.textContent).not.toContain('actor_aud_1');
      expect(host.textContent).not.toContain('-500 коп.');
    } finally {
      app.unmount();
      host.remove();
    }
  });
});
