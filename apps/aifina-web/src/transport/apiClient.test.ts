import { describe, expect, it } from 'vitest';
import {
  formatMoneyDto,
  parseMoneyDto,
  parsePrefixedUlid,
  validateUiSchemaCatalog,
  type UiSchemaV2,
} from './apiClient';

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
