import 'dart:convert';
import 'dart:io';

import 'package:aifina_ui/aifina_ui.dart';
import 'package:ulid/ulid.dart';

import '../transport/aifina_transport.dart';

/// Feed classification for staged migration rows read via `migration.reconciliation`.
enum MigrationFeedStatus {
  idle,
  emptyResponse,
  hasMore,
  endOfFeed,
  inconsistentCursor,
  forbidden,
  unavailable,
  error,
}

/// Persisted mapping edit for a single donor account code.
final class AccountMappingEdit {
  const AccountMappingEdit({
    this.target = '',
    this.sourceClass = '',
    this.targetClass = '',
    this.confirmed = false,
  });

  final String target;
  final String sourceClass;
  final String targetClass;
  final bool confirmed;

  AccountMappingEdit copyWith({
    String? target,
    String? sourceClass,
    String? targetClass,
    bool? confirmed,
  }) => AccountMappingEdit(
    target: target ?? this.target,
    sourceClass: sourceClass ?? this.sourceClass,
    targetClass: targetClass ?? this.targetClass,
    confirmed: confirmed ?? this.confirmed,
  );

  Map<String, Object?> toJson() => <String, Object?>{
    'target': target,
    'sourceClass': sourceClass,
    'targetClass': targetClass,
    'confirmed': confirmed,
  };

  static AccountMappingEdit? tryParse(Object? raw) {
    if (raw is! Map<Object?, Object?>) return null;
    final target = raw['target'];
    final sourceClass = raw['sourceClass'];
    final targetClass = raw['targetClass'];
    final confirmed = raw['confirmed'];
    return AccountMappingEdit(
      target: target is String ? target : '',
      sourceClass: sourceClass is String ? sourceClass : '',
      targetClass: targetClass is String ? targetClass : '',
      confirmed: confirmed == true,
    );
  }
}

/// First missing mapping field discovered while checking staged accounts in order.
final class MigrationMappingGap {
  const MigrationMappingGap({required this.account, required this.field});
  final String account;
  final String field; // 'sourceClass' | 'targetClass' | 'target'
}

/// Non-secret org-scoped state persisted across wizard close, menu return, and restart.
final class PersistedMigrationState {
  const PersistedMigrationState({
    required this.orgId,
    this.batchId = '',
    this.runId = '',
    this.donorId = '',
    this.step = 0,
    this.after,
    this.feedStatus = MigrationFeedStatus.idle,
    this.loadedRowCount = 0,
    this.accounts = const <String>[],
    this.savedEdits = const <String, AccountMappingEdit>{},
    this.missingFiles = const <String>[],
    this.lastStopReason = '',
    this.pendingOutcome = '',
    this.pendingCmdId = '',
    this.pendingOpKey = '',
    this.reconciliationPassed = false,
    this.profileDecisionApproved = false,
  });

  static const int currentSchemaVersion = 1;
  static final RegExp _safeIdRe = RegExp(r'^[A-Za-z0-9._:-]{1,96}$');
  static const Set<String> _forbiddenKeys = <String>{
    'token',
    'bearer',
    'bearertoken',
    'accesstoken',
    'refreshtoken',
    'password',
    'secret',
    'authorization',
    'sessionid',
    'cookie',
    'invitetoken',
    'invitecode',
  };

  final String orgId;
  final String batchId;
  final String runId;
  final String donorId;
  final int step;
  final String? after;
  final MigrationFeedStatus feedStatus;
  final int loadedRowCount;
  final List<String> accounts;
  final Map<String, AccountMappingEdit> savedEdits;
  final List<String> missingFiles;
  final String lastStopReason;
  final String pendingOutcome;
  final String pendingCmdId;
  final String pendingOpKey;
  final bool reconciliationPassed;
  final bool profileDecisionApproved;

  bool get canTransitionToWorkspace =>
      batchId.isNotEmpty &&
      missingFiles.isEmpty &&
      after == null &&
      feedStatus != MigrationFeedStatus.inconsistentCursor &&
      feedStatus != MigrationFeedStatus.emptyResponse &&
      feedStatus != MigrationFeedStatus.forbidden &&
      feedStatus != MigrationFeedStatus.error &&
      findFirstMappingGap(accounts, savedEdits) == null &&
      reconciliationPassed &&
      profileDecisionApproved;

  static String safeId(Object? raw) {
    if (raw is! String) return '';
    final trimmed = raw.trim();
    return _safeIdRe.hasMatch(trimmed) ? trimmed : '';
  }

  Map<String, Object?> toJson() => <String, Object?>{
    'schemaVersion': currentSchemaVersion,
    'orgId': orgId.trim(),
    'batchId': batchId,
    'runId': runId,
    'donorId': donorId,
    'step': step,
    'after': after,
    'feedStatus': feedStatus.name,
    'loadedRowCount': loadedRowCount,
    'accounts': accounts,
    'savedEdits': <String, Object?>{
      for (final entry in savedEdits.entries) entry.key: entry.value.toJson(),
    },
    'missingFiles': missingFiles,
    'lastStopReason': lastStopReason,
    'pendingOutcome': pendingOutcome,
    'pendingCmdId': pendingCmdId,
    'pendingOpKey': pendingOpKey,
    'reconciliationPassed': reconciliationPassed,
    'profileDecisionApproved': profileDecisionApproved,
  };

  static bool _containsForbiddenKey(Object? node) {
    if (node is Map<Object?, Object?>) {
      for (final entry in node.entries) {
        final key = entry.key;
        if (key is String && _forbiddenKeys.contains(key.toLowerCase())) return true;
        if (_containsForbiddenKey(entry.value)) return true;
      }
    } else if (node is List<Object?>) {
      for (final item in node) {
        if (_containsForbiddenKey(item)) return true;
      }
    }
    return false;
  }

