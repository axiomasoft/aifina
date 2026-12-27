// @vitest-environment happy-dom
import { createApp, nextTick } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import AfPersonaShell from '../shell/AfPersonaShell.vue';
import type { Destination, Navigation, Page, PersonaTransport } from '../shell/personaTransport';
import type { CurrencyCode, MinorUnitsStr, MoneyDto } from '../transport/apiClient';
import fixture from '../generated/schemas/dual_persona.json';
import { createHttpTaxReturnFilingPort } from './taxReturnHttp';
import {
  TAX_MSG_EMPTY_HISTORY_UNCERTAIN,
  TAX_MSG_INCOMPLETE_TAIL,
  TaxFilingProblem,
  type TaxOutboxPageResult,
  type TaxReceiptHistoryItem,
  type TaxReceiptHistoryResult,
  type TaxReturnFilingPort,
} from './taxReturnTypes';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const R1_ID = 'tax_01J000000000000000000000R1';
const R2_ID = 'tax_01J000000000000000000000R2';
const R3_ID = 'tax_01J000000000000000000000R3';
const S1_ID = 'tax_01J000000000000000000000S1';
const S2_ID = 'tax_01J000000000000000000000S2';
const S3_ID = 'tax_01J000000000000000000000S3';
const SHA_R1 = '1'.repeat(64);
const SHA_R2 = '2'.repeat(64);
const SHA_R3 = '3'.repeat(64);

const rub = (minor: string): MoneyDto => ({
  minor: minor as MinorUnitsStr,
  currency: 'RUB' as CurrencyCode,
});

const CHIEF_DEST: Destination = {
  role: 'chief_accountant',
  title: 'Главный бухгалтер',
  screenKey: 'studio.chief_accountant_workspace',
  navSections: ['primary_docs', 'taxes', 'reports', 'close'],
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

function makeHistoryItem(overrides: Partial<TaxReceiptHistoryItem> = {}): TaxReceiptHistoryItem {
  return {
    attemptKey: 'Q2-r2',
    submissionId: S2_ID,
    returnId: R2_ID,
    fnsAuthorityCode: '7701',
    formKnd: '1151001',
    artifactSha256: SHA_R2,
    docflowId: S2_ID,
    operatorName: 'ASTRAL_PLATFORM',
    operatorDocflowId: 'df_s2',
    rawState: 'QUEUED',
    confirmedTerminalStage: null,
    evidenceStatus: 'UNVERIFIED_LEGACY',
    needsReconciliation: false,
    outboxStatus: 'PENDING',
    updatedAtMs: 1_766_000_000_000,
    confirmedEventCount: 0,
    legacyEventCount: 0,
    discrepancyCount: 0,
    events: [],
    discrepancies: [],
    ...overrides,
  };
}

function flush(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0)).then(() => nextTick());
}

function taxIdSeq(n: number): string {
  const padded = String(n).padStart(6, '0');
  return `tax_01J00000000000000000${padded}`;
}

