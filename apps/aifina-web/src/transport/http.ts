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

/** Keep the server code for display and the retry decision for callers, without copying diagnostic text. */
export class HttpProblem extends Error {
  private constructor(readonly status: number, readonly code: string, readonly retryable: boolean) {
    super(code || 'HTTP ' + status);
    this.name = 'HttpProblem';
  }

  static async from(response: Response): Promise<HttpProblem> {
    const data: unknown = await response.json().catch(() => null);
    if (data && typeof data === 'object' && 'code' in data && typeof data.code === 'string'
      && /^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$/.test(data.code)) {
      return new HttpProblem(response.status, data.code, 'retryable' in data && data.retryable === true);
    }
    return new HttpProblem(response.status, '', false);
  }
}
