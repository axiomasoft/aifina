/**
 * Safe support code preview/copy and idempotent attempt outcome lookup (`L82b` / `Z247`).
 *
 * Strictly obeys `packs/ru/screen_help_offline.json` `supportRequest`:
 * - `previewBeforeCopy: true`, `autoSend: false`.
 * - Emits strictly `code`, `phase`, `version`, and `errorClass`.
 * - Never includes `queryText`, `requisites`, `amounts`, `documents`, `names`,
 *   `correspondence`, `tokens`, or `parameterizedUrls`.
 * - Status lookup (`Узнать результат`) is strictly read-only and never re-posts.
 */
import { OFFLINE_HELP_CONTACT } from './offlineHelpCatalog';

export const SUPPORT_ALLOWED_FIELDS = ['code', 'phase', 'version', 'errorClass'] as const;
export const SUPPORT_CONTACT_FALLBACK = OFFLINE_HELP_CONTACT.label;
const SAFE_TOKEN_RE = /^[A-Za-z0-9._:-]{1,96}$/;

export type AttemptOutcomeStatus =
  | 'not_sent'
  | 'pending'
  | 'rejected'
  | 'committed'
  | 'unavailable';

export type SupportReportDraft = {
  readonly code: string;
  readonly phase: string;
  readonly version: string;
  readonly errorClass: string;
};

export type AttemptOutcomeRecord = {
  readonly orgId: string;
  readonly actorId: string;
  readonly attemptKey: string;
  readonly status: AttemptOutcomeStatus;
  readonly receiptId?: string;
  readonly postingGroupId?: string;
  readonly amountMinor?: string;
  readonly currency?: string;
  readonly reason?: string;
};

export type AttemptOutcomeLookupFn = (params: {
  readonly orgId: string;
  readonly actorId: string;
  readonly attemptKey: string;
  readonly signal: AbortSignal;
}) => Promise<AttemptOutcomeRecord>;

function sanitizeToken(raw: string | undefined, fallback: string): string {
  const trimmed = (raw ?? '').trim();
  return SAFE_TOKEN_RE.test(trimmed) ? trimmed : fallback;
}

/**
 * Builds a strictly sanitized support report containing ONLY the four allowed fields:
 * `code`, `phase`, `version`, `errorClass`.
 */
export function buildSanitizedSupportReport(input: {
  readonly code?: string;
  readonly phase?: string;
  readonly version?: string;
  readonly errorClass?: string;
}): SupportReportDraft {
  return {
    code: sanitizeToken(input.code, 'unavailable'),
    phase: sanitizeToken(input.phase, 'unknown'),
    version: sanitizeToken(input.version, 'unknown'),
    errorClass: sanitizeToken(input.errorClass, 'unknown'),
  };
}

/** Canonical preview and clipboard payload containing strictly allowed fields. */
export function formatSupportClipboardText(draft: SupportReportDraft): string {
  return [
    `code=${draft.code}`,
    `phase=${draft.phase}`,
    `version=${draft.version}`,
    `errorClass=${draft.errorClass}`,
  ].join('\n');
}

export class SupportCodeRecoveryController {
  private epoch = 0;
  private activeAbort: AbortController | null = null;
  private activeOrgId = '';
  private activeActorId = '';

  draft: SupportReportDraft | null = null;
  outcome: AttemptOutcomeRecord | null = null;
  lastCopied = '';
  notice = '';
  checking = false;
  readonly autoSendCount = 0;
  revision = 0;

  private bump(): void {
    this.revision++;
  }

  bindContext(orgId: string, actorId: string): void {
    if (orgId !== this.activeOrgId || actorId !== this.activeActorId) {
      this.epoch++;
      this.activeAbort?.abort();
      this.activeAbort = null;
      this.activeOrgId = orgId;
      this.activeActorId = actorId;
      this.outcome = null;
      this.notice = '';
      this.checking = false;
      this.bump();
    }
  }

  prepareReport(input: {
    readonly code?: string;
    readonly phase?: string;
    readonly version?: string;
    readonly errorClass?: string;
  }): SupportReportDraft {
    this.draft = buildSanitizedSupportReport(input);
    this.notice = '';
    this.bump();
    return this.draft;
  }

