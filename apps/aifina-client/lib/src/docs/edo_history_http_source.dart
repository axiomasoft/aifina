/// Live HTTP adapter for B64a «Электронные документы → Сопоставить» and
/// exchange history against `crates/aifina-api/src/routes/edo.rs`:
/// - `GET  /api/v1/edo/history`
/// - `GET  /api/v1/edo/deliveries`
/// - `GET  /api/v1/edo/deliveries/{deliveryKey}`
/// - `GET  /api/v1/edo/envelopes`
/// - `POST /api/v1/edo/sync/trigger`
/// - `POST /api/v1/edo/envelopes/{envId}/universal-message`
library;

import '../transport/aifina_transport.dart';
import 'edo_history_models.dart';

/// Real HTTP data source backed directly by `aifina-api` EDO routes.
final class HttpEdoHistoryDataSource implements EdoHistoryDataSource {
  HttpEdoHistoryDataSource(
    this._api, {
    String Function()? clientVersionProvider,
    String? Function()? humanActorProofProvider,
    String? Function()? operatorCodeProvider,
    String? Function()? boxIdProvider,
    String defaultReplyCode = 'US2999_CLARIFY',
    List<String> Function()? legacyReceiptProvider,
    DateTime Function()? clock,
  }) : _clientVersionProvider = clientVersionProvider,
       _humanActorProofProvider = humanActorProofProvider,
       _operatorCodeProvider = operatorCodeProvider,
       _boxIdProvider = boxIdProvider,
       _defaultReplyCode = defaultReplyCode,
       _legacyReceiptProvider = legacyReceiptProvider,
       _clock = clock ?? DateTime.now;

  final EdoHistoryApi _api;
  final String Function()? _clientVersionProvider;
  final String? Function()? _humanActorProofProvider;
  final String? Function()? _operatorCodeProvider;
  final String? Function()? _boxIdProvider;
  final String _defaultReplyCode;
  final List<String> Function()? _legacyReceiptProvider;
  final DateTime Function() _clock;

  String _cachedOperatorCode = '';
  String _cachedBoxId = '';
  int _syncSeq = 0;

  String? get _clientVersion {
    final v = _clientVersionProvider?.call().trim() ?? '';
    return v.isEmpty ? null : v;
  }

  PersonaJson _unwrapMap(PersonaJson raw) {
    final inner = raw['data'];
    return inner is PersonaJson ? inner : raw;
  }

  List<PersonaJson> _unwrapList(PersonaJson raw) {
    final items = raw['data'];
    if (items is! List<Object?>) return const <PersonaJson>[];
    return items.whereType<PersonaJson>().toList(growable: false);
  }

  String _str(Object? raw) => raw is String ? raw.trim() : '';

  List<String> _stringList(Object? raw) {
    if (raw is! List<Object?>) return const <String>[];
    return raw.whereType<String>().where((s) => s.trim().isNotEmpty).toList(growable: false);
  }

  void _checkOrgScope(PersonaJson map, String expectedOrgId) {
    final respOrg = _str(map['orgId']);
    if (expectedOrgId.isNotEmpty && respOrg.isNotEmpty && respOrg != expectedOrgId) {
      throw const EdoHistoryProblem(
        status: 403,
        code: 'aifina.authz.access_denied',
        message: 'Ответ истории ЭДО относится к другой организации.',
      );
    }
  }

  EdoHistoryProblem _mapProblem(ProblemDetails err) {
    String reason = '';
    String lastExchangeAt = '';
    final hint = err.hint ?? '';
    if (hint.isNotEmpty) {
      for (final part in hint.split(';')) {
        final eq = part.indexOf('=');
        if (eq <= 0) continue;
        final k = part.substring(0, eq).trim();
        final v = part.substring(eq + 1).trim();
        if (k == 'reason' && v.isNotEmpty) {
          reason = v;
        } else if (k == 'lastExchangeAt' && v.isNotEmpty) {
          lastExchangeAt = v;
        }
      }
    }
    if (reason.isEmpty && err.status == 503) {
      reason = err.code == 'aifina.edo.send_disabled'
          ? 'send_disabled'
          : 'gateway_unavailable';
    }
    return EdoHistoryProblem(
      status: err.status,
      code: err.code,
      message: err.detail,
      lastExchangeAt: lastExchangeAt,
      reason: reason,
    );
  }

