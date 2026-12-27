/// Host-side controller for explicit submission confirmation (`Q2` / `S2`),
/// queued-only receipt display, and unknown-outcome recovery (`J29c`).
///
/// Resides on `_Shell` outside destroyed widgets so resize, panel close, and
/// narrow-screen «Назад» preserve `attemptKey` (`Q2`), `submissionId` (`S2`),
/// `pendingSubmission`, and queued receipt without forcing a new signature.
///
/// Guarantees:
/// - Freezes `Q2` and valid Crockford Base32 `TaxId` `S2` ONLY when the user
///   clicks «Отправить».
/// - Never confirms external delivery or operator acceptance from 201 / QUEUED.
/// - Disables retry while `pendingSubmission` is in `unknownOutcome` state.
/// - Recovers via read-only `GET /api/v1/actions/{Q2}/result` without re-signing.
/// - Discards in-flight responses on role change, org switch, or 403 revocation.
library;

import 'package:flutter/foundation.dart' show ChangeNotifier;

import '../transport/aifina_transport.dart';
import 'tax_return_filing_models.dart';

enum TaxSubmitStatus {
  idle,
  submitting,
  queuedOnly,
  unknownOutcome,
  rejectedNoEffect,
  forbidden,
  incompatibleClient,
  error,
}

final class TaxReturnSubmitController extends ChangeNotifier {
  TaxReturnSubmitController({
    int Function()? nowMs,
    String Function()? idGenerator,
  }) : _nowMs = nowMs ?? (() => DateTime.now().millisecondsSinceEpoch),
       _idGenerator = idGenerator ?? generateTaxId;

  final int Function() _nowMs;
  final String Function() _idGenerator;

  int _contextEpoch = 0;
  int _reqSeq = 0;
  int _keySeq = 0;
  String _orgId = '';
  String _roleId = '';
  String _permissionsVersion = '';
  String _actorKind = 'human';
  bool _isAssistant = false;
  String _clientVersion = '1.0';

  TaxSubmitStatus _status = TaxSubmitStatus.idle;
  TaxReturnPendingSubmission? _pendingSubmission;
  TaxReturnSubmitResult? _queuedReceipt;
  TaxReturnReceiptLookup? _lastLookup;
  String _errorCode = '';
  String _errorMessage = '';
  String _supportRef = '';
  String _notice = '';
  int _submitCallCount = 0;
  int _lookupCallCount = 0;
  double? _lastRecoverySeconds;

  TaxSubmitStatus get status => _status;
  TaxReturnPendingSubmission? get pendingSubmission => _pendingSubmission;
  TaxReturnSubmitResult? get queuedReceipt => _queuedReceipt;
  TaxReturnReceiptLookup? get lastLookup => _lastLookup;
  String get errorCode => _errorCode;
  String get errorMessage => _errorMessage;
  String get supportRef => _supportRef;
  String get notice => _notice;
  int get submitCallCount => _submitCallCount;
  int get lookupCallCount => _lookupCallCount;
  double? get lastRecoverySeconds => _lastRecoverySeconds;
  String get clientVersion => _clientVersion;

  UkepCompatibilityDecision get compatibility => taxFilingCompatibility(_clientVersion);

  bool get hasPendingUnknown => _pendingSubmission != null;

  bool canSubmit(TaxReturnSignedPayload? signed, {required String selectedReturnId, required String expectedSha256, required String authorityCode}) {
    if (signed == null) return false;
    if (hasPendingUnknown) return false;
    if (_status == TaxSubmitStatus.submitting || _status == TaxSubmitStatus.queuedOnly) {
      return false;
    }
    if (!compatibility.writeAllowed) return false;
    if (_isAssistant || _actorKind != 'human') return false;
    if (signed.returnId != selectedReturnId ||
        signed.contentSha256 != expectedSha256 ||
        signed.authorityCode != authorityCode.trim()) {
      return false;
    }
    return isValidTaxId(signed.returnId) && kAuthorityCodeRe.hasMatch(signed.authorityCode);
  }

  void bindContext({
    required String orgId,
    required String roleId,
    required String permissionsVersion,
    String actorKind = 'human',
    bool isAssistant = false,
    String clientVersion = '1.0',
  }) {
    final orgChanged = _orgId.isNotEmpty && _orgId != orgId;
    final roleChanged = _roleId.isNotEmpty && _roleId != roleId;
    final permChanged = _permissionsVersion.isNotEmpty &&
        permissionsVersion.isNotEmpty &&
        _permissionsVersion != permissionsVersion;
    final actorChanged = _actorKind != actorKind || _isAssistant != isAssistant;

    _orgId = orgId;
    _roleId = roleId;
    _permissionsVersion = permissionsVersion;
    _actorKind = actorKind;
    _isAssistant = isAssistant;
    _clientVersion = clientVersion;

    if (orgChanged || roleChanged || permChanged || actorChanged) {
      _contextEpoch++;
      _reqSeq++;
      _queuedReceipt = null;
      _lastLookup = null;
      _errorCode = '';
      _errorMessage = '';
      _supportRef = '';
      _notice = '';
      if (orgChanged) {
        _pendingSubmission = null;
      }
      _status = TaxSubmitStatus.idle;
      notifyListeners();
    }
  }

