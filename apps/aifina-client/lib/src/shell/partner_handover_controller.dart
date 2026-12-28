/// Host-side state controller for «Организация → Обслуживающая фирма» (`I43c`, Z96/Z97/Z98/Z100).
///
/// Owned by `AfDualPersonaShell` state so layout resizes (1365/1366/1367 px) and panel
/// close/reopen preserve drafts, confirmation state, `idempotencyKey`, and `unknownOutcome`.
/// Clears definitively-not-dispatched pre-dispatch attempts (`403`, `409`, `503 before_dispatch`)
/// matching the accepted `I43B-B1` fix so refresh/reopen never deadlocks on `404`.
library;

import 'dart:async';
import 'dart:io' show IOException;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';
import 'partner_handover_models.dart';

export 'partner_handover_models.dart';

final class PartnerHandoverController {
  PartnerHandoverController({PartnerHandoverAttemptStore? attemptStore})
    : _attemptStore = attemptStore ?? InMemoryPartnerHandoverAttemptStore();

  PartnerHandoverAttemptStore _attemptStore;

  int _contextEpoch = 0;
  int _requestSeq = 0;
  String _orgId = '';
  String _role = '';
  String _permissionsVersion = '';
  bool _busy = false;
  bool _ownerConfirmed = false;
  bool _focusRefreshAfterFailure = false;
  HandoverStatusResponse? _statusData;
  HandoverProblemException? _problem;
  SavedHandoverAttempt? _savedAttempt;

  int get contextEpoch => _contextEpoch;
  String get orgId => _orgId;
  String get role => _role;
  bool get busy => _busy;
  bool get ownerConfirmed => _ownerConfirmed;
  bool get focusRefreshAfterFailure => _focusRefreshAfterFailure;
  HandoverStatusResponse? get statusData => _statusData;
  HandoverProblemException? get problem => _problem;
  SavedHandoverAttempt? get savedAttempt => _savedAttempt;

  bool get canOwnerRole => isHandoverOwnerRole(_role);

  bool get hasCriticalUnavailable {
    final items = _statusData?.unavailableSteps ?? const <UnavailableStepView>[];
    for (final item in items) {
      if (item.step == 'handover_repository' ||
          item.step == 'axlic_issuer' ||
          item.step == 'entitlement_snapshot' ||
          item.step == 'handover_paused') {
        return true;
      }
    }
    return false;
  }

  bool get canSubmitHandover =>
      canOwnerRole &&
      !_busy &&
      _statusData?.activeEngagement != null &&
      !hasCriticalUnavailable &&
      _problem?.status != 503 &&
      _problem?.status != 403 &&
      _problem?.code != 'aifina.partner.handover_binding_stale' &&
      _ownerConfirmed &&
      _savedAttempt?.phase != HandoverAttemptPhase.dispatching &&
      _savedAttempt?.phase != HandoverAttemptPhase.unknownOutcome;

  String effectiveSupportChannel(String fallbackChannel) {
    final fromStatus = _statusData?.supportChannel;
    if (fromStatus != null && fromStatus.trim().isNotEmpty) return fromStatus.trim();
    final fromProb = _problem?.supportChannel;
    if (fromProb != null && fromProb.trim().isNotEmpty) return fromProb.trim();
    return fallbackChannel.trim();
  }

  bool hasNoSlaNotice(String fallbackChannel) {
    if (effectiveSupportChannel(fallbackChannel).isEmpty) return true;
    return _statusData?.serviceNotice == 'support_unavailable_no_sla' ||
        _problem?.serviceNotice == 'support_unavailable_no_sla';
  }

  String get lastConfirmedSummary =>
      _statusData?.lastConfirmedOperation ??
      _statusData?.lastConfirmedStep ??
      _problem?.lastConfirmedStep ??
      '';

  void attachAttemptStore(PartnerHandoverAttemptStore? store) {
    if (store != null) _attemptStore = store;
  }

  void setOwnerConfirmed(bool value) {
    if (!canOwnerRole) return;
    _ownerConfirmed = value;
  }

  void consumeFocusRefreshFlag() {
    _focusRefreshAfterFailure = false;
  }

  void syncContext({
    required String orgId,
    required String role,
    required String permissionsVersion,
  }) {
    final changed =
        orgId != _orgId || role != _role || permissionsVersion != _permissionsVersion;
    if (!changed) return;
    ++_contextEpoch;
    ++_requestSeq;
    _orgId = orgId;
    _role = role;
    _permissionsVersion = permissionsVersion;
    _busy = false;
    _ownerConfirmed = false;
    _focusRefreshAfterFailure = false;
    _statusData = null;
    _problem = null;
    _savedAttempt = _orgId.isNotEmpty ? _attemptStore.read(_orgId) : null;
  }

