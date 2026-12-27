/// Stateful controller for «Электронные документы → Подписать» (B62a).
///
/// Resides on `_Shell` outside the destructible widget subtree so `pendingAttempt`,
/// `selectedCertThumbprint`, `selectedEnvelopeId`, `lastConfirmedVersion`, and
/// narrow/wide navigation survive resize (`1366 <-> narrow`), panel close/reopen,
/// and route changes.
///
/// Enforces:
/// - Explicit certificate selection (never auto-selects first cert, rejects test actors).
/// - Draft preservation on cancel, missing device, revocation (`403`), conflict (`409`), expiry.
/// - Signature confirmation STRICTLY from verified server receipt (never local device click).
/// - Separate delivery status and separate opening of signed original vs printed view.
library;

import 'dart:io' show IOException;

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';
import 'ukep_signing_models.dart';

export 'ukep_signing_models.dart';

final class UkepSigningController extends ChangeNotifier {
  UkepSigningController({DateTime Function()? clock})
      : _clock = clock ?? DateTime.now;

  final DateTime Function() _clock;

  String orgId = '';
  String activeRole = '';
  int policyEpoch = 0;
  String clientVersion = '1.0';
  bool canRead = true;
  bool canSign = true;
  bool allowUkepSigning = true;

  UkepCompatibilityDecision compatibility =
      evaluateUkepClientCompatibility('1.0');
  UkepSignViewStatus status = UkepSignViewStatus.idle;
  UkepVerifiedSignatureStatus signatureStatus = UkepVerifiedSignatureStatus.none;
  UkepSeparateDeliveryStatus deliveryStatus = UkepSeparateDeliveryStatus.notRequested;
  bool busy = false;
  bool narrowShowingDetail = false;
  bool deviceAvailable = false;

  List<UkepSigningContext> envelopes = const <UkepSigningContext>[];
  String selectedEnvelopeId = '';
  UkepSigningContext? activeContext;
  List<UkepCertificateOption> certificates = const <UkepCertificateOption>[];
  String selectedCertThumbprint = '';
  UkepReceiptRecord? confirmedReceipt;
  List<UkepReceiptRecord> historyReceipts = const <UkepReceiptRecord>[];
  UkepPendingAttempt? pendingAttempt;
  double? lastRecoverySeconds;
  String lastDraftPathOpened = '';
  UkepArtifactOpenMode? lastOpenedArtifact;
  String lastOpenedArtifactRef = '';
  String returnRowId = '';

  String errorCode = '';
  String errorMessage = '';
  String supportRef = '';
  String lastNotice = '';

  int _seq = 0;
  int _contextEpoch = 0;

  bool get hasPendingRecovery => pendingAttempt != null;

  bool get isSignatureConfirmed =>
      signatureStatus == UkepVerifiedSignatureStatus.verified &&
      confirmedReceipt != null &&
      confirmedReceipt!.verified &&
      confirmedReceipt!.effects == 1;

  bool get canShowSignAction =>
      allowUkepSigning &&
      canSign &&
      compatibility.writeAllowed &&
      deviceAvailable &&
      !hasPendingRecovery &&
      activeContext != null &&
      !(activeContext!.prepareDisabled) &&
      status != UkepSignViewStatus.forbidden &&
      status != UkepSignViewStatus.incompatible;

  void _clearViewData({bool keepDraftPath = false}) {
    final savedDraft = keepDraftPath ? activeContext?.draftPath ?? lastDraftPathOpened : '';
    envelopes = const <UkepSigningContext>[];
    activeContext = null;
    certificates = const <UkepCertificateOption>[];
    selectedCertThumbprint = '';
    confirmedReceipt = null;
    historyReceipts = const <UkepReceiptRecord>[];
    signatureStatus = UkepVerifiedSignatureStatus.none;
    deliveryStatus = UkepSeparateDeliveryStatus.notRequested;
    lastOpenedArtifact = null;
    lastOpenedArtifactRef = '';
    if (!keepDraftPath) {
      lastDraftPathOpened = '';
    } else {
      lastDraftPathOpened = savedDraft;
    }
  }

