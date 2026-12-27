/// Host-side controller for explicit certificate selection and signing of a
/// verified statutory tax return (`J29a`) without enqueueing delivery.
///
/// Resides on `_Shell` outside destroyed widgets so resize, panel close, and
/// narrow-screen «Назад» preserve draft recipient, selected return, focus target,
/// and signed-not-queued state.
///
/// Guarantees:
/// - Never auto-selects the first certificate.
/// - Rejects test-actor certificates and revoked certificates.
/// - Blocks M1-for-R2 substitution, foreign `returnId`, historical `FILED_LOCKED`,
///   incomplete parts, critical KS refusals, expired confirmations, revoked mandates,
///   missing signer devices, and AI assistant calls BEFORE signing.
/// - Role change, org switch, or 403/401 revocation discards in-flight responses
///   and wipes confirmation/signature state.
/// - Signing NEVER enqueues a submission (`queueState == NOT_QUEUED`).
library;

import 'package:flutter/foundation.dart' show ChangeNotifier;

import 'tax_return_export_controller.dart';
import 'tax_return_filing_models.dart';

final class TaxReturnFilingController extends ChangeNotifier {
  TaxReturnFilingController({int Function()? nowMs})
    : _nowMs = nowMs ?? (() => DateTime.now().millisecondsSinceEpoch);

  final int Function() _nowMs;

  int _contextEpoch = 0;
  int _reqSeq = 0;
  String _orgId = '';
  String _roleId = '';
  String _permissionsVersion = '';
  String _actorKind = 'human';
  bool _isAssistant = false;
  String _clientVersion = '1.0';
  String _selectedReturnId = '';
  String _expectedSha256 = '';
  String _authorityCode = '';
  String _selectedCertThumbprint = '';
  bool _consentConfirmed = false;
  bool _signerAvailable = false;
  bool _panelOpen = false;
  String _returnFocusId = '';

  TaxReturnSnapshotItem? _originSnapshot;
  TaxReturnPrepareContext? _prepareContext;
  List<TaxReturnCertificate> _certificates = const <TaxReturnCertificate>[];
  TaxReturnSignedPayload? _signedPayload;
  TaxFilingStatus _status = TaxFilingStatus.idle;
  TaxFilingQueueState _queueState = TaxFilingQueueState.notQueued;
  String _errorCode = '';
  String _errorMessage = '';
  String _supportRef = '';
  String _notice = '';
  int _signCallCount = 0;
  int _prepareCallCount = 0;
  double? _lastRecoverySeconds;

  String get orgId => _orgId;
  String get roleId => _roleId;
  String get permissionsVersion => _permissionsVersion;
  String get clientVersion => _clientVersion;
  String get selectedReturnId => _selectedReturnId;
  String get expectedSha256 => _expectedSha256;
  String get authorityCode => _authorityCode;
  String get selectedCertThumbprint => _selectedCertThumbprint;
  bool get consentConfirmed => _consentConfirmed;
  bool get signerAvailable => _signerAvailable;
  bool get panelOpen => _panelOpen;
  String get returnFocusId => _returnFocusId;
  TaxReturnSnapshotItem? get originSnapshot => _originSnapshot;
  TaxReturnPrepareContext? get prepareContext => _prepareContext;
  List<TaxReturnCertificate> get certificates => List.unmodifiable(_certificates);
  TaxReturnSignedPayload? get signedPayload => _signedPayload;
  TaxFilingStatus get status => _status;
  TaxFilingQueueState get queueState => _queueState;
  String get errorCode => _errorCode;
  String get errorMessage => _errorMessage;
  String get supportRef => _supportRef;
  String get notice => _notice;
  int get signCallCount => _signCallCount;
  int get prepareCallCount => _prepareCallCount;
  double? get lastRecoverySeconds => _lastRecoverySeconds;

  UkepCompatibilityDecision get compatibility => taxFilingCompatibility(_clientVersion);

  bool get isQueued => _queueState == TaxFilingQueueState.queued;

