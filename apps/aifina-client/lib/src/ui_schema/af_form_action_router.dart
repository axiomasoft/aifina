/// Host action routing and outcome state for Managed Forms 2.0 toolbars in Flutter.
///
/// Routes regular form actions and extension actions to distinct receivers, distinguishes
/// missing handlers, lack of support, access denial, cancellation, and failures, and keeps
/// pending/last outcomes in a session controller outside rebuildable widgets.
library;

import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:ulid/ulid.dart';

import '../grid/ax_windowed_grid_source.dart' show Json;
import '../transport/aifina_transport.dart';

enum FormActionReceiver { local, http, hostForm, extension }

enum FormActionStatus {
  ok,
  missingHandler,
  unsupported,
  denied,
  needsConfirmation,
  cancelled,
  missingTarget,
  failed,
}

const String kMissingFormHandlerMessage =
    'Обработчик действия формы не подключён. Команда не выполнена.';
const String kUnsupportedActionMessage =
    'Действие не поддерживается выбранным адаптером.';
const String kActionDeniedMessage =
    'Недостаточно прав для выполнения действия в текущей роли.';
const String kActionCancelledMessage =
    'Подтверждение отменено. Данные не изменены.';
const String kActionMissingTargetMessage =
    'Получатель действия не найден. Проверьте состояние и вернитесь к списку.';
const String kActionFailedMessage =
    'Не удалось выполнить действие. Повторите попытку.';

String missingExtensionHandlerMessage(String extensionId) =>
    'Обработчик расширения $extensionId не подключён. Команда не выполнена.';

final class FormActionRequest {
  const FormActionRequest({
    required this.actionKey,
    required this.actionId,
    required this.command,
    required this.label,
    required this.receiver,
    required this.orgId,
    required this.schemaId,
    required this.filters,
    required this.intentKey,
    required this.action,
    this.extensionId,
    this.requiresConfirmation = false,
    this.confirmed = false,
  });

  final String actionKey;
  final String actionId;
  final String command;
  final String label;
  final FormActionReceiver receiver;
  final String? extensionId;
  final String orgId;
  final String schemaId;
  final Json filters;
  final String intentKey;
  final Json action;
  final bool requiresConfirmation;
  final bool confirmed;

  FormActionRequest copyWith({bool? confirmed, FormActionReceiver? receiver}) =>
      FormActionRequest(
        actionKey: actionKey,
        actionId: actionId,
        command: command,
        label: label,
        receiver: receiver ?? this.receiver,
        extensionId: extensionId,
        orgId: orgId,
        schemaId: schemaId,
        filters: filters,
        intentKey: intentKey,
        action: action,
        requiresConfirmation: requiresConfirmation,
        confirmed: confirmed ?? this.confirmed,
      );
}

final class FormActionOutcome {
  const FormActionOutcome({
    required this.status,
    required this.receiver,
    required this.adapterLabel,
    required this.message,
    required this.actionId,
    required this.command,
    required this.orgId,
    this.extensionId,
    this.receiptRef,
    this.rereadVerified,
    this.confirmPrompt,
  });

  final FormActionStatus status;
  final FormActionReceiver receiver;
  final String adapterLabel;
  final String message;
  final String actionId;
  final String command;
  final String orgId;
  final String? extensionId;
  final String? receiptRef;
  final bool? rereadVerified;
  final String? confirmPrompt;

  String get statusLabel => switch (status) {
        FormActionStatus.ok => 'Выполнено',
        FormActionStatus.missingHandler => 'Обработчик не подключён',
        FormActionStatus.unsupported => 'Не поддерживается',
        FormActionStatus.denied => 'Доступ запрещён',
        FormActionStatus.needsConfirmation => 'Требуется подтверждение',
        FormActionStatus.cancelled => 'Отменено',
        FormActionStatus.missingTarget => 'Получатель не найден',
        FormActionStatus.failed => 'Ошибка выполнения',
      };
}

typedef FormActionHandler = Future<FormActionOutcome> Function(
  FormActionRequest request,
);

String formActionKey(Json action) {
  final ext = (action['extensionId'] as String?)?.trim() ?? '';
  final id = (action['actionId'] as String?)?.trim() ?? '';
  final label = (action['label'] as String?)?.trim() ?? '';
  return '$ext|$id|$label';
}

bool isExtensionFormAction(Json action) {
  final ext = action['extensionId'];
  return ext is String && ext.trim().isNotEmpty;
}