  void bindContext({
    required String orgId,
    required String role,
    required int policyEpoch,
    required String clientVersion,
    required bool canRead,
    required bool canSign,
    required bool allowUkepSigning,
  }) {
    final orgChanged = this.orgId.isNotEmpty && this.orgId != orgId;
    final roleChanged = activeRole.isNotEmpty && activeRole != role;
    final epochChanged = this.policyEpoch > 0 && policyEpoch > 0 && this.policyEpoch != policyEpoch;
    final versionChanged = this.clientVersion != clientVersion;

    this.orgId = orgId;
    activeRole = role;
    this.policyEpoch = policyEpoch;
    this.clientVersion = clientVersion;
    this.canRead = canRead;
    this.canSign = canSign;
    this.allowUkepSigning = allowUkepSigning;
    compatibility = evaluateUkepClientCompatibility(clientVersion);

    if (orgChanged || roleChanged || epochChanged || !canRead) {
      _contextEpoch++;
      _seq++;
      _clearViewData(keepDraftPath: !orgChanged && activeContext != null);
      if (orgChanged) {
        pendingAttempt = null;
        selectedEnvelopeId = '';
        returnRowId = '';
      }
      errorCode = '';
      errorMessage = '';
      supportRef = '';
      lastNotice = '';
      narrowShowingDetail = false;
      status = canRead ? UkepSignViewStatus.idle : UkepSignViewStatus.forbidden;
      if (!canRead) {
        errorMessage = 'Полномочие подписания отозвано. Черновик сохранён.';
      }
    } else if (versionChanged) {
      _contextEpoch++;
      _seq++;
      if (!compatibility.readAllowed) {
        _clearViewData(keepDraftPath: true);
        status = UkepSignViewStatus.incompatible;
        errorMessage = compatibility.actionPrompt ?? 'Версия клиента не поддерживается.';
      } else if (status == UkepSignViewStatus.incompatible) {
        errorMessage = '';
        status = UkepSignViewStatus.idle;
      }
    }

    if (!compatibility.readAllowed) {
      _clearViewData(keepDraftPath: true);
      status = UkepSignViewStatus.incompatible;
      errorMessage = compatibility.actionPrompt ?? 'Версия клиента не поддерживается.';
    }
  }

  bool _isCurrent(int reqSeq, int reqEpoch, String reqOrg) =>
      reqSeq == _seq && reqEpoch == _contextEpoch && reqOrg == orgId;

  Future<void> loadWorkspace(
    UkepSigningDataSource? source,
    UkepDevicePort? device, {
    String? preferredEnvelopeId,
  }) async {
    compatibility = evaluateUkepClientCompatibility(clientVersion);
    if (!compatibility.readAllowed) {
      _clearViewData(keepDraftPath: true);
      status = UkepSignViewStatus.incompatible;
      errorMessage = compatibility.actionPrompt ?? 'Версия клиента не поддерживается.';
      notifyListeners();
      return;
    }
    if (!canRead) {
      _clearViewData(keepDraftPath: true);
      status = UkepSignViewStatus.forbidden;
      errorMessage = 'Нет права доступа к подписанию документов.';
      notifyListeners();
      return;
    }
    if (source == null) {
      status = UkepSignViewStatus.idle;
      notifyListeners();
      return;
    }

    final reqSeq = ++_seq;
    final reqEpoch = _contextEpoch;
    final reqOrg = orgId;
    busy = true;
    status = UkepSignViewStatus.loading;
    errorCode = '';
    errorMessage = '';
    supportRef = '';
    notifyListeners();

    try {
      final loaded = await source.listEnvelopes(orgId: reqOrg);
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;
      envelopes = loaded;
      if (loaded.isEmpty) {
        activeContext = null;
        status = UkepSignViewStatus.notFound;
        busy = false;
        notifyListeners();
        return;
      }
      final nextEnvId = (preferredEnvelopeId != null &&
              loaded.any((e) => e.envelopeId == preferredEnvelopeId))
          ? preferredEnvelopeId
          : (selectedEnvelopeId.isNotEmpty &&
                  loaded.any((e) => e.envelopeId == selectedEnvelopeId))
              ? selectedEnvelopeId
              : loaded.first.envelopeId;
      selectedEnvelopeId = nextEnvId;

      final ctx = await source.loadContext(orgId: reqOrg, envelopeId: nextEnvId);
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;
      activeContext = ctx;
      lastDraftPathOpened = ctx.draftPath;
      deliveryStatus = ctx.deliveryStatus;

      final sigs = await source.listSignatures(orgId: reqOrg, envelopeId: nextEnvId);
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;
      historyReceipts = sigs;
      final verified = sigs.where((r) => r.verified && r.effects == 1).toList();
      if (verified.isNotEmpty) {
        confirmedReceipt = verified.first;
        signatureStatus = UkepVerifiedSignatureStatus.verified;
        deliveryStatus = verified.first.deliveryStatus;
      } else {
        confirmedReceipt = null;
        signatureStatus = hasPendingRecovery
            ? UkepVerifiedSignatureStatus.pendingReceipt
            : UkepVerifiedSignatureStatus.none;
      }

      // Probe signing device: NEVER auto-select first cert, ALWAYS exclude test actors.
      if (device != null && allowUkepSigning && compatibility.writeAllowed) {
        final avail = await device.probeAvailable();
        if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;
        if (!avail) {
          deviceAvailable = false;
          certificates = const <UkepCertificateOption>[];
          selectedCertThumbprint = '';
          if (!hasPendingRecovery) status = UkepSignViewStatus.noSignerDevice;
        } else {
          final rawCerts = await device.listCertificates();
          if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;
          final realCerts = rawCerts.where((c) => !c.isTestActor).toList(growable: false);
          certificates = realCerts;
          deviceAvailable = realCerts.isNotEmpty;
          // Preserve ONLY an explicit prior selection still present in realCerts.
          if (!realCerts.any((c) => c.thumbprint == selectedCertThumbprint)) {
            selectedCertThumbprint = '';
          }
          if (!deviceAvailable && !hasPendingRecovery) {
            status = UkepSignViewStatus.noSignerDevice;
          } else if (hasPendingRecovery) {
            status = UkepSignViewStatus.pendingRecovery;
          } else if (isSignatureConfirmed) {
            status = UkepSignViewStatus.confirmed;
          } else {
            status = UkepSignViewStatus.ready;
          }
        }
      } else {
        deviceAvailable = false;
        certificates = const <UkepCertificateOption>[];
        selectedCertThumbprint = '';
        if (hasPendingRecovery) {
          status = UkepSignViewStatus.pendingRecovery;
        } else if (isSignatureConfirmed) {
          status = UkepSignViewStatus.confirmed;
        } else {
          status = UkepSignViewStatus.ready;
        }
      }
    } catch (e) {
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;
      _handleError(e);
    } finally {
      if (_isCurrent(reqSeq, reqEpoch, reqOrg)) {
        busy = false;
        notifyListeners();
      }
    }
  }