  TaxReturnCertificate? get selectedCertificate {
    if (_selectedCertThumbprint.isEmpty) return null;
    for (final c in _certificates) {
      if (c.thumbprint == _selectedCertThumbprint) return c;
    }
    return null;
  }

  /// Display amount prefers `ru.tks.prepare` amount when provided by the backend,
  /// otherwise falls back to the verified `originSnapshot` amount (never fabricated).
  TaxReturnMoney? get displayAmount =>
      _prepareContext?.amount ?? _originSnapshot?.taxAmount;

  bool get canSign {
    final prep = _prepareContext;
    final cert = selectedCertificate;
    return prep != null &&
        prep.status == TaxReturnStatus.readyForSign &&
        !prep.hasCriticalRefusal &&
        !prep.hasIncompleteParts &&
        compatibility.writeAllowed &&
        !_isAssistant &&
        _actorKind == 'human' &&
        _signerAvailable &&
        cert != null &&
        !cert.revoked &&
        !cert.isTestActor &&
        kAuthorityCodeRe.hasMatch(_authorityCode.trim()) &&
        _consentConfirmed &&
        _status != TaxFilingStatus.signing &&
        _status != TaxFilingStatus.forbidden;
  }

  void openPanel({String returnFocusId = ''}) {
    _panelOpen = true;
    if (returnFocusId.isNotEmpty) _returnFocusId = returnFocusId;
    notifyListeners();
  }

  void closePanel() {
    _panelOpen = false;
    notifyListeners();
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
    final versionChanged = _clientVersion != clientVersion;

    _orgId = orgId;
    _roleId = roleId;
    _permissionsVersion = permissionsVersion;
    _actorKind = actorKind;
    _isAssistant = isAssistant;
    _clientVersion = clientVersion;

    if (orgChanged || roleChanged || permChanged || actorChanged) {
      _contextEpoch++;
      _reqSeq++;
      _wipeSensitiveState(clearSelection: orgChanged || roleChanged);
      _status = TaxFilingStatus.idle;
      _errorCode = '';
      _errorMessage = '';
      _supportRef = '';
      _notice = '';
      notifyListeners();
      return;
    }

    if (versionChanged && !compatibility.writeAllowed) {
      _contextEpoch++;
      _reqSeq++;
      _signedPayload = null;
      _consentConfirmed = false;
      _status = TaxFilingStatus.incompatibleClient;
      _errorCode = 'aifina.client.incompatible';
      _errorMessage = compatibility.actionPrompt ?? kTaxFilingMsgOldClient;
      notifyListeners();
    }
  }

  void _wipeSensitiveState({required bool clearSelection}) {
    _prepareContext = null;
    _certificates = const <TaxReturnCertificate>[];
    _selectedCertThumbprint = '';
    _signedPayload = null;
    _consentConfirmed = false;
    _signerAvailable = false;
    _queueState = TaxFilingQueueState.notQueued;
    if (clearSelection) {
      _originSnapshot = null;
      _selectedReturnId = '';
      _expectedSha256 = '';
      _authorityCode = '';
      _panelOpen = false;
      _returnFocusId = '';
    }
  }

  void clearOnRevocation({
    String code = 'aifina.authz.access_denied',
    String message = kTaxFilingMsgForbidden,
    String supportRef = '',
  }) {
    _contextEpoch++;
    _reqSeq++;
    _permissionsVersion = '';
    _wipeSensitiveState(clearSelection: false);
    _status = TaxFilingStatus.forbidden;
    _errorCode = code;
    _errorMessage = message;
    _supportRef = supportRef;
    _notice = '';
    notifyListeners();
  }

  /// Updates the target tax office code (`4` digits). Any change invalidates
  /// prior consent and detached signature so the user must re-review and re-sign.
  void setAuthorityCode(String raw) {
    final next = raw.trim();
    if (next == _authorityCode) return;
    _authorityCode = next;
    final hadBinding = _signedPayload != null || _consentConfirmed;
    _signedPayload = null;
    _consentConfirmed = false;
    _queueState = TaxFilingQueueState.notQueued;
    if (hadBinding) {
      _notice = kTaxFilingMsgConsentReset;
      _status = _prepareContext != null ? TaxFilingStatus.ready : TaxFilingStatus.idle;
    }
    notifyListeners();
  }

