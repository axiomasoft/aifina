export type ApprovalAction = 'approve' | 'edit_and_commit' | 'reject';

export type ApprovalAttemptStatus =
  | 'pending'
  | 'uncertain'
  | 'committed'
  | 'rejected'
  | 'auth_denied';

export interface ApprovalAttempt {
  readonly key: string;
  readonly orgId: string;
  readonly role: string;
  readonly requestState: string;
  readonly targetId: string;
  readonly action: ApprovalAction;
  readonly costAccount: string;
  readonly status: ApprovalAttemptStatus;
  readonly reason: string;
  readonly supportRef: string;
  readonly receiptRef: string;
}

export type ApprovalStatusCheckResult =
  | {
      readonly outcome: 'completed';
      readonly result?: 'approved' | 'rejected';
      readonly receiptRef?: string;
    }
  | {
      readonly outcome: 'pending' | 'unknown';
      readonly reason: string;
    }
  | {
      readonly outcome: 'not_applied';
      readonly reason: string;
    }
  | {
      readonly outcome: 'auth_denied';
      readonly reason: string;
      readonly supportRef?: string;
    };

const SAFE_REF_RE = /^[A-Za-z0-9._:-]{1,64}$/;

export function sanitizeApprovalRef(raw: unknown): string {
  if (typeof raw !== 'string') return '';
  const trimmed = raw.trim();
  return SAFE_REF_RE.test(trimmed) ? trimmed : '';
}

export function approvalAttemptKey(orgId: string, role: string, requestState: string): string {
  return `${orgId || 'default'}::${role || 'default'}::${requestState}`;
}

export function approvalRolePrefix(orgId: string, role: string): string {
  return `${orgId || 'default'}::${role || 'default'}::`;
}

export function isDefinitiveApprovalRejection(status: number): boolean {
  return status === 400 || status === 409 || status === 422;
}

export function isApprovalAuthFailure(status: number): boolean {
  return status === 401 || status === 403;
}

export function isApprovalLocked(attempt: ApprovalAttempt | undefined): boolean {
  if (!attempt) return false;
  return (
    attempt.status === 'pending'
    || attempt.status === 'uncertain'
    || attempt.status === 'auth_denied'
    || attempt.status === 'committed'
  );
}

export function isApprovalUncertain(attempt: ApprovalAttempt | undefined): boolean {
  return attempt?.status === 'uncertain';
}

export function approvalStatusLabel(status: ApprovalAttemptStatus): string {
  switch (status) {
    case 'pending':
      return 'Отправка подтверждения';
    case 'uncertain':
      return 'Исход неизвестен';
    case 'committed':
      return 'Подтверждено';
    case 'rejected':
      return 'Отклонено сервером';
    case 'auth_denied':
      return 'Доступ запрещён';
  }
}

export function describeApprovalHttpFailure(status: number, code = ''): {
  status: 'auth_denied' | 'rejected' | 'uncertain';
  reason: string;
} {
  const safeCode = sanitizeApprovalRef(code);
  const suffix = safeCode ? ` (${safeCode})` : '';
  if (status === 401) {
    return {
      status: 'auth_denied',
      reason: `Сессия не подтверждена (HTTP 401)${suffix}. Выполните вход заново.`,
    };
  }
  if (status === 403) {
    return {
      status: 'auth_denied',
      reason: `Недостаточно прав для подтверждения (HTTP 403)${suffix}. Новая отправка отключена.`,
    };
  }
  if (isDefinitiveApprovalRejection(status)) {
    return {
      status: 'rejected',
      reason: `Решение отклонено сервером (HTTP ${status})${suffix}. Проверьте данные и при необходимости отмените.`,
    };
  }
  const codeText = status > 0 ? `HTTP ${status}` : 'обрыв связи';
  return {
    status: 'uncertain',
    reason: `Ответ на подтверждение не получен (${codeText})${suffix}. Сверьте статус без повторной отправки.`,
  };
}