  /// Explicitly select a non-test certificate (no automatic first selection).
  bool selectCertificate(String thumbprint) {
    final match = certificates.where((c) => c.thumbprint == thumbprint && !c.isTestActor);
    if (match.isEmpty) {
      errorMessage = 'Недопустимый сертификат (тестовый исполнитель запрещён).';
      notifyListeners();
      return false;
    }
    selectedCertThumbprint = thumbprint;
    errorMessage = '';
    notifyListeners();
    return true;
  }

  Future<void> selectEnvelope(
    UkepSigningDataSource? source,
    UkepDevicePort? device,
    String envelopeId, {
    bool openDetailPane = false,
  }) async {
    returnRowId = envelopeId;
    selectedEnvelopeId = envelopeId;
    if (openDetailPane) narrowShowingDetail = true;
    await loadWorkspace(source, device, preferredEnvelopeId: envelopeId);
  }

  void backToList() {
    narrowShowingDetail = false;
    notifyListeners();
  }

  void openSavedDraft() {
    if (activeContext != null) {
      lastDraftPathOpened = activeContext!.draftPath;
      lastNotice = 'Открыт сохранённый черновик: ${activeContext!.draftPath}';
      notifyListeners();
    }
  }

  void openArtifact(UkepArtifactOpenMode mode) {
    final ref = mode == UkepArtifactOpenMode.signedOriginal
        ? (confirmedReceipt?.signedOriginalRef ?? activeContext?.signedOriginalRef ?? '')
        : (confirmedReceipt?.printedViewRef ?? activeContext?.printedViewRef ?? '');
    if (ref.isEmpty) {
      lastNotice = mode == UkepArtifactOpenMode.signedOriginal
          ? 'Подписанный оригинал ещё недоступен.'
          : 'Печатное представление недоступно.';
    } else {
      lastOpenedArtifact = mode;
      lastOpenedArtifactRef = ref;
      lastNotice = mode == UkepArtifactOpenMode.signedOriginal
          ? 'Открыт подписанный оригинал: $ref'
          : 'Открыто печатное представление: $ref';
    }
    notifyListeners();
  }

