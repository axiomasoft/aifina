/// Thin Flutter view for `primary_accountant` → `parties` (`L40a` / `Z206`).
///
/// Reuses [SupplierPickerPanel], [SupplierAttemptState], [SupplierPartyApi], and
/// `F02a` candidate parsers against `POST /api/v1/org/parties`.
/// - Zero Material/Cupertino imports (`aifina_ui` only).
/// - Zero external INN service calls (manual entry supported offline/without service).
/// - Host-side state lives outside destroyed panels across `1366`/`1367 px` resizes.
/// - Clears party list, search input, fingerprint, candidates, and late async replies
///   immediately on org switch or `p8` revocation.
library;

import 'dart:async';
import 'dart:io' show IOException;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:ulid/ulid.dart';

import '../transport/aifina_transport.dart';
import '../workbench/supplier_picker.dart';

const String kPartiesScreenId = 'aifina.primary_accountant.parties';
const String kPartiesActionId = 'new_party';
const String kPartiesScopeNote =
    'Допуск: org.party.read + org.party.upsert · банковские реквизиты управляются отдельно. '
    'Ручной ввод доступен без сервиса ИНН.';
const String kPartiesUnconfiguredMsg =
    'Источник контрагентов не подключён. Создание и поиск закрыты до подтверждения транспорта.';
const String kPartiesForbiddenMsg =
    'Доступ к контрагентам закрыт. Прежнее название, реквизиты и список скрыты.';

bool _isAuthErr(Object error) =>
    error is ProblemDetails && (error.status == 401 || error.status == 403);

bool _isUncertainErr(Object error) {
  if (error is TimeoutException || error is IOException || error is FormatException) {
    return true;
  }
  if (error is ProblemDetails) {
    if (_isAuthErr(error)) return false;
    return error.retryable ||
        error.status == 0 ||
        error.status == 408 ||
        error.status == 429 ||
        error.status >= 500 ||
        error.code.contains('network') ||
        error.code.contains('timeout') ||
        error.code.contains('unavailable');
  }
  return false;
}

String _safeTrace(Object error) => error is ProblemDetails ? error.traceId.trim() : '';

/// Confirmed supplier/counterparty card displayed in the org-scoped catalog.
final class PrimaryPartyCard {
  const PrimaryPartyCard({
    required this.partyId,
    required this.name,
    required this.orgId,
    this.dedupFingerprint = '',
  });

  final String partyId;
  final String name;
  final String orgId;
  final String dedupFingerprint;
}

/// Host-side controller for `primary_accountant` → `parties`.
final class PrimaryPartiesController {
  int _contextEpoch = 0;
  int _reqSeq = 0;
  String _activeOrgId = '';
  String _permissionsVersion = '';
  bool _pickerOpen = false;
  bool _forbidden = false;
  bool _loadedEmptyConfirmed = false;
  String _supportRef = '';
  String _errorMessage = '';
  List<PrimaryPartyCard> _parties = const <PrimaryPartyCard>[];
  SupplierAttemptState _attempt = const SupplierAttemptState();

  String get activeOrgId => _activeOrgId;
  bool get pickerOpen => _pickerOpen;
  bool get forbidden => _forbidden;
  bool get loadedEmptyConfirmed => _loadedEmptyConfirmed;
  String get supportRef => _supportRef;
  String get errorMessage => _errorMessage;
  List<PrimaryPartyCard> get parties => List<PrimaryPartyCard>.unmodifiable(_parties);
  SupplierAttemptState get attempt => _attempt;

  void bindContext({
    required String orgId,
    required String permissionsVersion,
    TextEditingController? nameController,
    TextEditingController? fingerprintController,
  }) {
    final changed =
        (_activeOrgId.isNotEmpty && _activeOrgId != orgId) ||
        (_permissionsVersion.isNotEmpty &&
            permissionsVersion.isNotEmpty &&
            _permissionsVersion != permissionsVersion);
    if (changed) {
      clearOnContextChange(
        orgId: orgId,
        permissionsVersion: permissionsVersion,
        nameController: nameController,
        fingerprintController: fingerprintController,
      );
      return;
    }
    _activeOrgId = orgId;
    if (permissionsVersion.isNotEmpty) _permissionsVersion = permissionsVersion;
  }