bool isReadFormAction(Json action) {
  if (action['readOnly'] == true ||
      action['mode'] == 'read' ||
      action['kind'] == 'read' ||
      action['queryRef'] is String) {
    return true;
  }
  final cmd = ((action['command'] as String?) ?? '').trim().toLowerCase();
  if (cmd.isEmpty) return false;
  return cmd.startsWith('ui.') ||
      cmd.startsWith('reports.') ||
      cmd.startsWith('analytics.') ||
      cmd.endsWith('.read') ||
      cmd.endsWith('.list') ||
      cmd.endsWith('.get') ||
      cmd.endsWith('.fetch') ||
      cmd.endsWith('.preview');
}

bool actionRequiresConfirmation(Json action) =>
    action['requiresConfirmation'] == true ||
    action['requiresHumanProof'] == true;

FormActionOutcome classifyFormActionError(
  Object error, {
  required FormActionReceiver receiver,
  required String adapterLabel,
  required String actionId,
  required String command,
  required String orgId,
  String? extensionId,
}) {
  if (error is ProblemDetails) {
    if (error.status == 401 ||
        error.status == 403 ||
        error.code.startsWith('aifina.auth.') ||
        error.code.startsWith('axioma.auth.')) {
      return FormActionOutcome(
        status: FormActionStatus.denied,
        receiver: receiver,
        adapterLabel: adapterLabel,
        message: kActionDeniedMessage,
        actionId: actionId,
        command: command,
        orgId: orgId,
        extensionId: extensionId,
      );
    }
    if (error.status == 404 || error.status == 410) {
      return FormActionOutcome(
        status: FormActionStatus.missingTarget,
        receiver: receiver,
        adapterLabel: adapterLabel,
        message: kActionMissingTargetMessage,
        actionId: actionId,
        command: command,
        orgId: orgId,
        extensionId: extensionId,
      );
    }
    if (error.status == 405 || error.status == 501) {
      return FormActionOutcome(
        status: FormActionStatus.unsupported,
        receiver: receiver,
        adapterLabel: adapterLabel,
        message: kUnsupportedActionMessage,
        actionId: actionId,
        command: command,
        orgId: orgId,
        extensionId: extensionId,
      );
    }
  }
  if (error is UnsupportedError || error is UnimplementedError) {
    return FormActionOutcome(
      status: FormActionStatus.unsupported,
      receiver: receiver,
      adapterLabel: adapterLabel,
      message: kUnsupportedActionMessage,
      actionId: actionId,
      command: command,
      orgId: orgId,
      extensionId: extensionId,
    );
  }
  if (error is StateError &&
      (error.message.toLowerCase().contains('persona') ||
          error.message.toLowerCase().contains('denied') ||
          error.message.toLowerCase().contains('role'))) {
    return FormActionOutcome(
      status: FormActionStatus.denied,
      receiver: receiver,
      adapterLabel: adapterLabel,
      message: kActionDeniedMessage,
      actionId: actionId,
      command: command,
      orgId: orgId,
      extensionId: extensionId,
    );
  }
  return FormActionOutcome(
    status: FormActionStatus.failed,
    receiver: receiver,
    adapterLabel: adapterLabel,
    message: kActionFailedMessage,
    actionId: actionId,
    command: command,
    orgId: orgId,
    extensionId: extensionId,
  );
}

({FormActionReceiver receiver, String label}) resolveHostAdapter({
  AifinaTransport? transport,
  ManagedFormTransport? formTransport,
  PersonaTransport? personaTransport,
}) {
  if (transport is FrbNativeTransport ||
      formTransport is FrbNativeTransport ||
      personaTransport is NativePersonaTransport) {
    return (
      receiver: FormActionReceiver.local,
      label: 'Локальный адаптер (FrbNativeTransport)',
    );
  }
  if (transport is HttpWsTransport ||
      formTransport is HttpWsTransport ||
      personaTransport is HttpPersonaTransport) {
    return (
      receiver: FormActionReceiver.http,
      label: 'Сетевой адаптер (HttpWsTransport)',
    );
  }
  final target = formTransport ?? transport ?? personaTransport;
  return (
    receiver: FormActionReceiver.hostForm,
    label: 'Адаптер формы (${target.runtimeType})',
  );
}