  void setConsentConfirmed(bool value) {
    if (_consentConfirmed == value) return;
    _consentConfirmed = value;
    notifyListeners();
  }

  /// Explicit certificate selection. Never auto-selects the first certificate,
  /// and rejects test-actor or revoked certificates.
  void selectCertificate(String thumbprint) {
    final trimmed = thumbprint.trim();
    final match = _certificates.where((c) => c.thumbprint == trimmed).toList();
    if (match.isEmpty) return;
    final cert = match.first;
    if (cert.isTestActor) {
      _selectedCertThumbprint = '';
      _signedPayload = null;
      _consentConfirmed = false;
      _errorCode = 'aifina.crypto.test_cert_denied';
      _errorMessage = kTaxFilingMsgTestCertDenied;
      notifyListeners();
      return;
    }
    if (cert.revoked) {
      _selectedCertThumbprint = '';
      _signedPayload = null;
      _consentConfirmed = false;
      _status = TaxFilingStatus.mandateRevoked;
      _errorCode = 'aifina.crypto.cert_revoked';
      _errorMessage = kTaxFilingMsgMandateRevoked;
      notifyListeners();
      return;
    }
    if (_selectedCertThumbprint != trimmed) {
      _selectedCertThumbprint = trimmed;
      _signedPayload = null;
      _consentConfirmed = false;
      _queueState = TaxFilingQueueState.notQueued;
      _errorCode = '';
      _errorMessage = '';
      _notice = '';
      notifyListeners();
    }
  }

