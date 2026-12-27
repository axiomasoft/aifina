import { describe, expect, it, vi } from 'vitest';
import type { CurrencyCode, MinorUnitsStr, MoneyDto } from '../transport/apiClient';
import { createTaxReturnFilingController } from './taxReturnFiling';
import {
  BROWSER_UNAVAILABLE_TAX_SIGNER,
  createHttpTaxReturnFilingPort,
} from './taxReturnHttp';
import {
  TaxFilingProblem,
  generateTaxId,
  isTaxId,
  type TaxReturnArchiveSummary,
  type TaxReturnCertificate,
  type TaxReturnExportArtifact,
  type TaxReturnFilingPort,
  type TaxReturnPrepareContext,
  type TaxReturnReceiptLookup,
  type TaxReturnScope,
  type TaxReturnSignerPort,
  type TaxReturnSnapshotItem,
  type TaxReturnSubmitResult,
} from './taxReturnTypes';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const R1_ID = 'tax_01J000000000000000000000R1';
const R2_ID = 'tax_01J000000000000000000000R2';
const R3_ID = 'tax_01J000000000000000000000R3';
const S2_ID = 'tax_01J000000000000000000000S2';
const SHA_R1 = '1'.repeat(64);
const SHA_R2 = '2'.repeat(64);
const SHA_R3 = '3'.repeat(64);
const DIGEST_R2 = 'a'.repeat(64);

const rub = (minor: string): MoneyDto => ({
  minor: minor as MinorUnitsStr,
  currency: 'RUB' as CurrencyCode,
});

function baseScope(overrides: Partial<TaxReturnScope> = {}): TaxReturnScope {
  return {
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
    canReadArchive: true,
    isAssistantActor: false,
    archiveDocumentId: 'doc_01JARCHIVE0000000000000001',
    ...overrides,
  };
}

const CERTS: readonly TaxReturnCertificate[] = [
  { thumbprint: 'cert-1', subjectLabel: 'Директор 1', issuerLabel: 'УЦ', validUntil: '2028-01-01' },
  { thumbprint: 'cert-2', subjectLabel: 'Главбух 2', issuerLabel: 'УЦ', validUntil: '2028-06-01' },
];

function makeSnapshots(): TaxReturnSnapshotItem[] {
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
      contentSha256: SHA_R1,
      baseAmount: rub('900000'),
      taxAmount: rub('90000'),
      receiptId: 'S1',
      operatorName: 'ASTRAL_PLATFORM',
      operatorDocflowId: 'S1',
      state: 'ACCEPTED',
      registers: [{ id: 'reg-1', kind: 'register', label: 'Регистр 12 дек', targetRef: 'reg/m1' }],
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
        { id: 'rule-r1', kind: 'rule', label: 'Правило r1', targetRef: 'rule/r1' },
        { id: 'op-d1', kind: 'operation', label: 'Операция 30 дек', targetRef: 'doc/124000' },
        { id: 'lot-1', kind: 'lot', label: 'Партия аванса 4000/6000', targetRef: 'lot/1' },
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
      contentSha256: SHA_R3,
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
}

