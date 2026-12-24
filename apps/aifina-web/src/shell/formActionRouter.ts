export type FormActionReceiver = 'form' | 'extension';

export type FormActionRequest = {
  readonly command: string;
  readonly actionId: string;
  readonly receiver: FormActionReceiver;
  readonly extensionUlid?: string;
  readonly role: string;
  readonly orgId: string;
  readonly screenKey: string;
  readonly formSession: string;
  readonly confirmed?: boolean;
};

export type FormActionStatus =
  | 'ok'
  | 'denied'
  | 'missing_handler'
  | 'missing_target'
  | 'needs_confirmation'
  | 'cancelled'
  | 'error';

export type FormActionOutcome = {
  readonly status: FormActionStatus;
  readonly receiver: FormActionReceiver;
  readonly message: string;
  readonly receiptRef?: string;
  readonly rereadVerified?: boolean;
  readonly confirmPrompt?: string;
};

export type FormActionHandler = (
  req: FormActionRequest,
  signal?: AbortSignal,
) => Promise<FormActionOutcome>;

export const MISSING_FORM_HANDLER_MESSAGE =
  'Обработчик обычной формы не подключён. Команда не выполнена.';
export const EXTENSION_DISABLED_MESSAGE = 'Расширение отключено';
export const ACTION_DENIED_MESSAGE =
  'Недостаточно прав для выполнения команды в текущей роли.';
export const ACTION_TARGET_MISSING_MESSAGE =
  'Получатель команды не найден. Проверьте статус операции и вернитесь в список.';
export const ACTION_CANCELLED_MESSAGE =
  'Подтверждение отменено. Данные не изменены.';
export const ACTION_FAILED_MESSAGE =
  'Не удалось выполнить команду. Повторите попытку.';

export function classifyActionError(err: unknown, receiver: FormActionReceiver): FormActionOutcome {
  if (receiver === 'extension') {
    return {
      status: 'error',
      receiver,
      message: EXTENSION_DISABLED_MESSAGE,
    };
  }
  const status =
    typeof err === 'object' && err !== null && 'status' in err && typeof (err as { status: unknown }).status === 'number'
      ? (err as { status: number }).status
      : 0;
  if (status === 401 || status === 403) {
    return { status: 'denied', receiver, message: ACTION_DENIED_MESSAGE };
  }
  if (status === 404 || status === 410) {
    return { status: 'missing_target', receiver, message: ACTION_TARGET_MISSING_MESSAGE };
  }
  return { status: 'error', receiver, message: ACTION_FAILED_MESSAGE };
}