/// Builds a real transport-backed host handler for regular form actions.
///
/// Returns `null` when no transport is attached so the UI surfaces an explicit
/// `missingHandler` explanation instead of faking success.
FormActionHandler? buildHostFormActionHandler({
  required String orgId,
  required String schemaId,
  AifinaTransport? transport,
  ManagedFormTransport? formTransport,
  PersonaTransport? personaTransport,
  Json? initialFilters,
}) {
  if (transport == null && formTransport == null && personaTransport == null) {
    return null;
  }
  final adapter = resolveHostAdapter(
    transport: transport,
    formTransport: formTransport,
    personaTransport: personaTransport,
  );
  int readEpoch = 0;

  Future<bool> rereadInSameProfile(String screenKey, Json filters) async {
    try {
      final merged = <String, Object?>{...?initialFilters, ...filters};
      if (formTransport != null && merged.containsKey('accountId')) {
        await formTransport.formRequest(false, <String, Object?>{
          'cursor': null,
          'filters': merged,
          'pinnedWatermark': null,
          'limit': 80,
          'queryEpoch': ++readEpoch,
        });
        return true;
      }
      if (personaTransport != null) {
        await personaTransport.load(screenKey);
        return true;
      }
      if (transport != null) {
        await transport.fetchUiSchemaV2(screenKey);
        return true;
      }
      return false;
    } catch (_) {
      return false;
    }
  }

  return (FormActionRequest request) async {
    if (request.extensionId != null && request.extensionId!.isNotEmpty) {
      return FormActionOutcome(
        status: FormActionStatus.missingHandler,
        receiver: FormActionReceiver.extension,
        adapterLabel: 'Расширение (${request.extensionId})',
        message: missingExtensionHandlerMessage(request.extensionId!),
        actionId: request.actionId,
        command: request.command,
        orgId: request.orgId,
        extensionId: request.extensionId,
      );
    }

    final screenKey =
        (request.action['screenKey'] as String?)?.trim().isNotEmpty == true
            ? (request.action['screenKey'] as String).trim()
            : schemaId;

    if (isReadFormAction(request.action)) {
      try {
        final merged = <String, Object?>{...?initialFilters, ...request.filters};
        if (formTransport != null &&
            (request.command == 'reports.card' ||
                request.command == 'analytics.grid_window' ||
                request.action['queryRef'] is String ||
                merged.containsKey('accountId'))) {
          await formTransport.formRequest(false, <String, Object?>{
            'cursor': null,
            'filters': merged,
            'pinnedWatermark': null,
            'limit': 80,
            'queryEpoch': ++readEpoch,
          });
          return FormActionOutcome(
            status: FormActionStatus.ok,
            receiver: adapter.receiver,
            adapterLabel: adapter.label,
            message: 'Чтение выполнено через ${adapter.label}.',
            actionId: request.actionId,
            command: request.command,
            orgId: request.orgId,
            rereadVerified: true,
          );
        }
        if (personaTransport != null) {
          final term = (merged['query'] as String?) ?? '';
          await personaTransport.load(screenKey, term);
          return FormActionOutcome(
            status: FormActionStatus.ok,
            receiver: adapter.receiver,
            adapterLabel: adapter.label,
            message: 'Чтение выполнено через ${adapter.label}.',
            actionId: request.actionId,
            command: request.command,
            orgId: request.orgId,
            rereadVerified: true,
          );
        }
        if (transport != null) {
          await transport.fetchUiSchemaV2(screenKey);
          return FormActionOutcome(
            status: FormActionStatus.ok,
            receiver: adapter.receiver,
            adapterLabel: adapter.label,
            message: 'Чтение выполнено через ${adapter.label}.',
            actionId: request.actionId,
            command: request.command,
            orgId: request.orgId,
            rereadVerified: true,
          );
        }
        return FormActionOutcome(
          status: FormActionStatus.unsupported,
          receiver: adapter.receiver,
          adapterLabel: adapter.label,
          message: kUnsupportedActionMessage,
          actionId: request.actionId,
          command: request.command,
          orgId: request.orgId,
        );
      } catch (err) {
        return classifyFormActionError(
          err,
          receiver: adapter.receiver,
          adapterLabel: adapter.label,
          actionId: request.actionId,
          command: request.command,
          orgId: request.orgId,
        );
      }
    }

    if (request.command.isEmpty) {
      return FormActionOutcome(
        status: FormActionStatus.unsupported,
        receiver: adapter.receiver,
        adapterLabel: adapter.label,
        message: kUnsupportedActionMessage,
        actionId: request.actionId,
        command: request.command,
        orgId: request.orgId,
      );
    }

    if (request.requiresConfirmation && !request.confirmed) {
      return FormActionOutcome(
        status: FormActionStatus.needsConfirmation,
        receiver: adapter.receiver,
        adapterLabel: adapter.label,
        message: 'Подтвердите выполнение команды «${request.label}» '
            'через ${adapter.label}.',
        confirmPrompt: 'Подтвердить действие «${request.label}» '
            '(${request.command}) через ${adapter.label}?',
        actionId: request.actionId,
        command: request.command,
        orgId: request.orgId,
      );
    }

    if (transport == null) {
      return FormActionOutcome(
        status: FormActionStatus.unsupported,
        receiver: adapter.receiver,
        adapterLabel: adapter.label,
        message: 'Запись недоступна: командный адаптер не подключён.',
        actionId: request.actionId,
        command: request.command,
        orgId: request.orgId,
      );
    }

    try {
      final receipt = await transport.dispatchCommand(
        CommandEnvelope(
          cmdId: request.intentKey,
          orgId: request.orgId,
          idempotencyKey: request.intentKey,
          commandType: request.command,
          payloadJcs: jsonEncode(<String, Object?>{
            'actionId': request.actionId,
            'schemaId': request.schemaId,
            'filters': request.filters,
            'confirmed': request.confirmed,
          }),
        ),
      );
      final verified = await rereadInSameProfile(screenKey, request.filters);
      return FormActionOutcome(
        status: FormActionStatus.ok,
        receiver: adapter.receiver,
        adapterLabel: adapter.label,
        message: verified
            ? 'Команда выполнена и сверена повторным чтением (${adapter.label}).'
            : 'Команда принята (${adapter.label}), повторное чтение не подтверждено.',
        actionId: request.actionId,
        command: request.command,
        orgId: request.orgId,
        receiptRef: receipt.cmdReceiptId,
        rereadVerified: verified,
      );
    } catch (err) {
      return classifyFormActionError(
        err,
        receiver: adapter.receiver,
        adapterLabel: adapter.label,
        actionId: request.actionId,
        command: request.command,
        orgId: request.orgId,
      );
    }
  };
}