  void clearOnContextChange({
    required String orgId,
    required String permissionsVersion,
    TextEditingController? nameController,
    TextEditingController? fingerprintController,
  }) {
    _contextEpoch++;
    _reqSeq++;
    _activeOrgId = orgId;
    _permissionsVersion = permissionsVersion;
    _pickerOpen = false;
    _forbidden = false;
    _loadedEmptyConfirmed = false;
    _supportRef = '';
    _errorMessage = '';
    _parties = const <PrimaryPartyCard>[];
    _attempt = const SupplierAttemptState();
    nameController?.clear();
    fingerprintController?.clear();
  }

  void clearOnRevocation({
    String message = kPartiesForbiddenMsg,
    String supportRef = '',
    TextEditingController? nameController,
    TextEditingController? fingerprintController,
  }) {
    _contextEpoch++;
    _reqSeq++;
    _permissionsVersion = '';
    _pickerOpen = false;
    _forbidden = true;
    _loadedEmptyConfirmed = false;
    _supportRef = supportRef;
    _errorMessage = message;
    _parties = const <PrimaryPartyCard>[];
    _attempt = SupplierAttemptState(
      status: SupplierAttemptStatus.authDenied,
      supportRef: supportRef,
      errorMessage: message,
    );
    nameController?.clear();
    fingerprintController?.clear();
  }

  void openPicker({
    TextEditingController? nameController,
    TextEditingController? fingerprintController,
  }) {
    if (_forbidden) return;
    _pickerOpen = true;
    _errorMessage = '';
    if (_attempt.status == SupplierAttemptStatus.committed) {
      _attempt = const SupplierAttemptState();
      nameController?.clear();
      fingerprintController?.clear();
    }
  }

  void closePicker() {
    _pickerOpen = false;
  }

  void updateName(String value) {
    if (_attempt.hasPendingOrUncertain) return;
    _attempt = _attempt.copyWith(searchName: value, errorMessage: '');
  }

  void updateFingerprint(String value) {
    if (_attempt.hasPendingOrUncertain) return;
    _attempt = _attempt.copyWith(dedupFingerprint: value, errorMessage: '');
  }

  void selectCandidate(SupplierMatchCandidate candidate) {
    final orgId = _activeOrgId;
    final next = <PrimaryPartyCard>[
      for (final p in _parties)
        if (p.partyId != candidate.partyId) p,
      PrimaryPartyCard(
        partyId: candidate.partyId,
        name: candidate.name,
        orgId: orgId,
        dedupFingerprint: candidate.dedupFingerprint,
      ),
    ];
    _parties = next;
    _loadedEmptyConfirmed = false;
    _pickerOpen = false;
    _errorMessage = '';
    _attempt = SupplierAttemptState(
      status: SupplierAttemptStatus.committed,
      selectedPartyId: candidate.partyId,
      selectedPartyName: candidate.name,
    );
  }

  String _nextKey() => 'pty-${Ulid().toString()}';

  Future<void> matchParties(
    SupplierPartyApi? api, {
    required String orgId,
    required VoidCallback onChanged,
  }) async {
    if (api == null) {
      _errorMessage = kPartiesUnconfiguredMsg;
      onChanged();
      return;
    }
    final epoch = _contextEpoch;
    final seq = ++_reqSeq;
    _forbidden = false;
    _errorMessage = '';
    _attempt = _attempt.copyWith(status: SupplierAttemptStatus.matching, errorMessage: '');
    onChanged();
    try {
      final resp = await api.upsertSupplierParty(
        <String, Object?>{
          'matchOnly': true,
          if (_attempt.searchName.trim().isNotEmpty) 'name': _attempt.searchName.trim(),
          if (_attempt.dedupFingerprint.trim().isNotEmpty)
            'dedupFingerprint': _attempt.dedupFingerprint.trim(),
        },
        idempotencyKey: _nextKey(),
      );
      if (epoch != _contextEpoch || seq != _reqSeq || _activeOrgId != orgId) return;
      final candidates = parseSupplierCandidatesFromMatchResponse(resp);
      _loadedEmptyConfirmed = candidates.isEmpty && _parties.isEmpty;
      _attempt = _attempt.copyWith(
        status: candidates.isEmpty
            ? SupplierAttemptStatus.idle
            : SupplierAttemptStatus.duplicateCandidate,
        candidates: candidates,
        errorMessage: '',
      );
      onChanged();
    } catch (e) {
      if (epoch != _contextEpoch || seq != _reqSeq || _activeOrgId != orgId) return;
      if (_isAuthErr(e)) {
        clearOnRevocation(supportRef: _safeTrace(e));
      } else {
        _errorMessage = 'Не удалось выполнить поиск контрагентов. Повторите запрос.';
        _supportRef = _safeTrace(e);
        _attempt = _attempt.copyWith(
          status: SupplierAttemptStatus.failed,
          supportRef: _supportRef,
          errorMessage: _errorMessage,
        );
      }
      onChanged();
    }
  }

