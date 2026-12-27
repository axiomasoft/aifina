/// Safe support code preview/copy and idempotent attempt outcome lookup (`L82a` / `Z247`).
///
/// Matches `packs/ru/screen_help_offline.json` `supportRequest` contract:
/// - `previewBeforeCopy: true`, `autoSend: false`.
/// - Strictly emits only `code`, `phase`, `version`, and `errorClass`.
/// - Never includes `queryText`, `requisites`, `amounts`, `documents`, `names`,
///   `correspondence`, `tokens`, or `parameterizedUrls`.
/// - Status lookup (`Узнать результат`) is strictly read-only and never re-posts.
library;

import 'dart:async';

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

const String kSupportContactFallback =
    'Обратитесь к администратору организации или в службу поддержки с кодом обращения.';
const List<String> kSupportAllowedFields = <String>[
  'code',
  'phase',
  'version',
  'errorClass',
];

final _kSafeTokenRe = RegExp(r'^[A-Za-z0-9._:-]{1,96}$');

enum AttemptOutcomeStatus { notSent, pending, rejected, committed, unavailable }

final class SupportReportDraft {
  const SupportReportDraft({
    required this.code,
    required this.phase,
    required this.version,
    required this.errorClass,
  });

  factory SupportReportDraft.sanitized({
    required String code,
    required String phase,
    required String version,
    required String errorClass,
  }) => SupportReportDraft(
    code: _kSafeTokenRe.hasMatch(code.trim()) ? code.trim() : 'unavailable',
    phase: _kSafeTokenRe.hasMatch(phase.trim()) ? phase.trim() : 'unknown',
    version: _kSafeTokenRe.hasMatch(version.trim()) ? version.trim() : 'unknown',
    errorClass: _kSafeTokenRe.hasMatch(errorClass.trim()) ? errorClass.trim() : 'unknown',
  );

  final String code;
  final String phase;
  final String version;
  final String errorClass;

  /// Canonical preview and clipboard payload containing strictly allowed fields.
  String toClipboardText() =>
      'code=$code\nphase=$phase\nversion=$version\nerrorClass=$errorClass';
}

final class AttemptOutcomeRecord {
  const AttemptOutcomeRecord({
    required this.orgId,
    required this.actorId,
    required this.attemptKey,
    required this.status,
    this.receiptId = '',
    this.postingGroupId = '',
    this.amountMinor = '',
    this.currency = '',
    this.reason = '',
  });

  final String orgId;
  final String actorId;
  final String attemptKey;
  final AttemptOutcomeStatus status;
  final String receiptId;
  final String postingGroupId;
  final String amountMinor;
  final String currency;
  final String reason;
}

abstract interface class AttemptOutcomeLookupPort {
  Future<AttemptOutcomeRecord> lookupOutcome({
    required String orgId,
    required String actorId,
    required String attemptKey,
  });
}

final class SupportCodeRecoveryController {
  SupportReportDraft? _draft;
  AttemptOutcomeRecord? _outcome;
  String _activeOrgId = '';
  String _activeActorId = '';
  String _lastCopied = '';
  String _notice = '';
  bool _checking = false;
  final int _autoSendCount = 0;
  int _epoch = 0;

  SupportReportDraft? get draft => _draft;
  AttemptOutcomeRecord? get outcome => _outcome;
  String get lastCopied => _lastCopied;
  String get notice => _notice;
  bool get checking => _checking;
  int get autoSendCount => _autoSendCount;

  void bindContext({required String orgId, required String actorId}) {
    if (orgId != _activeOrgId || actorId != _activeActorId) {
      _epoch++;
      _activeOrgId = orgId;
      _activeActorId = actorId;
      _outcome = null;
      _notice = '';
    }
  }

  void prepareReport({
    required String code,
    required String phase,
    required String version,
    required String errorClass,
  }) {
    _draft = SupportReportDraft.sanitized(
      code: code,
      phase: phase,
      version: version,
      errorClass: errorClass,
    );
    _notice = 'Автоматическая отправка отключена. Проверьте состав обращения перед копированием.';
  }

  Future<String> copyPreview({
    Future<void> Function(ClipboardData data)? clipboardWriter,
  }) async {
    final d = _draft;
    if (d == null) return '';
    final payload = d.toClipboardText();
    _lastCopied = payload;
    final writer = clipboardWriter ?? Clipboard.setData;
    await writer(ClipboardData(text: payload));
    _notice = 'Код обращения скопирован. Отчёт не отправляется автоматически.';
    return payload;
  }

