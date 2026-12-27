// Type-safe client contract for `/api/v1/org/archive/exports/*` (`I36a`/`I36b`, Z92/Z94).
// Strictly separated from report export (`/api/v1/reports/export/*`).
// Zero `any`, zero `number` for monetary amounts (decimal minor-unit strings only).

export type ArchiveLastConfirmedOp = {
  readonly opId: string;
  readonly position: number;
};

export type ArchiveAuditEntry = {
  readonly exportId: string;
  readonly orgId: string;
  readonly actorId: string;
  readonly roleId: string;
  readonly action: string;
  readonly partIndex: number | null;
  readonly outcome: string;
  readonly reasonCode: string;
  readonly grantVersion: number;
  readonly atUtc: number;
  readonly bundleVersion: string;
  readonly lastConfirmedOp: ArchiveLastConfirmedOp;
};

export type ArchiveExportSummary = {
  readonly exportId: string;
  readonly orgId: string;
  readonly requiredCapability: string;
  readonly bundleVersion: string;
  readonly snapshotPosition: number;
  readonly manifestBlake3Hex: string;
  readonly grantVersion: number;
  readonly grantedToActorId: string;
  readonly grantedToRoleId: string;
  readonly partCount: number;
  readonly expiresAtUtc: number;
  readonly postTerminationAuthRef: string | null;
  readonly lastConfirmedOp: ArchiveLastConfirmedOp;
  readonly closed: boolean;
  readonly grantActive: boolean;
  readonly serviceTerminated: boolean;
  readonly salesActivated: boolean;
  readonly writeAccessEnabled: boolean;
  // Optional summary metadata from verified manifest inventory (strings for money).
  readonly archiveSizeBytes?: number | undefined;
  readonly createdAtUtc?: number | undefined;
  readonly completeness?: 'complete' | 'incomplete' | undefined;
  readonly retrievalMode?: string | undefined;
  readonly documentCount?: number | undefined;
  readonly artifactCount?: number | undefined;
  readonly pendingQueueCount?: number | undefined;
  readonly controlTotalMinor?: string | undefined;
  readonly currency?: string | undefined;
};

export type ArchiveExportHistory = {
  readonly exportId: string;
  readonly orgId: string;
  readonly bundleVersion: string;
  readonly closed: boolean;
  readonly events: readonly ArchiveAuditEntry[];
  readonly salesActivated: boolean;
};

export type ArchiveProblem = {
  readonly status: number;
  readonly code: string;
  readonly detail: string;
  readonly retryAction?: string | undefined;
  readonly salesActivated?: boolean | undefined;
  readonly bundleVersion?: string | undefined;
  readonly lastConfirmedOp?: ArchiveLastConfirmedOp | null | undefined;
};

export class OrgArchiveHttpError extends Error {
  readonly problem: ArchiveProblem;

  constructor(problem: ArchiveProblem) {
    super(problem.detail);
    this.name = 'OrgArchiveHttpError';
    this.problem = problem;
  }
}

export type CreateArchiveExportInput = {
  readonly idempotencyKey: string;
  readonly snapshotPosition: number;
  readonly ttlSecs?: number | undefined;
  readonly postTerminationAuthRef?: string | undefined;
};

export type OrgArchiveTransport = {
  createExport(
    orgId: string,
    input: CreateArchiveExportInput,
    signal: AbortSignal,
  ): Promise<ArchiveExportSummary>;
  getStatus(
    orgId: string,
    exportId: string,
    signal: AbortSignal,
  ): Promise<ArchiveExportSummary>;
  downloadPart(
    orgId: string,
    exportId: string,
    partIndex: number,
    signal: AbortSignal,
  ): Promise<{
    readonly bytes: Uint8Array;
    readonly bundleVersion: string;
    readonly grantVersion: string;
    readonly salesActivated: boolean;
  }>;
  reauthorize(
    orgId: string,
    exportId: string,
    input: {
      readonly grantedToActorId: string;
      readonly grantedToRoleId: string;
      readonly postTerminationAuthRef?: string | undefined;
    },
    signal: AbortSignal,
  ): Promise<ArchiveExportSummary>;
  closeExport(
    orgId: string,
    exportId: string,
    signal: AbortSignal,
  ): Promise<ArchiveExportSummary>;
  getHistory(
    orgId: string,
    exportId: string,
    signal: AbortSignal,
  ): Promise<ArchiveExportHistory>;
};

