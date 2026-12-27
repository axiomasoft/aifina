// @vitest-environment happy-dom
import { createApp, nextTick } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import type { Destination, Navigation, Page, PersonaTransport } from '../shell/personaTransport';
import type { CurrencyCode, MinorUnitsStr, MoneyDto } from '../transport/apiClient';
import fixture from '../generated/schemas/dual_persona.json';
import {
  TaxFilingProblem,
  type TaxReturnFilingPort,
  type TaxReturnSignerPort,
} from './taxReturnTypes';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const R2_ID = 'tax_01J000000000000000000000R2';
const S2_ID = 'tax_01J000000000000000000000S2';
const SHA_R2 = '2'.repeat(64);
const DIGEST_R2 = 'a'.repeat(64);

const rub = (minor: string): MoneyDto => ({
  minor: minor as MinorUnitsStr,
  currency: 'RUB' as CurrencyCode,
});

const CHIEF_DEST: Destination = {
  role: 'chief_accountant',
  title: 'Главный бухгалтер',
  screenKey: 'studio.chief_accountant_workspace',
  navSections: ['primary_docs', 'reports', 'trial_balance', 'close', 'approvals'],
  permissionsVersion: 'p7',
};

function makePage(orgId = ORG_A): Page {
  return {
    screen: structuredClone(fixture.chiefAccountant) as unknown as Page['screen'],
    orgId,
    orgTitle: orgId === ORG_A ? 'Организация А' : 'Организация Б',
    actorId: 'usr_chief',
    period: '2026-12',
    freshness: '2026-12-20T12:00:00Z',
  };
}

function makeApi(orgId = ORG_A): PersonaTransport {
  return {
    shell: async (): Promise<Navigation> => ({
      active: { ...CHIEF_DEST },
      destinations: [{ ...CHIEF_DEST }],
      orgId,
      orgTitle: orgId === ORG_A ? 'Организация А' : 'Организация Б',
      actorId: 'usr_chief',
      period: '2026-12',
      freshness: '2026-12-20T12:00:00Z',
      permissionsVersion: 'p7',
    }),
    activate: async () => {},
    screen: async () => makePage(orgId),
    search: async () => [],
    post: async () => {
      throw new Error('unexpected post');
    },
  };
}

function flush(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0)).then(() => nextTick());
}

