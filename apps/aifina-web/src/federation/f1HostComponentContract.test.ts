import { describe, expect, it, vi } from 'vitest';
import vectors from '../../../../contracts/seams/f1_host_component_v1.examples.json';
import {
  F1_LEGACY_SLOT_ID,
  F1_MAIN_NAV_I18N_KEY,
  F1_SUPPORTED_VERSIONS,
  F1HostContractError,
  assertF1VersionActivation,
  classifyF1Surface,
  dispatchF1ReadThroughSingleReceiver,
  validateF1BindingsSnapshot,
  validateF1PlacementCode,
  validateF1ReadRequest,
  validateF1ReadResponse,
  type F1HostNavigatorPort,
} from './f1HostComponentContract';
import type { F1HostGateway } from '../transport/f1HostGateway';

function makeNavigator(): F1HostNavigatorPort {
  return {
    navigate: vi.fn(),
    requestReturn: vi.fn(),
    focusReturn: vi.fn(),
  };
}

function makeGateway(): F1HostGateway {
  return {
    getInvoiceScreen: vi.fn(),
    listInvoices: vi.fn(),
    getInvoice: vi.fn(),
    gridWindow: vi.fn(),
    formPreview: vi.fn(),
  };
}

describe('f1HostComponentContract (C26a, Z271, Z272)', () => {
  it('accepts compatible v1 request and response vectors field-by-field', () => {
    const req = validateF1ReadRequest(
      vectors.compatible.readRequestInvoiceDetail,
      vectors.serverIssuedVersions,
    );
    expect(req.contractVersion).toBe('v1');
    expect(req.adapterVersion).toBe('v1');
    expect(req.surface).toBe('trusted_component');
    expect(req.kind).toBe('invoice_detail');
    expect(req.generation).toBe(1);
    expect(req.nodeId).toBe('host_node_deal_tab_1');
    expect(req.invoiceId).toBe('doc_01J00000000000000000000184');

    const expected = {
      callId: req.callId,
      nodeId: req.nodeId,
      generation: req.generation,
    };
    const ok = validateF1ReadResponse(
      vectors.compatible.readResponseOk,
      expected,
      vectors.serverIssuedVersions,
    );
    expect(ok.outcome).toBe('ok');
    expect(ok.allowedActions).toEqual(['view', 'open', 'pdf']);
    expect(ok.dirty).toBe(false);

    const cancelled = validateF1ReadResponse(
      vectors.compatible.readResponseCancelled,
      expected,
      vectors.serverIssuedVersions,
    );
    expect(cancelled.outcome).toBe('cancelled');
    expect(cancelled.retryable).toBe(false);

    const missing = validateF1ReadResponse(
      vectors.compatible.readResponseReceiverMissing,
      expected,
      vectors.serverIssuedVersions,
    );
    expect(missing.outcome).toBe('receiver_missing');

    const unsupported = validateF1ReadResponse(
      vectors.compatible.readResponseUnsupportedVersion,
      expected,
      vectors.serverIssuedVersions,
    );
    expect(unsupported.outcome).toBe('unsupported_version');
    expect(unsupported.fallback).toBe('standalone_entry_without_ticket');
  });

  it('rejects every incompatible request/response/placement vector', () => {
    const expectCode = (fn: () => unknown, code: string) => {
      let caught: unknown;
      try {
        fn();
      } catch (err) {
        caught = err;
      }
      expect(caught).toBeInstanceOf(F1HostContractError);
      expect((caught as F1HostContractError).code).toBe(code);
    };

    expectCode(
      () => validateF1ReadRequest(vectors.rejected.unsupportedAdapterVersion.message),
      vectors.rejected.unsupportedAdapterVersion.expectedCode,
    );
    expectCode(
      () => validateF1ReadRequest(vectors.rejected.unknownReadKind.message),
      vectors.rejected.unknownReadKind.expectedCode,
    );
    expectCode(
      () => validateF1ReadRequest(vectors.rejected.isolatedExtensionSurface.message),
      vectors.rejected.isolatedExtensionSurface.expectedCode,
    );
    expectCode(
      () => validateF1ReadRequest(vectors.rejected.accountingCommandPayload.message),
      vectors.rejected.accountingCommandPayload.expectedCode,
    );
    expectCode(
      () => validateF1ReadRequest(vectors.rejected.secondShellOrToken.message),
      vectors.rejected.secondShellOrToken.expectedCode,
    );
    expectCode(
      () =>
        validateF1ReadResponse(
          vectors.rejected.staleGenerationResponse.message,
          vectors.rejected.staleGenerationResponse.expectedContext,
        ),
      vectors.rejected.staleGenerationResponse.expectedCode,
    );
    expectCode(
      () =>
        validateF1ReadResponse(
          vectors.rejected.wrongNodeResponse.message,
          vectors.rejected.wrongNodeResponse.expectedContext,
        ),
      vectors.rejected.wrongNodeResponse.expectedCode,
    );
    expectCode(
      () =>
        validateF1ReadResponse(
          vectors.rejected.writeActionInResponse.message,
          vectors.rejected.writeActionInResponse.expectedContext,
        ),
      vectors.rejected.writeActionInResponse.expectedCode,
    );
    expectCode(
      () => validateF1PlacementCode(vectors.rejected.normalizedPlacementDotError.placementId),
      vectors.rejected.normalizedPlacementDotError.expectedCode,
    );
    expectCode(
      () =>
        validateF1PlacementCode(vectors.rejected.deferredPlacementClosed.placementId, {
          requireEnabledInF1: true,
        }),
      vectors.rejected.deferredPlacementClosed.expectedCode,
    );
  });

  it('requires exact match across client, manifest, schema, and transport versions', () => {
    expect(() => assertF1VersionActivation(F1_SUPPORTED_VERSIONS, F1_SUPPORTED_VERSIONS)).not.toThrow();
    expect(() =>
      assertF1VersionActivation(
        { ...F1_SUPPORTED_VERSIONS, manifestSchemaVersion: '1.0' },
        F1_SUPPORTED_VERSIONS,
      ),
    ).toThrow(F1HostContractError);
    expect(() =>
      assertF1VersionActivation(F1_SUPPORTED_VERSIONS, {
        ...F1_SUPPORTED_VERSIONS,
        transportVersion: 'v2',
      }),
    ).toThrow(F1HostContractError);
  });

  it('enforces single navigator, single transport, and forbids second shell in bindings', () => {
    const controller = new AbortController();
    const valid = validateF1BindingsSnapshot({
      versions: F1_SUPPORTED_VERSIONS,
      placementId: 'aifina_deal_postings_tab',
      nodeId: 'host_node_deal_tab_1',
      generation: 3,
      target: {
        dealUuid: '01950000-0000-7000-8000-000000000001',
        invoiceId: 'doc_01J00000000000000000000184',
        orgId: 'org_01J00000000000000000000001',
        role: 'chief_accountant',
        snapshot: 'r12',
        revision: 'rev_1',
        version: 'v1',
      },
      theme: 'light',
      locale: 'ru',
      density: 'compact',
      navigator: makeNavigator(),
      transport: makeGateway(),
      signal: controller.signal,
      checkUnsavedChanges: () => false,
    });
    expect(valid.placementId).toBe('aifina_deal_postings_tab');
    expect(valid.target?.kind).toBe('invoice');
    expect(valid.generation).toBe(3);

    expect(() =>
      validateF1BindingsSnapshot({
        versions: F1_SUPPORTED_VERSIONS,
        placementId: 'aifina_main_nav',
        nodeId: 'host_node_nav_1',
        generation: 1,
        target: null,
        theme: 'dark',
        locale: 'en',
        density: 'comfortable',
        navigator: makeNavigator(),
        transport: makeGateway(),
        signal: controller.signal,
        checkUnsavedChanges: () => false,
        router: {},
      }),
    ).toThrowError(/вторая оболочка/i);

    expect(F1_LEGACY_SLOT_ID).toBe('aifina.nav.accounting');
    expect(F1_MAIN_NAV_I18N_KEY).toBe('apps.aifina.nav.accounting');
  });

  it('separates trusted component, legacy widget, and isolated extension surfaces', () => {
    const trusted = classifyF1Surface({
      placementCode: 'aifina_deal_postings_tab',
      surface: 'trusted_component',
    });
    expect(trusted.allowsHostShellReuse).toBe(true);
    expect(trusted.allowsSiblingToken).toBe(false);
    expect(trusted.allowsAccountingCommands).toBe(false);
    expect(trusted.isolatedReceiver).toBe(false);

    const legacyWidget = classifyF1Surface({
      placementCode: 'aifina_deal_postings_tab',
      surface: 'trusted_component',
      legacyMount: true,
    });
    expect(legacyWidget.kind).toBe('widget');
    expect(legacyWidget.allowsHostShellReuse).toBe(false);
    expect(legacyWidget.allowsSiblingToken).toBe(true);

    const isolated = classifyF1Surface({
      placementCode: 'aifina_deal_postings_tab',
      surface: 'isolated_extension',
    });
    expect(isolated.allowsHostShellReuse).toBe(false);
    expect(isolated.allowsSiblingToken).toBe(false);
    expect(isolated.isolatedReceiver).toBe(true);
  });

  it('handles cancellation, missing receiver, 403 denied, and network retry via single receiver', async () => {
    const req = validateF1ReadRequest(vectors.compatible.readRequestInvoiceDetail);
    const active = new AbortController();

    const missingRes = await dispatchF1ReadThroughSingleReceiver(req, undefined, active.signal, () => 1);
    expect(missingRes.outcome).toBe('receiver_missing');
    expect(missingRes.errorCode).toBe('aifina.f1.receiver_missing');

    const deniedRes = await dispatchF1ReadThroughSingleReceiver(
      req,
      () => Promise.reject({ status: 403 }),
      active.signal,
      () => 1,
    );
    expect(deniedRes.outcome).toBe('denied');
    expect(deniedRes.fallback).toBe('contact_admin');

    const netRes = await dispatchF1ReadThroughSingleReceiver(
      req,
      () => Promise.reject(new Error('offline')),
      active.signal,
      () => 1,
    );
    expect(netRes.outcome).toBe('network_error');
    expect(netRes.retryable).toBe(true);
    expect(netRes.fallback).toBe('retry_read');

    const staleGenRes = await dispatchF1ReadThroughSingleReceiver(
      req,
      async () => vectors.compatible.readResponseOk as ReturnType<typeof validateF1ReadResponse>,
      active.signal,
      () => 2,
    );
    expect(staleGenRes.outcome).toBe('cancelled');

    const aborted = new AbortController();
    aborted.abort();
    const receiver = vi.fn();
    const abortedRes = await dispatchF1ReadThroughSingleReceiver(req, receiver, aborted.signal, () => 1);
    expect(abortedRes.outcome).toBe('cancelled');
    expect(receiver).not.toHaveBeenCalled();
  });
});