  void reloadSavedAttempt() {
    _savedAttempt = _orgId.isNotEmpty ? _attemptStore.read(_orgId) : null;
  }

  /// Clears visible protected handover state immediately on revocation, mismatch, or pause.
  void clearOnRevocationOrPause() {
    ++_contextEpoch;
    ++_requestSeq;
    _busy = false;
    _ownerConfirmed = false;
    _focusRefreshAfterFailure = false;
    _statusData = null;
    _problem = null;
    _savedAttempt = null;
  }

  Future<void> fetchStatus(
    PartnerHandoverDataSource? source, {
    String? overrideIdempotencyKey,
    String? overrideHandoverId,
    required VoidCallback onChanged,
  }) async {
    if (source == null || _orgId.isEmpty) return;
    final epoch = _contextEpoch;
    final seq = ++_requestSeq;
    final reqOrg = _orgId;
    _busy = true;
    _problem = null;
    _focusRefreshAfterFailure = false;

    String? queryKey;
    String? queryHid;
    if (overrideIdempotencyKey != null || overrideHandoverId != null) {
      queryKey = overrideIdempotencyKey;
      queryHid = overrideHandoverId;
    } else if (_savedAttempt != null && _savedAttempt!.phase != HandoverAttemptPhase.rejected) {
      queryKey = _savedAttempt!.idempotencyKey.isNotEmpty
          ? _savedAttempt!.idempotencyKey
          : null;
      queryHid = _savedAttempt!.handoverId.isNotEmpty ? _savedAttempt!.handoverId : null;
    }
    onChanged();

    try {
      final res = await source.getStatus(
        orgId: reqOrg,
        idempotencyKey: queryKey,
        handoverId: queryHid,
      );
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      if (res.orgId != reqOrg) {
        _statusData = null;
        _ownerConfirmed = false;
        _problem = const HandoverProblemException(
          status: 409,
          code: 'aifina.partner.org_mismatch',
          detail: 'Ответ относится к другой организации и скрыт.',
          serviceNotice: 'support_unavailable_no_sla',
        );
        return;
      }
      _statusData = res;
      if (_savedAttempt?.phase == HandoverAttemptPhase.rejected) {
        _savedAttempt = null;
        _attemptStore.write(reqOrg, null);
      } else if (res.handover != null &&
          _savedAttempt != null &&
          res.handover!.idempotencyKey == _savedAttempt!.idempotencyKey) {
        final confirmed = SavedHandoverAttempt(
          idempotencyKey: _savedAttempt!.idempotencyKey,
          handoverId: res.handover!.handoverId,
          expectedPartnerFirmId: _savedAttempt!.expectedPartnerFirmId,
          expectedGrantId: _savedAttempt!.expectedGrantId,
          expectedEngagementEpoch: _savedAttempt!.expectedEngagementEpoch,
          phase: HandoverAttemptPhase.confirmed,
        );
        _savedAttempt = confirmed;
        _attemptStore.write(reqOrg, confirmed);
      }
    } on HandoverProblemException catch (e) {
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      _problem = e;
      if (e.status == 403 || e.status == 404) {
        _statusData = null;
        _ownerConfirmed = false;
      }
    } on ProblemDetails catch (p) {
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      _problem = HandoverProblemException(
        status: p.status,
        code: p.code.isNotEmpty ? p.code : 'http.${p.status}',
        detail: p.detail.isNotEmpty
            ? p.detail
            : 'Нет ответа от сервера при чтении хода передачи. Повторное подтверждение заблокировано.',
        traceId: p.traceId,
        serviceNotice: 'support_unavailable_no_sla',
      );
      if (p.status == 403 || p.status == 404) {
        _statusData = null;
        _ownerConfirmed = false;
      }
    } on TimeoutException catch (_) {
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      _problem = HandoverProblemException(
        status: 503,
        code: 'aifina.partner.network_unavailable',
        detail: 'Нет ответа от сервера при чтении хода передачи. Повторное подтверждение заблокировано.',
        lastConfirmedStep: lastConfirmedSummary.isNotEmpty ? lastConfirmedSummary : null,
        serviceNotice: 'support_unavailable_no_sla',
      );
    } on IOException catch (_) {
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      _problem = HandoverProblemException(
        status: 503,
        code: 'aifina.partner.network_unavailable',
        detail: 'Нет ответа от сервера при чтении хода передачи. Повторное подтверждение заблокировано.',
        lastConfirmedStep: lastConfirmedSummary.isNotEmpty ? lastConfirmedSummary : null,
        serviceNotice: 'support_unavailable_no_sla',
      );
    } catch (_) {
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      _problem = HandoverProblemException(
        status: 503,
        code: 'aifina.partner.network_unavailable',
        detail: 'Нет ответа от сервера при чтении хода передачи. Повторное подтверждение заблокировано.',
        lastConfirmedStep: lastConfirmedSummary.isNotEmpty ? lastConfirmedSummary : null,
        serviceNotice: 'support_unavailable_no_sla',
      );
    } finally {
      if (epoch == _contextEpoch && seq == _requestSeq) {
        _busy = false;
        onChanged();
      }
    }
  }