function makeFakePort(overrides: Partial<TaxReturnFilingPort> = {}): TaxReturnFilingPort {
  const artifacts = new Map<string, TaxReturnExportArtifact>([
    [
      R1_ID,
      {
        aggregateId: R1_ID,
        status: 'FILED_LOCKED',
        contentSha256: SHA_R1,
        formKnd: '1151001',
        formVersion: '5.11',
        xmlB64: 'PHIxLz4=',
        pdfB64: 'UERG',
        historical: true,
        signingAllowed: false,
        archiveAccess: false,
        digestToSign: '',
        authorityCode: '7701',
      },
    ],
    [
      R2_ID,
      {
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
      },
    ],
    [
      R3_ID,
      {
        aggregateId: R3_ID,
        status: 'READY_FOR_SIGN',
        contentSha256: SHA_R3,
        formKnd: '1151001',
        formVersion: '5.11',
        xmlB64: 'PHIzLz4=',
        pdfB64: 'UERG',
        historical: false,
        signingAllowed: false,
        archiveAccess: false,
        digestToSign: 'b'.repeat(64),
        authorityCode: '7701',
      },
    ],
  ]);

  return {
    async listOutbox() {
      return makeSnapshots();
    },
    async exportReturn({ returnId }) {
      const a = artifacts.get(returnId);
      if (!a) throw new TaxFilingProblem({ message: 'not found', status: 404, code: 'not_found' });
      return a;
    },
    async reconcileExport() {
      return artifacts.get(R2_ID) ?? null;
    },
    async inspectArchive(): Promise<TaxReturnArchiveSummary> {
      return {
        archiveId: 'arch_Z92',
        originalCount: 3,
        totalAmount: rub('67600'),
      };
    },
    async prepareForSigning({ returnId, authorityCode }): Promise<TaxReturnPrepareContext> {
      const a = artifacts.get(returnId);
      if (!a || a.status !== 'READY_FOR_SIGN') {
        throw new TaxFilingProblem({
          message: 'snapshot is not ready for signature',
          status: 422,
          code: 'aifina.tax.ks_critical_refusal',
        });
      }
      return {
        aggregateId: returnId,
        status: 'READY_FOR_SIGN',
        contentSha256: a.contentSha256,
        formKnd: a.formKnd,
        formVersion: a.formVersion,
        xmlB64: a.xmlB64,
        digestToSign: a.digestToSign,
        authorityCode: authorityCode || '7701',
        amount: returnId === R2_ID ? rub('102400') : rub('105500'),
        periodLabel: '2026-12',
        mandate: null,
        confirmationExpiresAtMs: null,
      };
    },
    async submitSignedReturn({ returnId, submissionId, attemptKey }): Promise<TaxReturnSubmitResult> {
      return {
        aggregateId: submissionId,
        attemptKey,
        returnId,
        artifactSha256: SHA_R2,
        status: 'QUEUED',
        deliveryConfirmed: false,
        operatorVerified: false,
        cmdReceiptId: 'rec_01J00000000000000000000001',
        idempotencyReplayed: false,
      };
    },
    async lookupReceiptByKey({ attemptKey }): Promise<TaxReturnReceiptLookup> {
      return {
        result: 'queued',
        attemptKey,
        submissionId: S2_ID,
        returnId: R2_ID,
        deliveryConfirmed: false,
        operatorVerified: false,
        retryAllowed: false,
        cancelAllowed: false,
        receiptId: 'rec_01J00000000000000000000001',
        effects: 1,
        code: '',
      };
    },
    ...overrides,
  };
}

function makeFakeSigner(overrides: Partial<TaxReturnSignerPort> = {}): TaxReturnSignerPort {
  return {
    available: true,
    providerLabel: 'Test CryptoProvider',
    async listCertificates() {
      return CERTS;
    },
    async signDigest() {
      return { signatureB64: 'U0lHX0JFUw==' };
    },
    ...overrides,
  };
}