  /// Loads `ru.tks.prepare` for a verified `READY_FOR_SIGN` snapshot and probes
  /// the local signing provider WITHOUT selecting a certificate or queueing anything.
  Future<void> prepareForSigning(
    TaxReturnFilingDataSource? source,
    TaxReturnSignerPort signer, {
    required TaxReturnSnapshotItem snapshot,
    String authorityCode = '',
    bool openDetail = true,
  }) async {
    final startedAt = _nowMs();
    if (openDetail) {
      _panelOpen = true;
      _returnFocusId = snapshot.returnId;
    }
    _originSnapshot = snapshot;
    _selectedReturnId = snapshot.returnId;
    _expectedSha256 = snapshot.contentSha256;
    if (authorityCode.trim().isNotEmpty) {
      _authorityCode = authorityCode.trim();
    }
    _prepareContext = null;
    _certificates = const <TaxReturnCertificate>[];
    _selectedCertThumbprint = '';
    _signedPayload = null;
    _consentConfirmed = false;
    _queueState = TaxFilingQueueState.notQueued;
    _errorCode = '';
    _errorMessage = '';
    _supportRef = '';
    _notice = '';

    // Block old/incompatible clients immediately.
    if (!compatibility.writeAllowed) {
      _status = TaxFilingStatus.incompatibleClient;
      _errorCode = 'aifina.client.incompatible';
      _errorMessage = compatibility.actionPrompt ?? kTaxFilingMsgOldClient;
      notifyListeners();
      return;
    }

    // Block AI assistant / non-human callers before calling prepare or signer.
    if (_isAssistant || _actorKind != 'human') {
      _status = TaxFilingStatus.assistantForbidden;
      _errorCode = 'aifina.auth.ai_execution_forbidden';
      _errorMessage = kTaxFilingMsgAssistantForbidden;
      notifyListeners();
      return;
    }

    // Distinguish historical snapshot, incomplete parts, and critical KS refusal (Z173).
    if (snapshot.status == TaxReturnStatus.filedLocked) {
      _status = TaxFilingStatus.historicalLocked;
      _errorCode = 'aifina.tax.historical_locked';
      _errorMessage = kTaxFilingMsgHistoricalLocked;
      notifyListeners();
      return;
    }
    if (snapshot.issues.any((i) => i.kind == TaxReturnErrorKind.incompleteInputs)) {
      _status = TaxFilingStatus.incompleteParts;
      _errorCode = 'aifina.tax.incomplete_parts';
      _errorMessage = kTaxFilingMsgIncompleteParts;
      notifyListeners();
      return;
    }
    if (snapshot.issues.any((i) => i.kind == TaxReturnErrorKind.criticalRefusal)) {
      _status = TaxFilingStatus.ksRefusal;
      _errorCode = 'aifina.tax.ks_critical_refusal';
      _errorMessage = kTaxFilingMsgKsRefusal;
      notifyListeners();
      return;
    }
    if (snapshot.status != TaxReturnStatus.readyForSign) {
      _status = TaxFilingStatus.ksRefusal;
      _errorCode = 'aifina.tax.not_ready_for_sign';
      _errorMessage = kTaxFilingMsgKsRefusal;
      notifyListeners();
      return;
    }

    if (source == null) {
      _status = TaxFilingStatus.unavailable;
      _errorCode = 'aifina.client.unconfigured';
      _errorMessage = kTaxFilingMsgPrepareUnconfigured;
      notifyListeners();
      return;
    }

    final epoch = _contextEpoch;
    final seq = ++_reqSeq;
    _prepareCallCount++;
    _status = TaxFilingStatus.loading;
    notifyListeners();

    try {
      final prep = await source.prepareForSigning(
        orgId: _orgId,
        returnId: snapshot.returnId,
        expectedContentSha256: snapshot.contentSha256,
        authorityCode: _authorityCode,
      );
      if (epoch != _contextEpoch || seq != _reqSeq) return;

      // Reject foreign returnId or M1-for-R2 hash substitution BEFORE signing.
      if (prep.aggregateId != snapshot.returnId ||
          prep.contentSha256 != snapshot.contentSha256 ||
          !kSha256HexRe.hasMatch(prep.digestToSign)) {
        _status = TaxFilingStatus.bindingMismatch;
        _errorCode = 'aifina.tax.return_binding_mismatch';
        _errorMessage = kTaxFilingMsgBindingMismatch;
        notifyListeners();
        return;
      }
      if (prep.status == TaxReturnStatus.filedLocked) {
        _status = TaxFilingStatus.historicalLocked;
        _errorCode = 'aifina.tax.historical_locked';
        _errorMessage = kTaxFilingMsgHistoricalLocked;
        notifyListeners();
        return;
      }
      if (prep.hasIncompleteParts) {
        _status = TaxFilingStatus.incompleteParts;
        _errorCode = 'aifina.tax.incomplete_parts';
        _errorMessage = kTaxFilingMsgIncompleteParts;
        notifyListeners();
        return;
      }
      if (prep.hasCriticalRefusal) {
        _status = TaxFilingStatus.ksRefusal;
        _errorCode = 'aifina.tax.ks_critical_refusal';
        _errorMessage = kTaxFilingMsgKsRefusal;
        notifyListeners();
        return;
      }

      final now = _nowMs();
      if (prep.mandate != null && !prep.mandate!.isValidAt(now)) {
        _prepareContext = prep;
        _status = TaxFilingStatus.mandateRevoked;
        _errorCode = 'aifina.authz.mandate_revoked';
        _errorMessage = kTaxFilingMsgMandateRevoked;
        notifyListeners();
        return;
      }
      if (prep.confirmationExpiresAtMs != null &&
          prep.confirmationExpiresAtMs! <= now) {
        _prepareContext = prep;
        _status = TaxFilingStatus.mandateRevoked;
        _errorCode = 'aifina.authz.confirmation_expired';
        _errorMessage = kTaxFilingMsgMandateRevoked;
        notifyListeners();
        return;
      }

      _prepareContext = prep;
      if (prep.authorityCode.isNotEmpty) {
        _authorityCode = prep.authorityCode;
      }

      // Probe signing device: NEVER auto-select first cert!
      _signerAvailable = signer.available;
      if (!signer.available) {
        _certificates = const <TaxReturnCertificate>[];
        _status = TaxFilingStatus.noSigner;
        _errorCode = 'aifina.crypto.provider_unavailable';
        _errorMessage = kTaxFilingMsgNoSigner;
        _lastRecoverySeconds = (_nowMs() - startedAt) / 1000.0;
        notifyListeners();
        return;
      }

      final rawCerts = await signer.listCertificates(orgId: _orgId);
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      _certificates = rawCerts.where((c) => !c.isTestActor).toList(growable: false);
      _selectedCertThumbprint = '';
      _status = _certificates.isEmpty ? TaxFilingStatus.noSigner : TaxFilingStatus.ready;
      if (_certificates.isEmpty) {
        _errorCode = 'aifina.crypto.no_certificate';
        _errorMessage = kTaxFilingMsgNoSigner;
      }
      _lastRecoverySeconds = (_nowMs() - startedAt) / 1000.0;
    } catch (error) {
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      _applyError(error);
    }
    notifyListeners();
  }

