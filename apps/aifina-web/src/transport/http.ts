// Shared fetch wrapper: every request gets a deadline, and a caller's AbortSignal still wins.
// Without one a stalled connection keeps the UI busy (persona switch, grid page, post) forever.

export const DEFAULT_REQUEST_TIMEOUT_MS = 30_000;

export function fetchWithTimeout(
  input: string,
  init: RequestInit = {},
  timeoutMs: number = DEFAULT_REQUEST_TIMEOUT_MS,
): Promise<Response> {
  const deadline = AbortSignal.timeout(timeoutMs);
  const signal = init.signal ? AbortSignal.any([init.signal, deadline]) : deadline;
  return fetch(input, { ...init, signal });
}