  String _normalizeOperatorCode(String raw) {
    final up = raw.trim().toUpperCase();
    return switch (up) {
      'DIADOC' || 'SABY' || 'GIS_EPD' || 'OFFLINE_ZIP' => up,
      _ => up,
    };
  }

  void _rememberMailbox(String operatorCode, String boxId) {
    final op = _normalizeOperatorCode(operatorCode);
    final box = boxId.trim();
    if (op.isNotEmpty && box.isNotEmpty) {
      _cachedOperatorCode = op;
      _cachedBoxId = box;
    }
  }

  EdoDeliveryRecord _parseDeliveryRow(PersonaJson row, {required String expectedOrgId}) {
    _checkOrgScope(row, expectedOrgId);
    final op = _str(row['operatorCode']);
    final box = _str(row['boxId']);
    if (op.isNotEmpty && box.isNotEmpty) {
      _rememberMailbox(op, box);
    }
    final queueState = _str(row['state']);
    final envelopeState = _str(row['envelopeState']);
    final statusField = _str(row['status']);
    final effectiveState = envelopeState.isNotEmpty
        ? envelopeState
        : (queueState.isNotEmpty ? queueState : statusField);
    final deliveryKey = _str(row['deliveryKey']);
    final queued = queueState == 'PENDING' || statusField == 'QUEUED';
    final confirmed = row['deliveryConfirmed'] == true;
    final rawEffects = row['effects'];
    final effects = rawEffects is int
        ? rawEffects
        : (confirmed ? 1 : 0);
    return EdoDeliveryRecord(
      deliveryKey: deliveryKey,
      envelopeId: _str(row['envelopeId']),
      operatorState: effectiveState.isNotEmpty ? effectiveState : 'QUEUED',
      queued: queued,
      effects: effects,
      attemptKey: _str(row['attemptKey']).isNotEmpty ? _str(row['attemptKey']) : deliveryKey,
      lastExchangeAt: _str(row['lastExchangeAt']),
      reason: _str(row['reason']),
    );
  }