export type SavedArchiveTaskRef = {
  readonly exportId: string;
  readonly idempotencyKey: string;
  readonly postTerminationAuthRef: string;
};

const STORAGE_PREFIX = 'aifina.org_archive.task.v1:';
const SAFE_ID_RE = /^[A-Za-z0-9._:-]{1,128}$/;

export function readSavedArchiveTask(orgId: string): SavedArchiveTaskRef | null {
  if (!orgId || typeof window === 'undefined') return null;
  try {
    const raw = window.sessionStorage.getItem(`${STORAGE_PREFIX}${orgId}`);
    if (!raw) return null;
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object') return null;
    const rec = parsed as Record<string, unknown>;
    const exportId = typeof rec['exportId'] === 'string' && SAFE_ID_RE.test(rec['exportId'])
      ? rec['exportId']
      : '';
    const idempotencyKey = typeof rec['idempotencyKey'] === 'string'
      ? rec['idempotencyKey'].slice(0, 128)
      : '';
    const postTerminationAuthRef = typeof rec['postTerminationAuthRef'] === 'string'
      ? rec['postTerminationAuthRef'].slice(0, 128)
      : '';
    if (!exportId && !postTerminationAuthRef) return null;
    return {exportId, idempotencyKey, postTerminationAuthRef};
  } catch {
    return null;
  }
}

export function writeSavedArchiveTask(orgId: string, value: SavedArchiveTaskRef | null): void {
  if (!orgId || typeof window === 'undefined') return;
  try {
    const key = `${STORAGE_PREFIX}${orgId}`;
    if (!value || (!value.exportId && !value.postTerminationAuthRef)) {
      window.sessionStorage.removeItem(key);
      return;
    }
    window.sessionStorage.setItem(key, JSON.stringify({
      exportId: value.exportId,
      idempotencyKey: value.idempotencyKey,
      postTerminationAuthRef: value.postTerminationAuthRef,
    }));
  } catch {
    // Ignore storage quota errors cleanly.
  }
}

async function parseProblem(resp: Response): Promise<ArchiveProblem> {
  try {
    const data: unknown = await resp.json();
    if (data && typeof data === 'object') {
      const rec = data as Record<string, unknown>;
      const rawOp = rec['lastConfirmedOp'];
      let lastConfirmedOp: ArchiveLastConfirmedOp | null = null;
      if (rawOp && typeof rawOp === 'object') {
        const opRec = rawOp as Record<string, unknown>;
        if (typeof opRec['opId'] === 'string' && typeof opRec['position'] === 'number') {
          lastConfirmedOp = {opId: opRec['opId'], position: opRec['position']};
        }
      }
      return {
        status: resp.status,
        code: typeof rec['code'] === 'string' ? rec['code'] : `http.${resp.status}`,
        detail: typeof rec['detail'] === 'string' ? rec['detail'] : 'Запрос к архиву отклонён.',
        retryAction: typeof rec['retryAction'] === 'string' ? rec['retryAction'] : undefined,
        salesActivated: typeof rec['salesActivated'] === 'boolean' ? rec['salesActivated'] : false,
        bundleVersion: typeof rec['bundleVersion'] === 'string' ? rec['bundleVersion'] : undefined,
        lastConfirmedOp,
      };
    }
  } catch {
    // Fallback below.
  }
  return {
    status: resp.status,
    code: `http.${resp.status}`,
    detail: 'Служба архива недоступна.',
    retryAction: 'reverify_access',
    salesActivated: false,
  };
}

let idempFallbackSeq = 0;

/** Builds an `Idempotency-Key` matching `aifina-api` Barrier 6 (`16..=128` printable ASCII, no whitespace). */
export function makeArchiveIdempotencyKey(prefix = 'org-archive'): string {
  const safePrefix = prefix.replace(/[^A-Za-z0-9._:-]/g, '-').slice(0, 48) || 'org-archive';
  const rawSuffix =
    typeof globalThis.crypto !== 'undefined' && typeof globalThis.crypto.randomUUID === 'function'
      ? globalThis.crypto.randomUUID()
      : `${Date.now().toString(36)}-${(++idempFallbackSeq).toString(36)}`;
  const key = `${safePrefix}-${rawSuffix}`.slice(0, 128);
  return key.length >= 16 ? key : key.padEnd(16, '0');
}