  Future<void> submitHandover(
    PartnerHandoverDataSource? source, {
    required String fallbackSupportChannel,
    required VoidCallback onChanged,
  }) async {
    final binding = _statusData?.activeEngagement;
    if (source == null || _orgId.isEmpty || binding == null || !canOwnerRole || !_ownerConfirmed) {
      if (!canOwnerRole) {
        _problem = HandoverProblemException(
          status: 403,
          code: 'axioma.auth.permission_denied',
          detail: 'Подтвердить прекращение обслуживания может только проверенный владелец организации.',
          serviceNotice: hasNoSlaNotice(fallbackSupportChannel)
              ? 'support_unavailable_no_sla'
              : 'support_channel_available',
        );
        onChanged();
      }
      return;
    }

    final reqOrg = _orgId;
    final idempotencyKey = makeHandoverIdempotencyKey('handover');
    final attempt = SavedHandoverAttempt(
      idempotencyKey: idempotencyKey,
      handoverId: '',
      expectedPartnerFirmId: binding.partnerFirmId,
      expectedGrantId: binding.grantId,
      expectedEngagementEpoch: binding.engagementEpoch,
      phase: HandoverAttemptPhase.dispatching,
    );
    // Persist BEFORE dispatching so closing the client allows exact I43a recovery on return.
    _savedAttempt = attempt;
    _attemptStore.write(reqOrg, attempt);

    final epoch = _contextEpoch;
    final seq = ++_requestSeq;
    _busy = true;
    _problem = null;
    _focusRefreshAfterFailure = false;
    onChanged();

    try {
      final res = await source.executeHandover(
        orgId: reqOrg,
        input: HandoverConfirmInput(
          idempotencyKey: idempotencyKey,
          expectedPartnerFirmId: binding.partnerFirmId,
          expectedGrantId: binding.grantId,
          expectedEngagementEpoch: binding.engagementEpoch,
        ),
      );
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      final confirmed = SavedHandoverAttempt(
        idempotencyKey: idempotencyKey,
        handoverId: res.handoverId,
        expectedPartnerFirmId: binding.partnerFirmId,
        expectedGrantId: binding.grantId,
        expectedEngagementEpoch: binding.engagementEpoch,
        phase: HandoverAttemptPhase.confirmed,
      );
      _savedAttempt = confirmed;
      _attemptStore.write(reqOrg, confirmed);
      _ownerConfirmed = false;
      _busy = false;
      await fetchStatus(
        source,
        overrideIdempotencyKey: idempotencyKey,
        overrideHandoverId: res.handoverId,
        onChanged: onChanged,
      );
      return;
    } on HandoverProblemException catch (e) {
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      _ownerConfirmed = false;
      _problem = e;
      if (e.isDefinitivelyNotDispatched) {
        // Clear rejected pre-dispatch attempt so refresh/reopen fetches live state (I43B-B1).
        _savedAttempt = null;
        _attemptStore.write(reqOrg, null);
        if (e.code == 'aifina.partner.handover_binding_stale') {
          _focusRefreshAfterFailure = true;
        }
      } else {
        final unknown = SavedHandoverAttempt(
          idempotencyKey: idempotencyKey,
          handoverId: '',
          expectedPartnerFirmId: binding.partnerFirmId,
          expectedGrantId: binding.grantId,
          expectedEngagementEpoch: binding.engagementEpoch,
          phase: HandoverAttemptPhase.unknownOutcome,
        );
        _savedAttempt = unknown;
        _attemptStore.write(reqOrg, unknown);
      }
    } catch (_) {
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      _ownerConfirmed = false;
      final unknown = SavedHandoverAttempt(
        idempotencyKey: idempotencyKey,
        handoverId: '',
        expectedPartnerFirmId: binding.partnerFirmId,
        expectedGrantId: binding.grantId,
        expectedEngagementEpoch: binding.engagementEpoch,
        phase: HandoverAttemptPhase.unknownOutcome,
      );
      _savedAttempt = unknown;
      _attemptStore.write(reqOrg, unknown);
      _problem = HandoverProblemException(
        status: 503,
        code: 'aifina.partner.unknown_outcome',
        detail:
            'Ответ потерян после отправки запроса. Не подтверждайте заново — проверьте состояние операции.',
        idempotencyKey: idempotencyKey,
        serviceNotice: 'support_unavailable_no_sla',
      );
    } finally {
      if (epoch == _contextEpoch && seq == _requestSeq) {
        _busy = false;
        onChanged();
      }
    }
  }
}
