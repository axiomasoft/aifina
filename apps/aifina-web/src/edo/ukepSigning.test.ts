// @vitest-environment happy-dom
import { createApp, h, nextTick } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AfUkepSigningPanel } from './AfUkepSigningPanel';
import {
  createUkepSigningController,
  type UkepCertificateOption,
  type UkepDevicePort,
  type UkepReceiptRecord,
  type UkepReviewScope,
  type UkepSigningContext,
  type UkepTransportError,
  type UkepTransportPort,
} from './ukepSigning';
import { httpUkepTransport } from './ukepSigningHttp';
import type { CurrencyCode, MoneyDto } from '../transport/apiClient';

const RUB = 'RUB' as CurrencyCode;
const money = (minor: string, currency: CurrencyCode = RUB): MoneyDto => ({
  minor: minor as MoneyDto['minor'],
  currency,
});

const SCOPE_A_V1: UkepReviewScope = {
  orgId: 'org_a',
  actorId: 'usr_signer',
  roleId: 'chief_accountant',
  permissionVersion: 'p7',
  clientVersion: '1.0',
  sessionExpired: false,
  canRead: true,
  canSign: true,
};

const CERTS: readonly UkepCertificateOption[] = [
  { thumbprint: 'cert_test_fake', subjectLabel: 'Тестовый исполнитель', issuerLabel: 'Fake CA', validUntil: '2027-12-31', isTestActor: true },
  { thumbprint: 'cert_real_1', subjectLabel: 'Подписант Сертификат 1', issuerLabel: 'УЦ-1', validUntil: '2027-06-01' },
  { thumbprint: 'cert_real_2', subjectLabel: 'Подписант Сертификат 2', issuerLabel: 'УЦ-2', validUntil: '2028-01-15' },
];

function makeContext(overrides: Partial<UkepSigningContext> = {}): UkepSigningContext {
  return {
    orgId: 'org_a',
    orgTitle: 'ООО Альфа',
    actorId: 'usr_signer',
    signerLabel: 'Главный бухгалтер',
    envelopeId: 'env_01J0000000000000000000001D',
    documentTitle: 'Титул покупателя УПД',
    documentRevision: 'rev_2',
    recipient: 'ООО Поставщик',
    amount: money('125000'),
    mandateId: 'mchd_01J0001',
    mandateVersion: 'm1',
    permissionVersion: 'p7',
    draftPath: '/edo/envelopes/env_01J0000000000000000000001D',
    signedOriginalRef: null,
    printedViewRef: null,
    expiresAtSecs: null,
    lastConfirmedVersion: 'v1',
    deliveryStatus: 'not_requested',
    ...overrides,
  };
}

let mountedApp: ReturnType<typeof createApp> | null = null;
let rootEl: HTMLDivElement | null = null;

function mountPanel(ctrl: ReturnType<typeof createUkepSigningController>, onOpenDraft?: (p: string) => void) {
  rootEl = document.createElement('div');
  document.body.appendChild(rootEl);
  mountedApp = createApp({
    render: () =>
      h(AfUkepSigningPanel, {
        controller: ctrl,
        ...(onOpenDraft ? { onOpenDraft } : {}),
      }),
  });
  mountedApp.mount(rootEl);
  return rootEl;
}

function unmountPanel() {
  mountedApp?.unmount();
  mountedApp = null;
  rootEl?.remove();
  rootEl = null;
}

afterEach(() => {
  unmountPanel();
  window.history.replaceState(null, '', '/');
});

