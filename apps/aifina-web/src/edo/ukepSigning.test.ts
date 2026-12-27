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

  it('B62B-01: httpUkepTransport calls live ukep.rs and action_results.rs endpoints', async () => {
    const calls: string[] = [];
    const fetchMock = vi.fn<typeof globalThis.fetch>(async (input, init) => {
      const url = String(input);
      calls.push(`${String(init?.method ?? 'GET')} ${url}`);
      if (url.includes('/api/v1/actions/')) {
        return new Response(JSON.stringify({ data: { orgId: 'org_a', envelopeId: 'env_1', attemptKey: 'att_1', receiptId: 'rec_1', verified: true, certThumbprint: 'cert_real_2', effects: 1, deliveryStatus: 'not_requested' } }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/edo/mchd')) {
        return new Response(JSON.stringify({ data: { items: [{ id: 'mchd_1', version: 'v1' }] } }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      return new Response(JSON.stringify({ data: { orgId: 'org_a', envelopeId: 'env_1', documentTitle: 'УПД', amount: { minor: '125000', currency: 'RUB' }, deliveryStatus: 'not_requested' } }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    });

    const http = httpUkepTransport({ fetchImpl: fetchMock, clientVersion: '1.0' });
    const loaded = await http.loadContext({ orgId: 'org_a', envelopeId: 'env_1' });
    expect(loaded.mandateId).toBe('mchd_1');
    const rec = await http.readReceipt({ orgId: 'org_a', attemptKey: 'att_1', envelopeId: 'env_1', clientVersion: '1.0' });
    expect(rec.verified).toBe(true);
    expect(rec.certThumbprint).toBe('cert_real_2');
    expect(calls).toEqual([
      'GET /api/v1/edo/signatures?envelopeId=env_1',
      'GET /api/v1/edo/mchd',
      'GET /api/v1/actions/att_1/result',
    ]);
  });
});