  /// Execute prepare -> device sign -> submit. Local device success NEVER confirms signature!
  Future<bool> startAndSubmitSigning(
    UkepSigningDataSource? source,
    UkepDevicePort? device, {
    required String attemptKey,
  }) async {
    compatibility = evaluateUkepClientCompatibility(clientVersion);
    if (!compatibility.writeAllowed) {
      status = compatibility.readAllowed
          ? UkepSignViewStatus.ready
          : UkepSignViewStatus.incompatible;
      errorMessage = compatibility.actionPrompt ?? 'Подписание недоступно для этой версии клиента.';
      notifyListeners();
      return false;
    }
    if (!allowUkepSigning || !canSign) {
      errorMessage = 'Подписание отключено действующими правами или режимом возврата.';
      notifyListeners();
      return false;
    }
    if (hasPendingRecovery) {
      errorMessage = 'Сначала проверьте квитанцию предыдущей попытки.';
      notifyListeners();
      return false;
    }
    final ctx = activeContext;
    if (source == null || device == null || ctx == null) return false;
    if (!deviceAvailable || certificates.isEmpty) {
      status = UkepSignViewStatus.noSignerDevice;
      errorMessage = 'Средство подписи недоступно. Черновик сохранён.';
      notifyListeners();
      return false;
    }
    if (selectedCertThumbprint.isEmpty) {
      errorMessage = 'Явно выберите сертификат перед подписанием.';
      notifyListeners();
      return false;
    }
    final chosen = certificates.where((c) => c.thumbprint == selectedCertThumbprint && !c.isTestActor);
    if (chosen.isEmpty) {
      errorMessage = 'Выбран недопустимый или тестовый сертификат.';
      notifyListeners();
      return false;
    }

    final reqSeq = ++_seq;
    final reqEpoch = _contextEpoch;
    final reqOrg = orgId;
    busy = true;
    status = UkepSignViewStatus.signing;
    errorCode = '';
    errorMessage = '';
    lastNotice = '';
    notifyListeners();

    try {
      final prepared = await source.prepareSign(
        orgId: reqOrg,
        envelopeId: ctx.envelopeId,
        expectedRevision: ctx.documentRevision,
        attemptKey: attemptKey,
        certThumbprint: selectedCertThumbprint,
      );
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return false;

      if (prepared.verifiedContext != null) {
        final vc = prepared.verifiedContext!;
        final rawAmt = vc['amount'];
        final verifiedAmt = (rawAmt is PersonaJson &&
                rawAmt['minor'] is String &&
                rawAmt['currency'] is String)
            ? MoneyDto.fromJson(rawAmt)
            : ctx.amount;
        activeContext = UkepSigningContext(
          orgId: (vc['orgId'] as String?) ?? ctx.orgId,
          orgTitle: ctx.orgTitle,
          actorId: (vc['actorId'] as String?) ?? ctx.actorId,
          signerLabel: ctx.signerLabel,
          envelopeId: (vc['envelopeId'] as String?) ?? ctx.envelopeId,
          documentTitle: ctx.documentTitle,
          documentRevision: ctx.documentRevision,
          recipient: (vc['recipient'] as String?) ?? ctx.recipient,
          amount: verifiedAmt,
          mandateId: (vc['mandateId'] as String?) ?? ctx.mandateId,
          mandateVersion: (vc['mandateGuid'] as String?) ?? ctx.mandateVersion,
          permissionVersion: ctx.permissionVersion,
          draftPath: ctx.draftPath,
          signedOriginalRef: (vc['signedOriginalRef'] as String?) ?? ctx.signedOriginalRef,
          printedViewRef: ctx.printedViewRef,
          expiresAtSecs: prepared.issuedAtEpochSeconds + prepared.ttlSeconds,
          lastConfirmedVersion: ctx.lastConfirmedVersion,
          deliveryStatus: ctx.deliveryStatus,
          prepareDisabled: ctx.prepareDisabled,
        );
        notifyListeners();
      }

      final outcome = await device.signChallenge(
        envelopeId: ctx.envelopeId,
        certThumbprint: selectedCertThumbprint,
        signingIntentJws: prepared.signingIntentJws,
      );
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return false;

      if (outcome is UkepDeviceCancelled) {
        // Z151: refusal in signing tool preserves draft with zero signatures/deliveries.
        status = UkepSignViewStatus.cancelled;
        signatureStatus = UkepVerifiedSignatureStatus.none;
        lastNotice = 'Подписание отменено в средстве подписи. Черновик сохранён, подписи и доставки отсутствуют.';
        return false;
      }

      final signed = outcome as UkepDeviceSigned;
      // Local device success is NOT proof! Remain pendingReceipt until verified server receipt.
      signatureStatus = UkepVerifiedSignatureStatus.pendingReceipt;
      pendingAttempt = UkepPendingAttempt(
        attemptKey: attemptKey,
        orgId: reqOrg,
        envelopeId: ctx.envelopeId,
        documentRevision: ctx.documentRevision,
        certThumbprint: selectedCertThumbprint,
        lastConfirmedVersion: ctx.lastConfirmedVersion,
        startedAtMs: _clock().millisecondsSinceEpoch,
      );
      notifyListeners();

      final receipt = await source.submitSignature(
        orgId: reqOrg,
        envelopeId: ctx.envelopeId,
        certThumbprint: signed.certThumbprint,
        challengeId: prepared.challengeId,
        issuedAtEpochSeconds: prepared.issuedAtEpochSeconds,
        signingIntentJws: prepared.signingIntentJws,
        cmsBytes: signed.cmsBytes,
        attemptKey: attemptKey,
        ttlSeconds: prepared.ttlSeconds,
        challengeJwsCompact: prepared.challengeJwsCompact,
        approvalSignature: signed.approvalSignature,
        signedAtEpochSeconds: signed.signedAtEpochSeconds,
      );
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return false;
      if (receipt.verified && receipt.effects == 1) {
        pendingAttempt = null;
        confirmedReceipt = receipt;
        signatureStatus = UkepVerifiedSignatureStatus.verified;
        deliveryStatus = receipt.deliveryStatus;
        historyReceipts = <UkepReceiptRecord>[
          receipt,
          ...historyReceipts.where((r) => r.attemptKey != receipt.attemptKey),
        ];
        status = UkepSignViewStatus.confirmed;
        lastNotice = 'Подпись подтверждена квитанцией (${receipt.certThumbprint}). Статус доставки отдельный.';
        return true;
      }
      // Server did not return verified receipt -> stay in pendingRecovery.
      status = UkepSignViewStatus.pendingRecovery;
      errorMessage = 'Локального события подписи недостаточно; ожидается проверенная квитанция.';
      return false;
    } on IOException catch (_) {
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return false;
      pendingAttempt ??= UkepPendingAttempt(
        attemptKey: attemptKey,
        orgId: reqOrg,
        envelopeId: ctx.envelopeId,
        documentRevision: ctx.documentRevision,
        certThumbprint: selectedCertThumbprint,
        lastConfirmedVersion: ctx.lastConfirmedVersion,
        startedAtMs: _clock().millisecondsSinceEpoch,
      );
      signatureStatus = UkepVerifiedSignatureStatus.pendingReceipt;
      status = UkepSignViewStatus.pendingRecovery;
      errorMessage = 'Ответ потерян. Проверьте квитанцию по ключу попытки без повторного подписания.';
      return false;
    } on UkepSignProblem catch (p) {
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return false;
      if (p.status == 403 && p.restrictedNoSigner) {
        pendingAttempt = null;
        signatureStatus = UkepVerifiedSignatureStatus.none;
        deviceAvailable = false;
        if (p.draftPath != null && p.draftPath!.isNotEmpty) {
          lastDraftPathOpened = p.draftPath!;
        }
        status = UkepSignViewStatus.noSignerDevice;
        errorCode = p.code;
        errorMessage = 'Средство подписи не подключено. Черновик сохранён.';
      } else if (p.status == 403 || p.status == 401) {
        pendingAttempt = null;
        signatureStatus = UkepVerifiedSignatureStatus.none;
        status = UkepSignViewStatus.forbidden;
        errorCode = p.code;
        errorMessage = 'Полномочие отозвано или истекло (403). Черновик сохранён, подписей нет.';
      } else if (p.status == 409) {
        pendingAttempt = null;
        signatureStatus = UkepVerifiedSignatureStatus.none;
        status = UkepSignViewStatus.conflict;
        errorCode = p.code;
        errorMessage = 'Документ изменился до подтверждения (409). Черновик сохранён, перечитайте карточку.';
      } else if (p.status == 426) {
        pendingAttempt = null;
        status = UkepSignViewStatus.incompatible;
        errorCode = p.code;
        errorMessage = p.message;
      } else if (p.status == 503) {
        status = UkepSignViewStatus.unavailable;
        errorCode = p.code;
        errorMessage = 'Сервис подписи временно недоступен (503). Черновик сохранён.';
      } else {
        _handleError(p);
      }
      return false;
    } finally {
      if (_isCurrent(reqSeq, reqEpoch, reqOrg)) {
        busy = false;
        notifyListeners();
      }
    }
  }