  void clearOnCollapseOrRevocation() {
    _epoch++;
    _draft = null;
    _outcome = null;
    _lastCopied = '';
    _notice = '';
    _checking = false;
  }

  Future<void> checkOutcome(
    AttemptOutcomeLookupPort? port, {
    required String orgId,
    required String actorId,
    required String attemptKey,
    required VoidCallback onChanged,
  }) async {
    if (port == null) {
      _outcome = AttemptOutcomeRecord(
        orgId: orgId,
        actorId: actorId,
        attemptKey: attemptKey,
        status: AttemptOutcomeStatus.unavailable,
      );
      _notice = kSupportContactFallback;
      onChanged();
      return;
    }
    final reqEpoch = _epoch;
    _checking = true;
    _notice = '';
    onChanged();
    try {
      final res = await port.lookupOutcome(
        orgId: orgId,
        actorId: actorId,
        attemptKey: attemptKey,
      );
      if (reqEpoch != _epoch) return;
      if (res.orgId != orgId || res.actorId != actorId || res.attemptKey != attemptKey) {
        _outcome = null;
        _notice = 'Ответ относится к другой компании или попытке и отклонён.';
        _checking = false;
        onChanged();
        return;
      }
      _outcome = res;
      if (res.status == AttemptOutcomeStatus.unavailable) {
        _notice = kSupportContactFallback;
      }
      _checking = false;
      onChanged();
    } catch (_) {
      if (reqEpoch != _epoch) return;
      _outcome = AttemptOutcomeRecord(
        orgId: orgId,
        actorId: actorId,
        attemptKey: attemptKey,
        status: AttemptOutcomeStatus.unavailable,
      );
      _notice = kSupportContactFallback;
      _checking = false;
      onChanged();
    }
  }

  String statusLabel(AttemptOutcomeStatus s) => switch (s) {
    AttemptOutcomeStatus.notSent => 'Не отправлено',
    AttemptOutcomeStatus.pending => 'Ожидает подтверждения',
    AttemptOutcomeStatus.rejected => 'Отклонено до принятия',
    AttemptOutcomeStatus.committed => 'Принято',
    AttemptOutcomeStatus.unavailable => 'Статус недоступен',
  };
}

final class SupportCodeRecoveryView extends StatelessWidget {
  const SupportCodeRecoveryView({
    super.key,
    required this.controller,
    required this.onCopyCode,
    required this.onCheckOutcome,
    required this.onBackToSignIn,
  });

  final SupportCodeRecoveryController controller;
  final VoidCallback onCopyCode;
  final VoidCallback onCheckOutcome;
  final VoidCallback onBackToSignIn;

  @override
  Widget build(BuildContext context) {
    final draft = controller.draft;
    final outcome = controller.outcome;
    return AfCard(
      key: const ValueKey('support_code_recovery_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text('Помощь → Код обращения', softWrap: true),
          const Text(kSupportContactFallback, key: ValueKey('support_contact_line'), softWrap: true),
          if (draft != null)
            AfCard(
              key: const ValueKey('support_preview_card'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  const Text('Предпросмотр обращения (без автоотправки)', softWrap: true),
                  Text(draft.toClipboardText(), key: const ValueKey('support_preview_payload')),
                  AfButton(
                    key: const ValueKey('support_copy_code_btn'),
                    onPressed: onCopyCode,
                    child: const Text('Скопировать код обращения'),
                  ),
                ],
              ),
            ),
          if (controller.notice.isNotEmpty)
            Text(controller.notice, key: const ValueKey('support_notice'), softWrap: true),
          if (outcome != null)
            AfCard(
              key: const ValueKey('support_outcome_card'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text(
                    'Исход попытки · ${controller.statusLabel(outcome.status)}',
                    key: const ValueKey('support_outcome_status'),
                  ),
                  if (outcome.status == AttemptOutcomeStatus.committed) ...[
                    Text('Квитанция · ${outcome.receiptId}'),
                    Text('Исходная группа · ${outcome.postingGroupId}'),
                    Text('Сумма · ${outcome.amountMinor} ${outcome.currency}'),
                  ],
                  if (outcome.reason.isNotEmpty) Text(outcome.reason),
                ],
              ),
            ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('support_check_outcome_btn'),
                onPressed: controller.checking ? null : onCheckOutcome,
                child: const Text('Узнать результат'),
              ),
              AfButton(
                key: const ValueKey('support_back_signin_btn'),
                onPressed: onBackToSignIn,
                child: const Text('Вернуться к входу'),
              ),
            ],
          ),
        ],
      ),
    );
  }
}
