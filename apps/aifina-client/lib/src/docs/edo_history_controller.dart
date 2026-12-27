/// Stateful controller for «Электронные документы → Сопоставить» and
/// exchange history (B64a).
///
/// Resides on `_Shell` outside the destructible widget subtree so `pendingDelivery`,
/// `selectedEnvelopeId`, `activeTab`, `lastSyncAt`, and narrow/wide navigation survive
/// resize (`1366 <-> narrow`), panel close/reopen, and route changes.
library;

import 'dart:io' show IOException;

import 'package:flutter/foundation.dart';

import '../transport/client_version_compat.dart';
import 'edo_history_models.dart';

export '../transport/client_version_compat.dart';
export 'edo_history_models.dart';

final class EdoHistoryController extends ChangeNotifier {
  EdoHistoryController({DateTime Function()? clock})
      : _clock = clock ?? DateTime.now;

  final DateTime Function() _clock;

  String orgId = '';
  String activeRole = '';
  int policyEpoch = 0;
  bool canRead = true;
  bool allowEdoSend = true;
  String clientVersion = '1.0';
  ClientCompatibilityDecision compatibility = evaluateClientVersionCompatibility('1.0');
  bool incompatibleReadOnly = false;
  String? compatibilityPrompt;

  EdoViewStatus status = EdoViewStatus.idle;
  EdoHistoryTab activeTab = EdoHistoryTab.titlesAndEvents;
  bool busy = false;
  bool narrowShowingDetail = false;

  List<EdoExchangeEnvelope> envelopes = const <EdoExchangeEnvelope>[];
  List<EdoDeliveryRecord> deliveries = const <EdoDeliveryRecord>[];
  String selectedEnvelopeId = '';
  EdoPendingDelivery? pendingDelivery;
  String lastExchangeAt = '';
  String gatewayReason = '';
  double? lastRecoverySeconds;
  EdoArtifactKind? lastOpenedArtifact;
  String lastOpenedArtifactRef = '';
  String correctionDocumentId = '';
  String returnRowId = '';
  String replyReason = '';

  String errorCode = '';
  String errorMessage = '';
  String lastNotice = '';

  int _seq = 0;
  int _contextEpoch = 0;

  bool get hasPendingQueueCheck => pendingDelivery != null;

  EdoExchangeEnvelope? get selectedEnvelope {
    for (final e in envelopes) {
      if (e.envelopeId == selectedEnvelopeId) return e;
    }
    return null;
  }

  void _clearData() {
    envelopes = const <EdoExchangeEnvelope>[];
    deliveries = const <EdoDeliveryRecord>[];
    selectedEnvelopeId = '';
    lastOpenedArtifact = null;
    lastOpenedArtifactRef = '';
    correctionDocumentId = '';
    returnRowId = '';
    replyReason = '';
    lastNotice = '';
  }

  void bindContext({
    required String orgId,
    required String role,
    required int policyEpoch,
    required bool canRead,
    required bool allowEdoSend,
    String? clientVersion,
  }) {
    final orgChanged = this.orgId.isNotEmpty && this.orgId != orgId;
    final roleChanged = activeRole.isNotEmpty && activeRole != role;
    final epochChanged = this.policyEpoch > 0 && policyEpoch > 0 && this.policyEpoch != policyEpoch;
    if (clientVersion != null && clientVersion.trim().isNotEmpty) {
      final trimmed = clientVersion.trim();
      final changed = this.clientVersion != trimmed;
      this.clientVersion = trimmed;
      compatibility = evaluateClientVersionCompatibility(trimmed);
      if (changed || compatibility.blocksWrite) {
        incompatibleReadOnly = compatibility.blocksWrite;
        compatibilityPrompt = compatibility.actionPrompt;
      }
    }

    this.orgId = orgId;
    activeRole = role;
    this.policyEpoch = policyEpoch;
    this.canRead = canRead;
    this.allowEdoSend = allowEdoSend;

    if (orgChanged || roleChanged || epochChanged || !canRead) {
      _contextEpoch++;
      _seq++;
      _clearData();
      if (orgChanged || roleChanged || !canRead) {
        pendingDelivery = null;
      }
      errorCode = '';
      errorMessage = '';
      gatewayReason = '';
      narrowShowingDetail = false;
      status = canRead ? EdoViewStatus.idle : EdoViewStatus.forbidden;
      if (!canRead) {
        errorMessage = 'Доступ к истории обмена отозван.';
      }
    }
  }