  /// Read verified receipt by attemptKey after challenge expiry or lost response (Z152).
  Future<UkepReceiptRecord?> recoverReceipt(
    UkepSigningDataSource? source, {
    String? attemptKey,
  }) async {
    final pending = pendingAttempt;
    final key = (attemptKey ?? pending?.attemptKey ?? '').trim();
    final envId = pending?.envelopeId ?? selectedEnvelopeId;
    if (key.isEmpty || envId.isEmpty || source == null) return null;
    compatibility = evaluateUkepClientCompatibility(clientVersion);
    if (!compatibility.readAllowed) {
      status = UkepSignViewStatus.incompatible;
      errorMessage = compatibility.actionPrompt ?? 'Версия клиента не поддерживается.';
      notifyListeners();
      return null;
    }
    if (!canRead) {
      status = UkepSignViewStatus.forbidden;
      errorMessage = 'Нет права на чтение квитанции.';
      notifyListeners();
      return null;
    }

    final reqSeq = ++_seq;
    final reqEpoch = _contextEpoch;
    final reqOrg = orgId;
    final startMs = pending?.startedAtMs ?? _clock().millisecondsSinceEpoch;
    busy = true;
    errorCode = '';
    errorMessage = '';
    notifyListeners();
    try {
      final receipt = await source.readReceiptByAttemptKey(
        orgId: reqOrg,
        envelopeId: envId,
        attemptKey: key,
      );
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return null;
      final sigs = await source.listSignatures(orgId: reqOrg, envelopeId: envId);
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return null;
      historyReceipts = sigs;

      if (receipt == null || !receipt.verified) {
        status = UkepSignViewStatus.pendingRecovery;
        signatureStatus = UkepVerifiedSignatureStatus.pendingReceipt;
        errorMessage = 'Проверенная квитанция по ключу $key пока не найдена.';
        return null;
      }
      final elapsedMs = _clock().millisecondsSinceEpoch - startMs;
      lastRecoverySeconds = (elapsedMs < 0 ? 0 : elapsedMs) / 1000.0;
      pendingAttempt = null;
      confirmedReceipt = receipt;
      signatureStatus = UkepVerifiedSignatureStatus.verified;
      deliveryStatus = receipt.deliveryStatus;
      status = UkepSignViewStatus.confirmed;
      lastNotice = 'Квитанция подтверждена (${receipt.certThumbprint}). Подпись не перевыпускалась.';
      return receipt;
    } catch (e) {
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return null;
      _handleError(e);
      return null;
    } finally {
      if (_isCurrent(reqSeq, reqEpoch, reqOrg)) {
        busy = false;
        notifyListeners();
      }
    }
  }