export type HttpOrgArchiveTransportOptions = {
  readonly baseUrl?: string | undefined;
  readonly fetchImpl?: typeof fetch | undefined;
};

/** Default HTTP adapter wired to exact `I36a` backend routes (`/api/v1/org/archive/exports/*`). */
export function createHttpOrgArchiveTransport(
  options: HttpOrgArchiveTransportOptions = {},
): OrgArchiveTransport {
  const base = options.baseUrl ?? '/api/v1/org/archive/exports';
  const doFetch: typeof fetch = (input, init) => (options.fetchImpl ?? globalThis.fetch)(input, init);
  return {
    async createExport(_orgId, input, signal) {
      const idempotencyKey =
        input.idempotencyKey.length >= 16
          ? input.idempotencyKey.slice(0, 128)
          : makeArchiveIdempotencyKey(`org-archive-${input.idempotencyKey}`);
      const resp = await doFetch(base, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          'Idempotency-Key': idempotencyKey,
        },
        body: JSON.stringify({
          idempotencyKey,
          snapshotPosition: input.snapshotPosition,
          ...(input.ttlSecs !== undefined ? {ttlSecs: input.ttlSecs} : {}),
          ...(input.postTerminationAuthRef ? {postTerminationAuthRef: input.postTerminationAuthRef} : {}),
        }),
        signal,
      });
      if (!resp.ok) throw new OrgArchiveHttpError(await parseProblem(resp));
      return (await resp.json()) as ArchiveExportSummary;
    },
    async getStatus(_orgId, exportId, signal) {
      const resp = await doFetch(`${base}/${encodeURIComponent(exportId)}`, {signal});
      if (!resp.ok) throw new OrgArchiveHttpError(await parseProblem(resp));
      return (await resp.json()) as ArchiveExportSummary;
    },
    async downloadPart(_orgId, exportId, partIndex, signal) {
      const resp = await doFetch(`${base}/${encodeURIComponent(exportId)}/parts/${partIndex}`, {signal});
      if (!resp.ok) throw new OrgArchiveHttpError(await parseProblem(resp));
      const buf = new Uint8Array(await resp.arrayBuffer());
      return {
        bytes: buf,
        bundleVersion: resp.headers.get('x-aifina-archive-version') ?? '',
        grantVersion: resp.headers.get('x-aifina-archive-grant-version') ?? '',
        salesActivated: resp.headers.get('x-aifina-archive-sales-activated') === 'true',
      };
    },
    async reauthorize(_orgId, exportId, input, signal) {
      const resp = await doFetch(`${base}/${encodeURIComponent(exportId)}/reauthorize`, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          'Idempotency-Key': makeArchiveIdempotencyKey('org-archive-reauth'),
        },
        body: JSON.stringify(input),
        signal,
      });
      if (!resp.ok) throw new OrgArchiveHttpError(await parseProblem(resp));
      return (await resp.json()) as ArchiveExportSummary;
    },
    async closeExport(_orgId, exportId, signal) {
      const resp = await doFetch(`${base}/${encodeURIComponent(exportId)}/close`, {
        method: 'POST',
        headers: {
          'Idempotency-Key': makeArchiveIdempotencyKey('org-archive-close'),
        },
        signal,
      });
      if (!resp.ok) throw new OrgArchiveHttpError(await parseProblem(resp));
      return (await resp.json()) as ArchiveExportSummary;
    },
    async getHistory(_orgId, exportId, signal) {
      const resp = await doFetch(`${base}/${encodeURIComponent(exportId)}/history`, {signal});
      if (!resp.ok) throw new OrgArchiveHttpError(await parseProblem(resp));
      return (await resp.json()) as ArchiveExportHistory;
    },
  };
}

/** Shared default HTTP transport wired into `OrgArchivePanel` when no override prop is injected. */
export const httpOrgArchiveTransport: OrgArchiveTransport = createHttpOrgArchiveTransport();

export function formatMinorRub(minor: string, currency = 'RUB'): string {
  const neg = minor.startsWith('-');
  const digits = neg ? minor.slice(1) : minor;
  if (!/^\d+$/.test(digits)) return `${minor} ${currency}`;
  const padded = digits.padStart(3, '0');
  const whole = padded.slice(0, -2);
  const frac = padded.slice(-2);
  return `${neg ? '-' : ''}${whole}.${frac} ${currency}`;
}