  static PersistedMigrationState? tryParse(String raw, {required String expectedOrgId}) {
    final Object? decoded;
    try {
      decoded = jsonDecode(raw);
    } on FormatException {
      return null;
    }
    if (decoded is! Map<Object?, Object?>) return null;
    if (_containsForbiddenKey(decoded)) return null;
    final version = decoded['schemaVersion'];
    if (version != null && version != currentSchemaVersion) return null;
    final normalizedExpected = expectedOrgId.trim();
    final storedOrg = decoded['orgId'];
    if (storedOrg is String && storedOrg.trim().isNotEmpty && normalizedExpected.isNotEmpty) {
      if (storedOrg.trim() != normalizedExpected) return null;
    }
    final rawEdits = decoded['savedEdits'];
    final edits = <String, AccountMappingEdit>{};
    if (rawEdits is Map<Object?, Object?>) {
      for (final entry in rawEdits.entries) {
        if (entry.key is! String) continue;
        final parsed = AccountMappingEdit.tryParse(entry.value);
        if (parsed != null) edits[entry.key as String] = parsed;
      }
    }
    final rawAccounts = decoded['accounts'];
    final accounts = <String>[
      if (rawAccounts is List<Object?>)
        for (final item in rawAccounts)
          if (item is String && item.trim().isNotEmpty) item.trim(),
    ];
    final rawMissing = decoded['missingFiles'];
    final missingFiles = <String>[
      if (rawMissing is List<Object?>)
        for (final item in rawMissing)
          if (item is String && item.trim().isNotEmpty) item.trim(),
    ];
    final rawAfter = decoded['after'];
    final afterVal = rawAfter is String && rawAfter.trim().isNotEmpty ? rawAfter.trim() : null;
    final rawFeed = decoded['feedStatus'];
    final feedStatus = MigrationFeedStatus.values.firstWhere(
      (v) => v.name == rawFeed,
      orElse: () => MigrationFeedStatus.idle,
    );
    final rawStep = decoded['step'];
    final step = rawStep is int && rawStep >= 0 && rawStep <= 2 ? rawStep : 0;
    final rawCount = decoded['loadedRowCount'];
    final loadedRowCount = rawCount is int && rawCount >= 0 ? rawCount : 0;
    return PersistedMigrationState(
      orgId: storedOrg is String && storedOrg.trim().isNotEmpty ? storedOrg.trim() : normalizedExpected,
      batchId: safeId(decoded['batchId']),
      runId: safeId(decoded['runId']),
      donorId: safeId(decoded['donorId']),
      step: step,
      after: afterVal,
      feedStatus: feedStatus,
      loadedRowCount: loadedRowCount,
      accounts: accounts,
      savedEdits: edits,
      missingFiles: missingFiles,
      lastStopReason: decoded['lastStopReason'] is String ? decoded['lastStopReason'] as String : '',
      pendingOutcome: decoded['pendingOutcome'] is String ? decoded['pendingOutcome'] as String : '',
      pendingCmdId: safeId(decoded['pendingCmdId']),
      pendingOpKey: decoded['pendingOpKey'] is String ? decoded['pendingOpKey'] as String : '',
      reconciliationPassed: decoded['reconciliationPassed'] == true,
      profileDecisionApproved: decoded['profileDecisionApproved'] == true,
    );
  }
}

/// Org-scoped persistence boundary for Desktop migration wizard resume state.
abstract interface class MigrationStateStore {
  PersistedMigrationState? load(String orgId);
  void save(PersistedMigrationState state);
  void clear(String orgId);
}

/// In-memory session fallback when no disk `storageDir` is provided.
final class MemoryMigrationStateStore implements MigrationStateStore {
  final Map<String, String> _entries = <String, String>{};

  @override
  PersistedMigrationState? load(String orgId) {
    final raw = _entries[orgId.trim()];
    if (raw == null) return null;
    return PersistedMigrationState.tryParse(raw, expectedOrgId: orgId);
  }

  @override
  void save(PersistedMigrationState state) {
    _entries[state.orgId.trim()] = jsonEncode(state.toJson());
  }

  @override
  void clear(String orgId) {
    _entries.remove(orgId.trim());
  }
}

/// Atomic file-backed org-scoped store placed inside the active Desktop app data directory.
final class FileMigrationStateStore implements MigrationStateStore {
  const FileMigrationStateStore(this.directoryPath);

  final String directoryPath;

  File _fileFor(String orgId) {
    final bytes = utf8.encode(orgId.trim().isEmpty ? 'default' : orgId.trim());
    final hex = bytes.map((b) => b.toRadixString(16).padLeft(2, '0')).join();
    return File('$directoryPath/migration-wizard-$hex.json');
  }

  @override
  PersistedMigrationState? load(String orgId) {
    try {
      final file = _fileFor(orgId);
      if (!file.existsSync()) return null;
      return PersistedMigrationState.tryParse(file.readAsStringSync(), expectedOrgId: orgId);
    } on FileSystemException {
      return null;
    }
  }

  @override
  void save(PersistedMigrationState state) {
    try {
      final file = _fileFor(state.orgId);
      file.parent.createSync(recursive: true);
      final tmp = File('${file.path}.tmp.$pid');
      tmp.writeAsStringSync(jsonEncode(state.toJson()), flush: true);
      tmp.renameSync(file.path);
    } on FileSystemException {
      // Keep UI responsive when storage is read-only or unavailable.
    }
  }

  @override
  void clear(String orgId) {
    try {
      final file = _fileFor(orgId);
      if (file.existsSync()) file.deleteSync();
    } on FileSystemException {
      // Ignore cleanup failures.
    }
  }
}

/// Parsed response from `migration.reconciliation` (`BatchPage`).
final class ParsedMigrationBatchPage {
  const ParsedMigrationBatchPage({
    required this.batchId,
    required this.rows,
    required this.accounts,
    required this.missingFiles,
    required this.after,
    required this.feedStatus,
    required this.statusMessage,
    this.mismatch = false,
  });

  final String batchId;
  final List<PersonaJson> rows;
  final List<String> accounts;
  final List<String> missingFiles;
  final String? after;
  final MigrationFeedStatus feedStatus;
  final String statusMessage;
  final bool mismatch;
}

const List<String> _requiredDonorRoles = <String>['CONTROL_OSV', 'COA_CUSTOM'];

/// Returns the first account lacking `sourceClass`, `targetClass`, or `target`.
MigrationMappingGap? findFirstMappingGap(
  List<String> accounts,
  Map<String, AccountMappingEdit> edits,
) {
  for (final account in accounts) {
    final edit = edits[account];
    if (edit == null || edit.sourceClass.trim().isEmpty) {
      return MigrationMappingGap(account: account, field: 'sourceClass');
    }
    if (edit.targetClass.trim().isEmpty) {
      return MigrationMappingGap(account: account, field: 'targetClass');
    }
    if (edit.target.trim().isEmpty) {
      return MigrationMappingGap(account: account, field: 'target');
    }
  }
  return null;
}

