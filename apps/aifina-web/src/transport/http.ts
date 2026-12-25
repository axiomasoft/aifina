// Shared fetch wrapper: every request gets a deadline, and a caller's AbortSignal still wins.
// Without one a stalled connection keeps the UI busy (persona switch, grid page, post) forever.

export const DEFAULT_REQUEST_TIMEOUT_MS = 30_000;

export async function fetchWithTimeout(
  input: string,
  init: RequestInit = {},
  timeoutMs: number = DEFAULT_REQUEST_TIMEOUT_MS,
): Promise<Response> {
  const deadline = AbortSignal.timeout(timeoutMs);
  const signal = init.signal ? AbortSignal.any([init.signal, deadline]) : deadline;
  const response = await fetch(input, { ...init, signal });
  if (!response.ok) {
    const problem = await HttpProblem.from(response);
    signal.throwIfAborted();
    throw problem;
  }
  return response;
}

const SAFE_REQUEST_ID = /^[A-Za-z0-9_.:-]{1,64}$/;

export function isJsonContentType(contentType: string | null): boolean {
  if (!contentType) return false;
  const mediaType = contentType.split(';', 1)[0]?.trim().toLowerCase() ?? '';
  return mediaType === 'application/json'
    || mediaType === 'text/json'
    || (mediaType.startsWith('application/') && mediaType.endsWith('+json'));
}

export function readRequestId(response: Response, payload?: unknown): string {
  const headerId = response.headers.get('x-request-id') ?? response.headers.get('x-correlation-id');
  if (headerId && SAFE_REQUEST_ID.test(headerId)) return headerId;
  if (payload && typeof payload === 'object' && 'correlationId' in payload
    && typeof payload.correlationId === 'string' && SAFE_REQUEST_ID.test(payload.correlationId)) {
    return payload.correlationId;
  }
  return '';
}

export interface ProblemViolation {
  readonly field: string;
  readonly code: string;
  readonly message: string;
}

function parseViolations(data: unknown): readonly ProblemViolation[] {
  if (!data || typeof data !== 'object' || !('violations' in data)) return [];
  const raw = (data as Record<string, unknown>)['violations'];
  if (!Array.isArray(raw)) return [];
  const out: ProblemViolation[] = [];
  for (const item of raw) {
    if (out.length >= 50) break;
    if (!item || typeof item !== 'object') continue;
    const row = item as Record<string, unknown>;
    const field = typeof row['field'] === 'string' ? row['field'] : '';
    const code = typeof row['code'] === 'string' ? row['code'] : '';
    const message = typeof row['message'] === 'string' ? row['message'] : '';
    if (!code && !message) continue;
    out.push({ field, code, message });
  }
  return out;
}

/** Keep the server code for display and the retry decision for callers, without copying diagnostic text. */
export class HttpProblem extends Error {
  private constructor(
    readonly status: number,
    readonly code: string,
    readonly retryable: boolean,
    readonly requestId: string = '',
    readonly violations: readonly ProblemViolation[] = [],
    readonly reason: string = '',
  ) {
    super(code || 'HTTP ' + status);
    this.name = 'HttpProblem';
  }

  static unexpectedContentType(status: number, requestId = ''): HttpProblem {
    return new HttpProblem(status, 'aifina.transport.unexpected_content_type', true, requestId);
  }

  static async from(response: Response): Promise<HttpProblem> {
    const data: unknown = await response.json().catch(() => null);
    const requestId = readRequestId(response, data);
    const violations = parseViolations(data);
    const rawDetail = data && typeof data === 'object' && 'detail' in data && typeof data.detail === 'string'
      ? data.detail.trim()
      : '';
    const reason = rawDetail === 'ORIGIN_MISMATCH' || rawDetail === 'CSRF_REJECTED' ? rawDetail : '';
    if (data && typeof data === 'object' && 'code' in data && typeof data.code === 'string'
      && /^(?:(?:aifina|axioma)\.[a-z0-9_.-]{1,96}|[A-Z][A-Z0-9_]{2,63})$/.test(data.code)) {
      return new HttpProblem(
        response.status,
        data.code,
        'retryable' in data && data.retryable === true,
        requestId,
        violations,
        reason,
      );
    }
    return new HttpProblem(response.status, '', false, requestId, violations, reason);
  }
}
