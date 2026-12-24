import type {Draft, DraftLine, Resource} from '../shell/personaTransport';
import {parseMoneyDto, type CurrencyCode, type MinorUnitsStr, type MoneyDto} from '../transport/apiClient';
import {HttpProblem} from '../transport/http';

export type OcrBox = Draft['ocrBoxes'][number];

export interface TsvParseSuccess {
  readonly ok: true;
  readonly updates: Record<string, Resource>;
  readonly updatedLineIds: string[];
}

export interface TsvParseFailure {
  readonly ok: false;
  readonly message: string;
  readonly rowErrors: Record<string, string>;
  readonly focusLineId: string;
}

export type TsvParseResult = TsvParseSuccess | TsvParseFailure;

export function safeResourcesOf(draft: Draft): Record<string, Resource> {
  const raw: unknown = draft.resources;
  if (raw && typeof raw === 'object' && !Array.isArray(raw)) {
    return {...(raw as Record<string, Resource>)};
  }
  return {};
}

export function sumLineAmounts(lines: readonly DraftLine[]): MoneyDto | null {
  if (lines.length === 0) return null;
  let sum = 0n;
  let currency: CurrencyCode | null = null;
  for (const line of lines) {
    try {
      const dto = parseMoneyDto(line.amount);
      if (currency === null) {
        currency = dto.currency;
      } else if (currency !== dto.currency) {
        return null;
      }
      sum += BigInt(dto.minor);
    } catch {
      return null;
    }
  }
  if (currency === null) return null;
  try {
    return parseMoneyDto({minor: sum.toString() as MinorUnitsStr, currency});
  } catch {
    return null;
  }
}

export function extractLineFieldErrors(failure: unknown): Record<string, string> {
  const out: Record<string, string> = {};
  if (!(failure instanceof HttpProblem)) return out;
  for (const v of failure.violations) {
    const ptr = v.field.trim();
    if (!ptr.startsWith('/resources/')) continue;
    const lineId = ptr.slice('/resources/'.length);
    if (!lineId || lineId.includes('/')) continue;
    out[lineId] = v.message.trim() || 'Ошибка склада';
  }
  return out;
}

export function hasAnyAssignedWarehouse(
  lines: readonly DraftLine[],
  resources: Record<string, Resource>,
): boolean {
  return lines.some(l => {
    const wh = resources[l.id]?.warehouseId;
    return typeof wh === 'string' && wh.trim().length > 0;
  });
}

export function warehouseErrorForLine(
  line: DraftLine,
  resources: Record<string, Resource>,
  serverErrors: Record<string, string> | undefined,
  anyLineHasWarehouse: boolean,
): string {
  const serverErr = serverErrors?.[line.id];
  if (serverErr) return serverErr;
  const entry = resources[line.id];
  if (entry) {
    if (!entry.warehouseId || !entry.warehouseId.trim()) return 'Не указан склад';
    if (!entry.itemVariantId || !entry.itemVariantId.trim()) return 'Не указан товар';
    return '';
  }
  if (anyLineHasWarehouse) return 'Не указан склад';
  return '';
}

export function resolveOcrBoxLineId(box: OcrBox): string {
  const explicit = (box.lineId ?? '').trim();
  if (explicit) return explicit;
  return (box.field ?? '').trim();
}

export function ocrBoxKey(box: OcrBox, index: number): string {
  return resolveOcrBoxLineId(box) || `box_${index}`;
}

export function matchOcrBoxForLine(
  boxes: readonly OcrBox[],
  lineId: string,
): {readonly box: OcrBox; readonly key: string} | null {
  if (!lineId) return null;
  for (let i = 0; i < boxes.length; i++) {
    const box = boxes[i]!;
    if (resolveOcrBoxLineId(box) === lineId) {
      return {box, key: ocrBoxKey(box, i)};
    }
  }
  return null;
}

export function ocrBoxTargetLineId(box: OcrBox, lines: readonly DraftLine[]): string {
  const target = resolveOcrBoxLineId(box);
  return target && lines.some(l => l.id === target) ? target : '';
}

