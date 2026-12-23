import {PersonaProblem, type Draft, type DraftLine} from '../shell/personaTransport';

export interface AttentionLine {
  readonly lineNo: number;
  readonly lineId: string;
  readonly reason: string;
}

export interface UnsavedReceiptDraft {
  readonly number: string;
  readonly date: string;
  readonly counterparty: string;
  readonly sumText: string;
  readonly note: string;
}

export function createEmptyReceiptDraft(date = ''): UnsavedReceiptDraft {
  return {number: '', date, counterparty: '', sumText: '', note: ''};
}

export function hasUnsavedContent(draft: UnsavedReceiptDraft): boolean {
  return Boolean(
    draft.number.trim()
    || draft.date.trim()
    || draft.counterparty.trim()
    || draft.sumText.trim()
    || draft.note.trim(),
  );
}

export function isAbortError(e: unknown): boolean {
  return (e instanceof DOMException && e.name === 'AbortError')
    || (e instanceof Error && e.name === 'AbortError');
}

export function isAuthProblem(e: unknown): boolean {
  return e instanceof PersonaProblem && (
    e.status === 401
    || e.status === 403
    || e.code.startsWith('aifina.auth.')
    || e.code.startsWith('axioma.auth.')
  );
}

export function isAccessOrSchemaError(e: unknown): boolean {
  if (isAuthProblem(e)) return true;
  if (e instanceof PersonaProblem && e.code === 'aifina.auth.org_mismatch') return true;
  if (e instanceof Error && e.message === 'UNSUPPORTED_UI_SCHEMA_VERSION') return true;
  return false;
}

export function isTransientReadError(e: unknown): boolean {
  if (e instanceof TypeError) return true;
  if (e instanceof PersonaProblem && !isAuthProblem(e)) {
    return e.retryable || e.status === 0 || e.status === 408 || e.status === 429 || e.status >= 500;
  }
  return false;
}

export function describeReadError(e: unknown): string {
  if (e instanceof PersonaProblem) {
    const ref = e.requestId ? ` · Код обращения: ${e.requestId}` : '';
    if (e.status === 403) return `Недостаточно прав для чтения очереди (${e.code || 'HTTP 403'})${ref}.`;
    if (e.status === 401) return `Сессия не подтверждена (${e.code || 'HTTP 401'})${ref}.`;
    if (e.status >= 500 || e.retryable) {
      return `Не удалось загрузить очередь (${e.code || `HTTP ${e.status}`})${ref}. Повторите попытку.`;
    }
    return `${e.message}${ref}`;
  }
  if (e instanceof TypeError) return 'Нет связи с сервером. Не удалось загрузить очередь — повторите попытку.';
  return String(e);
}

export function lineNumberOf(line: DraftLine, index: number): number {
  return typeof line.lineNo === 'number' && Number.isSafeInteger(line.lineNo) && line.lineNo > 0
    ? line.lineNo
    : index + 1;
}

export function getDraftAttentionLine(draft: Draft): AttentionLine | null {
  for (let i = 0; i < draft.lines.length; i++) {
    const line = draft.lines[i]!;
    if (line.issueReason) {
      return {lineNo: lineNumberOf(line, i), lineId: line.id, reason: line.issueReason};
    }
  }
  if (draft.attentionLineId) {
    const idx = draft.lines.findIndex(l => l.id === draft.attentionLineId);
    if (idx >= 0) {
      const line = draft.lines[idx]!;
      return {
        lineNo: lineNumberOf(line, idx),
        lineId: line.id,
        reason: draft.attentionReason || 'Требует проверки',
      };
    }
  }
  if (typeof draft.attentionLineIndex === 'number' && Number.isSafeInteger(draft.attentionLineIndex) && draft.attentionLineIndex > 0) {
    const idx = draft.lines.findIndex((l, i) => lineNumberOf(l, i) === draft.attentionLineIndex);
    const line = idx >= 0 ? draft.lines[idx] : undefined;
    return {
      lineNo: draft.attentionLineIndex,
      lineId: line?.id ?? '',
      reason: draft.attentionReason || 'Требует проверки',
    };
  }
  return null;
}

export function hasDraftAttention(draft: Draft): boolean {
  return draft.needsAttention === true
    || Boolean(draft.attentionReason)
    || getDraftAttentionLine(draft) !== null;
}

export function draftLabel(draft: Draft): string {
  const num = draft.number.trim() || draft.id;
  return draft.docKind ? `${draft.docKind} ${num}` : num;
}

export function formatAttentionSummary(draft: Draft): string {
  const line = getDraftAttentionLine(draft);
  if (line) return `Строка ${line.lineNo}: ${line.reason}`;
  if (draft.attentionReason) return draft.attentionReason;
  return draft.needsAttention ? 'Требует внимания' : '';
}

export function isQueueEmptyConfirmed(
  meta: {
    readonly hasDraftsArray: boolean;
    readonly queueCount?: number | undefined;
    readonly queueEmptyConfirmed?: boolean | undefined;
  },
  visibleQueueCount: number,
  attemptsCount: number,
  hasError: boolean,
  loading: boolean,
  hasFilter: boolean,
): boolean {
  if (hasError || loading || hasFilter || visibleQueueCount > 0 || attemptsCount > 0) return false;
  if (meta.queueEmptyConfirmed === false) return false;
  if (!meta.hasDraftsArray) return false;
  if (typeof meta.queueCount === 'number' && meta.queueCount > 0) return false;
  return true;
}

export function mergeDraftResources(server: Draft, local: Draft | undefined): Draft {
  if (!local || local.id !== server.id || local.orgId !== server.orgId) return server;
  const lineIds = new Set(server.lines.map(l => l.id));
  const preserved: Draft['resources'] = {...server.resources};
  for (const [lineId, res] of Object.entries(local.resources)) {
    if (lineIds.has(lineId)) preserved[lineId] = res;
  }
  return {...server, resources: preserved};
}
