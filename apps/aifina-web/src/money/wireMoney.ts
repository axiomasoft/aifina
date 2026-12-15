import type {components} from '@api';
import {formatMoneyDto, parseMoneyDto} from '../transport/apiClient';

export type WireMoney = Readonly<components['schemas']['MoneyDto']>;
export const formatMoneyMinor = (money: WireMoney) => formatMoneyDto(parseMoneyDto(money));

export function parseWireJson(text: string): unknown {
  return JSON.parse(text, (key: string, value: unknown, context?: {source?: string}) => {
    if (key === 'minor' && typeof value !== 'string')
      throw new TypeError('aifina.core.money_minor_must_be_canonical_string');
    if (typeof value === 'number' && !Number.isSafeInteger(value) &&
        context?.source && /^-?\d+$/.test(context.source)) return BigInt(context.source);
    if (value && typeof value === 'object' && 'minor' in value) parseMoneyDto(value);
    return value;
  });
}