  void _handleError(Object error) {
    if (error is UkepSignProblem) {
      errorCode = error.code;
      supportRef = error.supportRef;
      if (error.status == 403 && error.restrictedNoSigner) {
        deviceAvailable = false;
        if (error.draftPath != null && error.draftPath!.isNotEmpty) {
          lastDraftPathOpened = error.draftPath!;
        }
        status = UkepSignViewStatus.noSignerDevice;
        errorMessage = 'Средство подписи не подключено. Черновик сохранён.';
      } else if (error.status == 403 || error.status == 401) {
        _clearViewData(keepDraftPath: true);
        status = UkepSignViewStatus.forbidden;
        errorMessage = 'Доступ запрещён (403). Черновик сохранён.';
      } else if (error.status == 426) {
        _clearViewData(keepDraftPath: true);
        status = UkepSignViewStatus.incompatible;
        errorMessage = error.message;
      } else if (error.status == 503) {
        status = UkepSignViewStatus.unavailable;
        errorMessage = 'Сервис временно недоступен (503).';
      } else if (error.status == 404) {
        activeContext = null;
        status = UkepSignViewStatus.notFound;
        errorMessage = 'Документ не найден.';
      } else {
        status = UkepSignViewStatus.error;
        errorMessage = error.message;
      }
      return;
    }
    status = UkepSignViewStatus.error;
    errorMessage = error.toString();
  }
}
