import {PersonaProblem, type Draft, type DraftLine, type Resource} from '../shell/personaTransport';

export interface AttentionLine {
  readonly lineNo: number;
  readonly lineId: string;
  readonly reason: string;
}

export interface UnsavedReceiptLine {
  readonly id: string;
  readonly lineNo: number;
  readonly description: string;
  readonly amountText: string;
}

export interface UnsavedReceiptDraft {
  readonly number: string;
  readonly date: string;
  readonly counterparty: string;
  readonly counterpartyId?: string;
  readonly sumText: string;
  readonly note: string;
  readonly lines: readonly UnsavedReceiptLine[];
  readonly resources: Record<string, Resource>;
}

export function createEmptyReceiptDraft(date = ''): UnsavedReceiptDraft {
  return {
    number: '',
    date,
    counterparty: '',
    counterpartyId: '',
    sumText: '',
    note: '',
    lines: [
      {id: 'line_1', lineNo: 1, description: '', amountText: ''},
      {id: 'line_2', lineNo: 2, description: '', amountText: ''},
    ],
    resources: {},
  };
}

export function hasUnsavedContent(draft: UnsavedReceiptDraft): boolean {
  return Boolean(
    draft.number.trim()
    || draft.date.trim()
    || draft.counterparty.trim()
    || draft.counterpartyId?.trim()
    || draft.sumText.trim()
    || draft.note.trim()
    || draft.lines.some(l => l.description.trim() || l.amountText.trim())
    || Object.keys(draft.resources).length > 0,
  );
}

export type ReadErrorKind = 'auth' | 'network' | 'delayed' | 'server' | 'schema' | 'other';

export type QueueState =
  | 'error'
  | 'loading'
  | 'filtered-empty'
  | 'pending-attempt'
  | 'unconfirmed'
  | 'zero-turnover'
  | 'empty'
  | 'populated';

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

export function isSchemaProblem(e: unknown): boolean {
  return e instanceof Error && (
    e.message === 'UNSUPPORTED_UI_SCHEMA_VERSION'
    || e.message === 'UNALLOWED_PARENT'
    || e.message.startsWith('UNALLOWED_CHILD:')
    || e.message.startsWith('DUPLICATE_NODE_ID:')
    || e.message.startsWith('AXF_MAX_CONTAINER_DEPTH_EXCEEDED:')
  );
}

export function isAccessOrSchemaError(e: unknown): boolean {
  if (isAuthProblem(e)) return true;
  if (e instanceof PersonaProblem && e.code === 'aifina.auth.org_mismatch') return true;
  if (isSchemaProblem(e)) return true;
  return false;
}

export function classifyReadError(e: unknown): ReadErrorKind {
  if (isAuthProblem(e)) return 'auth';
  if (isSchemaProblem(e)) return 'schema';
  if (e instanceof TypeError) return 'network';
  if (e instanceof PersonaProblem) {
    const code = e.code.toLowerCase();
    if (e.status === 408 || e.status === 504 || code.includes('timeout') || code.includes('delay')) {
      return 'delayed';
    }
    if (e.status === 0 || code.includes('network') || code.includes('offline')) {
      return 'network';
    }
    if (e.status === 429 || e.status >= 500 || e.retryable || code.includes('unavailable')) {
      return 'server';
    }
  }
  return 'other';
}

export function isTransientReadError(e: unknown): boolean {
  const kind = classifyReadError(e);
  return kind === 'network' || kind === 'delayed' || kind === 'server';
}