  Future<void> createParty(
    SupplierPartyApi? api, {
    required String orgId,
    bool confirmCreate = false,
    bool reuseAttemptKey = false,
    required VoidCallback onChanged,
  }) async {
    if (api == null) {
      _errorMessage = kPartiesUnconfiguredMsg;
      onChanged();
      return;
    }
    final name = _attempt.searchName.trim();
    final fp = _attempt.dedupFingerprint.trim();
    if (name.isEmpty) return;
    final key = reuseAttemptKey && _attempt.attemptKey.isNotEmpty
        ? _attempt.attemptKey
        : _nextKey();
    final epoch = _contextEpoch;
    final seq = ++_reqSeq;
    _attempt = _attempt.copyWith(
      status: SupplierAttemptStatus.registering,
      attemptKey: key,
      errorMessage: '',
      note: '',
    );
    onChanged();
    try {
      final resp = await api.upsertSupplierParty(
        <String, Object?>{
          'kind': 'org',
          'name': name,
          if (fp.isNotEmpty) 'dedupFingerprint': fp,
          if (confirmCreate) 'confirmCreate': true,
        },
        idempotencyKey: key,
      );
      if (epoch != _contextEpoch || seq != _reqSeq || _activeOrgId != orgId) return;
      final data = resp['data'] is PersonaJson ? resp['data'] as PersonaJson : resp;
      final id = data['partyId'] is String ? data['partyId'] as String : '';
      final savedName = data['name'] is String && (data['name'] as String).isNotEmpty
          ? data['name'] as String
          : name;
      if (id.isEmpty) {
        _attempt = _attempt.copyWith(
          status: SupplierAttemptStatus.uncertain,
          attemptKey: key,
          note: 'Ответ сервера не содержит идентификатор контрагента.',
        );
        onChanged();
        return;
      }
      selectCandidate(
        SupplierMatchCandidate(partyId: id, name: savedName, dedupFingerprint: fp),
      );
      onChanged();
    } catch (e) {
      if (epoch != _contextEpoch || seq != _reqSeq || _activeOrgId != orgId) return;
      if (_isAuthErr(e)) {
        clearOnRevocation(supportRef: _safeTrace(e));
      } else if (isSupplierDuplicateDetected(e)) {
        final problem = e as ProblemDetails;
        _attempt = _attempt.copyWith(
          status: SupplierAttemptStatus.duplicateDetected,
          candidates: parseSupplierCandidatesFromProblem(problem),
          supportRef: _safeTrace(e),
          errorMessage: '',
        );
      } else if (isSupplierDuplicateCandidate(e)) {
        final problem = e as ProblemDetails;
        _attempt = _attempt.copyWith(
          status: SupplierAttemptStatus.duplicateCandidate,
          candidates: parseSupplierCandidatesFromProblem(problem),
          supportRef: _safeTrace(e),
          errorMessage: '',
        );
      } else if (_isUncertainErr(e)) {
        _attempt = _attempt.copyWith(
          status: SupplierAttemptStatus.uncertain,
          attemptKey: key,
          supportRef: _safeTrace(e),
          note: 'Сетевой сбой: сверьте попытку чтением до повторной отправки.',
        );
      } else {
        _attempt = _attempt.copyWith(
          status: SupplierAttemptStatus.failed,
          supportRef: _safeTrace(e),
          errorMessage: 'Не удалось создать контрагента.',
        );
      }
      onChanged();
    }
  }

  Future<void> reconcileAttempt(
    SupplierPartyApi? api, {
    required String orgId,
    required VoidCallback onChanged,
  }) async {
    if (api == null) return;
    final epoch = _contextEpoch;
    final seq = ++_reqSeq;
    _attempt = _attempt.copyWith(reconciling: true, note: '');
    onChanged();
    try {
      final resp = await api.upsertSupplierParty(
        <String, Object?>{
          'matchOnly': true,
          if (_attempt.searchName.trim().isNotEmpty) 'name': _attempt.searchName.trim(),
          if (_attempt.dedupFingerprint.trim().isNotEmpty)
            'dedupFingerprint': _attempt.dedupFingerprint.trim(),
        },
        idempotencyKey: _nextKey(),
      );
      if (epoch != _contextEpoch || seq != _reqSeq || _activeOrgId != orgId) return;
      final candidates = parseSupplierCandidatesFromMatchResponse(resp);
      _attempt = _attempt.copyWith(
        reconciling: false,
        status: SupplierAttemptStatus.uncertain,
        candidates: candidates,
        note: candidates.isEmpty
            ? 'Контрагент по текущей попытке не найден.'
            : 'Найдена подтверждённая запись: выберите её без повторной записи.',
      );
      onChanged();
    } catch (e) {
      if (epoch != _contextEpoch || seq != _reqSeq || _activeOrgId != orgId) return;
      if (_isAuthErr(e)) {
        clearOnRevocation(supportRef: _safeTrace(e));
      } else {
        _attempt = _attempt.copyWith(
          reconciling: false,
          supportRef: _safeTrace(e),
          note: 'Сверка временно недоступна.',
        );
      }
      onChanged();
    }
  }
}

