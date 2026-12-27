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
});