/**
 * Parses a decimal money string (e.g. "100,00", "240.5", "100") strictly with BigInt
 * into an ISO 4217 MoneyDto (0 floating-point math). Returns null on invalid input.
 */
export function parseDecimalMoneyInput(
  raw: string,
  currency: CurrencyCode = 'RUB' as CurrencyCode,
): MoneyDto | null {
  const normalized = raw.replace(/[\s\u00A0]/g, '').replace(',', '.');
  const match = /^(\d+)(?:\.(\d{1,2}))?$/.exec(normalized);
  if (!match) return null;
  const whole = match[1]!;
  const frac = (match[2] ?? '').padEnd(2, '0');
  const minor = BigInt(whole) * 100n + BigInt(frac);
  try {
    return parseMoneyDto({minor: minor.toString() as MinorUnitsStr, currency});
  } catch {
    return null;
  }
}

export function makeFreshPostKey(): string {
  const raw = typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID().replaceAll('-', '')
    : `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 16)}`;
  return `idem_post_${raw}`.slice(0, 128);
}

/**
 * Parses and validates multiline TSV (`lineId\twarehouseId\titemVariantId`) atomically.
 * Never mutates inputs and never returns partial updates if any row fails validation.
 */
export function parseAndValidateDimensionTsv(
  raw: string,
  lines: readonly DraftLine[],
): TsvParseResult {
  const trimmedAll = raw.trim();
  if (!trimmedAll) {
    return {
      ok: false,
      message: 'Вставьте строки TSV в формате lineId\\twarehouseId\\titemVariantId.',
      rowErrors: {},
      focusLineId: '',
    };
  }
  const knownIds = new Set(lines.map(l => l.id));
  const updates: Record<string, Resource> = {};
  const rowErrors: Record<string, string> = {};
  const seen = new Set<string>();
  let focusLineId = '';
  let globalError = '';

  for (const rawLine of raw.split(/\r?\n/)) {
    if (!rawLine.trim()) continue;
    const cols = rawLine.split('\t');
    const lineId = (cols[0] ?? '').trim();
    if (!lineId || !knownIds.has(lineId)) {
      globalError = lineId
        ? `Неизвестный ключ строки в TSV: ${lineId}.`
        : 'Не указан ключ строки в TSV.';
      if (!focusLineId) focusLineId = '';
      continue;
    }
    if (seen.has(lineId)) {
      rowErrors[lineId] = 'Повторяющаяся строка в TSV';
      if (!focusLineId) focusLineId = lineId;
      continue;
    }
    seen.add(lineId);
    if (cols.length < 3) {
      rowErrors[lineId] = 'Ожидаются 3 колонки TSV: строка, склад, товар';
      if (!focusLineId) focusLineId = lineId;
      continue;
    }
    const warehouseId = (cols[1] ?? '').trim();
    const itemVariantId = (cols[2] ?? '').trim();
    if (!warehouseId) {
      rowErrors[lineId] = 'Не указан склад';
      if (!focusLineId) focusLineId = lineId;
      continue;
    }
    if (!itemVariantId) {
      rowErrors[lineId] = 'Не указан товар';
      if (!focusLineId) focusLineId = lineId;
      continue;
    }
    updates[lineId] = {scopeKind: 'STOCK_SKU', warehouseId, itemVariantId};
  }

  const errorKeys = Object.keys(rowErrors);
  if (errorKeys.length > 0 || globalError) {
    const firstKey = focusLineId || errorKeys[0] || '';
    const message = errorKeys.length > 0
      ? `Ошибка TSV в строке ${firstKey}: ${rowErrors[firstKey]}. Предыдущие значения сохранены.`
      : `${globalError} Предыдущие значения сохранены.`;
    return {ok: false, message, rowErrors, focusLineId: firstKey};
  }

  const updatedLineIds = Object.keys(updates);
  if (updatedLineIds.length === 0) {
    return {
      ok: false,
      message: 'Вставьте строки TSV в формате lineId\\twarehouseId\\titemVariantId.',
      rowErrors: {},
      focusLineId: '',
    };
  }
  return {ok: true, updates, updatedLineIds};
}
