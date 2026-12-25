// Dependency-free pre-Vue boot guard: catches missing JS/CSS/dictionary/chunk failures
// before or after mount under strict CSP (no inline scripts or styles).

export type BootFailureKind = 'chunk' | 'script' | 'style' | 'dictionary' | 'runtime';

export interface BootErrorState {
  readonly kind: BootFailureKind;
  readonly referenceId: string;
  readonly targetPath: string;
  readonly retries: number;
}

export interface BootGuardOptions {
  readonly targetWindow?: Window;
  readonly targetDocument?: Document;
  readonly rootId?: string;
  readonly reload?: (targetUrl: string) => void;
  readonly watchdogMs?: number;
}

const TARGET_STORAGE_KEY = 'aifina:boot-target';
const RETRY_STORAGE_KEY = 'aifina:boot-retries';
const FALLBACK_ATTR = 'data-af-boot-fallback';
const MOUNTED_ATTR = 'data-af-mounted';
const MAX_RECOMMENDED_RETRIES = 2;

const KIND_MESSAGES: Record<BootFailureKind, string> = {
  chunk: 'Не удалось загрузить модуль интерфейса. Возможно, выполняется обновление приложения.',
  script: 'Не удалось загрузить исполняемый файл интерфейса.',
  style: 'Не удалось загрузить стили оформления интерфейса.',
  dictionary: 'Не удалось загрузить словарь интерфейса.',
  runtime: 'Не удалось запустить интерфейс приложения.',
};

export function makeBootReferenceId(): string {
  const ts = Date.now().toString(36);
  const bytes = new Uint8Array(4);
  if (typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function') {
    crypto.getRandomValues(bytes);
  }
  const hex = Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('');
  return `boot_${ts}_${hex}`;
}

export function isAppMounted(doc: Document = document, rootId = 'root'): boolean {
  return doc.getElementById(rootId)?.getAttribute(MOUNTED_ATTR) === '1';
}

export function markAppMounted(doc: Document = document, rootId = 'root'): void {
  const root = doc.getElementById(rootId);
  if (root) {
    root.setAttribute(MOUNTED_ATTR, '1');
  }
  try {
    doc.defaultView?.sessionStorage.removeItem(RETRY_STORAGE_KEY);
    doc.defaultView?.sessionStorage.removeItem(TARGET_STORAGE_KEY);
  } catch {
    // Storage may be unavailable in strict privacy modes.
  }
  doc.querySelector(`[${FALLBACK_ATTR}="pre-mount"]`)?.remove();
  doc.defaultView?.dispatchEvent(new Event('aifina:app-mounted'));
}

const AUTH_PARAM_KEYS = new Set([
  'code',
  'bearer',
  'token',
  'access_token',
  'id_token',
  'refresh_token',
  'state',
  'session_state',
  'assertion',
  'auth',
  'otp',
  'secret',
  'password',
  'csrf',
]);

function isCallbackPath(pathname: string): boolean {
  return pathname === '/auth/callback' || pathname.startsWith('/auth/callback/');
}

function hashContainsAuthParam(hash: string): boolean {
  const body = hash.startsWith('#') ? hash.slice(1) : hash;
  if (!body || !body.includes('=')) return false;
  const params = new URLSearchParams(body);
  for (const key of params.keys()) {
    if (AUTH_PARAM_KEYS.has(key.toLowerCase())) return true;
  }
  return false;
}