  /** Copies strictly the previewed sanitized string. Never sends automatically. */
  async copyPreparedReport(
    writeClipboard: (text: string) => Promise<void>,
  ): Promise<boolean> {
    if (!this.draft) {
      this.notice = 'Сначала сформируйте предпросмотр кода обращения.';
      this.bump();
      return false;
    }
    const payload = formatSupportClipboardText(this.draft);
    try {
      await writeClipboard(payload);
      this.lastCopied = payload;
      this.notice = 'Код обращения скопирован. Автоматическая отправка не выполняется.';
      this.bump();
      return true;
    } catch {
      this.notice = `Не удалось скопировать. ${SUPPORT_CONTACT_FALLBACK}`;
      this.bump();
      return false;
    }
  }

  /**
   * Read-only lookup of a prior attempt outcome by its original idempotency key `k`.
   * Rejects cross-org / cross-actor responses and ignores late responses after scope change.
   */
  async lookupAttemptOutcome(
    params: {
      readonly orgId: string;
      readonly actorId: string;
      readonly attemptKey: string;
    },
    lookup: AttemptOutcomeLookupFn | null,
  ): Promise<AttemptOutcomeRecord | null> {
    if (!params.orgId || !params.actorId || !params.attemptKey) {
      this.outcome = {
        orgId: params.orgId,
        actorId: params.actorId,
        attemptKey: params.attemptKey,
        status: 'unavailable',
        reason: 'missing_context',
      };
      this.notice = `Статус попытки недоступен. ${SUPPORT_CONTACT_FALLBACK}`;
      this.bump();
      return this.outcome;
    }

    if (!lookup) {
      this.outcome = {
        orgId: params.orgId,
        actorId: params.actorId,
        attemptKey: params.attemptKey,
        status: 'unavailable',
        reason: 'lookup_unconfigured',
      };
      this.notice = `Источник статуса попытки не подключён. ${SUPPORT_CONTACT_FALLBACK}`;
      this.bump();
      return this.outcome;
    }

    this.bindContext(params.orgId, params.actorId);
    this.activeAbort?.abort();
    const ctrl = new AbortController();
    this.activeAbort = ctrl;
    const myEpoch = this.epoch;

    this.checking = true;
    this.notice = '';
    this.bump();

    try {
      const rec = await lookup({
        orgId: params.orgId,
        actorId: params.actorId,
        attemptKey: params.attemptKey,
        signal: ctrl.signal,
      });
      if (
        ctrl.signal.aborted ||
        myEpoch !== this.epoch ||
        params.orgId !== this.activeOrgId ||
        params.actorId !== this.activeActorId
      ) {
        return null;
      }
      if (rec.orgId !== params.orgId || rec.actorId !== params.actorId) {
        this.outcome = {
          orgId: params.orgId,
          actorId: params.actorId,
          attemptKey: params.attemptKey,
          status: 'unavailable',
          reason: 'scope_mismatch',
        };
        this.notice = `Ответ относится к другой области и скрыт. ${SUPPORT_CONTACT_FALLBACK}`;
        this.bump();
        return this.outcome;
      }
      this.outcome = rec;
      this.notice =
        rec.status === 'unavailable'
          ? `Статус недоступен. ${SUPPORT_CONTACT_FALLBACK}`
          : '';
      this.bump();
      return rec;
    } catch {
      if (ctrl.signal.aborted || myEpoch !== this.epoch) {
        return null;
      }
      this.outcome = {
        orgId: params.orgId,
        actorId: params.actorId,
        attemptKey: params.attemptKey,
        status: 'unavailable',
        reason: 'lookup_error',
      };
      this.notice = `Не удалось проверить статус попытки. ${SUPPORT_CONTACT_FALLBACK}`;
      this.bump();
      return this.outcome;
    } finally {
      if (this.activeAbort === ctrl) {
        this.activeAbort = null;
      }
      this.checking = false;
      this.bump();
    }
  }
}