describe('J30b Vue receipts lookup, rejection recovery, and keyset pagination', () => {
  let unmount: (() => void) | null = null;
  let host: HTMLDivElement | null = null;

  afterEach(() => {
    unmount?.();
    host?.remove();
    unmount = null;
    host = null;
    window.history.replaceState(null, '', '/');
  });

  it('Z175/Z176: distinguishes unconfigured channel, QUEUED, SENT reconciliation, and keeps uncertainty on empty response with zero sends', async () => {
    let submitCalls = 0;
    let mode: 'unconfigured' | 'queued' | 'sent' | 'empty' = 'unconfigured';

    const lookupHistory = vi.fn<NonNullable<TaxReturnFilingPort['lookupHistory']>>(async () => {
      if (mode === 'unconfigured') {
        return {
          items: [makeHistoryItem({ rawState: 'OPERATOR_UNCONFIGURED', operatorName: '' })],
          checkedAtMs: 1_766_000_010_000,
          outboundTriggered: false,
          signingRequired: false,
        };
      }
      if (mode === 'queued') {
        return {
          items: [makeHistoryItem({ rawState: 'QUEUED' })],
          checkedAtMs: 1_766_000_020_000,
          outboundTriggered: false,
          signingRequired: false,
        };
      }
      if (mode === 'sent') {
        return {
          items: [makeHistoryItem({ rawState: 'SENT', needsReconciliation: true })],
          checkedAtMs: 1_766_000_030_000,
          outboundTriggered: false,
          signingRequired: false,
        };
      }
      return {
        items: [],
        checkedAtMs: 1_766_000_040_000,
        outboundTriggered: false,
        signingRequired: false,
      };
    });

    const port: TaxReturnFilingPort = {
      async listOutbox() { return []; },
      async exportReturn() { throw new Error('unused'); },
      async reconcileExport() { return null; },
      async inspectArchive() { return { archiveId: '', originalCount: 0, totalAmount: null }; },
      async prepareForSigning() { throw new Error('unused'); },
      async submitSignedReturn() {
        submitCalls++;
        throw new Error('must not submit during receipt lookup');
      },
      async lookupReceiptByKey({ attemptKey }) {
        return {
          result: 'unknown_outcome',
          attemptKey,
          submissionId: S2_ID,
          returnId: R2_ID,
          deliveryConfirmed: false,
          operatorVerified: false,
          retryAllowed: false,
          cancelAllowed: false,
          receiptId: '',
          effects: 1,
          code: '',
        };
      },
      lookupHistory,
    };

    window.history.replaceState(null, '', '/?section=taxes&taxView=receipts&taxAttempt=Q2-r2');
    host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, { api: makeApi(ORG_A), orgId: ORG_A, orgTitle: 'Организация А', taxFilingPort: port });
    app.mount(host);
    unmount = () => app.unmount();
    await flush();
    await flush();

    // Operator unconfigured
    expect(host.querySelector(`[data-af-tax-history-item="${S2_ID}"]`)?.getAttribute('data-af-tax-channel-notice')).toBe('operator_unconfigured');
    expect(host.querySelector(`[data-af-tax-responsible="${S2_ID}"]`)?.textContent).toContain('Администратор организации');
    expect(host.querySelector('[data-af-tax-history-checked-at]')?.textContent).toContain('2025-12-17');

    // QUEUED waiting
    mode = 'queued';
    host.querySelector<HTMLButtonElement>('[data-af-tax-history-search-btn]')!.click();
    await flush();
    expect(host.querySelector(`[data-af-tax-history-item="${S2_ID}"]`)?.getAttribute('data-af-tax-channel-notice')).toBe('queued_waiting');
    expect(host.querySelector(`[data-af-tax-channel-badge="${S2_ID}"]`)?.textContent).toContain('QUEUED');

    // SENT needs reconciliation
    mode = 'sent';
    host.querySelector<HTMLButtonElement>('[data-af-tax-history-search-btn]')!.click();
    await flush();
    expect(host.querySelector(`[data-af-tax-history-item="${S2_ID}"]`)?.getAttribute('data-af-tax-channel-notice')).toBe('sent_needs_reconcile');
    expect(host.querySelector(`[data-af-tax-responsible="${S2_ID}"]`)?.textContent).toContain('Дежурный по обмену ТКС');

    // Empty response preserves uncertainty
    mode = 'empty';
    host.querySelector<HTMLButtonElement>('[data-af-tax-history-search-btn]')!.click();
    await flush();
    expect(host.querySelector('[data-af-tax-history-notice]')?.textContent).toContain(TAX_MSG_EMPTY_HISTORY_UNCERTAIN);
    expect(submitCalls).toBe(0);
  });

  it('Z177/Z178: renders REJECTED stage timeline + CONFLICT_HOLD, navigates to R2 basis, returns to S2, starts isolated R3 correction with new keys', async () => {
    const r2Rejected = makeHistoryItem({
      attemptKey: 'Q2-r2',
      submissionId: S2_ID,
      returnId: R2_ID,
      artifactSha256: SHA_R2,
      rawState: 'REJECTED',
      confirmedTerminalStage: 'REJECTED',
      evidenceStatus: 'CONFLICT_HOLD',
      discrepancyCount: 1,
      events: [
        {
          id: 'ev_1',
          messageId: 'm1',
          stage: 'RECEIVED_FNS',
          evidenceStatus: 'CONFIRMED_EVIDENCE',
          schemaVersion: 2,
          evidenceSha256: 'a'.repeat(64),
          evidenceRef: 'ref/1',
          sourceKind: 'OPERATOR',
          reasonCode: '',
          occurredAtMs: 1_766_000_001_000,
          recordedAtMs: 1_766_000_001_000,
        },
        {
          id: 'ev_2',
          messageId: 'm2',
          stage: 'CLARIFICATION_REQUESTED',
          evidenceStatus: 'CONFIRMED_EVIDENCE',
          schemaVersion: 2,
          evidenceSha256: 'b'.repeat(64),
          evidenceRef: 'ref/2',
          sourceKind: 'OPERATOR',
          reasonCode: '',
          occurredAtMs: 1_766_000_002_000,
          recordedAtMs: 1_766_000_002_000,
        },
        {
          id: 'ev_3',
          messageId: 'm3',
          stage: 'REJECTED',
          evidenceStatus: 'CONFIRMED_EVIDENCE',
          schemaVersion: 2,
          evidenceSha256: 'c'.repeat(64),
          evidenceRef: 'ref/3',
          sourceKind: 'OPERATOR',
          reasonCode: 'ERR_CONTROL_SUM',
          occurredAtMs: 1_766_000_003_000,
          recordedAtMs: 1_766_000_003_000,
        },
      ],
      discrepancies: [
        {
          id: 'disc_1',
          discrepancyKind: 'CONFLICTING_TERMINAL',
          originalAttemptKey: 'Q2-r2',
          existingTerminalStage: 'REJECTED',
          incomingStage: 'ACCEPTED',
          messageId: 'm4',
          detail: 'Противоречивый итог',
          recordedAtMs: 1_766_000_004_000,
        },
      ],
    });
    const r3Accepted = makeHistoryItem({
      attemptKey: 'Q3-r3',
      submissionId: S3_ID,
      returnId: R3_ID,
      artifactSha256: SHA_R3,
      rawState: 'ACCEPTED',
      confirmedTerminalStage: 'ACCEPTED',
      evidenceStatus: 'CONFIRMED_EVIDENCE',
    });

    const lookupHistory = vi.fn<NonNullable<TaxReturnFilingPort['lookupHistory']>>(async ({ attemptKey, returnId }) => {
      if (returnId === R2_ID || attemptKey === 'Q2-r2') {
        return { items: [r2Rejected], checkedAtMs: 1_766_000_050_000, outboundTriggered: false, signingRequired: false };
      }
      return { items: [r2Rejected, r3Accepted], checkedAtMs: 1_766_000_060_000, outboundTriggered: false, signingRequired: false };
    });

    const port: TaxReturnFilingPort = {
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
            status: 'REJECTED',
            contentSha256: SHA_R2,
            baseAmount: rub('1024000'),
            taxAmount: rub('102400'),
            receiptId: S2_ID,
            operatorName: 'ASTRAL_PLATFORM',
            operatorDocflowId: 'df_s2',
            state: 'REJECTED',
            registers: [{ id: 'basis-r2', kind: 'operation', label: 'Основание R2', targetRef: 'doc/r2' }],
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
            status: 'FILED_LOCKED',
            contentSha256: SHA_R3,
            baseAmount: rub('1024000'),
            taxAmount: rub('105500'),
            receiptId: S3_ID,
            operatorName: 'ASTRAL_PLATFORM',
            operatorDocflowId: 'df_s3',
            state: 'ACCEPTED',
            registers: [],
          },
        ];
      },
      async exportReturn() { throw new Error('unused'); },
      async reconcileExport() { return null; },
      async inspectArchive() { return { archiveId: '', originalCount: 0, totalAmount: null }; },
      async prepareForSigning() { throw new Error('unused'); },
      async submitSignedReturn() { throw new Error('must not auto-submit'); },
      async lookupReceiptByKey({ attemptKey }) {
        return {
          result: 'rejected_no_effect',
          attemptKey,
          submissionId: S2_ID,
          returnId: R2_ID,
          deliveryConfirmed: true,
          operatorVerified: true,
          retryAllowed: false,
          cancelAllowed: false,
          receiptId: 'rec_r2',
          effects: 1,
          code: 'ERR_CONTROL_SUM',
        };
      },
      lookupHistory,
    };

    window.history.replaceState(null, '', '/?section=taxes&taxView=receipts&taxAttempt=Q2-r2');
    host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, { api: makeApi(ORG_A), orgId: ORG_A, orgTitle: 'Организация А', taxFilingPort: port });
    app.mount(host);
    unmount = () => app.unmount();
    await flush();
    await flush();

    // Verify full stage timeline and discrepancy
    const eventsEl = host.querySelector(`[data-af-tax-item-events="${S2_ID}"]`)!;
    expect(eventsEl.textContent).toContain('RECEIVED_FNS');
    expect(eventsEl.textContent).toContain('CLARIFICATION_REQUESTED');
    expect(eventsEl.textContent).toContain('REJECTED');
    expect(eventsEl.textContent).toContain('ERR_CONTROL_SUM');
    expect(host.querySelector(`[data-af-tax-item-discrepancies="${S2_ID}"]`)?.textContent).toContain('CONFLICTING_TERMINAL');
    expect(host.querySelector(`[data-af-tax-history-item="${S2_ID}"]`)?.getAttribute('data-af-tax-conflict')).toBe('true');

    // Open rejected R2 report and its basis drilldown
    host.querySelector<HTMLButtonElement>(`[data-af-tax-open-rejected-return="${S2_ID}"]`)!.click();
    await flush();
    expect(host.querySelector('[data-af-tax-drilldown-ref]')?.textContent).toContain('doc/r2');
    expect(host.querySelector('[data-af-tax-return-prev-receipt]')).not.toBeNull();

    // Return to previous receipt S2
    host.querySelector<HTMLButtonElement>('[data-af-tax-return-prev-receipt]')!.click();
    await flush();
    expect(host.querySelector(`[data-af-tax-history-item="${S2_ID}"]`)).not.toBeNull();

    // Start separate correction draft with FRESH attemptKey and submissionId (R2/S2 untouched)
    host.querySelector<HTMLButtonElement>(`[data-af-tax-start-correction="${S2_ID}"]`)!.click();
    await flush();
    const params = new URLSearchParams(window.location.search);
    const newAttempt = params.get('taxAttempt') ?? '';
    const newSubId = params.get('taxSubId') ?? '';
    expect(newAttempt).not.toBe('');
    expect(newAttempt).not.toBe('Q2-r2');
    expect(newSubId).toMatch(/^tax_[0-7][0-9A-HJKMNP-TV-Z]{25}$/);
    expect(newSubId).not.toBe(S2_ID);
    expect(host.querySelector('[data-af-tax-notice]')?.textContent).toContain(S2_ID);
  });

  it('Z180: paginates 101 unique outbox items, applies mid-page status update, opens row 101, and flags stuck/incomplete cursor', async () => {
    const first100 = Array.from({ length: 100 }, (_, i) => ({
      id: taxIdSeq(i + 1),
      snapshotId: R2_ID,
      artifactSha256: SHA_R2,
      state: 'QUEUED',
      operatorName: 'ASTRAL_PLATFORM',
      operatorDocflowId: `df_${i + 1}`,
    }));
    const row101 = {
      id: taxIdSeq(101),
      snapshotId: R3_ID,
      artifactSha256: SHA_R3,
      state: 'SENT',
      operatorName: 'ASTRAL_PLATFORM',
      operatorDocflowId: 'df_101',
    };
    let stuckMode = false;

    const loadOutboxPage = vi.fn<NonNullable<TaxReturnFilingPort['loadOutboxPage']>>(async ({ afterId }): Promise<TaxOutboxPageResult> => {
      if (stuckMode) {
        return {
          items: [],
          nextCursor: afterId ?? taxIdSeq(100),
          hasMore: true,
          complete: false,
          requestedLimit: 100,
        };
      }
      if (!afterId) {
        return {
          items: first100,
          nextCursor: taxIdSeq(100),
          hasMore: true,
          complete: false,
          requestedLimit: 100,
        };
      }
      // Row 1 changed status between pages + row 101 appended
      return {
        items: [{ ...first100[0]!, state: 'SENT' }, row101],
        nextCursor: null,
        hasMore: false,
        complete: true,
        requestedLimit: 100,
      };
    });

    const lookupHistory = vi.fn<NonNullable<TaxReturnFilingPort['lookupHistory']>>(async ({ submissionId }) => ({
      items: [makeHistoryItem({ submissionId: submissionId || row101.id, returnId: R3_ID, rawState: 'SENT', needsReconciliation: true })],
      checkedAtMs: 1_766_000_070_000,
      outboundTriggered: false,
      signingRequired: false,
    }));

    const port: TaxReturnFilingPort = {
      async listOutbox() { return []; },
      async exportReturn() { throw new Error('unused'); },
      async reconcileExport() { return null; },
      async inspectArchive() { return { archiveId: '', originalCount: 0, totalAmount: null }; },
      async prepareForSigning() { throw new Error('unused'); },
      async submitSignedReturn() { throw new Error('unused'); },
      async lookupReceiptByKey() { throw new Error('unused'); },
      lookupHistory,
      loadOutboxPage,
    };

    window.history.replaceState(null, '', '/?section=taxes&taxView=receipts');
    host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, { api: makeApi(ORG_A), orgId: ORG_A, orgTitle: 'Организация А', taxFilingPort: port });
    app.mount(host);
    unmount = () => app.unmount();
    await flush();
    await flush();

    // Load page 1 (100 rows)
    host.querySelector<HTMLButtonElement>('[data-af-tax-outbox-load]')!.click();
    await flush();
    expect(host.querySelector('[data-af-tax-outbox-count]')?.textContent).toContain('100');
    expect(host.querySelector(`[data-af-tax-outbox-row="${taxIdSeq(1)}"]`)?.getAttribute('data-af-tax-outbox-state')).toBe('QUEUED');

    // Load page 2 (row 1 updated + row 101)
    host.querySelector<HTMLButtonElement>('[data-af-tax-outbox-next]')!.click();
    await flush();
    expect(host.querySelector('[data-af-tax-outbox-count]')?.textContent).toContain('101');
    expect(host.querySelectorAll('[data-af-tax-outbox-row]').length).toBe(101);
    expect(host.querySelector(`[data-af-tax-outbox-row="${taxIdSeq(1)}"]`)?.getAttribute('data-af-tax-outbox-state')).toBe('SENT');

    // Open row 101 directly by key without creating a send
    host.querySelector<HTMLButtonElement>(`[data-af-tax-outbox-open="${taxIdSeq(101)}"]`)!.click();
    await flush();
    expect(lookupHistory).toHaveBeenCalledWith(expect.objectContaining({ submissionId: taxIdSeq(101) }), expect.any(AbortSignal));

    // Stuck cursor flags incomplete tail instead of empty queue
    stuckMode = true;
    host.querySelector<HTMLButtonElement>('[data-af-tax-outbox-load]')!.click();
    await flush();
    expect(host.querySelector('[data-af-tax-tail-incomplete]')?.textContent).toContain(TAX_MSG_INCOMPLETE_TAIL);
    expect(host.querySelector('[data-af-tax-outbox-empty]')).toBeNull();
  });

  it('Z182/Z184: drops late response after org switch, revokes on 403, and keeps old client 0.9 read-only on history', async () => {
    let resolveSlow!: (v: TaxReceiptHistoryResult) => void;
    let should403 = false;
    const lookupHistory = vi.fn<NonNullable<TaxReturnFilingPort['lookupHistory']>>(({ scope, attemptKey }) => {
      if (should403) {
        return Promise.reject(new TaxFilingProblem({ message: 'Forbidden', status: 403, code: 'aifina.authz.access_denied' }));
      }
      if (attemptKey === 'SLOW-Q2' && scope.orgId === ORG_A) {
        return new Promise((resolve) => { resolveSlow = resolve; });
      }
      return Promise.resolve({
        items: [makeHistoryItem({ attemptKey: 'Q1-r1', submissionId: S1_ID, returnId: R1_ID, artifactSha256: SHA_R1, rawState: 'ACCEPTED', confirmedTerminalStage: 'ACCEPTED' })],
        checkedAtMs: 1_766_000_080_000,
        outboundTriggered: false,
        signingRequired: false,
      });
    });

    const port: TaxReturnFilingPort = {
      async listOutbox() { return []; },
      async exportReturn() { throw new Error('unused'); },
      async reconcileExport() { return null; },
      async inspectArchive() { return { archiveId: '', originalCount: 0, totalAmount: null }; },
      async prepareForSigning() { throw new Error('unused'); },
      async submitSignedReturn() { throw new Error('unused'); },
      async lookupReceiptByKey() {
        return {
          result: 'accepted',
          attemptKey: 'Q1-r1',
          submissionId: S1_ID,
          returnId: R1_ID,
          deliveryConfirmed: true,
          operatorVerified: true,
          retryAllowed: false,
          cancelAllowed: false,
          receiptId: 'rec_1',
          effects: 1,
          code: '',
        };
      },
      lookupHistory,
    };

    window.history.replaceState(null, '', '/?section=taxes&taxView=receipts&taxAttempt=Q1-r1');
    host = document.createElement('div');
    document.body.appendChild(host);
    const app = createApp(AfPersonaShell, {
      api: makeApi(ORG_A),
      orgId: ORG_A,
      orgTitle: 'Организация А',
      taxFilingPort: port,
      taxClientVersion: '0.9',
    });
    app.mount(host);
    unmount = () => app.unmount();
    await flush();
    await flush();

    // Old client 0.9 reads R1/S1 history successfully
    expect(host.querySelector(`[data-af-tax-history-item="${S1_ID}"]`)).not.toBeNull();

    // 403 hides details
    const input = host.querySelector<HTMLInputElement>('[data-af-tax-history-attempt-input]')!;
    should403 = true;
    input.value = 'Q2-denied';
    input.dispatchEvent(new Event('input'));
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-tax-history-search-btn]')!.click();
    await flush();
    expect(host.querySelector('[data-af-tax-history-error]')?.getAttribute('data-af-tax-history-error-code')).toBe('aifina.authz.access_denied');
    expect(host.querySelectorAll('[data-af-tax-history-item]').length).toBe(0);

    // Start slow request then switch org to ORG_B -> late response dropped
    should403 = false;
    input.value = 'SLOW-Q2';
    input.dispatchEvent(new Event('input'));
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-tax-history-search-btn]')!.click();
    await flush();

    window.dispatchEvent(new CustomEvent('aifina:scope-changed', { detail: { orgId: ORG_B } }));
    await flush();
    resolveSlow({
      items: [makeHistoryItem({ submissionId: S2_ID, returnId: R2_ID })],
      checkedAtMs: 1_766_000_090_000,
      outboundTriggered: false,
      signingRequired: false,
    });
    await flush();
    expect(host.querySelector(`[data-af-tax-history-item="${S2_ID}"]`)).toBeNull();
  });

  it('HTTP wire contract: calls real /api/v1/tax/returns/history and ru.tks.outbox.page and rejects side-effect flags', async () => {
    const calls: string[] = [];
    const fetchMock: typeof fetch = async (input) => {
      const url = String(input);
      calls.push(url);
      if (url.includes('/api/v1/tax/returns/history')) {
        if (url.includes('SIDE')) {
          return new Response(
            JSON.stringify({ data: { items: [], checkedAtMs: 1, outboundTriggered: true, signingRequired: false } }),
            { status: 200, headers: { 'content-type': 'application/json' } },
          );
        }
        if (url.includes('MISSING')) {
          return new Response(JSON.stringify({ code: 'aifina.tks.submission_not_found' }), {
            status: 404,
            headers: { 'content-type': 'application/json' },
          });
        }
        return new Response(
          JSON.stringify({
            data: {
              items: [
                {
                  attemptKey: 'Q2-wire',
                  submissionId: S2_ID,
                  returnId: R2_ID,
                  rawState: 'REJECTED',
                  confirmedTerminalStage: 'REJECTED',
                  evidenceStatus: 'CONFIRMED_EVIDENCE',
                  needsReconciliation: false,
                  events: [{ id: 'e1', messageId: 'm1', stage: 'REJECTED', evidenceStatus: 'CONFIRMED_EVIDENCE', reasonCode: 'ERR_1' }],
                  discrepancies: [],
                },
              ],
              checkedAtMs: 1_766_000_100_000,
              outboundTriggered: false,
              signingRequired: false,
            },
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      return new Response(
        JSON.stringify({
          data: {
            items: [{ id: S2_ID, snapshot_id: R2_ID, artifact_sha256: SHA_R2, state: 'QUEUED', operator_name: 'ASTRAL', operator_docflow_id: 'df_1' }],
            nextCursor: null,
            hasMore: false,
            complete: true,
            requestedLimit: 100,
          },
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      );
    };

    const http = createHttpTaxReturnFilingPort({ baseUrl: 'https://example.test', fetchImpl: fetchMock });
    const scope = {
      orgId: ORG_A,
      actorId: 'usr_chief',
      roleId: 'chief_accountant',
      permissionVersion: 'p7',
      clientVersion: '1.0',
      sessionExpired: false,
      canRead: true,
      canExport: true,
      canSign: true,
      canSubmit: true,
      canReadArchive: false,
      isAssistantActor: false,
    };

    const ok = await http.lookupHistory!({ scope, attemptKey: 'Q2-wire', submissionId: S2_ID });
    expect(ok.items[0]?.confirmedTerminalStage).toBe('REJECTED');
    expect(ok.outboundTriggered).toBe(false);
    expect(ok.signingRequired).toBe(false);
    expect(calls[0]).toBe(`https://example.test/api/v1/tax/returns/history?attemptKey=Q2-wire&submissionId=${S2_ID}`);

    const missing = await http.lookupHistory!({ scope, attemptKey: 'MISSING' });
    expect(missing.items).toEqual([]);

    await expect(http.lookupHistory!({ scope, attemptKey: 'SIDE' })).rejects.toMatchObject({
      code: 'aifina.tks.read_side_effect',
    });

    const page = await http.loadOutboxPage!({ scope, afterId: taxIdSeq(100), limit: 100 });
    expect(page.items[0]?.id).toBe(S2_ID);
    expect(page.items[0]?.snapshotId).toBe(R2_ID);
    expect(page.complete).toBe(true);
    expect(calls[3]).toContain('/api/v1/metadata/views/ru.tks.outbox.page?filters=');
  });
});