export function sanitizeBootTarget(raw: string, allowCallback = true): string {
  if (!raw || !raw.startsWith('/') || raw.startsWith('//') || /[\u0000-\u001f\u007f\\]/.test(raw)) {
    return '/';
  }
  let parsed: URL;
  try {
    parsed = new URL(raw, 'https://local.invalid');
  } catch {
    return '/';
  }
  if (parsed.origin !== 'https://local.invalid') return '/';

  if (isCallbackPath(parsed.pathname)) {
    if (!allowCallback) return '/';
    const rawNext = parsed.searchParams.get('next') ?? parsed.searchParams.get('returnTo') ?? '';
    const safeNext = rawNext ? sanitizeBootTarget(rawNext, false) : '/';
    return safeNext !== '/'
      ? `${parsed.pathname}?next=${encodeURIComponent(safeNext)}`
      : parsed.pathname;
  }

  for (const key of [...parsed.searchParams.keys()]) {
    if (AUTH_PARAM_KEYS.has(key.toLowerCase())) {
      parsed.searchParams.delete(key);
    }
  }
  const safeHash = hashContainsAuthParam(parsed.hash) ? '' : parsed.hash;
  return `${parsed.pathname}${parsed.search}${safeHash}`;
}

function readSafeTarget(win: Window): string {
  const current = `${win.location.pathname}${win.location.search}${win.location.hash}`;
  return sanitizeBootTarget(current, true);
}

function readRetries(win: Window, targetPath: string): number {
  try {
    const savedTarget = win.sessionStorage.getItem(TARGET_STORAGE_KEY);
    if (savedTarget !== targetPath) return 0;
    const raw = win.sessionStorage.getItem(RETRY_STORAGE_KEY);
    const parsed = raw ? Number.parseInt(raw, 10) : 0;
    return Number.isFinite(parsed) && parsed > 0 ? parsed : 0;
  } catch {
    return 0;
  }
}

function recordRetry(win: Window, targetPath: string, retries: number): void {
  try {
    win.sessionStorage.setItem(TARGET_STORAGE_KEY, targetPath);
    win.sessionStorage.setItem(RETRY_STORAGE_KEY, String(retries));
  } catch {
    // Ignore storage quota / privacy mode failures.
  }
}

function classifyResourceError(target: EventTarget | null): BootFailureKind | null {
  if (!target || typeof target !== 'object' || !('tagName' in target)) {
    return null;
  }
  const tag = String((target as { tagName: unknown }).tagName).toUpperCase();
  if (tag === 'SCRIPT') return 'script';
  if (tag === 'LINK') {
    const el = target as { getAttribute?: (name: string) => string | null };
    const rel = (el.getAttribute?.('rel') ?? '').toLowerCase();
    const href = (el.getAttribute?.('href') ?? '').toLowerCase();
    if (rel.includes('stylesheet')) return 'style';
    if (href.endsWith('.json') || href.includes('dict') || href.includes('locale')) return 'dictionary';
    if (rel.includes('modulepreload') || href.endsWith('.js')) return 'chunk';
    return 'style';
  }
  return null;
}

function buildFallbackElement(
  doc: Document,
  state: BootErrorState,
  mounted: boolean,
  onRetry: () => void,
): HTMLElement {
  const container = doc.createElement('section');
  container.setAttribute('role', 'alert');
  container.setAttribute('aria-live', 'assertive');
  container.setAttribute(FALLBACK_ATTR, mounted ? 'post-mount' : 'pre-mount');
  container.setAttribute('data-af-boot-kind', state.kind);
  container.setAttribute('data-af-boot-ref', state.referenceId);

  const heading = doc.createElement('h1');
  heading.textContent = 'Не удалось загрузить ресурсы приложения';

  const description = doc.createElement('p');
  description.textContent = KIND_MESSAGES[state.kind];

  const hint = doc.createElement('p');
  hint.textContent = state.retries >= MAX_RECOMMENDED_RETRIES
    ? 'Повторная загрузка не помогла. Передайте код обращения в поддержку: возможно, клиент и сервер используют несовместимые версии файлов.'
    : 'Текущий адрес страницы сохранён. Нажмите «Повторить загрузку», чтобы попробовать снова.';

  const code = doc.createElement('p');
  code.textContent = `Код обращения: ${state.referenceId}`;

  const retryButton = doc.createElement('button');
  retryButton.type = 'button';
  retryButton.textContent = 'Повторить загрузку';
  retryButton.addEventListener('click', onRetry);

  container.append(heading, description, hint, code, retryButton);
  if (mounted) {
    const closeButton = doc.createElement('button');
    closeButton.type = 'button';
    closeButton.textContent = 'Скрыть';
    closeButton.addEventListener('click', () => container.remove());
    container.append(closeButton);
  }
  return container;
}