/// Classifies a `BatchPage` reply from `migration.reconciliation` without inventing defaults.
ParsedMigrationBatchPage classifyMigrationBatchPage(
  PersonaJson raw, {
  required String requestedBatchId,
  required String? sentAfter,
  required int priorRowCount,
}) {
  final payload = raw['data'] is PersonaJson ? raw['data'] as PersonaJson : raw;
  final respBatchId = payload['batchId'] is String ? (payload['batchId'] as String).trim() : '';
  if (respBatchId.isNotEmpty && requestedBatchId.isNotEmpty && respBatchId != requestedBatchId) {
    return ParsedMigrationBatchPage(
      batchId: respBatchId,
      rows: const <PersonaJson>[],
      accounts: const <String>[],
      missingFiles: const <String>[],
      after: sentAfter,
      feedStatus: MigrationFeedStatus.forbidden,
      statusMessage: 'Сервер вернул другую партию. Доступ к чужим данным закрыт.',
      mismatch: true,
    );
  }
  final rawRows = payload['rows'] is List<Object?>
      ? (payload['rows'] as List<Object?>).whereType<PersonaJson>().toList()
      : <PersonaJson>[];
  final accounts = <String>[];
  final seen = <String>{};
  for (final row in rawRows) {
    final rawText = row['raw'];
    if (rawText is! String) continue;
    try {
      final decoded = jsonDecode(rawText);
      if (decoded is Map<Object?, Object?> &&
          decoded['role'] == 'CONTROL_OSV' &&
          decoded['account'] is String) {
        final code = (decoded['account'] as String).trim();
        if (code.isNotEmpty && seen.add(code)) accounts.add(code);
      }
    } on FormatException {
      // Malformed row JSON is skipped safely without inventing account classes.
    }
  }
  final rawAfter = payload['after'];
  final nextAfter = rawAfter is String && rawAfter.trim().isNotEmpty ? rawAfter.trim() : null;
  final missingFiles = <String>[
    if (payload['missingFiles'] is List<Object?>)
      for (final item in payload['missingFiles'] as List<Object?>)
        if (item is String && item.trim().isNotEmpty) item.trim(),
  ];

  if (sentAfter != null && nextAfter != null && nextAfter == sentAfter) {
    return ParsedMigrationBatchPage(
      batchId: respBatchId.isNotEmpty ? respBatchId : requestedBatchId,
      rows: rawRows,
      accounts: accounts,
      missingFiles: missingFiles,
      after: nextAfter,
      feedStatus: MigrationFeedStatus.inconsistentCursor,
      statusMessage: 'Курсор выдачи не продвинулся. Переход заблокирован (передать причину в F36–45).',
    );
  }
  if (nextAfter != null) {
    return ParsedMigrationBatchPage(
      batchId: respBatchId.isNotEmpty ? respBatchId : requestedBatchId,
      rows: rawRows,
      accounts: accounts,
      missingFiles: missingFiles,
      after: nextAfter,
      feedStatus: MigrationFeedStatus.hasMore,
      statusMessage: 'Неполная выдача: есть продолжение (after=$nextAfter).',
    );
  }
  if (rawRows.isEmpty && sentAfter == null && priorRowCount == 0) {
    return ParsedMigrationBatchPage(
      batchId: respBatchId.isNotEmpty ? respBatchId : requestedBatchId,
      rows: rawRows,
      accounts: accounts,
      missingFiles: missingFiles,
      after: null,
      feedStatus: MigrationFeedStatus.emptyResponse,
      statusMessage: 'Пустой ответ сервера: строки партии не получены (не конец выдачи).',
    );
  }
  return ParsedMigrationBatchPage(
    batchId: respBatchId.isNotEmpty ? respBatchId : requestedBatchId,
    rows: rawRows,
    accounts: accounts,
    missingFiles: missingFiles,
    after: null,
    feedStatus: MigrationFeedStatus.endOfFeed,
    statusMessage: 'Конец выдачи подтверждён.',
  );
}

List<String> _detectMissingFilesFromError(Object error) {
  final missing = <String>[];
  void collectFromText(String text) {
    for (final role in _requiredDonorRoles) {
      if (text.contains(role) && !missing.contains(role)) missing.add(role);
    }
    if (missing.isEmpty &&
        RegExp(
          r'missing accounting donor role|missing_required_role|missing_required_file|ведомост|missing.*file',
          caseSensitive: false,
        ).hasMatch(text)) {
      missing.add('CONTROL_OSV');
    }
  }

  if (error is ProblemDetails) {
    collectFromText('${error.code} ${error.title} ${error.detail} ${error.hint ?? ''}');
  } else {
    collectFromText(error.toString());
  }
  return missing;
}

bool _isReconciliationVerified(PersonaJson data) {
  final status = data['status'];
  if (status != 'RECONCILED' && status != 'PARALLEL_RUN') return false;
  final report = data['result'];
  if (report is! Map<Object?, Object?>) return false;
  final evidence = report['evidence'];
  if (evidence is! Map<Object?, Object?>) return false;
  if (evidence['periodCloseBlocker'] != null) return false;
  final gates = evidence['gates'];
  if (gates is! Map<Object?, Object?>) return false;
  for (final key in const <String>['gate1', 'gate2', 'gate3']) {
    final gate = gates[key];
    if (gate is! Map<Object?, Object?> || gate['passed'] != true) return false;
  }
  return true;
}

/// Desktop 1C migration wizard slot with org-scoped batch resume (F16).
class MigrationWizardSlot extends StatefulWidget {
  const MigrationWizardSlot({
    super.key,
    required this.api,
    required this.orgId,
    this.initialBatchId,
    this.storageDir,
    this.stateStore,
    this.onWorkspaceGateChanged,
    this.onExitToMenu,
  });

  final PersonaTransport api;
  final String orgId;
  final String? initialBatchId;
  final String? storageDir;
  final MigrationStateStore? stateStore;
  final ValueChanged<bool>? onWorkspaceGateChanged;
  final VoidCallback? onExitToMenu;

  static final MemoryMigrationStateStore _sessionDefaultStore = MemoryMigrationStateStore();

  @override
  State<MigrationWizardSlot> createState() => _Wizard();
}

class _Wizard extends State<MigrationWizardSlot> {
  Future<UiSchemaV2>? _schemaFuture;
  int _contextEpoch = 0;

  late MigrationStateStore _store;
  String _activeOrg = '';

  PersonaJson input = {};
  PersonaJson shared = {};
  PersonaJson? operation;
  String path = '';
  String result = '';
  String retry = '';
  bool busy = false;
  int step = 0;