  void clearOnRevocation() {
    _contextEpoch++;
    _seq++;
    orgId = '';
    activeRole = '';
    busy = false;
    _clearData();
    pendingDelivery = null;
    narrowShowingDetail = false;
    errorCode = 'aifina.auth.permission_denied';
    errorMessage = 'Доступ к истории обмена отозван.';
    gatewayReason = '';
    status = EdoViewStatus.forbidden;
    notifyListeners();
  }

  bool _isCurrent(int reqSeq, int reqEpoch, String reqOrg) =>
      reqSeq == _seq && reqEpoch == _contextEpoch && reqOrg == orgId;

  Future<void> loadHistory(
    EdoHistoryDataSource? source, {
    String? preferredEnvelopeId,
  }) async {
    if (!canRead) {
      _clearData();
      status = EdoViewStatus.forbidden;
      errorMessage = 'Нет права доступа к истории обмена.';
      notifyListeners();
      return;
    }
    if (source == null) {
      status = EdoViewStatus.empty;
      notifyListeners();
      return;
    }

    final reqSeq = ++_seq;
    final reqEpoch = _contextEpoch;
    final reqOrg = orgId;
    busy = true;
    status = EdoViewStatus.loading;
    errorCode = '';
    errorMessage = '';
    gatewayReason = '';
    notifyListeners();

    try {
      final loaded = await source.listHistory(orgId: reqOrg);
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;
      final delivs = await source.listDeliveries(orgId: reqOrg);
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;

      envelopes = loaded;
      deliveries = delivs;
      if (loaded.isEmpty) {
        selectedEnvelopeId = '';
        status = hasPendingQueueCheck ? EdoViewStatus.pendingQueueCheck : EdoViewStatus.empty;
      } else {
        lastExchangeAt = loaded.first.lastSyncAt.isNotEmpty ? loaded.first.lastSyncAt : lastExchangeAt;
        if (preferredEnvelopeId != null && loaded.any((e) => e.envelopeId == preferredEnvelopeId)) {
          selectedEnvelopeId = preferredEnvelopeId;
        } else if (selectedEnvelopeId.isEmpty ||
            !loaded.any((e) => e.envelopeId == selectedEnvelopeId)) {
          selectedEnvelopeId = loaded.first.envelopeId;
        }
        status = hasPendingQueueCheck ? EdoViewStatus.pendingQueueCheck : EdoViewStatus.ready;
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

  /// Apply an incoming operator event monotonically (Z149/Z154):
  /// duplicate eventId is ignored; late lower-rank replay never overwrites terminal state.
  bool applyIncomingEvent(String envelopeId, EdoEventEntry event) {
    final idx = envelopes.indexWhere((e) => e.envelopeId == envelopeId);
    if (idx < 0) return false;
    final current = envelopes[idx];
    if (current.events.any((ev) => ev.eventId == event.eventId)) {
      lastNotice = 'Повтор события ${event.eventId} проигнорирован (книга не изменена).';
      notifyListeners();
      return false;
    }
    final nextState = resolveNextMonotonicEdoState(current.operatorState, event.state);
    final updatedEvents = <EdoEventEntry>[...current.events, event];
    final updatedChain = <String>[
      ...current.receiptChain,
      if (event.deliveryKey.isNotEmpty && !current.receiptChain.contains(event.deliveryKey))
        event.deliveryKey,
    ];
    final updated = current.copyWith(
      operatorState: nextState,
      rejectionReason: event.reason.isNotEmpty && nextState == event.state
          ? event.reason
          : current.rejectionReason,
      events: updatedEvents,
      receiptChain: updatedChain,
    );
    envelopes = <EdoExchangeEnvelope>[
      for (var i = 0; i < envelopes.length; i++)
        if (i == idx) updated else envelopes[i],
    ];
    notifyListeners();
    return true;
  }

  Future<void> checkConnection(EdoHistoryDataSource? source) async {
    if (source == null || !canRead) return;
    final reqSeq = ++_seq;
    final reqEpoch = _contextEpoch;
    final reqOrg = orgId;
    busy = true;
    errorMessage = '';
    gatewayReason = '';
    notifyListeners();
    try {
      final ts = await source.checkMailboxConnection(orgId: reqOrg);
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;
      lastExchangeAt = ts;
      lastNotice = 'Подключение к ящику подтверждено ($ts).';
      status = envelopes.isEmpty ? EdoViewStatus.empty : EdoViewStatus.ready;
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

  /// Queue a reply separately; never auto-retries on dropped response (Z153).
  Future<bool> sendReply(
    EdoHistoryDataSource? source, {
    required String envelopeId,
    required String attemptKey,
    required String reasonText,
  }) async {
    if (incompatibleReadOnly || compatibility.blocksWrite) {
      errorCode = 'aifina.contract.incompatible_version';
      errorMessage = compatibilityPrompt ?? kIncompatibleClientVersionPrompt;
      status = EdoViewStatus.error;
      notifyListeners();
      return false;
    }
    if (!allowEdoSend) {
      errorMessage = 'Отправка отключена (режим возврата). Доступна проверка обмена по ящику.';
      notifyListeners();
      return false;
    }
    if (hasPendingQueueCheck) {
      errorMessage = 'Сначала проверьте очередь по предыдущей доставке.';
      notifyListeners();
      return false;
    }
    final env = selectedEnvelope;
    if (source == null || env == null || !canRead) return false;

    final reqSeq = ++_seq;
    final reqEpoch = _contextEpoch;
    final reqOrg = orgId;
    busy = true;
    errorMessage = '';
    gatewayReason = '';
    lastNotice = '';
    notifyListeners();
    try {
      final rec = await source.enqueueReply(
        orgId: reqOrg,
        envelopeId: envelopeId,
        attemptKey: attemptKey,
        reasonText: reasonText,
      );
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return false;
      deliveries = <EdoDeliveryRecord>[
        rec,
        ...deliveries.where((d) => d.deliveryKey != rec.deliveryKey),
      ];
      lastExchangeAt = rec.lastExchangeAt.isNotEmpty ? rec.lastExchangeAt : lastExchangeAt;
      lastNotice = 'Ответ поставлен в очередь (${rec.deliveryKey}).';
      status = EdoViewStatus.ready;
      return true;
    } on IOException catch (_) {
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return false;
      pendingDelivery = EdoPendingDelivery(
        deliveryKey: attemptKey,
        envelopeId: envelopeId,
        attemptKey: attemptKey,
        lastConfirmedVersion: env.lastConfirmedVersion,
        startedAtMs: _clock().millisecondsSinceEpoch,
      );
      status = EdoViewStatus.pendingQueueCheck;
      errorMessage = 'Ответ потерян после постановки. Проверьте очередь без повторной отправки.';
      return false;
    } catch (e) {
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return false;
      _handleError(e);
      return false;
    } finally {
      if (_isCurrent(reqSeq, reqEpoch, reqOrg)) {
        busy = false;
        notifyListeners();
      }
    }
  }

  /// Read delivery status by key after dropped response without resending (Z153).
  Future<EdoDeliveryRecord?> checkDeliveryQueue(
    EdoHistoryDataSource? source, {
    String? deliveryKey,
  }) async {
    final key = (deliveryKey ?? pendingDelivery?.deliveryKey ?? '').trim();
    if (key.isEmpty || source == null || !canRead) return null;
    final reqSeq = ++_seq;
    final reqEpoch = _contextEpoch;
    final reqOrg = orgId;
    final startMs = pendingDelivery?.startedAtMs ?? _clock().millisecondsSinceEpoch;
    busy = true;
    errorMessage = '';
    notifyListeners();
    try {
      final found = await source.getDeliveryByKey(orgId: reqOrg, deliveryKey: key);
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return null;
      if (found == null) {
        status = EdoViewStatus.pendingQueueCheck;
        errorMessage = 'Задание очереди $key пока не найдено.';
        return null;
      }
      final elapsedMs = _clock().millisecondsSinceEpoch - startMs;
      lastRecoverySeconds = (elapsedMs < 0 ? 0 : elapsedMs) / 1000.0;
      pendingDelivery = null;
      deliveries = <EdoDeliveryRecord>[
        found,
        ...deliveries.where((d) => d.deliveryKey != found.deliveryKey),
      ];
      final envIdx = envelopes.indexWhere((e) => e.envelopeId == found.envelopeId);
      if (envIdx >= 0 && found.operatorState.isNotEmpty) {
        final current = envelopes[envIdx];
        final nextState = resolveNextMonotonicEdoState(
          current.operatorState,
          found.operatorState,
        );
        final nextChain = <String>[
          ...current.receiptChain,
          if (!current.receiptChain.contains(found.deliveryKey)) found.deliveryKey,
        ];
        final updated = current.copyWith(
          operatorState: nextState,
          rejectionReason: found.reason.isNotEmpty && nextState == found.operatorState
              ? found.reason
              : current.rejectionReason,
          receiptChain: nextChain,
        );
        envelopes = <EdoExchangeEnvelope>[
          for (var i = 0; i < envelopes.length; i++)
            if (i == envIdx) updated else envelopes[i],
        ];
      }
      if (found.lastExchangeAt.isNotEmpty) lastExchangeAt = found.lastExchangeAt;
      lastNotice = 'Квитанция очереди: ${edoStateLabelRu(found.operatorState)}'
          '${found.reason.isNotEmpty ? ' · причина: ${found.reason}' : ''}.';
      status = EdoViewStatus.ready;
      return found;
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

  void selectEnvelope(String envelopeId, {bool openDetailPane = false}) {
    selectedEnvelopeId = envelopeId;
    returnRowId = envelopeId;
    if (openDetailPane) narrowShowingDetail = true;
    notifyListeners();
  }

  void setTab(EdoHistoryTab tab) {
    activeTab = tab;
    notifyListeners();
  }

  void backToList() {
    narrowShowingDetail = false;
    notifyListeners();
  }

  void openArtifact(EdoArtifactKind kind) {
    final env = selectedEnvelope;
    if (env == null) return;
    final ref = switch (kind) {
      EdoArtifactKind.scan => env.scanRef,
      EdoArtifactKind.edoOriginal => env.originalRef,
      EdoArtifactKind.printedView => env.printedViewRef,
    };
    if (ref.isEmpty) {
      lastNotice = 'Файл недоступен для выбранного документа.';
    } else {
      lastOpenedArtifact = kind;
      lastOpenedArtifactRef = ref;
      lastNotice = switch (kind) {
        EdoArtifactKind.scan => 'Открыт скан: $ref',
        EdoArtifactKind.edoOriginal => 'Открыт оригинал ЭДО: $ref',
        EdoArtifactKind.printedView => 'Открыта печатная форма: $ref',
      };
    }
    notifyListeners();
  }

  void setReplyReason(String value) {
    replyReason = value;
  }

  void openAuthorizedCorrection() {
    final env = selectedEnvelope;
    if (env == null) return;
    correctionDocumentId = env.documentId;
    lastNotice = 'Переход к разрешённому исправлению документа ${env.documentId}.';
    notifyListeners();
  }

  void _handleError(Object error) {
    if (error is EdoHistoryProblem) {
      errorCode = error.code;
      if (error.lastExchangeAt.isNotEmpty) lastExchangeAt = error.lastExchangeAt;
      if (error.status == 426 || error.code == 'aifina.contract.incompatible_version') {
        incompatibleReadOnly = true;
        compatibilityPrompt = kIncompatibleClientVersionPrompt;
        errorCode = error.code.isNotEmpty ? error.code : 'aifina.contract.incompatible_version';
        errorMessage = kIncompatibleClientVersionPrompt;
        status = EdoViewStatus.error;
      } else if (error.status == 403 || error.status == 401) {
        _clearData();
        pendingDelivery = null;
        status = EdoViewStatus.forbidden;
        errorMessage = 'Доступ к истории обмена запрещён (403).';
      } else if (error.status == 503) {
        gatewayReason = error.reason.isNotEmpty ? error.reason : 'gateway_unavailable';
        status = EdoViewStatus.gatewayUnavailable;
        errorMessage = 'Шлюз ЭДО недоступен ($gatewayReason). Последний обмен: '
            '${lastExchangeAt.isNotEmpty ? lastExchangeAt : 'не выполнялся'}.';
      } else if (error.status == 409) {
        status = EdoViewStatus.conflict;
        errorMessage = error.message;
      } else {
        status = EdoViewStatus.error;
        errorMessage = error.message;
      }
      return;
    }
    status = EdoViewStatus.error;
    errorMessage = error.toString();
  }
}