  /// Signs ONLY the prepared digest with the explicitly chosen certificate.
  /// Strictly does NOT call submit and does NOT enqueue any delivery job.
  Future<void> signSelected(TaxReturnSignerPort signer) async {
    final startedAt = _nowMs();
    final prep = _prepareContext;
    if (prep == null) return;

    if (!compatibility.writeAllowed) {
      _status = TaxFilingStatus.incompatibleClient;
      _errorCode = 'aifina.client.incompatible';
      _errorMessage = compatibility.actionPrompt ?? kTaxFilingMsgOldClient;
      notifyListeners();
      return;
    }
    if (_isAssistant || _actorKind != 'human') {
      _status = TaxFilingStatus.assistantForbidden;
      _errorCode = 'aifina.auth.ai_execution_forbidden';
      _errorMessage = kTaxFilingMsgAssistantForbidden;
      notifyListeners();
      return;
    }
    if (prep.aggregateId != _selectedReturnId ||
        prep.contentSha256 != _expectedSha256 ||
        !kSha256HexRe.hasMatch(prep.digestToSign)) {
      _status = TaxFilingStatus.bindingMismatch;
      _errorCode = 'aifina.tax.return_binding_mismatch';
      _errorMessage = kTaxFilingMsgBindingMismatch;
      notifyListeners();
      return;
    }
    if (prep.status != TaxReturnStatus.readyForSign) {
      _status = TaxFilingStatus.historicalLocked;
      _errorCode = 'aifina.tax.historical_locked';
      _errorMessage = kTaxFilingMsgHistoricalLocked;
      notifyListeners();
      return;
    }
    if (!kAuthorityCodeRe.hasMatch(_authorityCode.trim())) {
      _errorCode = 'aifina.validation.bad_authority_code';
      _errorMessage = kTaxFilingMsgBadAuthority;
      notifyListeners();
      return;
    }
    final now = _nowMs();
    if (prep.mandate != null && !prep.mandate!.isValidAt(now)) {
      _status = TaxFilingStatus.mandateRevoked;
      _errorCode = 'aifina.authz.mandate_revoked';
      _errorMessage = kTaxFilingMsgMandateRevoked;
      notifyListeners();
      return;
    }
    if (prep.confirmationExpiresAtMs != null &&
        prep.confirmationExpiresAtMs! <= now) {
      _status = TaxFilingStatus.mandateRevoked;
      _errorCode = 'aifina.authz.confirmation_expired';
      _errorMessage = kTaxFilingMsgMandateRevoked;
      notifyListeners();
      return;
    }
    if (!signer.available) {
      _signerAvailable = false;
      _status = TaxFilingStatus.noSigner;
      _errorCode = 'aifina.crypto.provider_unavailable';
      _errorMessage = kTaxFilingMsgNoSigner;
      notifyListeners();
      return;
    }
    final cert = selectedCertificate;
    if (cert == null) {
      _errorCode = 'aifina.crypto.cert_required';
      _errorMessage = kTaxFilingMsgSelectCert;
      notifyListeners();
      return;
    }
    if (cert.isTestActor) {
      _errorCode = 'aifina.crypto.test_cert_denied';
      _errorMessage = kTaxFilingMsgTestCertDenied;
      notifyListeners();
      return;
    }
    if (cert.revoked) {
      _status = TaxFilingStatus.mandateRevoked;
      _errorCode = 'aifina.crypto.cert_revoked';
      _errorMessage = kTaxFilingMsgMandateRevoked;
      notifyListeners();
      return;
    }
    if (!_consentConfirmed) {
      _errorCode = 'aifina.tax.consent_required';
      _errorMessage = kTaxFilingMsgConsentReset;
      notifyListeners();
      return;
    }

    final epoch = _contextEpoch;
    final seq = ++_reqSeq;
    _status = TaxFilingStatus.signing;
    _errorCode = '';
    _errorMessage = '';
    _notice = '';
    _signCallCount++;
    notifyListeners();

    try {
      final signatureB64 = await signer.signDigest(
        orgId: _orgId,
        returnId: prep.aggregateId,
        contentSha256: prep.contentSha256,
        digestToSign: prep.digestToSign,
        certThumbprint: cert.thumbprint,
      );
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      if (signatureB64.trim().isEmpty) {
        _status = TaxFilingStatus.error;
        _errorCode = 'aifina.crypto.empty_signature';
        _errorMessage = kTaxFilingMsgNoSigner;
        notifyListeners();
        return;
      }
      _signedPayload = TaxReturnSignedPayload(
        returnId: prep.aggregateId,
        contentSha256: prep.contentSha256,
        digestToSign: prep.digestToSign,
        authorityCode: _authorityCode.trim(),
        certThumbprint: cert.thumbprint,
        certLabel: cert.subjectLabel,
        signatureB64: signatureB64.trim(),
        signedAtMs: _nowMs(),
        mchdGuid: prep.mandate?.mchdGuid ?? '',
        mchd: prep.mandate?.toAttachment(),
      );
      _queueState = TaxFilingQueueState.notQueued;
      _status = TaxFilingStatus.signedNotQueued;
      _notice = kTaxFilingMsgSignedNoQueue;
      _lastRecoverySeconds = (_nowMs() - startedAt) / 1000.0;
    } catch (error) {
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      _applyError(error);
    }
    notifyListeners();
  }