describe('B62b UKEP certificate selection and refusal recovery in Vue', () => {
  it('Z151: shows full signing context, rejects auto-select & test cert, keeps draft on cancel/revocation/revision-drift/expiry', async () => {
    let nowSecs = 1_700_000_000;
    let deviceOutcome: 'signed' | 'cancelled' = 'cancelled';
    let prepareMode: 'ok' | 'expired' | 'drift' | 'revoked' = 'ok';
    const ctx = makeContext();

    const transport: UkepTransportPort = {
      loadContext: async () => ctx,
      prepareSign: async () => {
        if (prepareMode === 'revoked') {
          throw { status: 403, code: 'aifina.auth.permission_revoked', message: 'Полномочие отозвано.' } satisfies UkepTransportError;
        }
        if (prepareMode === 'drift') {
          throw { status: 409, code: 'aifina.edo.revision_conflict', message: 'Документ заменён.', currentVersion: 'rev_3' } satisfies UkepTransportError;
        }
        return {
          signingIntentJws: 'hdr.payload.sig',
          expiresAtSecs: prepareMode === 'expired' ? nowSecs - 1 : nowSecs + 60,
          context: ctx,
        };
      },
      submitSignature: async () => {
        throw new Error('should not submit on Z151 refusals');
      },
      readReceipt: async () => {
        throw new Error('no receipt expected');
      },
    };
    const device: UkepDevicePort = {
      probeAvailable: async () => true,
      listCertificates: async () => CERTS,
      signChallenge: async () =>
        deviceOutcome === 'cancelled'
          ? { status: 'cancelled' }
          : { status: 'signed', cmsBytes: 'base64-cms' },
    };

    const ctrl = createUkepSigningController({
      transport,
      device,
      initialScope: SCOPE_A_V1,
      clockSecs: () => nowSecs,
    });
    const el = mountPanel(ctrl);

    expect(await ctrl.openEnvelope(ctx.envelopeId)).toBe(true);
    await nextTick();
    // Test actor filtered out; no auto-selection of first cert.
    expect(ctrl.certificates.value.map((c) => c.thumbprint)).toEqual(['cert_real_1', 'cert_real_2']);
    expect(ctrl.selectedCertThumbprint.value).toBe('');
    expect(el.querySelector('[data-af-ukep-title]')?.textContent).toContain('Титул покупателя');
    expect(el.querySelector('[data-af-ukep-org]')?.textContent).toContain('ООО Альфа');
    expect(el.querySelector('[data-af-ukep-recipient]')?.textContent).toContain('ООО Поставщик');
    expect(el.querySelector('[data-af-ukep-signer]')?.textContent).toContain('Главный бухгалтер');
    expect(el.querySelector('[data-af-ukep-mandate]')?.textContent).toContain('mchd_01J0001');
    expect((el.querySelector('[data-af-ukep-sign]') as HTMLButtonElement).disabled).toBe(true);
    expect(await ctrl.selectCertificate('cert_test_fake')).toBe(false);
    expect(await ctrl.signAndConfirm('att-no-cert')).toBe(false);

    // Explicit cert selection then cancel in signing device -> draft kept, 0 signatures.
    expect(ctrl.selectCertificate('cert_real_2')).toBe(true);
    await nextTick();
    expect(await ctrl.signAndConfirm('att-z151-cancel')).toBe(false);
    expect(ctrl.status.value).toBe('cancelled');
    expect(ctrl.confirmedSignatureCount.value).toBe(0);
    expect(ctrl.draftPath.value).toBe(ctx.draftPath);

    // Expired challenge -> draft kept, 0 signatures.
    prepareMode = 'expired';
    deviceOutcome = 'signed';
    expect(await ctrl.signAndConfirm('att-z151-expired')).toBe(false);
    expect(ctrl.status.value).toBe('conflict');
    expect(ctrl.confirmedSignatureCount.value).toBe(0);

    // Replaced document revision -> 409 conflict.
    prepareMode = 'drift';
    expect(await ctrl.signAndConfirm('att-z151-drift')).toBe(false);
    expect(ctrl.status.value).toBe('conflict');
    expect(ctrl.errorMessage.value).toContain('rev_3');

    // Mandate revoked before confirmation -> 403 scrub, draft preserved.
    prepareMode = 'revoked';
    expect(await ctrl.signAndConfirm('att-z151-revoked')).toBe(false);
    expect(ctrl.status.value).toBe('forbidden');
    expect(ctrl.confirmedSignatureCount.value).toBe(0);
    expect(ctrl.draftPath.value).toBe(ctx.draftPath);
    ctrl.dispose();
  });

  it('Z152: clean browser shows draft link; supported setup signs with 2nd cert, ignores local success, recovers verified receipt separately from delivery', async () => {
    let clockMs = 5_000;
    let hasDevice = false;
    let loseSubmitResponse = true;
    const ctx = makeContext();
    const openedDrafts: string[] = [];
    const verifiedReceipt: UkepReceiptRecord = {
      orgId: 'org_a',
      envelopeId: ctx.envelopeId,
      attemptKey: 'att-z152-sign',
      receiptId: 'rcp_01J000999',
      signatureId: 'sig_01J000999',
      signatureStatus: 'VERIFIED_CADES_X_LONG_T1',
      certThumbprint: 'cert_real_2',
      mandateId: 'mchd_01J0001',
      payloadStreebog256: 'deadbeef',
      signedOriginalRef: 'vault://sha256/signed-orig-xml',
      printedViewRef: 'vault://sha256/printed-upd-pdf',
      deliveryStatus: 'not_requested',
      verified: true,
      effects: 1,
      idempotencyReplayed: true,
      permissionVersion: 'p7',
    };

    const ctrl = createUkepSigningController({
      transport: {
        loadContext: async () => ctx,
        prepareSign: async () => ({
          signingIntentJws: 'hdr.payload.sig',
          expiresAtSecs: Math.floor(Date.now() / 1000) + 60,
          context: ctx,
        }),
        submitSignature: async () => {
          if (loseSubmitResponse) {
            loseSubmitResponse = false;
            throw { status: 0, code: 'aifina.network.disconnected', message: 'Response lost', retryable: true };
          }
          return verifiedReceipt;
        },
        readReceipt: async () => {
          clockMs += 180;
          return verifiedReceipt;
        },
      },
      device: {
        probeAvailable: async () => hasDevice,
        listCertificates: async () => (hasDevice ? CERTS : []),
        signChallenge: async (req) => ({ status: 'signed', cmsBytes: `cms-${req.certThumbprint}` }),
      },
      initialScope: SCOPE_A_V1,
      clockMs: () => clockMs,
    });
    const el = mountPanel(ctrl, (p) => openedDrafts.push(p));

    // Clean browser without signer device -> restricted state with link to same draft.
    expect(await ctrl.openEnvelope(ctx.envelopeId)).toBe(false);
    await nextTick();
    expect(ctrl.status.value).toBe('no_signer_device');
    (el.querySelector('[data-af-ukep-draft-link]') as HTMLButtonElement).click();
    expect(openedDrafts).toEqual([ctx.draftPath]);

    // Supported setup -> choose 2nd cert, lose response, verify local success is NOT enough.
    hasDevice = true;
    expect(await ctrl.openEnvelope(ctx.envelopeId)).toBe(true);
    expect(ctrl.selectCertificate('cert_real_2')).toBe(true);
    expect(await ctrl.signAndConfirm('att-z152-sign')).toBe(false);
    expect(ctrl.status.value).toBe('pending_recovery');
    expect(ctrl.signatureStatus.value).toBe('pending_receipt');

    ctrl.recordUntrustedLocalSuccessEvent();
    expect(ctrl.localSuccessIgnored.value).toBe(true);
    expect(ctrl.signatureStatus.value).toBe('pending_receipt');
    expect(ctrl.confirmedSignatureCount.value).toBe(0);

    // Remount panel (resize/reload) -> pending attempt survives in controller.
    unmountPanel();
    const el2 = mountPanel(ctrl);
    expect(ctrl.pendingAttempt.value?.attemptKey).toBe('att-z152-sign');

    // Recover verified receipt from history; delivery status remains separate.
    expect(await ctrl.readReceiptFromHistory('att-z152-sign')).toBe(true);
    await nextTick();
    expect(ctrl.signatureStatus.value).toBe('verified');
    expect(ctrl.deliveryStatus.value).toBe('not_requested');
    expect(el2.querySelector('[data-af-ukep-receipt-cert]')?.textContent).toContain('cert_real_2');
    expect(el2.querySelector('[data-af-ukep-receipt-effects]')?.textContent).toContain('1');

    // Signed original and printed view are opened separately.
    expect(el2.querySelector('[data-af-ukep-active-view]')?.getAttribute('data-af-ukep-active-view')).toBe('signed_original');
    ctrl.openArtifactView('printed_view');
    await nextTick();
    expect(el2.querySelector('[data-af-ukep-active-view]')?.getAttribute('data-af-ukep-active-view')).toBe('printed_view');
    ctrl.dispose();
  });

  it('Z155: enforces 0.9 read-only compatibility, blocks incompatible 2.0 writes, preserves receipt on rollback/prepareDisabled, and isolates org switch / session expiry', async () => {
    const ctx = makeContext({ prepareDisabled: true });
    const receipt: UkepReceiptRecord = {
      orgId: 'org_a',
      envelopeId: ctx.envelopeId,
      attemptKey: 'att-z155',
      receiptId: 'rcp_z155',
      signatureId: 'sig_z155',
      signatureStatus: 'VERIFIED',
      certThumbprint: 'cert_real_2',
      mandateId: 'mchd_01J0001',
      payloadStreebog256: 'cafe',
      signedOriginalRef: 'vault://sha256/orig',
      printedViewRef: 'vault://sha256/print',
      deliveryStatus: 'accepted_by_operator',
      verified: true,
      effects: 1,
      idempotencyReplayed: true,
      permissionVersion: 'p7',
    };
    const ctrl = createUkepSigningController({
      transport: {
        loadContext: async () => ctx,
        prepareSign: async () => {
          throw new Error('blocked in prepareDisabled / 0.9 / 2.0');
        },
        submitSignature: async () => {
          throw new Error('blocked');
        },
        readReceipt: async () => receipt,
      },
      device: {
        probeAvailable: async () => true,
        listCertificates: async () => CERTS,
        signChallenge: async () => ({ status: 'cancelled' }),
      },
      initialScope: { ...SCOPE_A_V1, clientVersion: '0.9' },
    });
    mountPanel(ctrl);

    // 0.9 compatible reader can read receipt, cannot write.
    expect(ctrl.compatibilityMode.value).toBe('old_client_new_core');
    expect(await ctrl.signAndConfirm('att-z155-write')).toBe(false);
    expect(ctrl.status.value).toBe('incompatible');
    expect(await ctrl.readReceiptFromHistory('att-z155')).toBe(true);
    expect(ctrl.signatureStatus.value).toBe('verified');
    expect(ctrl.deliveryStatus.value).toBe('accepted_by_operator');

    // Rollback (prepareDisabled) still keeps receipt lookup path available.
    ctrl.switchScope({ ...SCOPE_A_V1, clientVersion: '1.0' });
    expect(await ctrl.openEnvelope(ctx.envelopeId)).toBe(false);
    expect(ctrl.errorCode.value).toBe('aifina.edo.prepare_disabled');
    expect(await ctrl.readReceiptFromHistory('att-z155')).toBe(true);

    // Session expiry -> switching to org_b must NOT restore org_a receipt/focus.
    ctrl.expireSession();
    expect(await ctrl.restoreSession({ ...SCOPE_A_V1, orgId: 'org_b', clientVersion: '1.0' })).toBe(false);
    expect(ctrl.receipt.value).toBeNull();
    expect(ctrl.signatureStatus.value).toBe('none');

    // Incompatible 2.0 client refuses both read and write and suggests supported entry.
    ctrl.switchScope({ ...SCOPE_A_V1, clientVersion: '2.0' });
    expect(ctrl.compatibilityMode.value).toBe('incompatible_client_core');
    expect(await ctrl.openEnvelope(ctx.envelopeId)).toBe(false);
    expect(ctrl.status.value).toBe('incompatible');
    expect(await ctrl.readReceiptFromHistory('att-z155')).toBe(false);
    ctrl.dispose();
  });

  it('B62B-02 + revocation: openEnvelope on 0.9 keeps context visible in read_only mode and scrubs pendingAttempt', async () => {
    const ctx = makeContext();
    const ctrl = createUkepSigningController({
      transport: {
        loadContext: async () => ctx,
        prepareSign: async () => {
          throw new Error('must not write on 0.9');
        },
        submitSignature: async () => {
          throw new Error('must not write on 0.9');
        },
        readReceipt: async () => ({
          orgId: 'org_a',
          envelopeId: ctx.envelopeId,
          attemptKey: 'att-09',
          receiptId: 'rcpt-09',
          signatureId: 'sig-09',
          signatureStatus: 'verified',
          certThumbprint: 'cert_real_2',
          mandateId: 'mchd_1',
          payloadStreebog256: null,
          verified: true,
          effects: 1,
          deliveryStatus: 'not_requested',
          signedOriginalRef: 'vault://sha256/sig-orig',
          printedViewRef: 'vault://sha256/print',
          idempotencyReplayed: true,
          permissionVersion: 'p7',
        }),
      },
      device: {
        probeAvailable: async () => true,
        listCertificates: async () => CERTS,
        signChallenge: async () => ({ status: 'cancelled' }),
      },
      initialScope: { ...SCOPE_A_V1, clientVersion: '0.9' },
    });
    const el = mountPanel(ctrl);
    expect(await ctrl.openEnvelope(ctx.envelopeId)).toBe(true);
    await nextTick();
    expect(ctrl.status.value).toBe('read_only');
    expect(el.querySelector('[data-af-ukep-context]')).not.toBeNull();
    expect(el.querySelector('[data-af-ukep-sign]')).toBeNull();
    expect(ctrl.certificates.value).toHaveLength(0);

    // Permission version change in switchScope clears context immediately.
    ctrl.switchScope({ ...SCOPE_A_V1, clientVersion: '0.9', permissionVersion: 'p8' });
    await nextTick();
    expect(ctrl.context.value).toBeNull();
    expect(el.querySelector('[data-af-ukep-context]')).toBeNull();

    // Revocation clears pendingAttempt and hides recovery button.
    ctrl.scrubForRevocation('Отозвано', 'p9');
    await nextTick();
    expect(ctrl.pendingAttempt.value).toBeNull();
    expect(el.querySelector('[data-af-ukep-check-receipt]')).toBeNull();
    ctrl.dispose();
  });

  it('B62B-01/B62B-HTTP-01: httpUkepTransport matches live ukep.rs, edo.rs, runtime.rs deny_unknown_fields and action_results.rs contracts', async () => {
    const calls: { method: string; url: string; headers: Record<string, string>; body: unknown }[] = [];
    let actionMode: 'accepted' | 'unknown' | 'not_found' = 'accepted';
    let sigRows: unknown[] = [
      {
        id: 'sig_01J00000000000000000000099',
        envelope_id: 'env_1',
        actor_id: 'usr_signer',
        challenge_id: 'chl_01J00000000000000000000001',
        signer_vault_id: 'vlt_1',
        mchd_id: 'doc_01J00000000000000000000323',
        payload_streebog256: 'deadbeef',
        cades_level: 'CADES_X_LONG_TYPE1',
        t_sig_ms: '1700000001000',
        inspection_jcs: JSON.stringify({ certThumbprint: 'cert_real_2', signedOriginalRef: 'vault://sha256/orig-from-insp' }),
        signed_original_refs_jcs: JSON.stringify(['vault://sha256/orig-xml']),
        queue_state: 'PENDING',
      },
    ];
    const challengePayload = {
      challengeId: 'chl_01J00000000000000000000001',
      jwsCompact: 'hdr.pay.sig',
      issuedAtEpochSeconds: 1_700_000_000,
      ttlSeconds: 60,
    };

    const fetchMock = vi.fn<typeof globalThis.fetch>(async (input, init) => {
      const url = String(input);
      const method = String(init?.method ?? 'GET');
      const headers = (init?.headers ?? {}) as Record<string, string>;
      const body = typeof init?.body === 'string' ? JSON.parse(init.body) : undefined;
      calls.push({ method, url, headers, body });

      if (url.includes('/api/v1/actions/')) {
        if (actionMode === 'not_found') {
          return new Response(JSON.stringify({ code: 'aifina.action_result.not_found', detail: 'absent' }), {
            status: 404,
            headers: { 'content-type': 'application/problem+json' },
          });
        }
        if (actionMode === 'unknown') {
          return new Response(JSON.stringify({
            contractVersion: '1',
            envelopeKind: 'action_result',
            orgId: 'org_a',
            objectId: 'env_1',
            attemptKey: 'att_u',
            receiptId: null,
            result: 'unknown_outcome',
            effects: 0,
            idempotencyReplayed: false,
            policyEpoch: 7,
          }), {
            status: 200,
            headers: { 'content-type': 'application/json' },
          });
        }
        return new Response(JSON.stringify({
          contractVersion: '1',
          envelopeKind: 'action_result',
          orgId: 'org_a',
          objectId: 'env_1',
          attemptKey: 'att_1',
          receiptId: 'rcp_01J00000000000000000000001',
          result: 'accepted',
          effects: 1,
          idempotencyReplayed: true,
          policyEpoch: 7,
          signatureStatus: 'CADES_X_LONG_TYPE1',
          signedOriginalRef: 'vault://sha256/orig-xml',
          payloadStreebog256: 'deadbeef',
          certThumbprint: 'cert_real_2',
          mandateId: 'doc_01J00000000000000000000323',
        }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/edo/mchd')) {
        return new Response(JSON.stringify({
          data: [
            {
              id: 'doc_01J00000000000000000000323',
              mchd_guid: 'mchd-guid-1',
              representative_vault_id: 'vlt_1',
              status: 'ACTIVE',
            },
          ],
        }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/edo/signatures')) {
        return new Response(JSON.stringify({ data: sigRows }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      if (url.includes('/prepare-sign')) {
        return new Response(JSON.stringify({
          data: {
            aggregateId: 'env_1',
            challenge: challengePayload,
            payloadB64: 'UEFZ',
            signingIntent: 'jws.intent.sig',
            signingContext: {
              orgId: 'org_a',
              actorId: 'usr_signer',
              principalInn: '7700000001',
              envelopeId: 'env_1',
              signedOriginalRef: 'vault://sha256/orig-xml',
              payloadStreebog256: 'deadbeef',
              recipient: 'party_1',
              certThumbprint: 'cert_real_2',
              requiresMandate: true,
              mandateId: 'doc_01J00000000000000000000323',
              mandateGuid: 'mchd-guid-1',
              amount: { minor: '10001', currency: 'RUB' },
            },
          },
          meta: { cmdReceiptId: 'rcp_prep_1', policyEpoch: 7, idempotencyReplayed: false },
        }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      if (url.includes('/submit-signature')) {
        return new Response(JSON.stringify({
          data: {
            aggregateId: 'env_1',
            status: 'CADES_X_LONG_TYPE1',
            signedOriginalRef: 'vault://sha256/orig-xml',
            payloadStreebog256: 'deadbeef',
            certThumbprint: 'cert_real_2',
            mandateId: 'doc_01J00000000000000000000323',
          },
          meta: { cmdReceiptId: 'rcp_sub_1', policyEpoch: 7, idempotencyReplayed: false },
        }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      // GET /api/v1/edo/envelopes
      return new Response(JSON.stringify({
        data: [
          {
            id: 'env_1',
            operator_code: 'DIADOC',
            box_id: 'box_1',
            document_id: 'doc_upd_1',
            counterparty_participant_id: 'party_1',
            message_id: 'msg_1',
            entity_id: 'ent_1',
            edo_state: 'IN_RECEIVED_RAW',
            custodyRefs: ['vault://sha256/orig-xml'],
          },
        ],
      }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    });

    const http = httpUkepTransport({
      fetchImpl: fetchMock,
      clientVersion: '1.0',
      signingDeviceKey: 'dev-pub-b64url',
      humanActorProof: 'proof-tok',
      origin: 'https://app.example.test',
    });

    // 1) loadContext reads live envelopes + signatures array + mchd array; missing envelope throws 404 (no substitution).
    sigRows = [];
    const loaded = await http.loadContext({ orgId: 'org_a', envelopeId: 'env_1' });
    expect(loaded.envelopeId).toBe('env_1');
    expect(loaded.recipient).toBe('party_1');
    expect(loaded.mandateId).toBe('doc_01J00000000000000000000323');
    expect(loaded.mandateVersion).toBe('mchd-guid-1');
    expect(loaded.signedOriginalRef).toBe('vault://sha256/orig-xml');
    await expect(http.loadContext({ orgId: 'org_a', envelopeId: 'env_missing' })).rejects.toMatchObject({ status: 404 });

    // 2) prepareSign sends ONLY allowed runtime.rs::Request fields (nested binding, NO expectedRevision / top-level mandateVersion).
    const prepared = await http.prepareSign({
      orgId: 'org_a',
      envelopeId: 'env_1',
      certThumbprint: 'cert_real_2',
      documentRevision: 'rev-1',
      mandateVersion: 'doc_01J00000000000000000000323',
      recipient: 'party_1',
      title: 'UPD_BUYER_TITLE',
      amount: money('10001'),
      attemptKey: 'att_prep_1',
      clientVersion: '1.0',
    });
    const prepCall = calls.find((c) => c.url.includes('/prepare-sign'));
    expect(Object.keys(prepCall?.body as Record<string, unknown>).sort()).toEqual([
      'binding',
      'certThumbprint',
      'envelopeId',
    ]);
    expect((prepCall?.body as Record<string, unknown>)['binding']).toEqual({
      amount: { currency: 'RUB', minor: '10001' },
      documentRevision: 'rev-1',
      mandateVersion: 'doc_01J00000000000000000000323',
      recipient: 'party_1',
      title: 'UPD_BUYER_TITLE',
    });
    expect(prepared.expiresAtSecs).toBe(1_700_000_060);
    expect(prepared.challenge).toEqual(challengePayload);
    expect(prepared.context.mandateId).toBe('doc_01J00000000000000000000323');

    // 3) submitSignature refuses missing challenge or missing X-Signing-Approval.
    await expect(
      http.submitSignature({
        orgId: 'org_a',
        envelopeId: 'env_1',
        certThumbprint: 'cert_real_2',
        signingIntentJws: 'jws.intent.sig',
        cmsBytes: 'YmVz',
        attemptKey: 'att_sub_bad',
        clientVersion: '1.0',
      }),
    ).rejects.toMatchObject({ status: 422 });
    await expect(
      http.submitSignature({
        orgId: 'org_a',
        envelopeId: 'env_1',
        certThumbprint: 'cert_real_2',
        signingIntentJws: 'jws.intent.sig',
        cmsBytes: 'YmVz',
        challenge: challengePayload,
        attemptKey: 'att_sub_bad2',
        clientVersion: '1.0',
      }),
    ).rejects.toMatchObject({ status: 403 });

    // Valid submitSignature matches runtime.rs::Request + device.rs signature whitelist + X-Signing-Approval.
    const submitted = await http.submitSignature({
      orgId: 'org_a',
      envelopeId: 'env_1',
      certThumbprint: 'cert_real_2',
      signingIntentJws: 'jws.intent.sig',
      cmsBytes: 'YmVz',
      challenge: challengePayload,
      binding: prepared.binding,
      signedAtEpochSeconds: 1_700_000_005,
      signingApproval: 'approval-sig-b64url',
      attemptKey: 'att_sub_1',
      clientVersion: '1.0',
    });
    const subCall = calls.find((c) => c.url.includes('/submit-signature'));
    expect(Object.keys(subCall?.body as Record<string, unknown>).sort()).toEqual([
      'binding',
      'certThumbprint',
      'challenge',
      'envelopeId',
      'signature',
    ]);
    expect((subCall?.body as Record<string, unknown>)['signature']).toEqual({
      certThumbprintStribog: 'cert_real_2',
      cmsBytes: [98, 101, 115],
      signedAtEpochSeconds: 1_700_000_005,
    });
    expect(subCall?.headers['X-Signing-Intent']).toBe('jws.intent.sig');
    expect(subCall?.headers['X-Signing-Approval']).toBe('approval-sig-b64url');
    expect(submitted.verified).toBe(true);
    expect(submitted.receiptId).toBe('rcp_sub_1');
    expect(submitted.signatureStatus).toBe('CADES_X_LONG_TYPE1');
    expect(submitted.effects).toBe(1);

    // 4) readReceipt: top-level action_results.rs accepted and unknown_outcome.
    const rec = await http.readReceipt({ orgId: 'org_a', attemptKey: 'att_1', envelopeId: 'env_1', clientVersion: '1.0' });
    expect(rec.verified).toBe(true);
    expect(rec.effects).toBe(1);
    expect(rec.certThumbprint).toBe('cert_real_2');
    expect(rec.permissionVersion).toBe('7');

    actionMode = 'unknown';
    const unknownRec = await http.readReceipt({ orgId: 'org_a', attemptKey: 'att_u', envelopeId: 'env_1', clientVersion: '1.0' });
    expect(unknownRec.verified).toBe(false);
    expect(unknownRec.effects).toBe(0);

    // 5) readReceipt fallback to GET /api/v1/edo/signatures handles empty [] and snake_case row.
    actionMode = 'not_found';
    sigRows = [];
    const emptySig = await http.readReceipt({ orgId: 'org_a', attemptKey: 'att_none', envelopeId: 'env_1', clientVersion: '1.0' });
    expect(emptySig.verified).toBe(false);
    expect(emptySig.receiptId).toBeNull();
    expect(emptySig.effects).toBe(0);

    sigRows = [
      {
        id: 'sig_snake_1',
        envelope_id: 'env_1',
        mchd_id: 'doc_01J00000000000000000000323',
        payload_streebog256: 'deadbeef',
        cades_level: 'CADES_X_LONG_TYPE1',
        inspection_jcs: JSON.stringify({ certThumbprint: 'cert_real_2' }),
        signed_original_refs_jcs: JSON.stringify(['vault://sha256/orig-xml']),
        queue_state: 'PENDING',
      },
    ];
    const snakeSig = await http.readReceipt({ orgId: 'org_a', attemptKey: 'att_sig', envelopeId: 'env_1', clientVersion: '1.0' });
    expect(snakeSig.verified).toBe(true);
    expect(snakeSig.receiptId).toBe('sig_snake_1');
    expect(snakeSig.envelopeId).toBe('env_1');
    expect(snakeSig.mandateId).toBe('doc_01J00000000000000000000323');
    expect(snakeSig.certThumbprint).toBe('cert_real_2');
    expect(snakeSig.signedOriginalRef).toBe('vault://sha256/orig-xml');
    expect(snakeSig.payloadStreebog256).toBe('deadbeef');
    expect(snakeSig.deliveryStatus).toBe('not_requested');
    expect(snakeSig.effects).toBe(1);

    // Offline staged CADES_BES is NOT verified yet.
    sigRows = [
      {
        id: 'sig_bes_1',
        envelope_id: 'env_1',
        mchd_id: null,
        payload_streebog256: 'deadbeef',
        cades_level: 'CADES_BES',
        inspection_jcs: JSON.stringify({ certThumbprint: 'cert_real_2' }),
        signed_original_refs_jcs: JSON.stringify(['vault://sha256/orig-xml']),
        queue_state: 'PENDING',
      },
    ];
    const besSig = await http.readReceipt({ orgId: 'org_a', attemptKey: 'att_bes', envelopeId: 'env_1', clientVersion: '1.0' });
    expect(besSig.verified).toBe(false);
    expect(besSig.effects).toBe(0);
  });
});
