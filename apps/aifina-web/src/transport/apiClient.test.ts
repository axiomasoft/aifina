import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  AifinaApiClient,
  formatMoneyDto,
  parseMoneyDto,
  parsePrefixedUlid,
  validateUiSchemaCatalog,
  type UiSchemaV2,
} from './apiClient';
import { siblingF1InvoiceTransport } from '../grid/gridTransport';

describe('aifina-web transport contracts', () => {
  it('parseMoneyDto_and_formatMoneyDto_bigint_precision', () => {
    const huge = parseMoneyDto({ minor: '9007199254740993', currency: 'RUB' });
    expect(formatMoneyDto(huge)).toBe('90\u00A0071\u00A0992\u00A0547\u00A0409,93 RUB');

    const neg = parseMoneyDto({ minor: '-1250050', currency: 'RUB' });
    expect(formatMoneyDto(neg)).toBe('−12\u00A0500,50 RUB');

    // ISO 4217 minor-unit exponents: 0 decimals (JPY, KRW), 3 decimals (KWD), 4 decimals (CLF).
    expect(formatMoneyDto(parseMoneyDto({ minor: '100', currency: 'JPY' }))).toBe('100 JPY');
    expect(formatMoneyDto(parseMoneyDto({ minor: '-1234567', currency: 'JPY' }))).toBe(
      '−1\u00A0234\u00A0567 JPY',
    );
    expect(formatMoneyDto(parseMoneyDto({ minor: '0', currency: 'KRW' }))).toBe('0 KRW');
    expect(formatMoneyDto(parseMoneyDto({ minor: '1250050', currency: 'KWD' }))).toBe(
      '1\u00A0250,050 KWD',
    );
    expect(formatMoneyDto(parseMoneyDto({ minor: '5', currency: 'KWD' }))).toBe('0,005 KWD');
    expect(formatMoneyDto(parseMoneyDto({ minor: '12345', currency: 'CLF' }))).toBe('1,2345 CLF');

    expect(() => parseMoneyDto({ minor: 1250050, currency: 'RUB' })).toThrow(TypeError);
    expect(() => parseMoneyDto({ minor: '0125', currency: 'RUB' })).toThrow(TypeError);
    expect(() => parseMoneyDto({ minor: '9223372036854775808', currency: 'RUB' })).toThrow(
      RangeError,
    );
  });

  it('validateUiSchemaCatalog_parity_with_flutter', () => {
    const valid: UiSchemaV2 = {
      schemaVersion: 'aifina.ui/v2',
      schemaId: 'ledger.manual_memo',
      revisionId: parsePrefixedUlid('cst_01J9Z8K4M2N6P8Q0R2S4T6V8W0'),
      title: 'Manual Memo',
      entityRef: 'ledger.manual_memo',
      brandOklch: ['0.62', '0.14', '245'],
      root: {
        id: 'page_1',
        component: 'AfPage',
        children: [
          {
            id: 'form_1',
            component: 'AfForm',
            children: [{ id: 'field_1', component: 'AfField' }],
          },
        ],
      },
    };
    expect(() => validateUiSchemaCatalog(valid)).not.toThrow();

    const illegal: UiSchemaV2 = {
      ...valid,
      root: {
        id: 'page_1',
        component: 'AfPage',
        children: [
          {
            id: 'form_1',
            component: 'AfForm',
            children: [{ id: 'tabs_bad', component: 'AfTabs' }],
          },
        ],
      },
    };
    expect(() => validateUiSchemaCatalog(illegal)).toThrow('UNALLOWED_CHILD:AfForm->AfTabs');
  });
});