  /// Exposed hook for J29c after a verified `ru.tks.submit` receipt is returned.
  void markQueued({required bool queued}) {
    _queueState = queued ? TaxFilingQueueState.queued : TaxFilingQueueState.notQueued;
    notifyListeners();
  }

  /// Invalidate mandate/confirmation externally (e.g., server push or test).
  void revokeMandate({String message = kTaxFilingMsgMandateRevoked}) {
    _contextEpoch++;
    _reqSeq++;
    _signedPayload = null;
    _consentConfirmed = false;
    _queueState = TaxFilingQueueState.notQueued;
    _status = TaxFilingStatus.mandateRevoked;
    _errorCode = 'aifina.authz.mandate_revoked';
    _errorMessage = message;
    notifyListeners();
  }

  void _applyError(Object error) {
    final kind = classifyTaxProblem(error);
    _supportRef = safeTaxTraceId(error);
    _errorCode = safeTaxErrorCode(error);
    _errorMessage = safeTaxErrorDetail(error);
    switch (kind) {
      case TaxReturnFailureDecision.forbidden:
        clearOnRevocation(
          code: _errorCode,
          message: _errorMessage,
          supportRef: _supportRef,
        );
      case TaxReturnFailureDecision.noSigner:
        _signerAvailable = false;
        _status = TaxFilingStatus.noSigner;
      case TaxReturnFailureDecision.ksRefusal:
        _status = TaxFilingStatus.ksRefusal;
      case TaxReturnFailureDecision.incompleteParts:
        _status = TaxFilingStatus.incompleteParts;
      case TaxReturnFailureDecision.bindingMismatch:
        _status = TaxFilingStatus.bindingMismatch;
      case TaxReturnFailureDecision.historicalLocked:
        _status = TaxFilingStatus.historicalLocked;
      case TaxReturnFailureDecision.unavailable:
        _status = TaxFilingStatus.unavailable;
      case TaxReturnFailureDecision.other:
        _status = TaxFilingStatus.error;
    }
  }
}