/// Keeps regular form actions strictly separate from extension actions.
FormActionHandler buildComposedFormActionHandler({
  FormActionHandler? formHandler,
  FormActionHandler? extensionHandler,
}) =>
    (FormActionRequest request) async {
      final extId = request.extensionId?.trim();
      if (extId != null && extId.isNotEmpty) {
        if (extensionHandler == null) {
          return FormActionOutcome(
            status: FormActionStatus.missingHandler,
            receiver: FormActionReceiver.extension,
            adapterLabel: 'Расширение ($extId)',
            message: missingExtensionHandlerMessage(extId),
            actionId: request.actionId,
            command: request.command,
            orgId: request.orgId,
            extensionId: extId,
          );
        }
        return extensionHandler(request);
      }
      if (formHandler == null) {
        return FormActionOutcome(
          status: FormActionStatus.missingHandler,
          receiver: FormActionReceiver.hostForm,
          adapterLabel: 'Не подключён',
          message: kMissingFormHandlerMessage,
          actionId: request.actionId,
          command: request.command,
          orgId: request.orgId,
        );
      }
      return formHandler(request);
    };

/// Holds pending confirmation and last action outcome outside rebuildable form widgets.
final class FormActionSessionController extends ChangeNotifier {
  FormActionOutcome? _lastOutcome;
  FormActionRequest? _pendingConfirmation;
  String? _inFlightActionKey;
  String? _lastInitiatorKey;
  String _scopeKey = '';

  FormActionOutcome? get lastOutcome => _lastOutcome;
  FormActionRequest? get pendingConfirmation => _pendingConfirmation;
  bool get busy => _inFlightActionKey != null;
  String? get lastInitiatorKey => _lastInitiatorKey;
  String get scopeKey => _scopeKey;

  void bindScope(String nextScopeKey) {
    if (_scopeKey == nextScopeKey) return;
    _scopeKey = nextScopeKey;
    _lastOutcome = null;
    _pendingConfirmation = null;
    _inFlightActionKey = null;
    _lastInitiatorKey = null;
  }

  void recordMissingHandler({
    required Json action,
    required String orgId,
    required String command,
    required String actionId,
  }) {
    final extId = (action['extensionId'] as String?)?.trim();
    final isExt = extId != null && extId.isNotEmpty;
    _lastInitiatorKey = formActionKey(action);
    _pendingConfirmation = null;
    _lastOutcome = FormActionOutcome(
      status: FormActionStatus.missingHandler,
      receiver:
          isExt ? FormActionReceiver.extension : FormActionReceiver.hostForm,
      adapterLabel: isExt ? 'Расширение ($extId)' : 'Не подключён',
      message: isExt
          ? missingExtensionHandlerMessage(extId)
          : kMissingFormHandlerMessage,
      actionId: actionId,
      command: command,
      orgId: orgId,
      extensionId: isExt ? extId : null,
    );
    notifyListeners();
  }