  List<EdoExchangeEnvelope> _parseHistoryPayload(
    PersonaJson data, {
    required String expectedOrgId,
  }) {
    _checkOrgScope(data, expectedOrgId);
    final rawReceipts = data['receipts'];
    final rawTitles = data['titles'];
    final receipts = rawReceipts is List<Object?>
        ? rawReceipts.whereType<PersonaJson>().toList(growable: false)
        : const <PersonaJson>[];
    final titles = rawTitles is List<Object?>
        ? rawTitles.whereType<PersonaJson>().toList(growable: false)
        : const <PersonaJson>[];

    final titlesByEnv = <String, List<PersonaJson>>{};
    for (final t in titles) {
      final envId = _str(t['envelopeId']);
      if (envId.isEmpty) continue;
      titlesByEnv.putIfAbsent(envId, () => <PersonaJson>[]).add(t);
    }

    final globalRecipient = _str(data['recipient']);
    final globalEffective = _str(data['effectiveState']);
    final globalLastSync = _str(data['lastExchangeAt']).isNotEmpty
        ? _str(data['lastExchangeAt'])
        : _str(data['lastSyncAt']);
    final rawLedgerEffects = data['ledgerEffectsFromNotifications'];
    final ledgerEffects = rawLedgerEffects is int ? rawLedgerEffects : 0;

    final grouped = <String, List<PersonaJson>>{};
    for (final r in receipts) {
      final envId = _str(r['envelopeId']);
      if (envId.isEmpty) continue;
      grouped.putIfAbsent(envId, () => <PersonaJson>[]).add(r);
    }

    final allEnvIds = <String>{...grouped.keys, ...titlesByEnv.keys};
    final result = <EdoExchangeEnvelope>[];

    for (final envId in allEnvIds) {
      final envReceipts = grouped[envId] ?? const <PersonaJson>[];
      final envTitles = titlesByEnv[envId] ?? const <PersonaJson>[];
      final primary = envReceipts.isNotEmpty ? envReceipts.first : envTitles.first;

      final op = _str(primary['operatorCode']);
      final box = _str(primary['boxId']);
      _rememberMailbox(op, box);

      final docId = _str(primary['documentId']).isNotEmpty
          ? _str(primary['documentId'])
          : _str(data['documentId']);
      final recipient = _str(primary['participant']).isNotEmpty
          ? _str(primary['participant'])
          : globalRecipient;

      String currentState = '';
      String rejectionReason = '';
      final events = <EdoEventEntry>[];
      final chain = <String>[];
      final allRefs = <String>[];

      for (final r in envReceipts) {
        final st = _str(r['state']);
        if (st.isNotEmpty) {
          currentState = resolveNextMonotonicEdoState(currentState, st);
        }
        final reason = _str(r['reason']);
        if (reason.isNotEmpty && st == currentState) {
          rejectionReason = reason;
        }
        final refs = _stringList(r['custodyRefs']);
        for (final ref in refs) {
          if (!allRefs.contains(ref)) allRefs.add(ref);
        }
        final eventId = _str(r['entityId']).isNotEmpty
            ? _str(r['entityId'])
            : _str(r['messageId']);
        final dlvKey = _str(r['deliveryKey']).isNotEmpty
            ? _str(r['deliveryKey'])
            : _str(r['messageId']);
        if (dlvKey.isNotEmpty && !chain.contains(dlvKey)) {
          chain.add(dlvKey);
        }
        events.add(
          EdoEventEntry(
            eventId: eventId.isNotEmpty ? eventId : envId,
            envelopeId: envId,
            documentId: docId,
            eventKind: _str(r['kind']).isNotEmpty ? _str(r['kind']) : 'OPERATOR_EVENT',
            state: st,
            occurredAt: _str(r['occurredAt']),
            reason: reason,
            deliveryKey: dlvKey,
          ),
        );
      }

      if (currentState.isEmpty) {
        currentState = globalEffective;
      }

      for (final t in envTitles) {
        for (final ref in _stringList(t['custodyRefs'])) {
          if (!allRefs.contains(ref)) allRefs.add(ref);
        }
      }

      final explicitScan = _str(primary['scanRef']);
      final explicitOrig = _str(primary['originalRef']);
      final explicitPrint = _str(primary['printedViewRef']);
      final fallbackOrig = allRefs.isNotEmpty ? allRefs.first : '';
      final titleSeller = _str(primary['titleSeller']).isNotEmpty
          ? _str(primary['titleSeller'])
          : (envTitles.isNotEmpty ? _str(envTitles.first['entityId']) : '');
      final titleBuyer = _str(primary['titleBuyer']).isNotEmpty
          ? _str(primary['titleBuyer'])
          : (envTitles.length > 1 ? _str(envTitles[1]['entityId']) : '');

      result.add(
        EdoExchangeEnvelope(
          envelopeId: envId,
          documentId: docId,
          documentDate: _str(primary['documentDate']),
          operatorCode: op,
          boxId: box,
          recipient: recipient,
          titleSeller: titleSeller,
          titleBuyer: titleBuyer,
          operatorState: currentState,
          lastSyncAt: _str(primary['lastSyncAt']).isNotEmpty
              ? _str(primary['lastSyncAt'])
              : globalLastSync,
          scanRef: explicitScan,
          originalRef: explicitOrig.isNotEmpty ? explicitOrig : fallbackOrig,
          printedViewRef: explicitPrint,
          confirmedGroupCount: data['requiresReconciliation'] == true ? 0 : 1,
          ledgerEffects: ledgerEffects,
          lastConfirmedVersion: currentState.isNotEmpty ? currentState : 'v1',
          rejectionReason: rejectionReason,
          events: events,
          receiptChain: chain,
        ),
      );
    }
    return result;
  }