final class PrimaryPartiesView extends StatelessWidget {
  const PrimaryPartiesView({
    super.key,
    required this.controller,
    required this.nameController,
    required this.fingerprintController,
    required this.newPartyFocus,
    required this.onOpenPicker,
    required this.onClosePicker,
    required this.onNameChanged,
    required this.onFingerprintChanged,
    required this.onMatch,
    required this.onCreate,
    required this.onConfirmCreate,
    required this.onReconcile,
    required this.onRetrySameKey,
    required this.onSelectCandidate,
  });

  final PrimaryPartiesController controller;
  final TextEditingController nameController;
  final TextEditingController fingerprintController;
  final FocusNode newPartyFocus;
  final VoidCallback onOpenPicker;
  final VoidCallback onClosePicker;
  final ValueChanged<String> onNameChanged;
  final ValueChanged<String> onFingerprintChanged;
  final VoidCallback onMatch;
  final VoidCallback onCreate;
  final VoidCallback onConfirmCreate;
  final VoidCallback onReconcile;
  final VoidCallback onRetrySameKey;
  final ValueChanged<SupplierMatchCandidate> onSelectCandidate;

  @override
  Widget build(BuildContext context) {
    final isEmpty = !controller.forbidden && controller.parties.isEmpty && !controller.pickerOpen;
    return AfCard(
      key: const ValueKey('primary_parties_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Контрагенты',
            key: ValueKey('primary_parties_heading'),
            softWrap: true,
          ),
          const Text(kPartiesScopeNote, softWrap: true),
          if (!controller.forbidden)
            Wrap(
              spacing: 8,
              runSpacing: 6,
              children: [
                AfButton(
                  key: const ValueKey('parties_new_party_btn'),
                  focusNode: newPartyFocus,
                  primary: true,
                  onPressed: onOpenPicker,
                  child: const Text('Создать контрагента'),
                ),
              ],
            ),
          if (controller.forbidden)
            AfCard(
              key: const ValueKey('parties_forbidden_card'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text(controller.errorMessage, softWrap: true),
                  if (controller.supportRef.isNotEmpty)
                    Text('Код обращения · ${controller.supportRef}', softWrap: true),
                ],
              ),
            ),
          if (!controller.forbidden && controller.errorMessage.isNotEmpty)
            AfCard(
              key: const ValueKey('parties_error_card'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (isEmpty)
            AfCard(
              key: const ValueKey('parties_empty_card'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  const Text('В текущей организации контрагентов пока нет.', softWrap: true),
                  AfButton(
                    key: const ValueKey('parties_add_first_btn'),
                    onPressed: onOpenPicker,
                    child: const Text('Добавить первого контрагента'),
                  ),
                ],
              ),
            ),
          if (!controller.forbidden && controller.parties.isNotEmpty)
            Column(
              key: const ValueKey('parties_confirmed_list'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final party in controller.parties)
                  AfCard(
                    key: ValueKey('party_card_${party.partyId}'),
                    child: Text(
                      '${party.name} · ${party.partyId}'
                      '${party.dedupFingerprint.isNotEmpty ? ' · ${party.dedupFingerprint}' : ''}',
                      softWrap: true,
                    ),
                  ),
              ],
            ),
          if (!controller.forbidden && controller.pickerOpen)
            SupplierPickerPanel(
              state: controller.attempt,
              nameController: nameController,
              fingerprintController: fingerprintController,
              onNameChanged: onNameChanged,
              onFingerprintChanged: onFingerprintChanged,
              onMatch: onMatch,
              onCreate: onCreate,
              onConfirmCreate: onConfirmCreate,
              onReconcile: onReconcile,
              onRetrySameKey: onRetrySameKey,
              onSelectCandidate: onSelectCandidate,
              onCancel: onClosePicker,
            ),
        ],
      ),
    );
  }
}