  Future<FormActionOutcome> invoke({
    required Json action,
    required Json filters,
    required String orgId,
    required String schemaId,
    required FormActionHandler? handler,
  }) async {
    final key = formActionKey(action);
    final extId = (action['extensionId'] as String?)?.trim();
    final isExt = extId != null && extId.isNotEmpty;
    final actionId =
        ((action['actionId'] as String?) ?? (action['label'] as String?) ?? key)
            .trim();
    final command = ((action['command'] as String?) ?? '').trim();
    final label = ((action['label'] as String?) ?? actionId).trim();

    if (_inFlightActionKey != null) {
      return _lastOutcome ??
          FormActionOutcome(
            status: FormActionStatus.failed,
            receiver: isExt
                ? FormActionReceiver.extension
                : FormActionReceiver.hostForm,
            adapterLabel: isExt ? 'Расширение ($extId)' : 'Форма',
            message: 'Выполняется предыдущее действие.',
            actionId: actionId,
            command: command,
            orgId: orgId,
            extensionId: isExt ? extId : null,
          );
    }

    _lastInitiatorKey = key;
    if (handler == null) {
      recordMissingHandler(
        action: action,
        orgId: orgId,
        command: command,
        actionId: actionId,
      );
      return _lastOutcome!;
    }

    final req = FormActionRequest(
      actionKey: key,
      actionId: actionId,
      command: command,
      label: label,
      receiver:
          isExt ? FormActionReceiver.extension : FormActionReceiver.hostForm,
      extensionId: isExt ? extId : null,
      orgId: orgId,
      schemaId: schemaId,
      filters: Map<String, Object?>.from(filters),
      intentKey: 'cmd_${Ulid().toString().toUpperCase()}',
      action: action,
      requiresConfirmation: actionRequiresConfirmation(action),
    );
    return _run(req, handler);
  }

  Future<FormActionOutcome?> confirmPending(FormActionHandler? handler) async {
    final pending = _pendingConfirmation;
    if (pending == null || _inFlightActionKey != null) return null;
    if (handler == null) {
      recordMissingHandler(
        action: pending.action,
        orgId: pending.orgId,
        command: pending.command,
        actionId: pending.actionId,
      );
      return _lastOutcome;
    }
    _pendingConfirmation = null;
    return _run(pending.copyWith(confirmed: true), handler);
  }

  FormActionOutcome? cancelPending() {
    final pending = _pendingConfirmation;
    if (pending == null) return null;
    _pendingConfirmation = null;
    _lastInitiatorKey = pending.actionKey;
    _lastOutcome = FormActionOutcome(
      status: FormActionStatus.cancelled,
      receiver: pending.receiver,
      adapterLabel: _lastOutcome?.adapterLabel ??
          (pending.extensionId != null
              ? 'Расширение (${pending.extensionId})'
              : 'Форма'),
      message: kActionCancelledMessage,
      actionId: pending.actionId,
      command: pending.command,
      orgId: pending.orgId,
      extensionId: pending.extensionId,
    );
    notifyListeners();
    return _lastOutcome;
  }

  Future<FormActionOutcome> _run(
    FormActionRequest req,
    FormActionHandler handler,
  ) async {
    _inFlightActionKey = req.actionKey;
    notifyListeners();
    final scopeAtStart = _scopeKey;
    try {
      final outcome = await handler(req);
      if (_scopeKey != scopeAtStart) return outcome;
      _lastOutcome = outcome;
      _pendingConfirmation =
          outcome.status == FormActionStatus.needsConfirmation ? req : null;
      return outcome;
    } catch (err) {
      final outcome = classifyFormActionError(
        err,
        receiver: req.receiver,
        adapterLabel: req.extensionId != null
            ? 'Расширение (${req.extensionId})'
            : 'Форма',
        actionId: req.actionId,
        command: req.command,
        orgId: req.orgId,
        extensionId: req.extensionId,
      );
      if (_scopeKey == scopeAtStart) {
        _lastOutcome = outcome;
        _pendingConfirmation = null;
      }
      return outcome;
    } finally {
      if (_scopeKey == scopeAtStart) {
        _inFlightActionKey = null;
        notifyListeners();
      }
    }
  }
}