export function describeReadError(e: unknown): string {
  const kind = classifyReadError(e);
  if (e instanceof PersonaProblem) {
    const ref = e.requestId ? ` · Код обращения: ${e.requestId}` : '';
    if (e.status === 403) return `Недостаточно прав для чтения очереди (${e.code || 'HTTP 403'})${ref}. Запросите доступ без смены роли.`;
    if (e.status === 401) return `Сессия не подтверждена (${e.code || 'HTTP 401'})${ref}. Выполните вход заново.`;
    if (kind === 'delayed') {
      return `Задержка обмена: сервер не ответил вовремя (${e.code || `HTTP ${e.status}`})${ref}. Повторите чтение очереди.`;
    }
    if (kind === 'network') {
      return `Нет связи с сервером (${e.code || 'network'})${ref}. Не удалось загрузить очередь — повторите чтение.`;
    }
    if (kind === 'server') {
      return `Не удалось загрузить очередь (${e.code || `HTTP ${e.status}`})${ref}. Повторите попытку.`;
    }
    return `${e.message}${ref}`;
  }
  if (kind === 'network') return 'Нет связи с сервером. Не удалось загрузить очередь — повторите попытку.';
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

export function canCreateReceipt(
  pageCanCreate: boolean | undefined,
): boolean {
  return pageCanCreate === true;
}

export function countBlockingAttempts(
  attempts: Record<string, {readonly state: string}>,
): number {
  let count = 0;
  for (const a of Object.values(attempts)) {
    if (a.state === 'pending' || a.state === 'uncertain') count++;
  }
  return count;
}

export function isQueueEmptyConfirmed(
  meta: {
    readonly hasDraftsArray: boolean;
    readonly queueCount?: number | undefined;
    readonly queueEmptyConfirmed?: boolean | undefined;
    readonly queueComplete?: boolean | undefined;
    readonly queueNeedsRefresh?: boolean | undefined;
  },
  visibleQueueCount: number,
  blockingAttemptsCount: number,
  hasError: boolean,
  loading: boolean,
  hasFilter: boolean,
): boolean {
  if (hasError || loading || hasFilter || visibleQueueCount > 0 || blockingAttemptsCount > 0) return false;
  if (meta.queueNeedsRefresh === true) return false;
  if (meta.queueEmptyConfirmed === false) return false;
  if (meta.queueComplete === false) return false;
  if (!meta.hasDraftsArray) return false;
  if (typeof meta.queueCount === 'number' && meta.queueCount > 0) return false;
  return true;
}

export function resolveQueueState(args: {
  readonly hasError: boolean;
  readonly loading: boolean;
  readonly hasFilter: boolean;
  readonly filterPending?: boolean | undefined;
  readonly visibleQueueCount: number;
  readonly blockingAttemptsCount: number;
  readonly emptyConfirmed: boolean;
  readonly turnoverZero?: boolean | undefined;
  readonly filteredRowsCount: number;
}): QueueState {
  if (args.hasError) return 'error';
  if (args.loading || args.filterPending) return 'loading';
  if (args.hasFilter && args.filteredRowsCount === 0) return 'filtered-empty';
  if (args.visibleQueueCount > 0) return 'populated';
  if (args.blockingAttemptsCount > 0) return 'pending-attempt';
  if (args.emptyConfirmed) return args.turnoverZero === true ? 'zero-turnover' : 'empty';
  return 'unconfirmed';
}

export function formatQueueCompleteness(
  queueState: QueueState,
  meta: {
    readonly queueComplete?: boolean | undefined;
    readonly queueEmptyConfirmed?: boolean | undefined;
    readonly queueCount?: number | undefined;
    readonly loadedCount: number;
  },
): string {
  if (queueState === 'error') return 'Не подтверждена (ошибка чтения)';
  if (queueState === 'loading') return 'Загрузка';
  if (queueState === 'filtered-empty') return 'Отфильтровано (совпадений нет)';
  if (queueState === 'pending-attempt') return 'Ожидается сверка операции';
  if (queueState === 'unconfirmed') return 'Не подтверждена (неполный срез)';
  if (queueState === 'zero-turnover') return 'Полная (нулевой оборот)';
  if (queueState === 'empty') return 'Полная (документов нет)';
  if (meta.queueComplete === false) return 'Частичный срез';
  if (meta.queueComplete === true) return 'Полный список';
  if (typeof meta.queueCount === 'number' && meta.loadedCount >= meta.queueCount) return 'Полный список';
  if (meta.queueEmptyConfirmed === true) return 'Подтверждена';
  return 'Текущая страница';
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
