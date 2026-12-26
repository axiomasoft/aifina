/// Supplier matching, duplicate-conflict parsing, and resumable registration
/// state for `F02c`, aligned strictly with `F02a` (`POST /api/v1/org/parties`).
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';
import 'queue_helpers.dart';

final class SupplierMatchCandidate {
  const SupplierMatchCandidate({
    required this.partyId,
    required this.name,
    this.kind = 'org',
    this.dedupFingerprint = '',
    this.matchReason = '',
  });

  final String partyId;
  final String name;
  final String kind;
  final String dedupFingerprint;
  final String matchReason;
}

enum SupplierAttemptStatus {
  idle,
  matching,
  registering,
  uncertain,
  duplicateCandidate,
  duplicateDetected,
  committed,
  authDenied,
  failed,
}

final class SupplierAttemptState {
  const SupplierAttemptState({
    this.status = SupplierAttemptStatus.idle,
    this.attemptKey = '',
    this.attemptedPartyId = '',
    this.frozenPayload,
    this.boundDraftInstanceId = '',
    this.boundFieldVersion = 0,
    this.boundCounterparty = '',
    this.boundPartyId = '',
    this.searchName = '',
    this.dedupFingerprint = '',
    this.candidates = const <SupplierMatchCandidate>[],
    this.selectedPartyId = '',
    this.selectedPartyName = '',
    this.supportRef = '',
    this.errorMessage = '',
    this.note = '',
    this.reconciling = false,
    this.reconcileOutcome = '',
    this.matchUnsupported = false,
    this.resultPendingSelection = false,
  });

  final SupplierAttemptStatus status;
  final String attemptKey;
  final String attemptedPartyId;
  final PersonaJson? frozenPayload;
  final String boundDraftInstanceId;
  final int boundFieldVersion;
  final String boundCounterparty;
  final String boundPartyId;
  final String searchName;
  final String dedupFingerprint;
  final List<SupplierMatchCandidate> candidates;
  final String selectedPartyId;
  final String selectedPartyName;
  final String supportRef;
  final String errorMessage;
  final String note;
  final bool reconciling;
  final String reconcileOutcome;
  final bool matchUnsupported;
  final bool resultPendingSelection;

  bool get isBusy =>
      status == SupplierAttemptStatus.matching ||
      status == SupplierAttemptStatus.registering ||
      reconciling;

  bool get hasPendingOrUncertain =>
      status == SupplierAttemptStatus.registering ||
      status == SupplierAttemptStatus.uncertain;

  bool get canRetrySameKey =>
      status == SupplierAttemptStatus.uncertain &&
      !reconciling &&
      attemptKey.isNotEmpty &&
      frozenPayload != null &&
      (reconcileOutcome == 'not_found' || reconcileOutcome == 'same_name_other');

  SupplierAttemptState copyWith({
    SupplierAttemptStatus? status,
    String? attemptKey,
    String? attemptedPartyId,
    PersonaJson? frozenPayload,
    bool clearFrozen = false,
    String? boundDraftInstanceId,
    int? boundFieldVersion,
    String? boundCounterparty,
    String? boundPartyId,
    String? searchName,
    String? dedupFingerprint,
    List<SupplierMatchCandidate>? candidates,
    String? selectedPartyId,
    String? selectedPartyName,
    String? supportRef,
    String? errorMessage,
    String? note,
    bool? reconciling,
    String? reconcileOutcome,
    bool? matchUnsupported,
    bool? resultPendingSelection,
  }) => SupplierAttemptState(
    status: status ?? this.status,
    attemptKey: attemptKey ?? this.attemptKey,
    attemptedPartyId: attemptedPartyId ?? this.attemptedPartyId,
    frozenPayload: clearFrozen ? null : (frozenPayload ?? this.frozenPayload),
    boundDraftInstanceId: boundDraftInstanceId ?? this.boundDraftInstanceId,
    boundFieldVersion: boundFieldVersion ?? this.boundFieldVersion,
    boundCounterparty: boundCounterparty ?? this.boundCounterparty,
    boundPartyId: boundPartyId ?? this.boundPartyId,
    searchName: searchName ?? this.searchName,
    dedupFingerprint: dedupFingerprint ?? this.dedupFingerprint,
    candidates: candidates ?? this.candidates,
    selectedPartyId: selectedPartyId ?? this.selectedPartyId,
    selectedPartyName: selectedPartyName ?? this.selectedPartyName,
    supportRef: supportRef ?? this.supportRef,
    errorMessage: errorMessage ?? this.errorMessage,
    note: note ?? this.note,
    reconciling: reconciling ?? this.reconciling,
    reconcileOutcome: reconcileOutcome ?? this.reconcileOutcome,
    matchUnsupported: matchUnsupported ?? this.matchUnsupported,
    resultPendingSelection: resultPendingSelection ?? this.resultPendingSelection,
  );
}