  void clearOnRevocation({
    String code = 'aifina.authz.access_denied',
    String message = kTaxFilingMsgForbidden,
    String supportRef = '',
    bool keepPendingKeyForSuccessor = true,
  }) {
    _contextEpoch++;
    _reqSeq++;
    _permissionsVersion = '';
    _queuedReceipt = null;
    _lastLookup = null;
    if (!keepPendingKeyForSuccessor) {
      _pendingSubmission = null;
    }
    _status = TaxSubmitStatus.forbidden;
    _errorCode = code;
    _errorMessage = message;
    _supportRef = supportRef;
    _notice = '';
    notifyListeners();
  }

  /// Submits a signed declaration with an explicit `Q2` idempotency key and
  /// Crockford Base32 `TaxId` `S2` ONLY when explicitly invoked by the signer.
  Future<void> submitSigned(
    TaxReturnSubmitDataSource? source, {
    required TaxReturnSignedPayload? signed,
    required String selectedReturnId,
    required String expectedSha256,
    required String authorityCode,
    required String humanProofToken,
    String? attemptKeyOverride,
    String? submissionIdOverride,
    void Function(bool queued)? onQueueChanged,
  }) async {
    if (hasPendingUnknown) {
      _errorCode = 'aifina.tax.outcome_unknown_retry_blocked';
      _errorMessage = kTaxFilingMsgUnknownOutcome;
      notifyListeners();
      return;
    }
    if (!compatibility.writeAllowed) {
      _status = TaxSubmitStatus.incompatibleClient;
      _errorCode = 'aifina.client.incompatible';
      _errorMessage = compatibility.actionPrompt ?? kTaxFilingMsgOldClient;
      notifyListeners();
      return;
    }
    if (_isAssistant || _actorKind != 'human') {
      _status = TaxSubmitStatus.forbidden;
      _errorCode = 'aifina.auth.ai_execution_forbidden';
      _errorMessage = kTaxFilingMsgAssistantForbidden;
      notifyListeners();
      return;
    }
    if (signed == null) return;
    if (signed.returnId != selectedReturnId ||
        signed.contentSha256 != expectedSha256 ||
        signed.authorityCode != authorityCode.trim()) {
      _status = TaxSubmitStatus.error;
      _errorCode = 'aifina.tax.return_binding_mismatch';
      _errorMessage = kTaxFilingMsgBindingMismatch;
      notifyListeners();
      return;
    }
    final submissionId = submissionIdOverride?.trim().isNotEmpty == true
        ? submissionIdOverride!.trim()
        : _idGenerator();
    if (!isValidTaxId(signed.returnId) || !isValidTaxId(submissionId)) {
      _status = TaxSubmitStatus.error;
      _errorCode = 'aifina.validation.invalid_payload';
      _errorMessage = kTaxFilingMsgBadTaxId;
      notifyListeners();
      return;
    }
    if (humanProofToken.trim().isEmpty) {
      _status = TaxSubmitStatus.forbidden;
      _errorCode = 'aifina.auth.ai_execution_forbidden';
      _errorMessage = kTaxFilingMsgMissingHumanProof;
      notifyListeners();
      return;
    }
    if (source == null) {
      _status = TaxSubmitStatus.error;
      _errorCode = 'aifina.client.unconfigured';
      _errorMessage = kTaxFilingMsgPrepareUnconfigured;
      notifyListeners();
      return;
    }

    final attemptKey = attemptKeyOverride?.trim().isNotEmpty == true
        ? attemptKeyOverride!.trim()
        : 'q2-${++_keySeq}-${_nowMs()}';
    final epoch = _contextEpoch;
    final seq = ++_reqSeq;
    _submitCallCount++;
    _status = TaxSubmitStatus.submitting;
    _errorCode = '';
    _errorMessage = '';
    _supportRef = '';
    _notice = '';
    notifyListeners();

    try {
      final result = await source.submitSignedReturn(
        orgId: _orgId,
        returnId: signed.returnId,
        submissionId: submissionId,
        attemptKey: attemptKey,
        authorityCode: signed.authorityCode,
        signatureB64: signed.signatureB64,
        humanProofToken: humanProofToken.trim(),
        mchd: signed.mchd,
      );
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      _pendingSubmission = null;
      _queuedReceipt = result;
      _status = TaxSubmitStatus.queuedOnly;
      _notice = kTaxFilingMsgQueuedOnly;
      onQueueChanged?.call(true);
    } catch (error) {
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      if (isTaxAuthFailure(error)) {
        clearOnRevocation(
          code: safeTaxErrorCode(error),
          message: safeTaxErrorDetail(error),
          supportRef: safeTaxTraceId(error),
          keepPendingKeyForSuccessor: false,
        );
      } else if (isTaxUnavailableFailure(error)) {
        // Freeze Q2/S2 and lock retry until read-only lookup resolves the outcome.
        final isDisabled503 = error is ProblemDetails &&
            error.status == 503 &&
            error.code == 'aifina.tax.return_submit_disabled';
        _pendingSubmission = TaxReturnPendingSubmission(
          attemptKey: attemptKey,
          submissionId: submissionId,
          returnId: signed.returnId,
          contentSha256: signed.contentSha256,
          authorityCode: signed.authorityCode,
          reasonCode: safeTaxErrorCode(error),
          message: isDisabled503 ? kTaxFilingMsgSubmitDisabled : kTaxFilingMsgUnknownOutcome,
        );
        _status = TaxSubmitStatus.unknownOutcome;
        _errorCode = safeTaxErrorCode(error);
        _errorMessage = isDisabled503 ? kTaxFilingMsgSubmitDisabled : kTaxFilingMsgUnknownOutcome;
        _supportRef = safeTaxTraceId(error);
      } else {
        _status = TaxSubmitStatus.error;
        _errorCode = safeTaxErrorCode(error);
        _errorMessage = safeTaxErrorDetail(error);
        _supportRef = safeTaxTraceId(error);
      }
    }
    notifyListeners();
  }