describe('AfPersonaShell tax filing integration (J28b / J29b / J29d)', () => {
  let unmount: (() => void) | null = null;
  let host: HTMLDivElement | null = null;

  afterEach(() => {
    unmount?.();
    host?.remove();
    unmount = null;
    host = null;
    window.history.replaceState(null, '', '/');
  });

  it('keeps ОСВ primary, opens Отчётность with 0 extra rail items, runs export -> explicit cert sign -> queued submit -> Q2 recovery -> 403 revoke', async () => {
    let failExport403 = false;
    let submitCount = 0;
    let capturedSubmissionId = '';
    let capturedAttemptKey = '';

    const api = makeApi(ORG_A);

    const taxFilingPort: TaxReturnFilingPort = {
      async listOutbox() {
        return [
          {
            returnId: R2_ID,
            label: 'R2 (M2, r1)',
            orgId: ORG_A,
            formKnd: '1151001',
            formVersion: '5.11',
            reportingPeriod: '2026-12',
            monthSlice: 'M2',
            ruleRevision: 'r1',
            status: 'READY_FOR_SIGN',
            contentSha256: SHA_R2,
            baseAmount: rub('1024000'),
            taxAmount: rub('102400'),
            receiptId: '',
            operatorName: '',
            operatorDocflowId: '',
            state: 'READY_FOR_SIGN',
            registers: [{ id: 'reg-r2', kind: 'register', label: 'Регистр продаж', targetRef: 'reg/r2' }],
          },
        ];
      },
      async exportReturn() {
        if (failExport403) {
          throw new TaxFilingProblem({
            message: 'Доступ к декларации отозван.',
            status: 403,
            code: 'aifina.authz.access_denied',
          });
        }
        return {
          aggregateId: R2_ID,
          status: 'READY_FOR_SIGN',
          contentSha256: SHA_R2,
          formKnd: '1151001',
          formVersion: '5.11',
          xmlB64: 'PHIyLz4=',
          pdfB64: 'UERG',
          historical: false,
          signingAllowed: false,
          archiveAccess: false,
          digestToSign: DIGEST_R2,
          authorityCode: '7701',
        };
      },
      async reconcileExport() {
        return null;
      },
      async inspectArchive() {
        return { archiveId: 'arch_1', originalCount: 3, totalAmount: rub('67600') };
      },
      async prepareForSigning({ authorityCode }) {
        return {
          aggregateId: R2_ID,
          status: 'READY_FOR_SIGN',
          contentSha256: SHA_R2,
          formKnd: '1151001',
          formVersion: '5.11',
          xmlB64: 'PHIyLz4=',
          digestToSign: DIGEST_R2,
          authorityCode: authorityCode || '7701',
          amount: rub('102400'),
          periodLabel: '2026-12',
          mandate: null,
          confirmationExpiresAtMs: null,
        };
      },
      async submitSignedReturn({ returnId, submissionId, attemptKey }) {
        submitCount++;
        capturedSubmissionId = submissionId;
        capturedAttemptKey = attemptKey;
        return {
          aggregateId: submissionId,
          attemptKey,
          returnId,
          artifactSha256: SHA_R2,
          status: 'QUEUED',
          deliveryConfirmed: false,
          operatorVerified: false,
          cmdReceiptId: 'rec_dom_1',
          idempotencyReplayed: false,
        };
      },
      async lookupReceiptByKey({ attemptKey }) {
        return {
          result: 'queued',
          attemptKey,
          submissionId: S2_ID,
          returnId: R2_ID,
          deliveryConfirmed: false,
          operatorVerified: false,
          retryAllowed: false,
          cancelAllowed: false,
          receiptId: 'rec_dom_1',
          effects: 1,
          code: '',
        };
      },
    };

    const signSpy = vi.fn<TaxReturnSignerPort['signDigest']>(async () => ({ signatureB64: 'U0lHX0RPTQ==' }));
    const taxSigner: TaxReturnSignerPort = {
      available: true,
      providerLabel: 'Test CSP',
      async listCertificates() {
        return [
          { thumbprint: 'c1', subjectLabel: 'Первый', issuerLabel: 'УЦ', validUntil: '2028-01-01' },
          { thumbprint: 'c2', subjectLabel: 'Второй', issuerLabel: 'УЦ', validUntil: '2028-06-01' },
        ];
      },
      signDigest: signSpy,
    };

    host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      orgTitle: 'Организация А',
      taxFilingPort,
      taxSigner,
      taxHumanProofToken: 'opk-dom-proof',
    });
    app.mount(host);
    unmount = () => app.unmount();

    await flush();
    await flush();

    // Rail must have <= 8 items and no 8th item added for filing.
    const railButtons = host.querySelectorAll('#af-shell-rail button[data-af-section]');
    expect(railButtons.length).toBe(5);

    const reportsBtn = host.querySelector<HTMLButtonElement>('#af-shell-rail button[data-af-section="reports"]');
    expect(reportsBtn).not.toBeNull();
    reportsBtn!.click();
    await flush();

    // ОСВ is the primary selected subtab inside Отчёты.
    const osvBtn = host.querySelector<HTMLButtonElement>('[data-af-reports-tab="osv"]');
    expect(osvBtn?.getAttribute('aria-pressed')).toBe('true');

    // Open Отчётность inside Отчёты.
    const filingTab = host.querySelector<HTMLButtonElement>('[data-af-reports-tab="filing"]');
    filingTab!.click();
    await flush();
    await flush();

    // Select R2 and export.
    const selectR2 = host.querySelector<HTMLButtonElement>(`[data-af-tax-select="${R2_ID}"]`);
    expect(selectR2).not.toBeNull();
    selectR2!.click();
    await flush();

    host.querySelector<HTMLButtonElement>('[data-af-tax-export-btn]')!.click();
    await flush();
    expect(host.querySelector('[data-af-tax-artifact-sha]')?.textContent).toBe(SHA_R2);
    expect(host.querySelector('[data-af-tax-header-sha]')?.textContent).toContain(SHA_R2);
    expect(host.querySelector('[data-af-tax-artifact-archive-access]')?.textContent).toBe('Нет');

    // Move to signing; verify no certificate is auto-selected.
    host.querySelector<HTMLButtonElement>('[data-af-tax-prepare-btn]')!.click();
    await flush();
    const signBtn = host.querySelector<HTMLButtonElement>('[data-af-tax-sign-btn]')!;
    expect(signBtn.disabled).toBe(true);

    // Explicitly pick 2nd certificate and sign without enqueueing.
    const cert2 = host.querySelector<HTMLInputElement>('[data-af-tax-cert-radio="c2"]')!;
    cert2.checked = true;
    cert2.dispatchEvent(new Event('change'));
    await flush();
    expect(signBtn.disabled).toBe(false);
    signBtn.click();
    await flush();
    expect(signSpy).toHaveBeenCalledTimes(1);
    expect(submitCount).toBe(0);

    // Submit signed return and confirm ONLY QUEUED is displayed and submissionId is a valid TaxId.
    const submitBtn = host.querySelector<HTMLButtonElement>('[data-af-tax-submit-btn]')!;
    expect(submitBtn.disabled).toBe(false);
    submitBtn.click();
    await flush();
    expect(submitCount).toBe(1);
    expect(capturedSubmissionId).toMatch(/^tax_[0-9A-HJKMNP-TV-Z]{26}$/);
    expect(capturedSubmissionId).toMatch(/^tax_[0-7][0-9A-HJKMNP-TV-Z]{25}$/);
    expect(capturedAttemptKey).toBe(`q2-${R2_ID}`);
    expect(host.querySelector('[data-af-tax-delivery-state]')?.textContent).toContain('QUEUED');
    expect(host.querySelector('[data-af-tax-delivery-state]')?.textContent).toContain('не подтверждена');

    // Close panel to ОСВ and reopen — pending state survives destroyed panel component.
    osvBtn!.click();
    await flush();
    filingTab!.click();
    await flush();
    expect(host.querySelector('[data-af-tax-delivery-state]')?.textContent).toContain('QUEUED');

    // Switch back to export and trigger 403 revocation -> details cleared.
    host.querySelector<HTMLButtonElement>('[data-af-tax-tab-btn="export"]')!.click();
    await flush();
    failExport403 = true;
    host.querySelector<HTMLButtonElement>('[data-af-tax-export-btn]')!.click();
    await flush();
    expect(host.querySelector('[data-af-tax-artifact]')).toBeNull();
    expect(host.querySelector('[data-af-tax-error]')?.getAttribute('data-af-tax-error-code')).toBe('aifina.authz.access_denied');
  });

  it('restores direct link to Q2 receipts in sibling tab and clears state on scope change to ORG_B', async () => {
    window.history.replaceState(null, '', '/?taxView=receipts&taxAttempt=Q2-url');
    const lookupSpy = vi.fn<TaxReturnFilingPort['lookupReceiptByKey']>(async ({ attemptKey }) => ({
      result: 'queued',
      attemptKey,
      submissionId: S2_ID,
      returnId: R2_ID,
      deliveryConfirmed: false,
      operatorVerified: false,
      retryAllowed: false,
      cancelAllowed: false,
      receiptId: 'rec_url',
      effects: 1,
      code: '',
    }));

    const api = makeApi(ORG_A);
    const port: TaxReturnFilingPort = {
      async listOutbox() { return []; },
      async exportReturn() { throw new Error('unused'); },
      async reconcileExport() { return null; },
      async inspectArchive() { return { archiveId: '', originalCount: 0, totalAmount: null }; },
      async prepareForSigning() { throw new Error('unused'); },
      async submitSignedReturn() { throw new Error('unused'); },
      lookupReceiptByKey: lookupSpy,
    };

    host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      orgTitle: 'Организация А',
      taxFilingPort: port,
    });
    app.mount(host);
    unmount = () => app.unmount();

    await flush();
    await flush();
    expect(lookupSpy).toHaveBeenCalledTimes(1);
    expect(host.querySelector('[data-af-tax-lookup-sub]')?.textContent).toBe(S2_ID);
    expect(host.querySelector('[data-af-tax-lookup-delivered]')?.textContent).toBe('Нет');

    // Cross-org scope change wipes receipt panel completely.
    window.dispatchEvent(new CustomEvent('aifina:scope-changed', { detail: { orgId: ORG_B } }));
    await flush();
    expect(host.querySelector('[data-af-tax-receipt-result]')).toBeNull();
  });

  it('routes chief_accountant primary_docs -> taxes for Z199 calculation drilldown with empty state, archive denial, and zero write effects', async () => {
    const CHIEF_TAXES_DEST: Destination = {
      role: 'chief_accountant',
      title: 'Главный бухгалтер',
      screenKey: 'studio.chief_accountant_workspace',
      navSections: ['ledger', 'primary_docs', 'edo', 'bank_statements', 'taxes', 'assets_stock', 'close', 'reports'],
      permissionsVersion: 'p7',
    };
    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        active: { ...CHIEF_TAXES_DEST },
        destinations: [{ ...CHIEF_TAXES_DEST }],
        orgId: ORG_A,
        orgTitle: 'Организация А',
        actorId: 'usr_chief',
        period: '2026-12',
        freshness: '2026-12-20T12:00:00Z',
        permissionsVersion: 'p7',
      }),
      activate: async () => {},
      screen: async () => makePage(ORG_A),
      search: async () => [],
      post: async () => {
        throw new Error('unexpected post');
      },
    };

    const R1_ID = 'tax_01J000000000000000000000R1';
    const R3_ID = 'tax_01J000000000000000000000R3';
    let populated = false;
    let exportCalls = 0;
    let submitCalls = 0;

    const taxFilingPort: TaxReturnFilingPort = {
      async listOutbox() {
        if (!populated) return [];
        return [
          {
            returnId: R1_ID,
            label: 'R1 (M1, r1)',
            orgId: ORG_A,
            formKnd: '1151001',
            formVersion: '5.11',
            reportingPeriod: '2026-12',
            monthSlice: 'M1',
            ruleRevision: 'r1',
            status: 'FILED_LOCKED',
            contentSha256: '1'.repeat(64),
            baseAmount: rub('900000'),
            taxAmount: rub('90000'),
            receiptId: 'S1',
            operatorName: 'ASTRAL_PLATFORM',
            operatorDocflowId: 'S1',
            state: 'ACCEPTED',
            registers: [{ id: 'reg-r1', kind: 'register', label: 'Регистр M1', targetRef: 'reg/m1' }],
          },
          {
            returnId: R2_ID,
            label: 'R2 (M2, r1)',
            orgId: ORG_A,
            formKnd: '1151001',
            formVersion: '5.11',
            reportingPeriod: '2026-12',
            monthSlice: 'M2',
            ruleRevision: 'r1',
            status: 'READY_FOR_SIGN',
            contentSha256: SHA_R2,
            baseAmount: rub('1024000'),
            taxAmount: rub('102400'),
            deltaAmount: rub('12400'),
            receiptId: '',
            operatorName: '',
            operatorDocflowId: '',
            state: 'READY_FOR_SIGN',
            registers: [
              { id: 'reg-r2', kind: 'register', label: 'Регистр M2', targetRef: 'reg/m2' },
              { id: 'op-late-124', kind: 'operation', label: 'Поздняя часть 124000', targetRef: 'doc/124000' },
            ],
          },
          {
            returnId: R3_ID,
            label: 'R3 (M2, r2)',
            orgId: ORG_A,
            formKnd: '1151001',
            formVersion: '5.11',
            reportingPeriod: '2026-12',
            monthSlice: 'M2',
            ruleRevision: 'r2',
            knowledgeAt: '2027-01-06',
            status: 'READY_FOR_SIGN',
            contentSha256: '3'.repeat(64),
            baseAmount: rub('1024000'),
            taxAmount: rub('105500'),
            deltaAmount: rub('3100'),
            receiptId: '',
            operatorName: '',
            operatorDocflowId: '',
            state: 'READY_FOR_SIGN',
            registers: [],
          },
        ];
      },
      async exportReturn() {
        exportCalls++;
        throw new Error('unexpected export on read');
      },
      async reconcileExport() { return null; },
      async inspectArchive() {
        throw new TaxFilingProblem({
          message: 'Доступ к первичному документу запрещён.',
          status: 403,
          code: 'aifina.authz.archive_denied',
        });
      },
      async prepareForSigning() { throw new Error('unexpected prepare'); },
      async submitSignedReturn() {
        submitCalls++;
        throw new Error('unexpected submit on read');
      },
      async lookupReceiptByKey() { throw new Error('unused'); },
    };

    host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      orgTitle: 'Организация А',
      taxFilingPort,
      taxArchiveDocumentId: 'doc_01JARCHIVE0000000000000001',
    });
    app.mount(host);
    unmount = () => app.unmount();

    await flush();
    await flush();

    // Starts on primary_docs — taxes view is not mounted yet.
    expect(host.querySelector('[data-af-chief-taxes-view]')).toBeNull();

    // Navigate primary_docs -> taxes via rail button.
    const taxesBtn = host.querySelector<HTMLButtonElement>('#af-shell-rail button[data-af-section="taxes"]');
    expect(taxesBtn).not.toBeNull();
    taxesBtn!.click();
    await flush();
    await flush();

    expect(new URLSearchParams(window.location.search).get('section')).toBe('taxes');
    const taxesView = host.querySelector('[data-af-chief-taxes-view]');
    expect(taxesView).not.toBeNull();
    expect(taxesView!.querySelector('h2')?.textContent).toBe('Налоги');
    const panel = taxesView!.querySelector('[data-af-screen-id="aifina.chief_accountant.taxes"]');
    expect(panel).not.toBeNull();
    const checkBtn = panel!.querySelector<HTMLButtonElement>('[data-af-action-id="show_calculation"]');
    expect(checkBtn?.textContent).toContain('Проверить расчёт');
    expect(panel!.querySelector('[data-af-tax-empty]')?.textContent).toContain('Выбрать режим и период');

    // Load populated Z199 dataset via «Проверить расчёт».
    populated = true;
    checkBtn!.click();
    await flush();
    await flush();

    const r1Row = panel!.querySelector(`[data-af-tax-row="${R1_ID}"]`)?.textContent ?? '';
    const r2Row = panel!.querySelector(`[data-af-tax-row="${R2_ID}"]`)?.textContent ?? '';
    const r3Row = panel!.querySelector(`[data-af-tax-row="${R3_ID}"]`)?.textContent ?? '';
    expect(r1Row).toContain('FILED_LOCKED');
    expect(r1Row).toContain('S1');
    expect(r2Row).toContain('10\u00a0240,00');
    expect(r2Row).toContain('1\u00a0024,00');
    expect(r3Row).toContain('1\u00a0055,00');
    expect(r3Row).toContain('31,00');

    // Drill down to late operation 124000 and return.
    panel!.querySelector<HTMLButtonElement>('[data-af-tax-drill-btn="op-late-124"]')!.click();
    await flush();
    expect(panel!.querySelector('[data-af-tax-drilldown-ref]')?.textContent).toContain('doc/124000');
    panel!.querySelector<HTMLButtonElement>('[data-af-tax-drilldown-back]')!.click();
    await flush();
    expect(panel!.querySelector('[data-af-tax-drilldown]')).toBeNull();

    // Forbidden primary document / archive does not leak details and keeps filed R1/R2 rows.
    panel!.querySelector<HTMLButtonElement>('[data-af-tax-archive-btn]')!.click();
    await flush();
    expect(panel!.querySelector('[data-af-tax-archive-error]')?.textContent).toContain('запрещён');
    expect(panel!.querySelector('[data-af-tax-archive-summary]')).toBeNull();
    expect(panel!.querySelector(`[data-af-tax-row="${R1_ID}"]`)).not.toBeNull();
    expect(panel!.querySelector(`[data-af-tax-row="${R2_ID}"]`)).not.toBeNull();

    // Zero side effects from reading.
    expect(exportCalls).toBe(0);
    expect(submitCalls).toBe(0);
  });

  it('supports direct link /?section=taxes, ignores stale response after org switch, handles Back popstate, and revokes taxes on p8', async () => {
    window.history.replaceState(null, '', '/?section=taxes');
    let permissionsVersion = 'p7';
    let taxesAllowed = true;
    const makeDest = (): Destination => ({
      role: 'chief_accountant',
      title: 'Главный бухгалтер',
      screenKey: 'studio.chief_accountant_workspace',
      navSections: taxesAllowed
        ? ['primary_docs', 'taxes', 'reports', 'close']
        : ['primary_docs', 'reports', 'close'],
      permissionsVersion,
    });
    let currentOrg = ORG_A;
    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => {
        const d = makeDest();
        return {
          active: d,
          destinations: [d],
          orgId: currentOrg,
          orgTitle: currentOrg === ORG_A ? 'Организация А' : 'Организация Б',
          actorId: 'usr_chief',
          period: '2026-12',
          freshness: '2026-12-20T12:00:00Z',
          permissionsVersion,
        };
      },
      activate: async () => {},
      screen: async () => makePage(currentOrg),
      search: async () => [],
      post: async () => {
        throw new Error('unexpected post');
      },
    };

    const slowOrgA: { resolve: ((items: Awaited<ReturnType<TaxReturnFilingPort['listOutbox']>>) => void) | null } = {
      resolve: null,
    };
    const listOutbox = vi.fn<TaxReturnFilingPort['listOutbox']>(async (scope) => {
      if (scope.orgId === ORG_A) {
        return await new Promise((resolve) => {
          slowOrgA.resolve = resolve;
        });
      }
      return [];
    });
    const taxFilingPort: TaxReturnFilingPort = {
      listOutbox,
      async exportReturn() { throw new Error('unused'); },
      async reconcileExport() { return null; },
      async inspectArchive() { return { archiveId: '', originalCount: 0, totalAmount: null }; },
      async prepareForSigning() { throw new Error('unused'); },
      async submitSignedReturn() { throw new Error('unused'); },
      async lookupReceiptByKey() { throw new Error('unused'); },
    };

    host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      orgTitle: 'Организация А',
      taxFilingPort,
    });
    app.mount(host);
    unmount = () => app.unmount();

    await flush();
    await flush();

    // Direct link /?section=taxes mounts chief taxes panel (not reports).
    expect(host.querySelector('[data-af-chief-taxes-view]')).not.toBeNull();
    expect(host.querySelector('[data-af-reports-subnav]')).toBeNull();
    expect(listOutbox).toHaveBeenCalledTimes(1);

    // Org switches while slow ORG_A response is in flight -> stale response is dropped.
    currentOrg = ORG_B;
    window.dispatchEvent(new CustomEvent('aifina:scope-changed', { detail: { orgId: ORG_B } }));
    await flush();
    slowOrgA.resolve?.([
      {
        returnId: R2_ID,
        label: 'STALE_ORG_A_ROW',
        orgId: ORG_A,
        formKnd: '1151001',
        formVersion: '5.11',
        reportingPeriod: '2026-12',
        monthSlice: 'M2',
        ruleRevision: 'r1',
        status: 'READY_FOR_SIGN',
        contentSha256: SHA_R2,
        baseAmount: rub('1024000'),
        taxAmount: rub('102400'),
        receiptId: '',
        operatorName: '',
        operatorDocflowId: '',
        state: 'READY_FOR_SIGN',
        registers: [],
      },
    ]);
    await flush();
    expect(host.querySelector(`[data-af-tax-row="${R2_ID}"]`)).toBeNull();

    // Restore ORG_A with p8 that revokes taxes assignment -> reloading via visibilitychange denies /?section=taxes.
    currentOrg = ORG_A;
    permissionsVersion = 'p8';
    taxesAllowed = false;
    window.history.replaceState(null, '', '/?section=taxes');
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    await flush();
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });
    document.dispatchEvent(new Event('visibilitychange'));
    await flush();
    await flush();
    await flush();

    expect(host.querySelector('[data-af-chief-taxes-view]')).toBeNull();
    expect(host.querySelector('#af-shell-rail button[data-af-section="taxes"]')).toBeNull();
    // Lock on visibilitychange:hidden clears sensitive section param cleanly.
    expect(new URLSearchParams(window.location.search).get('section')).toBeNull();

    // Old /?section=taxes history entry is blocked after p8 revocation and redirected to primary_docs.
    window.history.pushState(null, '', '/?section=taxes');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(host.querySelector('[data-af-chief-taxes-view]')).toBeNull();
    expect(new URLSearchParams(window.location.search).get('section')).toBe('primary_docs');
    expect(host.textContent).toContain('Назначение «Налоги» отозвано');
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });
  });

  it('closes taxes view on Back popstate to primary_docs when taxes is allowed', async () => {
    window.history.replaceState(null, '', '/?section=taxes');
    const dest: Destination = {
      role: 'chief_accountant',
      title: 'Главный бухгалтер',
      screenKey: 'studio.chief_accountant_workspace',
      navSections: ['primary_docs', 'taxes', 'reports'],
      permissionsVersion: 'p7',
    };
    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        active: dest,
        destinations: [dest],
        orgId: ORG_A,
        orgTitle: 'Организация А',
        actorId: 'usr_chief',
        period: '2026-12',
        freshness: '2026-12-20T12:00:00Z',
        permissionsVersion: 'p7',
      }),
      activate: async () => {},
      screen: async () => makePage(ORG_A),
      search: async () => [],
      post: async () => {
        throw new Error('unexpected post');
      },
    };
    const port: TaxReturnFilingPort = {
      async listOutbox() { return []; },
      async exportReturn() { throw new Error('unused'); },
      async reconcileExport() { return null; },
      async inspectArchive() { return { archiveId: '', originalCount: 0, totalAmount: null }; },
      async prepareForSigning() { throw new Error('unused'); },
      async submitSignedReturn() { throw new Error('unused'); },
      async lookupReceiptByKey() { throw new Error('unused'); },
    };

    host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      orgTitle: 'Организация А',
      taxFilingPort: port,
    });
    app.mount(host);
    unmount = () => app.unmount();

    await flush();
    await flush();
    expect(host.querySelector('[data-af-chief-taxes-view]')).not.toBeNull();

    window.history.pushState(null, '', '/?section=primary_docs');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();
    expect(host.querySelector('[data-af-chief-taxes-view]')).toBeNull();
  });

  it('keeps section=taxes when direct link also carries taxView=receipts&taxAttempt', async () => {
    window.history.replaceState(null, '', '/?section=taxes&taxView=receipts&taxAttempt=Q2-z199');
    const api: PersonaTransport = {
      shell: async (): Promise<Navigation> => ({
        active: {
          role: 'chief_accountant',
          title: 'Главный бухгалтер',
          screenKey: 'studio.chief_accountant_workspace',
          navSections: ['primary_docs', 'taxes', 'reports'],
          permissionsVersion: 'p7',
        },
        destinations: [
          {
            role: 'chief_accountant',
            title: 'Главный бухгалтер',
            screenKey: 'studio.chief_accountant_workspace',
            navSections: ['primary_docs', 'taxes', 'reports'],
            permissionsVersion: 'p7',
          },
        ],
        orgId: ORG_A,
        orgTitle: 'Организация А',
        actorId: 'usr_chief',
        period: '2026-12',
        freshness: '2026-12-20T12:00:00Z',
        permissionsVersion: 'p7',
      }),
      activate: async () => {},
      screen: async () => makePage(ORG_A),
      search: async () => [],
      post: async () => {
        throw new Error('unexpected post');
      },
    };
    const lookupSpy = vi.fn<TaxReturnFilingPort['lookupReceiptByKey']>(async ({ attemptKey }) => ({
      result: 'queued',
      attemptKey,
      submissionId: S2_ID,
      returnId: R2_ID,
      deliveryConfirmed: false,
      operatorVerified: false,
      retryAllowed: false,
      cancelAllowed: false,
      receiptId: 'rec_z199',
      effects: 1,
      code: '',
    }));
    const port: TaxReturnFilingPort = {
      async listOutbox() { return []; },
      async exportReturn() { throw new Error('unused'); },
      async reconcileExport() { return null; },
      async inspectArchive() { return { archiveId: '', originalCount: 0, totalAmount: null }; },
      async prepareForSigning() { throw new Error('unused'); },
      async submitSignedReturn() { throw new Error('unused'); },
      lookupReceiptByKey: lookupSpy,
    };

    host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      orgTitle: 'Организация А',
      taxFilingPort: port,
    });
    app.mount(host);
    unmount = () => app.unmount();

    await flush();
    await flush();
    expect(host.querySelector('[data-af-chief-taxes-view]')).not.toBeNull();
    expect(host.querySelector('[data-af-reports-subnav]')).toBeNull();
    expect(lookupSpy).toHaveBeenCalledTimes(1);
    expect(host.querySelector('[data-af-tax-lookup-sub]')?.textContent).toBe(S2_ID);
  });
});