List<SupplierMatchCandidate> parseSupplierMatchResponseStrict(
  PersonaJson response,
) {
  final rawData = response['data'];
  final map = rawData is PersonaJson ? rawData : response;
  final rawMatches = map['matches'];
  if (rawMatches is! List<Object?> || map['created'] != false) {
    throw const ProblemDetails(
      type: 'urn:aifina:problem:supplier:match_unsupported',
      code: 'aifina.supplier.match_unsupported',
      status: 501,
      title: 'Supplier matching unsupported',
      detail: 'Match response did not include matches[] and created=false.',
    );
  }
  return parseSupplierCandidatesFromMatchResponse(response);
}

bool isSupplierMatchUnsupported(Object failure) =>
    failure is ProblemDetails && failure.code == 'aifina.supplier.match_unsupported';

List<SupplierMatchCandidate> parseSupplierCandidatesFromMatchResponse(
  PersonaJson response,
) {
  final rawData = response['data'];
  final map = rawData is PersonaJson ? rawData : response;
  final rawMatches = map['matches'];
  if (rawMatches is! List<Object?>) return const <SupplierMatchCandidate>[];
  final out = <SupplierMatchCandidate>[];
  for (final item in rawMatches) {
    if (item is! PersonaJson) continue;
    final id = item['partyId'];
    final name = item['name'];
    if (id is! String || id.isEmpty) continue;
    out.add(
      SupplierMatchCandidate(
        partyId: id,
        name: name is String && name.isNotEmpty ? name : id,
        kind: item['kind'] is String ? item['kind'] as String : 'org',
        dedupFingerprint: item['dedupFingerprint'] is String
            ? item['dedupFingerprint'] as String
            : '',
        matchReason: item['matchReason'] is String ? item['matchReason'] as String : '',
      ),
    );
  }
  return out;
}

List<SupplierMatchCandidate> parseSupplierCandidatesFromProblem(
  ProblemDetails problem,
) {
  final out = <SupplierMatchCandidate>[];
  for (final v in problem.fieldErrors) {
    final msg = v.message.trim();
    final parts = msg.split(' · ');
    final id = parts.first.trim();
    if (id.isEmpty) continue;
    final name = parts.length > 1 ? parts.sublist(1).join(' · ').trim() : id;
    out.add(
      SupplierMatchCandidate(
        partyId: id,
        name: name,
        matchReason: v.code,
      ),
    );
  }
  return out;
}

bool isSupplierDuplicateDetected(Object failure) =>
    failure is ProblemDetails &&
    failure.status == 409 &&
    failure.code == 'aifina.party.duplicate_detected';

bool isSupplierDuplicateCandidate(Object failure) =>
    failure is ProblemDetails &&
    failure.status == 409 &&
    failure.code == 'aifina.party.duplicate_candidate';

class SupplierPickerPanel extends StatelessWidget {
  const SupplierPickerPanel({
    super.key,
    required this.state,
    required this.nameController,
    required this.fingerprintController,
    required this.onNameChanged,
    required this.onFingerprintChanged,
    required this.onMatch,
    required this.onCreate,
    required this.onConfirmCreate,
    required this.onReconcile,
    required this.onRetrySameKey,
    required this.onSelectCandidate,
    required this.onCancel,
  });

  final SupplierAttemptState state;
  final TextEditingController nameController;
  final TextEditingController fingerprintController;
  final ValueChanged<String> onNameChanged;
  final ValueChanged<String> onFingerprintChanged;
  final VoidCallback onMatch;
  final VoidCallback onCreate;
  final VoidCallback onConfirmCreate;
  final VoidCallback onReconcile;
  final VoidCallback onRetrySameKey;
  final ValueChanged<SupplierMatchCandidate> onSelectCandidate;
  final VoidCallback onCancel;