describe('TaxReturnFilingController (J28b / J29b / J29d)', () => {
  it('reproduces R1, exports R2 and R3, preserves filter/row across drilldown, and isolates archive (J28b Z168/Z169/Z172/Z181/Z184)', async () => {
    const ctrl = createTaxReturnFilingController({
      port: makeFakePort(),
      signer: makeFakeSigner(),
      initialScope: baseScope({ canReadArchive: false }),
      clockMs: () => 1_700_000_000_000,
    });

    await ctrl.loadSnapshots();
    expect(ctrl.snapshots.value).toHaveLength(3);

    ctrl.setFilter('M2');
    expect(ctrl.filteredSnapshots.value.map((s) => s.returnId)).toEqual([R2_ID, R3_ID]);

    ctrl.selectReturn(R2_ID);
    ctrl.openDrilldown(ctrl.selectedSnapshot.value!.registers[2]!);
    expect(ctrl.activeDrilldown.value?.id).toBe('lot-1');
    ctrl.returnFromDrilldown();
    expect(ctrl.activeDrilldown.value).toBeNull();
    expect(ctrl.selectedReturnId.value).toBe(R2_ID);
    expect(ctrl.filterText.value).toBe('M2');
    expect(ctrl.focusTargetKey.value).toBe('drill:lot-1');

    expect(await ctrl.exportSelectedReturn()).toBe(true);
    expect(ctrl.exportArtifact.value?.contentSha256).toBe(SHA_R2);
    expect(ctrl.exportArtifact.value?.archiveAccess).toBe(false);

    // Report export does NOT grant archive rights (Z181).
    expect(await ctrl.inspectArchive()).toBe(false);
    expect(ctrl.archiveSummary.value).toBeNull();
    expect(ctrl.archiveError.value).toContain('отдельно');

    // Authorized archive access returns 3 originals and 67600 minor units (Z181).
    ctrl.switchScope(baseScope({ canReadArchive: true }));
    expect(await ctrl.inspectArchive()).toBe(true);
    expect(ctrl.archiveSummary.value?.originalCount).toBe(3);
    expect(ctrl.archiveSummary.value?.totalAmount?.minor).toBe('67600');

    // Historical R1 (FILED_LOCKED) is exportable for read-only history but rejected for signing (Z184).
    ctrl.selectReturn(R1_ID);
    expect(await ctrl.exportSelectedReturn({ returnId: R1_ID })).toBe(true);
    expect(ctrl.exportArtifact.value?.historical).toBe(true);
    expect(ctrl.exportArtifact.value?.signingAllowed).toBe(false);
    await ctrl.loadSnapshots();
    expect(await ctrl.openPrepare(R1_ID)).toBe(false);
    expect(ctrl.failureKind.value).toBe('ks_critical_refusal');
  });

  it('distinguishes incomplete parts, KS critical refusal, stale rule, and M1-for-R2 substitution (J28b Z170/Z173)', async () => {
    const port = makeFakePort({
      async listOutbox() {
        return [
          {
            ...makeSnapshots()[1]!,
            returnId: 'tax_incomplete',
            missingParts: ['part_sales_2026_12_late'],
          },
          {
            ...makeSnapshots()[1]!,
            returnId: 'tax_ks_fail',
            controlIssues: [{ code: 'KS-1.1', severity: 'critical', message: 'База не сходится' }],
          },
          {
            ...makeSnapshots()[1]!,
            returnId: 'tax_stale',
            ruleStale: true,
            staleReason: 'Срок действия правила r1 истёк.',
          },
          makeSnapshots()[1]!,
        ];
      },
      async exportReturn({ returnId }) {
        // Attempt to substitute R1 artifact for R2.
        return {
          aggregateId: returnId,
          status: 'READY_FOR_SIGN',
          contentSha256: SHA_R1,
          formKnd: '1151001',
          formVersion: '5.11',
          xmlB64: 'PHIxLz4=',
          pdfB64: '',
          historical: false,
          signingAllowed: false,
          archiveAccess: false,
          digestToSign: '',
          authorityCode: '7701',
        };
      },
    });

    const ctrl = createTaxReturnFilingController({
      port,
      signer: makeFakeSigner(),
      initialScope: baseScope(),
    });
    await ctrl.loadSnapshots();

    expect(await ctrl.exportSelectedReturn({ returnId: 'tax_incomplete' })).toBe(false);
    expect(ctrl.failureKind.value).toBe('incomplete_parts');
    expect(ctrl.missingParts.value).toEqual(['part_sales_2026_12_late']);

    expect(await ctrl.exportSelectedReturn({ returnId: 'tax_ks_fail' })).toBe(false);
    expect(ctrl.failureKind.value).toBe('ks_critical_refusal');
    expect(ctrl.controlIssues.value[0]?.code).toBe('KS-1.1');

    expect(await ctrl.exportSelectedReturn({ returnId: 'tax_stale' })).toBe(false);
    expect(ctrl.failureKind.value).toBe('stale_rule');

    expect(await ctrl.exportSelectedReturn({ returnId: R2_ID })).toBe(false);
    expect(ctrl.failureKind.value).toBe('binding_mismatch');
    expect(ctrl.exportArtifact.value).toBeNull();

    // Interrupted export recovery via original key.
    expect(await ctrl.reconcileExport('exp-r2-1')).toBe(true);
    expect(ctrl.exportArtifact.value?.aggregateId).toBe(R2_ID);
  });

  it('requires explicit cert selection, never auto-picks cert[0], invalidates on authority change, and drops stale sign on role switch (J29b Z174/Z182)', async () => {
    const submitSpy = vi.fn<TaxReturnFilingPort['submitSignedReturn']>();
    const signSpy = vi.fn<TaxReturnSignerPort['signDigest']>(async () => ({ signatureB64: 'U0lHXzI=' }));

    const ctrl = createTaxReturnFilingController({
      port: makeFakePort({ submitSignedReturn: submitSpy }),
      signer: makeFakeSigner({ signDigest: signSpy }),
      initialScope: baseScope(),
    });
    await ctrl.loadSnapshots();
    expect(await ctrl.openPrepare(R2_ID, '7701')).toBe(true);

    // Must NOT auto-select the first certificate.
    expect(ctrl.selectedCertThumbprint.value).toBe('');
    expect(await ctrl.signSelectedReturn()).toBe(false);
    expect(signSpy).not.toHaveBeenCalled();

    // Explicitly pick 2nd cert and sign without enqueueing.
    ctrl.selectCertificate('cert-2');
    expect(await ctrl.signSelectedReturn()).toBe(true);
    expect(ctrl.signedPayload.value?.certThumbprint).toBe('cert-2');
    expect(submitSpy).not.toHaveBeenCalled();

    // Changing recipient invalidates signature & consent.
    ctrl.setAuthorityCode('7702');
    expect(ctrl.signedPayload.value).toBeNull();

    // Missing signer reports recovery path without signing.
    ctrl.setSigner(BROWSER_UNAVAILABLE_TAX_SIGNER);
    expect(await ctrl.openPrepare(R2_ID, '7702')).toBe(true);
    expect(ctrl.failureKind.value).toBe('no_signer');
    expect(ctrl.certificates.value).toEqual([]);

    // Assistant actor blocked.
    ctrl.setSigner(makeFakeSigner());
    ctrl.switchScope(baseScope({ isAssistantActor: true, canSign: false, canSubmit: false }));
    expect(await ctrl.openPrepare(R2_ID, '7701')).toBe(false);
    expect(ctrl.failureKind.value).toBe('assistant_forbidden');

    // Role change in-flight discards stale signing result.
    let resolveSign!: (v: { signatureB64: string }) => void;
    ctrl.setSigner(
      makeFakeSigner({
        signDigest: () => new Promise((res) => { resolveSign = res; }),
      }),
    );
    ctrl.switchScope(baseScope());
    await ctrl.loadSnapshots();
    await ctrl.openPrepare(R2_ID, '7701');
    ctrl.selectCertificate('cert-2');
    const inflight = ctrl.signSelectedReturn();
    ctrl.switchScope(baseScope({ roleId: 'external_auditor', permissionVersion: 'p8', canSign: false, canSubmit: false }));
    resolveSign({ signatureB64: 'U1RBTEU=' });
    expect(await inflight).toBe(false);
    expect(ctrl.signedPayload.value).toBeNull();
  });

  it('marks 201 strictly QUEUED, locks blind retry on unknown_outcome, and recovers S2 by Q2 without new signature (J29d Z175/Z182)', async () => {
    let failNetwork = true;
    const submitSpy = vi.fn<TaxReturnFilingPort['submitSignedReturn']>(async (input) => {
      if (failNetwork) {
        throw new TypeError('Failed to fetch');
      }
      return {
        aggregateId: input.submissionId,
        attemptKey: input.attemptKey,
        returnId: input.returnId,
        artifactSha256: SHA_R2,
        status: 'QUEUED',
        deliveryConfirmed: false,
        operatorVerified: false,
        cmdReceiptId: 'rec_01J',
        idempotencyReplayed: false,
      };
    });
    const lookupSpy = vi.fn<TaxReturnFilingPort['lookupReceiptByKey']>(async ({ attemptKey }) => ({
      result: 'queued',
      attemptKey,
      submissionId: S2_ID,
      returnId: R2_ID,
      deliveryConfirmed: false,
      operatorVerified: false,
      retryAllowed: false,
      cancelAllowed: false,
      receiptId: 'rec_01J',
      effects: 1,
      code: '',
    }));

    const ctrl = createTaxReturnFilingController({
      port: makeFakePort({ submitSignedReturn: submitSpy, lookupReceiptByKey: lookupSpy }),
      signer: makeFakeSigner(),
      initialScope: baseScope(),
    });
    await ctrl.loadSnapshots();
    await ctrl.openPrepare(R2_ID, '7701');
    ctrl.selectCertificate('cert-2');
    expect(await ctrl.signSelectedReturn()).toBe(true);

    // Missing HumanActorProof refused before calling backend.
    expect(
      await ctrl.confirmAndSubmit({
        attemptKey: 'Q2-key',
        submissionId: S2_ID,
        humanProofToken: '',
      }),
    ).toBe(false);
    expect(submitSpy).not.toHaveBeenCalled();

    // Substituted returnId refused before calling backend.
    expect(
      await ctrl.confirmAndSubmit({
        attemptKey: 'Q2-key',
        submissionId: S2_ID,
        humanProofToken: 'opk-1',
        expectedReturnId: R1_ID,
      }),
    ).toBe(false);
    expect(ctrl.failureKind.value).toBe('binding_mismatch');
    expect(submitSpy).not.toHaveBeenCalled();

    // Invalid submissionId surrogates (e.g. sub_tax_...) refused before calling backend.
    expect(
      await ctrl.confirmAndSubmit({
        attemptKey: 'Q2-key',
        submissionId: `sub_${R2_ID}`,
        humanProofToken: 'opk-1',
      }),
    ).toBe(false);
    expect(ctrl.failureKind.value).toBe('validation');
    expect(ctrl.errorCode.value).toBe('aifina.validation.invalid_payload');
    expect(submitSpy).not.toHaveBeenCalled();

    // Valid generated TaxId helper satisfies wire contract.
    const generatedA = generateTaxId();
    const generatedB = generateTaxId();
    expect(generatedA).toMatch(/^tax_[0-7][0-9A-HJKMNP-TV-Z]{25}$/);
    expect(isTaxId(generatedA)).toBe(true);
    expect(generatedA).not.toBe(generatedB);

    // Network loss after submit transitions to unknown_outcome and closes blind retry.
    expect(
      await ctrl.confirmAndSubmit({
        attemptKey: 'Q2-key',
        submissionId: S2_ID,
        humanProofToken: 'opk-1',
      }),
    ).toBe(false);
    expect(ctrl.pendingSubmission.value?.status).toBe('unknown_outcome');
    expect(ctrl.pendingSubmission.value?.retryAllowed).toBe(false);
    expect(submitSpy).toHaveBeenCalledTimes(1);

    failNetwork = false;
    expect(
      await ctrl.confirmAndSubmit({
        attemptKey: 'Q2-key',
        submissionId: S2_ID,
        humanProofToken: 'opk-1',
      }),
    ).toBe(false);
    expect(submitSpy).toHaveBeenCalledTimes(1);

    // Q2 lookup recovers S2 as QUEUED with deliveryConfirmed=false and no re-signing.
    expect(await ctrl.lookupReceiptByKey('Q2-key')).toBe(true);
    expect(ctrl.receiptLookup.value?.result).toBe('queued');
    expect(ctrl.receiptLookup.value?.submissionId).toBe(S2_ID);
    expect(ctrl.receiptLookup.value?.deliveryConfirmed).toBe(false);
    expect(ctrl.receiptLookup.value?.operatorVerified).toBe(false);
    expect(ctrl.pendingSubmission.value?.status).toBe('queued');
    expect(Number.isFinite(ctrl.lastRecoverySeconds.value)).toBe(true);
    expect(ctrl.lastRecoverySeconds.value).toBeGreaterThanOrEqual(0);
  });

  it('enforces real HTTP endpoint URLs, headers, 409/403/503/426 semantics in HttpTaxReturnFilingPort', async () => {
    const calls: Array<{ url: string; method: string; headers: Headers; body: string }> = [];
    const fakeFetch: typeof fetch = async (input, init) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
      const headers = new Headers(init?.headers);
      const body = typeof init?.body === 'string' ? init.body : '';
      calls.push({ url, method: init?.method ?? 'GET', headers, body });

      if (url.includes('/metadata/views/ru.tks.export')) {
        return new Response(
          JSON.stringify({
            data: {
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
            },
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (url.includes('/tax/returns/') && url.endsWith('/submit')) {
        return new Response(
          JSON.stringify({
            data: {
              aggregateId: S2_ID,
              attemptKey: 'Q2-http',
              returnId: R2_ID,
              artifactSha256: SHA_R2,
              status: 'QUEUED',
              deliveryConfirmed: false,
              operatorVerified: false,
            },
            meta: { cmdReceiptId: 'rec_01JHTTP' },
          }),
          { status: 201, headers: { 'content-type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/actions/Q2-http/result')) {
        return new Response(
          JSON.stringify({
            data: {
              orgId: ORG_A,
              result: 'queued',
              attemptKey: 'Q2-http',
              submissionId: S2_ID,
              deliveryConfirmed: false,
              operatorVerified: false,
              retryAllowed: false,
              cancelAllowed: false,
              receiptId: 'rec_01JHTTP',
              effects: 1,
            },
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({ code: 'aifina.tax.return_submit_disabled', detail: 'closed' }), {
        status: 503,
        headers: { 'content-type': 'application/json' },
      });
    };

    const port = createHttpTaxReturnFilingPort({ baseUrl: 'https://api.local', fetchImpl: fakeFetch });
    const exp = await port.exportReturn({
      scope: baseScope(),
      returnId: R2_ID,
      expectedContentSha256: SHA_R2,
      attemptKey: 'exp-1',
    });
    expect(exp.aggregateId).toBe(R2_ID);
    expect(exp.contentSha256).toBe(SHA_R2);
    expect(calls[0]?.url).toContain('/api/v1/metadata/views/ru.tks.export?filters=');

    const sub = await port.submitSignedReturn({
      scope: baseScope(),
      returnId: R2_ID,
      submissionId: S2_ID,
      attemptKey: 'Q2-http',
      authorityCode: '7701',
      signatureB64: 'U0lH',
      humanProofToken: 'opk-live',
    });
    expect(sub.status).toBe('QUEUED');
    expect(sub.deliveryConfirmed).toBe(false);
    expect(calls[1]?.headers.get('Idempotency-Key')).toBe('Q2-http');
    expect(calls[1]?.headers.get('X-Human-Actor-Proof')).toBe('opk-live');
    expect(JSON.parse(calls[1]?.body ?? '{}')).toEqual({
      returnId: R2_ID,
      submissionId: S2_ID,
      authorityCode: '7701',
      signatureB64: 'U0lH',
    });

    const rec = await port.lookupReceiptByKey({ scope: baseScope(), attemptKey: 'Q2-http' });
    expect(rec.result).toBe('queued');
    expect(rec.submissionId).toBe(S2_ID);
    expect(rec.retryAllowed).toBe(false);

    // Digest mismatch rejected with 409 semantics.
    await expect(
      port.exportReturn({
        scope: baseScope(),
        returnId: R2_ID,
        expectedContentSha256: SHA_R1,
        attemptKey: 'exp-mm',
      }),
    ).rejects.toMatchObject({ status: 409, code: 'aifina.tax.return_binding_mismatch' });

    // Cross-org receipt lookup rejected with 403 org_mismatch semantics.
    await expect(
      port.lookupReceiptByKey({ scope: baseScope({ orgId: ORG_B }), attemptKey: 'Q2-http' }),
    ).rejects.toMatchObject({ status: 403, code: 'aifina.authz.org_mismatch' });

    // Disabled submit gate returns 503 semantics without queuing.
    const port503 = createHttpTaxReturnFilingPort({
      baseUrl: 'https://api.local',
      fetchImpl: async () =>
        new Response(JSON.stringify({ code: 'aifina.tax.return_submit_disabled', detail: 'closed' }), {
          status: 503,
          headers: { 'content-type': 'application/json' },
        }),
    });
    await expect(
      port503.submitSignedReturn({
        scope: baseScope(),
        returnId: R2_ID,
        submissionId: S2_ID,
        attemptKey: 'Q2-503',
        authorityCode: '7701',
        signatureB64: 'U0lH',
        humanProofToken: 'opk-live',
      }),
    ).rejects.toMatchObject({ status: 503, code: 'aifina.tax.return_submit_disabled' });

    // Invalid submissionId surrogate rejected before issuing any HTTP request.
    const callsBeforeInvalid = calls.length;
    await expect(
      port.submitSignedReturn({
        scope: baseScope(),
        returnId: R2_ID,
        submissionId: `sub_${R2_ID}`,
        attemptKey: 'Q2-bad-id',
        authorityCode: '7701',
        signatureB64: 'U0lH',
        humanProofToken: 'opk-live',
      }),
    ).rejects.toMatchObject({ status: 422, code: 'aifina.validation.invalid_payload' });
    expect(calls.length).toBe(callsBeforeInvalid);

    // Mandate attachment matches Rust SignedReturn.mchd (deny_unknown_fields).
    await port.submitSignedReturn({
      scope: baseScope(),
      returnId: R2_ID,
      submissionId: S2_ID,
      attemptKey: 'Q2-http',
      authorityCode: '7701',
      signatureB64: 'U0lH',
      humanProofToken: 'opk-live',
      mchd: {
        formatVersion: 'EMCHD_1_003',
        mchdGuid: '00000000-0000-0000-0000-000000000001',
        xmlB64: 'PE1DSEQvPg==',
        signatureB64: 'TU1TSUc=',
      },
    });
    expect(JSON.parse(calls[calls.length - 1]?.body ?? '{}')).toEqual({
      returnId: R2_ID,
      submissionId: S2_ID,
      authorityCode: '7701',
      signatureB64: 'U0lH',
      mchd: {
        formatVersion: 'EMCHD_1_003',
        mchdGuid: '00000000-0000-0000-0000-000000000001',
        xmlB64: 'PE1DSEQvPg==',
        signatureB64: 'TU1TSUc=',
      },
    });
  });
});