export function installBootGuard(options: BootGuardOptions = {}): () => void {
  const win = options.targetWindow ?? window;
  const doc = options.targetDocument ?? document;
  const rootId = options.rootId ?? 'root';
  const reload = options.reload ?? (url => win.location.assign(url));
  const watchdogMs = options.watchdogMs ?? 15_000;

  let activeError: BootErrorState | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const renderError = (kind: BootFailureKind) => {
    const mounted = isAppMounted(doc, rootId);
    const targetPath = readSafeTarget(win);
    const retries = readRetries(win, targetPath);
    if (activeError && !mounted) {
      return;
    }
    const state: BootErrorState = {
      kind,
      referenceId: makeBootReferenceId(),
      targetPath,
      retries,
    };
    activeError = state;

    const existing = doc.querySelector(`[${FALLBACK_ATTR}]`);
    existing?.remove();

    const panel = buildFallbackElement(doc, state, mounted, () => {
      const nextRetries = retries + 1;
      recordRetry(win, targetPath, nextRetries);
      reload(targetPath);
    });

    const root = doc.getElementById(rootId);
    if (!mounted && root) {
      root.replaceChildren(panel);
    } else {
      doc.body.prepend(panel);
    }
    panel.querySelector('button')?.focus();
  };

  const onError = (event: Event) => {
    const kind = classifyResourceError(event.target);
    if (kind) {
      if (!isAppMounted(doc, rootId) || kind === 'chunk' || kind === 'dictionary') {
        renderError(kind);
      }
      return;
    }
    if (!isAppMounted(doc, rootId)) {
      renderError('runtime');
    }
  };

  const onPreloadError = (event: Event) => {
    event.preventDefault();
    renderError('chunk');
  };

  const onRejection = (event: PromiseRejectionEvent) => {
    if (isAppMounted(doc, rootId)) return;
    const reason = event.reason;
    const message = reason instanceof Error ? reason.message : String(reason ?? '');
    const kind: BootFailureKind = /dict|locale|i18n/i.test(message)
      ? 'dictionary'
      : /dynamically imported module|loading chunk|preload|failed to fetch/i.test(message)
        ? 'chunk'
        : 'runtime';
    renderError(kind);
  };

  const onMounted = () => {
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
    try {
      win.sessionStorage.removeItem(RETRY_STORAGE_KEY);
      win.sessionStorage.removeItem(TARGET_STORAGE_KEY);
    } catch {
      // Storage may be unavailable in strict privacy modes.
    }
    doc.querySelector(`[${FALLBACK_ATTR}="pre-mount"]`)?.remove();
  };

  win.addEventListener('error', onError, true);
  win.addEventListener('vite:preloadError', onPreloadError);
  win.addEventListener('unhandledrejection', onRejection);
  win.addEventListener('aifina:app-mounted', onMounted);

  if (watchdogMs > 0 && !isAppMounted(doc, rootId)) {
    timer = setTimeout(() => {
      if (!isAppMounted(doc, rootId)) {
        renderError('script');
      }
    }, watchdogMs);
  }

  return () => {
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
    win.removeEventListener('error', onError, true);
    win.removeEventListener('vite:preloadError', onPreloadError);
    win.removeEventListener('unhandledrejection', onRejection);
    win.removeEventListener('aifina:app-mounted', onMounted);
  };
}

if (typeof window !== 'undefined' && typeof document !== 'undefined' && !import.meta.env.VITEST) {
  installBootGuard();
}