  String batchId = '';
  String runId = '';
  String donorId = '';
  String? after;
  MigrationFeedStatus feedStatus = MigrationFeedStatus.idle;
  int loadedRowCount = 0;
  List<String> accounts = <String>[];
  Map<String, AccountMappingEdit> savedEdits = <String, AccountMappingEdit>{};
  List<String> missingFiles = <String>[];
  String lastStopReason = '';
  String pendingOutcome = '';
  String pendingCmdId = '';
  String pendingOpKey = '';
  bool reconciliationPassed = false;
  bool profileDecisionApproved = false;
  String? highlightedGapKey;
  List<Widget> evidence = <Widget>[];

  final TextEditingController _pathController = TextEditingController();
  final Map<String, TextEditingController> _editControllers = <String, TextEditingController>{};
  final Map<String, FocusNode> _editFocusNodes = <String, FocusNode>{};
  final FocusNode _continueFocusNode = FocusNode();
  final FocusNode _profileDecisionFocusNode = FocusNode();

  bool get _canTransitionToWorkspace => _snapshot().canTransitionToWorkspace;

  MigrationStateStore _resolveStore() {
    if (widget.stateStore != null) return widget.stateStore!;
    final dir = widget.storageDir?.trim() ?? '';
    if (dir.isNotEmpty) return FileMigrationStateStore(dir);
    return MigrationWizardSlot._sessionDefaultStore;
  }