  @override
  Future<List<EdoExchangeEnvelope>> listHistory({
    required String orgId,
    String? documentId,
  }) async {
    try {
      final raw = await _api.loadEdoHistory(
        documentId: documentId,
        clientVersion: _clientVersion,
      );
      final data = raw['data'];
      if (data is PersonaJson) {
        return _parseHistoryPayload(data, expectedOrgId: orgId);
      }
      return const <EdoExchangeEnvelope>[];
    } on ProblemDetails catch (err) {
      throw _mapProblem(err);
    }
  }

  @override
  Future<List<EdoDeliveryRecord>> listDeliveries({required String orgId}) async {
    try {
      final raw = await _api.loadEdoDeliveries(clientVersion: _clientVersion);
      final rows = _unwrapList(raw);
      return rows
          .map((row) => _parseDeliveryRow(row, expectedOrgId: orgId))
          .toList(growable: false);
    } on ProblemDetails catch (err) {
      throw _mapProblem(err);
    }
  }

  @override
  Future<EdoDeliveryRecord?> getDeliveryByKey({
    required String orgId,
    required String deliveryKey,
  }) async {
    final trimmed = deliveryKey.trim();
    if (trimmed.isEmpty) return null;
    try {
      final raw = await _api.getEdoDeliveryByKey(
        trimmed,
        clientVersion: _clientVersion,
      );
      final data = _unwrapMap(raw);
      return _parseDeliveryRow(data, expectedOrgId: orgId);
    } on ProblemDetails catch (err) {
      if (err.status == 404) return null;
      throw _mapProblem(err);
    }
  }

  @override
  Future<String> checkMailboxConnection({required String orgId}) async {
    final op = _normalizeOperatorCode(
      _operatorCodeProvider?.call() ?? _cachedOperatorCode,
    );
    final boxId = (_boxIdProvider?.call() ?? _cachedBoxId).trim();
    try {
      if (op.isNotEmpty && boxId.isNotEmpty) {
        final key = 'edo_sync_${_clock().millisecondsSinceEpoch}_${++_syncSeq}';
        // Strictly match `edo_commands::Mailbox` (`deny_unknown_fields`).
        await _api.triggerEdoSync(
          body: <String, Object?>{
            'operatorCode': op,
            'boxId': boxId,
          },
          idempotencyKey: key,
          clientVersion: _clientVersion,
        );
      } else {
        await _api.loadEdoEnvelopes(clientVersion: _clientVersion);
      }
      return _clock().toUtc().toIso8601String();
    } on ProblemDetails catch (err) {
      throw _mapProblem(err);
    }
  }

  @override
  Future<EdoDeliveryRecord> enqueueReply({
    required String orgId,
    required String envelopeId,
    required String attemptKey,
    required String reasonText,
  }) async {
    final legacy = _legacyReceiptProvider?.call();
    // Strictly match `edo_commands::ReplyRequest` (`deny_unknown_fields`).
    final body = <String, Object?>{
      'envelopeId': envelopeId,
      'code': _defaultReplyCode,
      if (reasonText.trim().isNotEmpty) 'reasonText': reasonText.trim(),
      if (legacy != null && legacy.length == 2) 'legacyReceipt': legacy,
    };
    try {
      final raw = await _api.sendEdoUniversalMessage(
        envelopeId,
        body: body,
        idempotencyKey: attemptKey,
        humanActorProof: _humanActorProofProvider?.call(),
        clientVersion: _clientVersion,
      );
      final data = _unwrapMap(raw);
      return _parseDeliveryRow(data, expectedOrgId: orgId);
    } on ProblemDetails catch (err) {
      throw _mapProblem(err);
    }
  }
}