  @override
  Widget build(BuildContext context) {
    final isAuth = state.status == SupplierAttemptStatus.authDenied;
    final hasConflict = state.status == SupplierAttemptStatus.duplicateCandidate ||
        state.status == SupplierAttemptStatus.duplicateDetected;
    final hasInput = state.searchName.trim().isNotEmpty || state.dedupFingerprint.trim().isNotEmpty;
    return AfCard(
      key: const ValueKey('supplier_picker_panel'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              const Text('Подбор поставщика', softWrap: true),
              if (state.status == SupplierAttemptStatus.uncertain)
                const AfBadge('Проверяем результат', key: ValueKey('supplier_uncertain_badge'), role: 'tax.urgent'),
              if (state.status == SupplierAttemptStatus.registering)
                const AfBadge('Регистрация…', role: 'ink'),
              if (state.status == SupplierAttemptStatus.committed)
                const AfBadge('Подтверждён', role: 'ink'),
            ],
          ),
          AfTextField(
            key: const ValueKey('supplier_search_input'),
            controller: nameController,
            enabled: !state.hasPendingOrUncertain,
            label: 'Название поставщика',
            onChanged: onNameChanged,
          ),
          AfTextField(
            key: const ValueKey('supplier_fingerprint_input'),
            controller: fingerprintController,
            enabled: !state.hasPendingOrUncertain,
            label: 'Идентификатор (ИНН / ключ дубля)',
            onChanged: onFingerprintChanged,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('supplier_match_btn'),
                onPressed: state.isBusy || state.hasPendingOrUncertain || !hasInput ? null : onMatch,
                child: const Text('Найти поставщика'),
              ),
              if (!hasConflict && !state.hasPendingOrUncertain && !isAuth)
                AfButton(
                  key: const ValueKey('supplier_create_btn'),
                  primary: true,
                  onPressed:
                      state.isBusy || state.matchUnsupported || state.searchName.trim().isEmpty
                      ? null
                      : onCreate,
                  child: const Text('Создать поставщика'),
                ),
              if (state.status == SupplierAttemptStatus.duplicateCandidate && !isAuth)
                AfButton(
                  key: const ValueKey('supplier_confirm_create_btn'),
                  primary: true,
                  onPressed: state.isBusy || state.matchUnsupported ? null : onConfirmCreate,
                  child: const Text('Подтвердить создание новой карточки'),
                ),
              AfButton(
                key: const ValueKey('supplier_cancel_btn'),
                onPressed: onCancel,
                child: const Text('Отмена'),
              ),
            ],
          ),
          if (state.resultPendingSelection && !isAuth)
            AfCard(
              key: const ValueKey('supplier_late_result_notice'),
              child: Text(
                state.note.isNotEmpty
                    ? state.note
                    : 'Поставщик зарегистрирован, но поле документа изменено вручную. Выберите карточку явно.',
                softWrap: true,
              ),
            ),
          if (state.status == SupplierAttemptStatus.uncertain)
            AfCard(
              key: const ValueKey('supplier_attempt_uncertain'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  const Text('Ответ регистрации оборван — повторная запись не выполнялась.', softWrap: true),
                  Text('Ключ операции · ${state.attemptKey}', softWrap: true),
                  if (state.supportRef.isNotEmpty)
                    Text('Код обращения · ${state.supportRef}', softWrap: true),
                  if (state.note.isNotEmpty) Text(state.note, softWrap: true),
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      AfButton(
                        key: const ValueKey('supplier_reconcile_btn'),
                        onPressed: state.reconciling ? null : onReconcile,
                        child: const Text('Сверить попытку'),
                      ),
                      if (state.canRetrySameKey)
                        AfButton(
                          key: const ValueKey('supplier_retry_same_key_btn'),
                          onPressed: state.reconciling ? null : onRetrySameKey,
                          child: const Text('Повторить с тем же ключом'),
                        ),
                    ],
                  ),
                ],
              ),
            ),
          if (hasConflict && !isAuth)
            AfCard(
              key: const ValueKey('supplier_duplicate_warning'),
              child: Text(
                state.status == SupplierAttemptStatus.duplicateDetected
                    ? 'Найден дубль поставщика по уникальному ключу. Выберите подтверждённую карточку.'
                    : 'Найдены похожие поставщики. Выберите подходящую карточку либо подтвердите создание новой.',
                softWrap: true,
              ),
            ),
          if (state.errorMessage.isNotEmpty)
            AfCard(
              key: const ValueKey('supplier_error_banner'),
              child: Text(state.errorMessage, softWrap: true),
            ),
          if (!isAuth && state.candidates.isNotEmpty)
            Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const Text('Найденные поставщики:', softWrap: true),
                for (final c in state.candidates)
                  AfButton(
                    key: ValueKey('supplier_candidate_${c.partyId}'),
                    onPressed: () => onSelectCandidate(c),
                    child: Wrap(
                      spacing: 8,
                      runSpacing: 4,
                      children: [
                        Text(c.name, softWrap: true),
                        Text(c.partyId, softWrap: true),
                        if (c.matchReason.isNotEmpty)
                          AfBadge(c.matchReason, role: 'ink'),
                      ],
                    ),
                  ),
              ],
            ),
          if (!isAuth &&
              state.status == SupplierAttemptStatus.idle &&
              state.note.isNotEmpty)
            Text(state.note, key: const ValueKey('supplier_note'), softWrap: true),
          if (state.status == SupplierAttemptStatus.failed &&
              state.supportRef.isNotEmpty &&
              safeQueueRef(state.supportRef).isNotEmpty)
            Text('Код обращения · ${state.supportRef}', softWrap: true),
        ],
      ),
    );
  }
}