describe('sibling F1 invoice read-only client seams', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('fetchSiblingInvoiceScreenV2_validates_schema_fields_and_actions', async () => {
    const baseOk = {
      schema: 'aifina.ui/v2',
      catalogVersion: 'aifina.ui/v2',
      version: 'v1',
      orgId: 'org_01J00000000000000000000001',
      role: 'chief_accountant',
      revision: 'rev_0123456789abcdef',
      fields: ['invoiceId', 'number', 'date', 'status', 'totalGross', 'paid', 'balance'],
      allowedActions: ['view', 'open', 'pdf'],
    };
    const fetchMock = vi.fn<typeof fetch>();
    vi.stubGlobal('fetch', fetchMock);
    const client = new AifinaApiClient('https://aifina.local', '2026-10-01', async () => 'tok');

    fetchMock.mockResolvedValueOnce(new Response(JSON.stringify(baseOk), { status: 200 }));
    const screen = await client.fetchSiblingInvoiceScreenV2();
    expect(screen.schema).toBe('aifina.ui/v2');
    expect(screen.allowedActions).toEqual(['view', 'open', 'pdf']);
    expect(fetchMock).toHaveBeenCalledWith(
      'https://aifina.local/api/v1/seams/sibling/screens/invoice?version=aifina.ui%2Fv2',
      expect.objectContaining({ credentials: 'omit' }),
    );

    fetchMock.mockResolvedValueOnce(
      new Response(JSON.stringify({ ...baseOk, schema: 'aifina.ui/v1' }), { status: 200 }),
    );
    await expect(client.fetchSiblingInvoiceScreenV2()).rejects.toThrow(
      'UNSUPPORTED_UI_SCHEMA_VERSION',
    );

    fetchMock.mockResolvedValueOnce(
      new Response(JSON.stringify({ ...baseOk, fields: ['invoiceId', 'vaulterRef'] }), {
        status: 200,
      }),
    );
    await expect(client.fetchSiblingInvoiceScreenV2()).rejects.toThrow('FORBIDDEN_INVOICE_FIELD');

    fetchMock.mockResolvedValueOnce(
      new Response(JSON.stringify({ ...baseOk, allowedActions: ['view', 'edit'] }), {
        status: 200,
      }),
    );
    await expect(client.fetchSiblingInvoiceScreenV2()).rejects.toThrow('FORBIDDEN_WRITE_ACTION');

    fetchMock.mockResolvedValueOnce(new Response('{}', { status: 422 }));
    await expect(client.fetchSiblingInvoiceScreenV2()).rejects.toThrow('HTTP 422');
  });

  it('siblingF1InvoiceTransport_targets_read_seams_and_bounds_limit', async () => {
    const fetchMock = vi.fn<typeof fetch>();
    vi.stubGlobal('fetch', fetchMock);
    const transport = siblingF1InvoiceTransport(
      new AifinaApiClient('https://aifina.local', '2026-10-01', async () => 'tok'),
    );

    for (const badLimit of [0, 51, 1.5]) {
      await expect(
        transport.gridWindow({ dealUuid: '01963a80-7c10-7000-8000-0000000000da', limit: badLimit }),
      ).rejects.toThrow('limit must be between 1 and 50');
    }
    expect(fetchMock).not.toHaveBeenCalled();

    fetchMock.mockResolvedValueOnce(
      new Response(JSON.stringify({ data: { rows: [] }, meta: { nextCursor: null } }), {
        status: 200,
      }),
    );
    await transport.gridWindow({ dealUuid: '01963a80-7c10-7000-8000-0000000000da', limit: 50 });
    expect(fetchMock.mock.calls[0]?.[0]).toBe(
      'https://aifina.local/api/v1/seams/sibling/invoice/grid-window',
    );

    fetchMock.mockResolvedValueOnce(
      new Response(JSON.stringify({ data: { invoiceId: 'doc_184' } }), { status: 200 }),
    );
    await transport.formPreview({
      dealUuid: '01963a80-7c10-7000-8000-0000000000da',
      invoiceId: 'doc_184',
    });
    expect(fetchMock.mock.calls[1]?.[0]).toBe(
      'https://aifina.local/api/v1/seams/sibling/invoice/form-preview',
    );
  });
});