  /// Read-only reconciliation by saved `Q2` key without re-signing or re-submitting.
  Future<void> reconcilePending(
    TaxReturnSubmitDataSource? source, {
    void Function(bool queued)? onQueueChanged,
  }) async {
    final pending = _pendingSubmission;
    if (pending == null || source == null) return;
    if (!compatibility.readAllowed) {
      _status = TaxSubmitStatus.incompatibleClient;
      _errorCode = 'aifina.client.incompatible';
      _errorMessage = compatibility.actionPrompt ?? kTaxFilingMsgOldClient;
      notifyListeners();
      return;
    }

    final startedAt = _nowMs();
    final epoch = _contextEpoch;
    final seq = ++_reqSeq;
    _lookupCallCount++;
    notifyListeners();

    try {
      final lookup = await source.lookupReceiptByKey(
        orgId: _orgId,
        attemptKey: pending.attemptKey,
      );
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      _lastLookup = lookup;
      _lastRecoverySeconds = (_nowMs() - startedAt) / 1000.0;
      switch (lookup.result) {
        case TaxReceiptLookupResult.queued:
          _queuedReceipt = TaxReturnSubmitResult(
            aggregateId: lookup.submissionId.isNotEmpty ? lookup.submissionId : pending.submissionId,
            attemptKey: pending.attemptKey,
            returnId: lookup.returnId.isNotEmpty ? lookup.returnId : pending.returnId,
            artifactSha256: pending.contentSha256,
            status: 'QUEUED',
            deliveryConfirmed: false,
            operatorVerified: false,
            cmdReceiptId: lookup.receiptId,
            idempotencyReplayed: true,
          );
          _pendingSubmission = null;
          _status = TaxSubmitStatus.queuedOnly;
          _errorCode = '';
          _errorMessage = '';
          _notice = kTaxFilingMsgQueuedOnly;
          onQueueChanged?.call(true);
        case TaxReceiptLookupResult.accepted:
          _queuedReceipt = TaxReturnSubmitResult(
            aggregateId: lookup.submissionId.isNotEmpty ? lookup.submissionId : pending.submissionId,
            attemptKey: pending.attemptKey,
            returnId: lookup.returnId.isNotEmpty ? lookup.returnId : pending.returnId,
            artifactSha256: pending.contentSha256,
            status: 'QUEUED',
            deliveryConfirmed: lookup.deliveryConfirmed,
            operatorVerified: lookup.operatorVerified,
            cmdReceiptId: lookup.receiptId,
            idempotencyReplayed: true,
          );
          _pendingSubmission = null;
          _status = TaxSubmitStatus.queuedOnly;
          _errorCode = '';
          _errorMessage = '';
          _notice = 'Постановка подтверждена по Q2 (${lookup.receiptId}). '
              'Статус доставки уточняйте в «Отчётность → Квитанции».';
          onQueueChanged?.call(true);
        case TaxReceiptLookupResult.rejectedNoEffect:
          _pendingSubmission = null;
          _status = TaxSubmitStatus.rejectedNoEffect;
          _errorCode = lookup.code;
          _errorMessage = 'По ключу ${pending.attemptKey} фиксации не было (эффектов: ${lookup.effects}).';
          onQueueChanged?.call(false);
        case TaxReceiptLookupResult.unknownOutcome:
        case TaxReceiptLookupResult.notFound:
          _status = TaxSubmitStatus.unknownOutcome;
          _errorCode = lookup.code.isNotEmpty ? lookup.code : 'aifina.tax.outcome_unknown';
          _errorMessage = kTaxFilingMsgUnknownOutcome;
      }
    } catch (error) {
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      if (isTaxAuthFailure(error)) {
        clearOnRevocation(
          code: safeTaxErrorCode(error),
          message: safeTaxErrorDetail(error),
          supportRef: safeTaxTraceId(error),
          keepPendingKeyForSuccessor: true,
        );
      } else {
        _errorCode = safeTaxErrorCode(error);
        _errorMessage = safeTaxErrorDetail(error);
      }
    }
    notifyListeners();
  }
}