  @override
  void initState() {
    super.initState();
    _store = _resolveStore();
    _activeOrg = widget.orgId.trim();
    _loadOrgState(initialBatchOverride: widget.initialBatchId);
    _schemaFuture = widget.api.load('migration.wizard').then(UiSchemaV2.fromValidatedJson);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) widget.onWorkspaceGateChanged?.call(_canTransitionToWorkspace);
    });
  }

  @override
  void didUpdateWidget(covariant MigrationWizardSlot oldWidget) {
    super.didUpdateWidget(oldWidget);
    final nextStore = _resolveStore();
    final orgChanged = oldWidget.orgId.trim() != widget.orgId.trim();
    final storeChanged =
        oldWidget.storageDir != widget.storageDir || !identical(oldWidget.stateStore, widget.stateStore);
    final apiChanged = !identical(oldWidget.api, widget.api);
    if (orgChanged || storeChanged) {
      _contextEpoch++;
      _store = nextStore;
      _activeOrg = widget.orgId.trim();
      _disposeEditInputs();
      operation = null;
      input = {};
      evidence = [];
      result = '';
      retry = '';
      path = '';
      busy = false;
      _pathController.clear();
      _loadOrgState(initialBatchOverride: widget.initialBatchId);
      widget.onWorkspaceGateChanged?.call(_canTransitionToWorkspace);
    }
    if (apiChanged) {
      _schemaFuture = widget.api.load('migration.wizard').then(UiSchemaV2.fromValidatedJson);
    }
  }

  void _disposeEditInputs() {
    for (final c in _editControllers.values) {
      c.dispose();
    }
    _editControllers.clear();
    for (final f in _editFocusNodes.values) {
      f.dispose();
    }
    _editFocusNodes.clear();
  }

  @override
  void dispose() {
    _contextEpoch++;
    _pathController.dispose();
    _disposeEditInputs();
    _continueFocusNode.dispose();
    _profileDecisionFocusNode.dispose();
    super.dispose();
  }

  PersistedMigrationState _snapshot() => PersistedMigrationState(
    orgId: _activeOrg,
    batchId: batchId,
    runId: runId,
    donorId: donorId,
    step: step,
    after: after,
    feedStatus: feedStatus,
    loadedRowCount: loadedRowCount,
    accounts: List<String>.unmodifiable(accounts),
    savedEdits: Map<String, AccountMappingEdit>.unmodifiable(savedEdits),
    missingFiles: List<String>.unmodifiable(missingFiles),
    lastStopReason: lastStopReason,
    pendingOutcome: pendingOutcome,
    pendingCmdId: pendingCmdId,
    pendingOpKey: pendingOpKey,
    reconciliationPassed: reconciliationPassed,
    profileDecisionApproved: profileDecisionApproved,
  );

  void _persist() {
    if (_activeOrg.isEmpty) return;
    _store.save(_snapshot());
    widget.onWorkspaceGateChanged?.call(_canTransitionToWorkspace);
  }

  void _loadOrgState({String? initialBatchOverride}) {
    final saved = _activeOrg.isNotEmpty ? _store.load(_activeOrg) : null;
    final overrideBatch = PersistedMigrationState.safeId(initialBatchOverride);
    final sameBatch =
        overrideBatch.isEmpty || (saved != null && saved.batchId == overrideBatch);

    if (saved != null && sameBatch) {
      batchId = saved.batchId;
      runId = saved.runId;
      donorId = saved.donorId;
      step = saved.step;
      after = saved.after;
      feedStatus = saved.feedStatus;
      loadedRowCount = saved.loadedRowCount;
      accounts = List<String>.from(saved.accounts);
      savedEdits = Map<String, AccountMappingEdit>.from(saved.savedEdits);
      missingFiles = List<String>.from(saved.missingFiles);
      lastStopReason = saved.lastStopReason;
      pendingOutcome = saved.pendingOutcome;
      pendingCmdId = saved.pendingCmdId;
      pendingOpKey = saved.pendingOpKey;
      reconciliationPassed = saved.reconciliationPassed;
      profileDecisionApproved = saved.profileDecisionApproved;
      shared = <String, Object?>{
        if (batchId.isNotEmpty) 'batchId': batchId,
        if (runId.isNotEmpty) 'runId': runId,
        if (donorId.isNotEmpty) 'donorId': donorId,
      };
      if (pendingCmdId.isNotEmpty) retry = pendingCmdId;
      if (lastStopReason.isNotEmpty) result = lastStopReason;
      for (final account in accounts) {
        _syncEditControllers(account);
      }
    } else {
      batchId = overrideBatch;
      runId = '';
      donorId = '';
      step = 0;
      after = null;
      feedStatus = MigrationFeedStatus.idle;
      loadedRowCount = 0;
      accounts = <String>[];
      savedEdits = <String, AccountMappingEdit>{};
      missingFiles = <String>[];
      lastStopReason = '';
      pendingOutcome = '';
      pendingCmdId = '';
      pendingOpKey = '';
      reconciliationPassed = false;
      profileDecisionApproved = false;
      shared = <String, Object?>{if (batchId.isNotEmpty) 'batchId': batchId};
    }
    highlightedGapKey = null;
  }

  TextEditingController _controllerFor(String account, String field, String value) {
    final key = '$account:$field';
    return _editControllers.putIfAbsent(key, () => TextEditingController(text: value));
  }

  FocusNode _focusFor(String account, String field) =>
      _editFocusNodes.putIfAbsent('$account:$field', FocusNode.new);

  void _syncEditControllers(String account) {
    final edit = savedEdits[account] ?? const AccountMappingEdit();
    for (final (field, value) in [
      ('target', edit.target),
      ('sourceClass', edit.sourceClass),
      ('targetClass', edit.targetClass),
    ]) {
      final controller = _controllerFor(account, field, value);
      if (controller.text != value) controller.text = value;
      _focusFor(account, field);
    }
  }

  void _updateMappingField(String account, String field, String value) {
    final prev = savedEdits[account] ?? const AccountMappingEdit();
    final updated = switch (field) {
      'target' => prev.copyWith(target: value, confirmed: false),
      'sourceClass' => prev.copyWith(sourceClass: value, confirmed: false),
      'targetClass' => prev.copyWith(targetClass: value, confirmed: false),
      _ => prev,
    };
    setState(() {
      savedEdits[account] = updated;
      reconciliationPassed = false;
      profileDecisionApproved = false;
      if (pendingOutcome.isEmpty) retry = '';
      if (highlightedGapKey == '$account:$field' && value.trim().isNotEmpty) {
        highlightedGapKey = null;
      }
      _persist();
    });
  }

  void _confirmMappingEdit(String account) {
    final prev = savedEdits[account] ?? const AccountMappingEdit();
    setState(() {
      savedEdits[account] = prev.copyWith(confirmed: true);
      result = 'Правка счёта $account сохранена.';
      _persist();
    });
  }

  Iterable<Widget> _schemaFields(PersonaJson data, String prefix) sync* {
    for (final entry in data.entries) {
      final v = entry.value;
      final k = entry.key;
      if (v is PersonaJson) {
        yield Text(k);
        yield* _schemaFields(v, '$prefix/$k');
      } else if (v is String) {
        yield AfTextField(
          key: ValueKey('$prefix/$k'),
          label: k,
          initialValue: v,
          enabled: !busy,
          onChanged: (value) {
            data[k] = value;
            if (pendingOutcome.isEmpty) retry = '';
          },
        );
      }
    }
  }

  void _handleTransportFailure(Object error, {required bool isWrite, required String opKey}) {
    if (error is ProblemDetails && error.status == 403) {
      feedStatus = MigrationFeedStatus.forbidden;
      lastStopReason = 'Доступ к партии отклонён (403). Повторно подтвердите права.';
      result = lastStopReason;
      evidence = <Widget>[];
      accounts = <String>[];
      _disposeEditInputs();
      reconciliationPassed = false;
      profileDecisionApproved = false;
      pendingOutcome = '';
      pendingCmdId = '';
      pendingOpKey = '';
      _persist();
      return;
    }
    final detected = _detectMissingFilesFromError(error);
    if (detected.isNotEmpty) {
      missingFiles = detected;
      lastStopReason =
          'Запуск остановлен: отсутствует обязательная ведомость/файл (${detected.join(", ")}). Передайте причину в F36–45.';
      result = lastStopReason;
      reconciliationPassed = false;
      profileDecisionApproved = false;
      pendingOutcome = '';
      pendingCmdId = '';
      pendingOpKey = '';
      _persist();
      return;
    }
    if (error is ProblemDetails && error.status == 503) {
      feedStatus = MigrationFeedStatus.unavailable;
      if (isWrite) {
        pendingOutcome = 'unknown';
        pendingCmdId = retry;
        pendingOpKey = opKey;
      }
      lastStopReason = isWrite
          ? 'Сервис недоступен (503). Исход команды неизвестен — повторите с тем же ключом.'
          : 'Сервис временно недоступен (503). Повторите чтение партии.';
      result = lastStopReason;
      _persist();
      return;
    }
    if (error is ProblemDetails && (error.status == 422 || error.status == 409)) {
      lastStopReason = error.detail.isNotEmpty ? error.detail : error.title;
      result = lastStopReason;
      pendingOutcome = '';
      pendingCmdId = '';
      pendingOpKey = '';
      _persist();
      return;
    }
    if (isWrite) {
      pendingOutcome = 'unknown';
      pendingCmdId = retry;
      pendingOpKey = opKey;
    } else {
      feedStatus = MigrationFeedStatus.error;
    }
    lastStopReason = isWrite
        ? 'Проверьте исходный файл и повторите с тем же ключом ($retry).'
        : 'Не удалось прочитать партию. Повторите запрос.';
    result = lastStopReason;
    _persist();
  }

  Future<void> ingest() async {
    final api = widget.api;
    if (api is! NativePersonaTransport || busy) return;
    if (path.trim().isEmpty) {
      setState(() {
        lastStopReason = 'Укажите путь к выгрузке перед запуском переноса.';
        result = lastStopReason;
        _persist();
      });
      return;
    }
    final epoch = _contextEpoch;
    setState(() => busy = true);
    try {
      if (retry.isEmpty) retry = 'cmd_${Ulid().toString().toUpperCase()}';
      final ref = await api.importBlob(File(path.trim()), retry);
      final receipt = await api.migrationOperation(
        const <String, Object?>{'key': 'migration.ingest', 'write': true},
        <String, Object?>{
          'blobRef': ref,
          'topology': 'ACCOUNTING_SINGLE',
          'source': path.endsWith('.xml')
              ? 'enterprise_data'
              : path.endsWith('.afmig')
              ? 'afmig'
              : 'zero_epf',
        },
        _activeOrg,
        retry,
      );
      if (!mounted || epoch != _contextEpoch) return;
      final newBatchId = PersistedMigrationState.safeId(receipt['aggregateId']);
      final isDifferentBatch = batchId.isNotEmpty && newBatchId.isNotEmpty && newBatchId != batchId;
      if (isDifferentBatch) {
        _disposeEditInputs();
        accounts = <String>[];
        savedEdits = <String, AccountMappingEdit>{};
        after = null;
        loadedRowCount = 0;
        runId = '';
        donorId = '';
        reconciliationPassed = false;
        profileDecisionApproved = false;
      }
      batchId = newBatchId;
      missingFiles = <String>[];
      lastStopReason = '';
      pendingOutcome = '';
      pendingCmdId = '';
      pendingOpKey = '';
      shared = <String, Object?>{
        if (batchId.isNotEmpty) 'batchId': batchId,
        if (runId.isNotEmpty) 'runId': runId,
        if (donorId.isNotEmpty) 'donorId': donorId,
      };
      operation = null;
      evidence = <Widget>[];
      result = 'Загружено · $batchId';
      retry = '';
      _persist();
    } catch (error) {
      if (!mounted || epoch != _contextEpoch) return;
      _handleTransportFailure(error, isWrite: true, opKey: 'migration.ingest');
    } finally {
      if (mounted && epoch == _contextEpoch) setState(() => busy = false);
    }
  }

  Future<void> loadNextBatchPage({bool resetCursor = false}) async {
    if (busy || batchId.isEmpty) return;
    final epoch = _contextEpoch;
    final sentAfter = resetCursor ? null : after;
    setState(() => busy = true);
    try {
      final value = await widget.api.migrationOperation(
        const <String, Object?>{
          'key': 'migration.reconciliation',
          'path': 'migration/reconciliation',
          'write': false,
        },
        <String, Object?>{'batchId': batchId, 'after': sentAfter},
        _activeOrg,
        '',
      );
      if (!mounted || epoch != _contextEpoch) return;
      final parsed = classifyMigrationBatchPage(
        value,
        requestedBatchId: batchId,
        sentAfter: sentAfter,
        priorRowCount: resetCursor ? 0 : loadedRowCount,
      );
      if (parsed.mismatch) {
        feedStatus = MigrationFeedStatus.forbidden;
        lastStopReason = parsed.statusMessage;
        result = parsed.statusMessage;
        evidence = <Widget>[];
        _persist();
        return;
      }
      if (resetCursor) {
        loadedRowCount = parsed.rows.length;
      } else {
        loadedRowCount += parsed.rows.length;
      }
      for (final code in parsed.accounts) {
        if (!accounts.contains(code)) accounts.add(code);
        _syncEditControllers(code);
      }
      if (parsed.missingFiles.isNotEmpty) {
        missingFiles = parsed.missingFiles;
      } else if (parsed.accounts.isNotEmpty && missingFiles.contains('CONTROL_OSV')) {
        missingFiles = missingFiles.where((m) => m != 'CONTROL_OSV').toList();
      }
      after = parsed.after;
      feedStatus = parsed.feedStatus;
      if (parsed.feedStatus == MigrationFeedStatus.inconsistentCursor ||
          parsed.feedStatus == MigrationFeedStatus.emptyResponse ||
          parsed.feedStatus == MigrationFeedStatus.hasMore) {
        if (parsed.feedStatus != MigrationFeedStatus.hasMore) {
          lastStopReason = parsed.statusMessage;
        } else if (missingFiles.isEmpty) {
          lastStopReason = '';
        }
        reconciliationPassed = false;
        profileDecisionApproved = false;
      } else if (missingFiles.isEmpty) {
        lastStopReason = '';
      }
      evidence = <Widget>[for (final row in parsed.rows) _staged(row)];
      result = parsed.statusMessage;
      _persist();
    } catch (error) {
      if (!mounted || epoch != _contextEpoch) return;
      _handleTransportFailure(error, isWrite: false, opKey: 'migration.reconciliation');
    } finally {
      if (mounted && epoch == _contextEpoch) setState(() => busy = false);
    }
  }

  Future<void> continueToFirstGap() async {
    if (missingFiles.isNotEmpty) {
      setState(() {
        step = 0;
        highlightedGapKey = null;
        result =
            'Первый пробел: отсутствует обязательная ведомость/файл (${missingFiles.join(", ")}).';
        _persist();
      });
      return;
    }
    if (after != null && batchId.isNotEmpty) {
      setState(() {
        step = 0;
        highlightedGapKey = null;
        result = 'Возврат к партии $batchId · продолжение after=$after.';
        _persist();
      });
      return;
    }
    final gap = findFirstMappingGap(accounts, savedEdits);
    if (gap != null) {
      final focusKey = '${gap.account}:${gap.field}';
      setState(() {
        step = 1;
        highlightedGapKey = focusKey;
        result = 'Первый пробел: счёт ${gap.account} — не заполнено поле ${gap.field}.';
        _persist();
      });
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _editFocusNodes[focusKey]?.requestFocus();
      });
      return;
    }
    if (!reconciliationPassed) {
      setState(() {
        step = 2;
        highlightedGapKey = null;
        result = 'Следующий шаг: выполните сверку F42 перед переходом.';
        _persist();
      });
      return;
    }
    if (!profileDecisionApproved) {
      setState(() {
        step = 2;
        highlightedGapKey = null;
        result = 'Требуется отдельное решение по профилю перед переходом.';
        _persist();
      });
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _profileDecisionFocusNode.requestFocus();
      });
      return;
    }
    setState(() {
      step = 2;
      highlightedGapKey = null;
      result = 'Пробелов нет. Сверка F42 и решение по профилю подтверждены.';
      _persist();
    });
  }

  Future<void> submit() async {
    final op = operation;
    if (busy || op == null) return;
    final opKey = op['key'] as String? ?? '';
    final isWrite = op['write'] == true;
    final epoch = _contextEpoch;
    setState(() => busy = true);
    try {
      if (isWrite && retry.isEmpty) retry = 'cmd_${Ulid().toString().toUpperCase()}';
      final value = await widget.api.migrationOperation(op, input, _activeOrg, retry);
      if (!mounted || epoch != _contextEpoch) return;
      final data = value['data'] is PersonaJson ? value['data'] as PersonaJson : value;
      if (opKey == 'migration.reconciliation' && input.containsKey('batchId') && !input.containsKey('runId')) {
        final reqBatch = input['batchId'] is String ? (input['batchId'] as String).trim() : batchId;
        final sentAfter = input['after'] is String && (input['after'] as String).trim().isNotEmpty
            ? (input['after'] as String).trim()
            : null;
        final parsed = classifyMigrationBatchPage(
          value,
          requestedBatchId: reqBatch,
          sentAfter: sentAfter,
          priorRowCount: loadedRowCount,
        );
        if (parsed.mismatch) {
          feedStatus = MigrationFeedStatus.forbidden;
          lastStopReason = parsed.statusMessage;
          result = parsed.statusMessage;
          evidence = <Widget>[];
          _persist();
          return;
        }
        batchId = parsed.batchId;
        shared['batchId'] = batchId;
        after = parsed.after;
        feedStatus = parsed.feedStatus;
        loadedRowCount = sentAfter == null ? parsed.rows.length : loadedRowCount + parsed.rows.length;
        if (parsed.feedStatus == MigrationFeedStatus.hasMore ||
            parsed.feedStatus == MigrationFeedStatus.inconsistentCursor ||
            parsed.feedStatus == MigrationFeedStatus.emptyResponse) {
          reconciliationPassed = false;
          profileDecisionApproved = false;
        }
        for (final code in parsed.accounts) {
          if (!accounts.contains(code)) accounts.add(code);
          _syncEditControllers(code);
        }
        if (parsed.missingFiles.isNotEmpty) missingFiles = parsed.missingFiles;
        evidence = <Widget>[for (final row in parsed.rows) _staged(row)];
        result = parsed.statusMessage;
        _persist();
        return;
      }
      for (final key in const <String>['runId', 'batchId', 'donorId']) {
        final val = input[key];
        if (val is String && val.trim().isNotEmpty) {
          shared[key] = val.trim();
          if (key == 'batchId') batchId = val.trim();
          if (key == 'runId') runId = val.trim();
          if (key == 'donorId') donorId = val.trim();
        }
      }
      final report = data['result'] as PersonaJson?;
      final facts = report?['evidence'] as PersonaJson?;
      if (opKey == 'migration.reconciliation' && input.containsKey('runId')) {
        reconciliationPassed =
            _isReconciliationVerified(data) &&
            missingFiles.isEmpty &&
            after == null &&
            findFirstMappingGap(accounts, savedEdits) == null;
        if (!reconciliationPassed) {
          profileDecisionApproved = false;
          lastStopReason = 'Сверка F42 не пройдена. Рабочий переход закрыт.';
        } else {
          lastStopReason = '';
        }
      }
      if (isWrite) {
        pendingOutcome = '';
        pendingCmdId = '';
        pendingOpKey = '';
        retry = '';
      }
      evidence = <Widget>[
        for (final row in (data['rows'] as List<Object?>? ?? const <Object?>[]).whereType<PersonaJson>())
          _staged(row),
        if (facts?['gates'] case final PersonaJson gates)
          for (final key in const <String>['gate1', 'gate2', 'gate3'])
            Text('$key · ${(gates[key] as PersonaJson)["passed"] == true ? "Сверено" : "Расхождение"}'),
        if (facts?['periodCloseBlocker'] case {'delta': final PersonaJson delta})
          Text('MigrationSuspense · ${MoneyDto.fromJson(delta).formatDisplay()} · Закрытие периода заблокировано'),
        if (data['difference'] case final PersonaJson delta) Text(MoneyDto.fromJson(delta).formatDisplay()),
        if (report?['pdf'] case final String ref) AfIdentifier(ref),
      ];
      result = (data['status'] ?? data['aggregateId'] ?? 'Готово').toString();
      _persist();
    } catch (error) {
      if (!mounted || epoch != _contextEpoch) return;
      _handleTransportFailure(error, isWrite: isWrite, opKey: opKey);
    } finally {
      if (mounted && epoch == _contextEpoch) setState(() => busy = false);
    }
  }

  Widget _staged(PersonaJson row) {
    final rawText = row['raw'];
    if (rawText is! String) return const Text('—');
    final PersonaJson raw;
    try {
      raw = jsonDecode(rawText) as PersonaJson;
    } on FormatException {
      return const Text('Некорректная строка пакета');
    }
    final pair = (raw['balances'] as PersonaJson?)?['closing'] as List<Object?>?;
    return Text(
      [
        raw['role'],
        raw['account'],
        if (pair != null)
          for (final m in pair) MoneyDto.fromJson(m as PersonaJson).formatDisplay(),
      ].whereType<String>().join(' · '),
    );
  }

  Widget _buildResumeBanner() {
    return AfCard(
      key: const ValueKey('migration_resume_banner'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            batchId.isNotEmpty
                ? 'Партия: $batchId · загружено строк: $loadedRowCount'
                : 'Партия ещё не создана',
            key: const ValueKey('migration_batch_label'),
          ),
          if (after != null)
            Text(
              'Курсор продолжения: after=$after',
              key: const ValueKey('migration_after_cursor'),
            ),
          Text(
            'Статус выдачи: ${feedStatus.name}',
            key: const ValueKey('migration_feed_status'),
          ),
          if (missingFiles.isNotEmpty)
            Text(
              'Отсутствуют обязательные файлы: ${missingFiles.join(", ")}',
              key: const ValueKey('migration_missing_files'),
            ),
          if (lastStopReason.isNotEmpty)
            Text(lastStopReason, key: const ValueKey('migration_stop_reason')),
          if (highlightedGapKey != null && result.isNotEmpty)
            Text(result, key: const ValueKey('migration_gap_notice')),
          if (pendingOutcome == 'unknown' && pendingCmdId.isNotEmpty)
            Text(
              'Неизвестный исход команды $pendingOpKey ($pendingCmdId). Повтор сохранит ключ.',
              key: const ValueKey('migration_unknown_outcome'),
            ),
          Wrap(
            spacing: 8,
            runSpacing: 4,
            children: [
              AfButton(
                key: const ValueKey('migration_continue_btn'),
                focusNode: _continueFocusNode,
                primary: true,
                onPressed: busy ? null : continueToFirstGap,
                child: const Text('Продолжить'),
              ),
              if (batchId.isNotEmpty && after != null)
                AfButton(
                  key: const ValueKey('migration_load_next_btn'),
                  onPressed: busy ? null : () => loadNextBatchPage(),
                  child: const Text('Загрузить следующую страницу'),
                ),
              if (widget.onExitToMenu != null)
                AfButton(
                  key: const ValueKey('migration_exit_menu_btn'),
                  onPressed: busy
                      ? null
                      : () {
                          _persist();
                          widget.onExitToMenu!.call();
                        },
                  child: const Text('Выйти в меню'),
                ),
            ],
          ),
          const SizedBox(height: 6),
          Text(
            _canTransitionToWorkspace
                ? 'Сверка F42 и решение по профилю подтверждены.'
                : 'Переход в рабочее пространство закрыт до сверки F42 и отдельного решения по профилю.',
            key: const ValueKey('migration_workspace_gate_label'),
          ),
        ],
      ),
    );
  }

  Widget _buildAccountMappingEditor() {
    if (accounts.isEmpty) {
      return const Text('Нет загруженных счетов CONTROL_OSV для сопоставления.');
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        for (final account in accounts) ...[
          AfCard(
            key: ValueKey('migration_account_card_$account'),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  'Счёт $account${savedEdits[account]?.confirmed == true ? " · подтверждено" : ""}',
                ),
                for (final (field, label) in const [
                  ('target', 'Целевой счёт'),
                  ('sourceClass', 'Класс источника'),
                  ('targetClass', 'Класс цели'),
                ])
                  AfTextField(
                    key: ValueKey('migration_map_${account}_$field'),
                    label: label,
                    controller: _controllerFor(
                      account,
                      field,
                      switch (field) {
                        'target' => savedEdits[account]?.target ?? '',
                        'sourceClass' => savedEdits[account]?.sourceClass ?? '',
                        'targetClass' => savedEdits[account]?.targetClass ?? '',
                        _ => '',
                      },
                    ),
                    focusNode: _focusFor(account, field),
                    error: highlightedGapKey == '$account:$field'
                        ? 'Заполните обязательное поле'
                        : null,
                    enabled: !busy,
                    onChanged: (value) => _updateMappingField(account, field, value),
                  ),
                AfButton(
                  key: ValueKey('migration_save_edit_$account'),
                  onPressed: busy ? null : () => _confirmMappingEdit(account),
                  child: const Text('Сохранить правку'),
                ),
              ],
            ),
          ),
        ],
      ],
    );
  }

  @override
  Widget build(BuildContext context) => AfPage(
    title: Navigator.canPop(context) ? 'Migration' : null,
    body: FutureBuilder<UiSchemaV2>(
      future: _schemaFuture,
      builder: (ctx, snap) {
        if (snap.hasError) {
          return ListView(
            children: [
              const Text('Закройте мастер и повторите подключение'),
              _buildResumeBanner(),
            ],
          );
        }
        final doc = snap.data;
        if (doc == null) {
          return ListView(
            children: [
              Semantics(liveRegion: true, child: const Text('Loading…')),
              if (batchId.isNotEmpty || missingFiles.isNotEmpty) _buildResumeBanner(),
            ],
          );
        }
        final root = doc.rawJson['root'] as PersonaJson;
        final ops = doc.rawJson['operations'] as PersonaJson;
        return ListView(
          children: [
            Text(doc.title),
            _buildResumeBanner(),
            Wrap(
              children: [
                for (final (i, label) in const ['1 · Загрузка', '2 · Сопоставление', '3 · Сверка'].indexed)
                  AfButton(
                    key: ValueKey('migration_step_$i'),
                    primary: step == i,
                    onPressed: busy
                        ? null
                        : () => setState(() {
                            step = i;
                            operation = null;
                            evidence = <Widget>[];
                            if (pendingOutcome.isEmpty) retry = '';
                            _persist();
                          }),
                    child: Text(label),
                  ),
              ],
            ),
            if (step == 0 && widget.api is NativePersonaTransport) ...[
              AfTextField(
                key: const ValueKey('migration_path_field'),
                controller: _pathController,
                enabled: !busy,
                label: 'Путь к выгрузке',
                onChanged: (v) {
                  path = v;
                  if (pendingOutcome.isEmpty) retry = '';
                },
              ),
              AfButton(
                key: const ValueKey('migration_import_btn'),
                onPressed: busy ? null : ingest,
                child: const Text('Импортировать'),
              ),
            ],
            if (step == 0 && batchId.isNotEmpty)
              AfButton(
                key: const ValueKey('migration_read_batch_btn'),
                onPressed: busy ? null : () => loadNextBatchPage(resetCursor: after == null),
                child: Text(after != null ? 'Продолжить чтение (after)' : 'Прочитать партию'),
              ),
            if (step == 1) _buildAccountMappingEditor(),
            if (step == 2) ...[
              AfCheckbox(
                'Отдельное решение по профилю',
                profileDecisionApproved,
                (value) {
                  if (!reconciliationPassed && value) {
                    setState(() {
                      result = 'Нельзя подтвердить профиль до успешной сверки F42.';
                    });
                    return;
                  }
                  setState(() {
                    profileDecisionApproved = value;
                    _persist();
                  });
                },
                key: const ValueKey('migration_profile_decision_checkbox'),
              ),
              Focus(
                focusNode: _profileDecisionFocusNode,
                child: const SizedBox.shrink(),
              ),
            ],
            Wrap(
              children: [
                for (final node in (root['children'] as List<Object?>).cast<PersonaJson>())
                  if ((const {'batch': 0, 'confirm': 1, 'opening': 1}[node['id']] ?? 2) == step)
                    AfButton(
                      key: ValueKey('migration_op_${node['id']}'),
                      onPressed: busy
                          ? null
                          : () => setState(() {
                              operation = ops[node['id']] as PersonaJson;
                              input = jsonDecode(jsonEncode(operation?['example'])) as PersonaJson;
                              if (node['id'] == 'confirm' && accounts.isNotEmpty) {
                                input['mappings'] = <String, Object?>{
                                  for (final code in accounts)
                                    code: <String, Object?>{
                                      'target': savedEdits[code]?.target ?? '',
                                      'sourceClass': savedEdits[code]?.sourceClass ?? '',
                                      'targetClass': savedEdits[code]?.targetClass ?? '',
                                    },
                                };
                              }
                              for (final key in const <String>['batchId', 'runId', 'donorId']) {
                                if (input.containsKey(key)) {
                                  input[key] =
                                      shared[key] ??
                                      switch (key) {
                                        'runId' => 'mig_${Ulid()}',
                                        'donorId' => 'src_${Ulid()}',
                                        _ => batchId,
                                      };
                                }
                              }
                              if (node['id'] == 'batch' && after != null) {
                                input['after'] = after;
                              }
                              evidence = <Widget>[];
                              if (pendingOutcome.isEmpty) retry = '';
                              result = '';
                            }),
                      child: Text(node['title'] as String),
                    ),
              ],
            ),
            if (operation != null) ...[
              ..._schemaFields(input, operation!['key'] as String),
              AfButton(
                key: const ValueKey('migration_submit_btn'),
                onPressed: busy ? null : submit,
                child: Text(operation?['write'] == true ? 'Submit' : 'Read'),
              ),
            ],
            Text(result, key: const ValueKey('migration_result_text')),
            ...evidence,
          ],
        );
      },
    ),
  );
}
