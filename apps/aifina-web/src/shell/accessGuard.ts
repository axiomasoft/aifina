/**
 * Context-identity, expiry (now >= T), and opaque-receipt helpers for workspace revocation guards.
 * Strictly integer epoch seconds or ISO-8601 UTC timestamps; no floating-point time arithmetic.
 */

const INT_EPOCH_RE = /^\d{1,12}$/;
const ISO_UTC_RE = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,9})?Z$/;
const SAFE_REF_RE = /^[A-Za-z0-9._:-]{1,64}$/;
const MAX_TIMEOUT_MS = 2_147_483_647;

export type AssignmentMeta = {
  permissionsVersion?: string | number;
  validToSecs?: number | string;
  expiresAtSecs?: number | string;
  expiresAtEpochSecs?: number | string;
  expiresAt?: string | number;
  validUntil?: string | number;
  validTo?: string | number;
  serverTimeSecs?: number | string;
  serverNowSecs?: number | string;
  serverTime?: string | number;
  serverNow?: string | number;
  activeModuleId?: string;
  activeModuleVersion?: string;
  sliceVersion?: string;
  installId?: string;
};

export function parseEpochSecs(raw: unknown): number | null {
  if (typeof raw === 'number') {
    return Number.isSafeInteger(raw) && raw >= 0 ? raw : null;
  }
  if (typeof raw === 'string') {
    const trimmed = raw.trim();
    if (!trimmed) return null;
    if (INT_EPOCH_RE.test(trimmed)) {
      const parsed = Number(trimmed);
      return Number.isSafeInteger(parsed) && parsed >= 0 ? parsed : null;
    }
    if (ISO_UTC_RE.test(trimmed)) {
      const ms = Date.parse(trimmed);
      return Number.isFinite(ms) && ms >= 0 ? Math.trunc(ms / 1000) : null;
    }
  }
  return null;
}

function readFirstParsedEpoch(
  source: object | undefined,
  keys: readonly string[],
): number | null {
  if (!source) return null;
  const rec = source as Record<string, unknown>;
  for (const key of keys) {
    if (key in rec && rec[key] !== undefined && rec[key] !== null) {
      const parsed = parseEpochSecs(rec[key]);
      if (parsed !== null) return parsed;
    }
  }
  return null;
}

export const VALID_TO_KEYS = [
  'validToSecs',
  'expiresAtSecs',
  'expiresAtEpochSecs',
  'expiresAt',
  'validUntil',
  'validTo',
] as const;

export const SERVER_TIME_KEYS = [
  'serverTimeSecs',
  'serverNowSecs',
  'serverTime',
  'serverNow',
] as const;

export function readValidToSecs(source: object | undefined): number | null {
  return readFirstParsedEpoch(source, VALID_TO_KEYS);
}

export function readServerTimeSecs(source: object | undefined): number | null {
  return readFirstParsedEpoch(source, SERVER_TIME_KEYS);
}

export function readPermissionsVersion(source: object | undefined): string {
  if (!source) return '';
  const rec = source as Record<string, unknown>;
  const raw = rec['permissionsVersion'];
  if (typeof raw === 'string') return raw.trim();
  if (typeof raw === 'number' && Number.isSafeInteger(raw) && raw >= 0) return String(raw);
  return '';
}

export function pickEarliestValidToSecs(values: readonly (number | null)[]): number | null {
  let earliest: number | null = null;
  for (const v of values) {
    if (v === null) continue;
    if (earliest === null || v < earliest) earliest = v;
  }
  return earliest;
}

export function isExpiredAt(validToSecs: number | null, nowSecs: number): boolean {
  return validToSecs !== null && nowSecs >= validToSecs;
}

export function computeServerOffsetMs(serverTimeSecs: number | null, clientNowMs: number): number | null {
  if (serverTimeSecs === null) return null;
  return serverTimeSecs * 1000 - clientNowMs;
}

export function safeOpaqueRef(raw: string | undefined): string {
  const trimmed = (raw ?? '').trim();
  return SAFE_REF_RE.test(trimmed) ? trimmed : '';
}

export function clampTimeoutMs(delayMs: number): number {
  if (delayMs <= 0) return 0;
  return delayMs > MAX_TIMEOUT_MS ? MAX_TIMEOUT_MS : delayMs;
}

export function formatOpaqueReceiptSummary(act: {
  goal: string;
  status: string;
  attemptKey: string;
  receiptRef?: string;
  supportRef?: string;
}): string {
  const statusLabel =
    act.status === 'committed'
      ? 'Подтверждено'
      : act.status === 'rejected'
        ? 'Отклонено'
        : 'Проверяем результат';
  const parts = [`Операция · ${act.goal}`, statusLabel];
  const attempt = safeOpaqueRef(act.attemptKey);
  if (attempt) parts.push(attempt);
  const receipt = safeOpaqueRef(act.receiptRef);
  if (receipt) parts.push(receipt);
  const support = safeOpaqueRef(act.supportRef);
  if (support) parts.push(`Код обращения: ${support}`);
  return parts.join(' · ');
}
