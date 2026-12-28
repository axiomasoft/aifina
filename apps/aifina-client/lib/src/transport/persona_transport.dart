part of 'aifina_transport.dart';

typedef PersonaJson = Map<String, Object?>;

abstract interface class PersonaTransport {
  Future<PersonaJson> load(String screen, [String term = '']);
  Future<void> activate(String role);
  Future<PersonaJson> postDraft(PersonaJson draft);
}

abstract interface class SupplierPartyApi {
  Future<PersonaJson> upsertSupplierParty(PersonaJson payload, {required String idempotencyKey});
}

/// Read-only forecast snapshot port (`GET /api/v1/treasury/forecast`).
///
/// Bound to `CashGapForecastReadQuery`, which accepts `asOfDay`, `horizonDays`
/// (30 or 90), `currency`, and optional pinned `snapshotId`. Callers still
/// validate the returned snapshot `id` client-side against [expectedSnapshotId].
abstract interface class ForecastSnapshotApi {
  Future<PersonaJson> loadForecastSnapshot({
    required String asOfDay,
    required String currency,
    int horizonDays = 30,
    String? expectedSnapshotId,
  });
}

/// Read-only pinned day composition port
/// (`GET /api/v1/treasury/forecast/day-composition`).
abstract interface class DayCompositionApi {
  Future<PersonaJson> loadDayComposition({
    required String asOfDay,
    required String currency,
    required String day,
    int horizonDays = 30,
    String? snapshotId,
    String? expectedOrgId,
    int? expectedPolicyEpoch,
    String? expectedScope,
    String? expectedPurpose = 'cash_day_composition',
    String? expectedScenario = 'p50',
    int offset = 0,
    int limit = 50,
  });
}

/// Read-only approvals queue port (`GET /api/v1/personas/approvals`).
///
/// Separate from `studio.owner_cockpit`, which returns only `{"screen": ...}`.
abstract interface class OwnerApprovalsApi {
  Future<PersonaJson> loadApprovals();
}

/// Read-only B38 financial-action-result v1 recovery port
/// (`GET /api/v1/actions/{attemptKey}/result`).
abstract interface class ActionResultApi {
  Future<PersonaJson> readActionResult(
    String attemptKey, {
    String? commandKey,
    String? clientVersion,
  });
}

/// Interactive bank statement import v2 transport port
/// (`/api/v2/bank/statements/...` and `/api/v1/bank/connections`).
abstract interface class BankStatementsV2Api {
  Future<PersonaJson> listBankConnections();
  Future<PersonaJson> bankV2Request(
    String method,
    String path, {
    PersonaJson? body,
    String? idempotencyKey,
    String? clientVersion,
  });
}

/// Payment-order draft handoff and reconciliation transport port
/// (`/api/v1/bank/payment-orders/{orderId}...` and `/api/v1/treasury/bdds-limits`).
abstract interface class BankPaymentOrderHandoffApi {
  Future<PersonaJson> getPaymentOrder(String orderId, {String? clientVersion});
  Future<PersonaJson> pushUnsignedPaymentDraft(
    String orderId, {
    required PersonaJson body,
    required String idempotencyKey,
    String? clientVersion,
  });
  Future<PersonaJson> reconcilePaymentOrderStatus(
    String orderId, {
    required PersonaJson body,
    required String idempotencyKey,
    String? clientVersion,
  });
  Future<PersonaJson> loadBddsLimits({String? clientVersion});
}

class NativePersonaTransport implements PersonaTransport, SupplierPartyApi {
  NativePersonaTransport(this.host);
  final FrbNativeTransport host;
  String activeRole = 'owner';
  Future<String> importBlob(File file,String id) async => (host._invoker as FrbNativeRustBridgeInvoker).storeAttachmentBytes(
    await file.readAsBytes(),contentType:file.path.endsWith(".xml")?"application/xml":"application/zip",idempotencyKey:id);
  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    final page = await host._invoke(() => host._invoker.fetchUiSchemaV2(term.isEmpty ? screen : '$screen?$term'));
    if (screen == 'studio.shell') {
      final choices = (page['destinations'] as List<Object?>).cast<PersonaJson>();
      page['active'] = choices.firstWhere((d) => d['role'] == activeRole);
    }
    return page;
  }

  @override
  Future<void> activate(String role) async {
    final nav = await load('studio.shell');
    if (!(nav['destinations'] as List<Object?>).cast<PersonaJson>().any((d) => d['role'] == role)) {
      throw StateError('Unavailable persona');
    }
    activeRole = role;
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson d) async {
    final ack = await host.dispatchCommand(
      CommandEnvelope(
        cmdId: d['cmdId'] as String,
        orgId: d['orgId'] as String,
        idempotencyKey: d['idempotencyKey'] as String,
        commandType: 'docs.post_primary',
        payloadJcs: _formJson({'docId': d['id'], 'expectedDraftRevision': d['revision'], 'resources': d['resources']}),
      ),
    );
    return {'cmdReceiptId': ack.cmdReceiptId, 'aggregateId': ack.aggregateId};
  }

  @override
  Future<PersonaJson> upsertSupplierParty(PersonaJson payload, {required String idempotencyKey}) async {
    final ack = await host.dispatchCommand(
      CommandEnvelope(
        cmdId: idempotencyKey,
        orgId: (payload['orgId'] as String?) ?? '',
        idempotencyKey: idempotencyKey,
        commandType: 'org.party.upsert',
        payloadJcs: _formJson(payload),
      ),
    );
    return {
      'data': {'partyId': ack.aggregateId, 'name': payload['name']},
      'meta': {'cmdReceiptId': ack.cmdReceiptId},
    };
  }

  /// Dispatches an OCR/match command through the guarded FRB command bus.
  Future<CommandReceipt> dispatchOcrCommand(CommandEnvelope envelope) =>
      host.dispatchCommand(envelope);

  /// Queries a live OCR/match `SemanticQuery` projection through FRB `query_metadata`.
  Future<Map<String, Object?>> queryOcrMetadata(String viewKey, String filtersJson) =>
      host._invoke(
        () => (host._invoker as FrbNativeRustBridgeInvoker).readMigration(viewKey, filtersJson),
      );

  /// Queries a local holding consolidation `SemanticQuery` projection (`B52b`) through
  /// FRB `query_metadata` (`holding.consolidated`).
  Future<PersonaJson> queryHoldingMetadata(String viewKey, String filtersJson) =>
      host._invoke(
        () => (host._invoker as FrbNativeRustBridgeInvoker).readMigration(viewKey, filtersJson),
      );

  /// Reads a registered metadata view through the native bridge (`query_metadata`).
  Future<PersonaJson> readMetadata(String viewKey, PersonaJson filters) =>
      host._invoke(
        () => (host._invoker as FrbNativeRustBridgeInvoker).readMigration(
          viewKey,
          _formJson(filters),
        ),
      );
}

/// Read-only holding consolidation composition port (`POST /api/v1/reports/holding/consolidated`).
abstract interface class HoldingConsolidatedApi {
  Future<PersonaJson> readHoldingConsolidated(
    PersonaJson body, {
    String? clientVersion,
  });
}

/// Calendar payment deferral transport port (`B50a`/`B45a`/`B45b`).
///
/// Bound strictly to the live backend routes in `crates/aifina-api/src/routes/treasury.rs`:
/// - `POST /api/v1/treasury/deferrals` (`DEFERRAL_REQUEST`)
/// - `GET /api/v1/treasury/deferrals/{attemptKey}` (`DEFERRAL_LOOKUP`)
/// - `POST /api/v1/treasury/deferrals/decide` (`DEFERRAL_DECIDE`)
abstract interface class CalendarDeferralApi {
  Future<PersonaJson> requestCalendarDeferral(
    PersonaJson body, {
    required String idempotencyKey,
    String? clientVersion,
  });

  Future<PersonaJson> lookupCalendarDeferral(String attemptKey, {String? clientVersion});

  Future<PersonaJson> decideCalendarDeferral(
    PersonaJson body, {
    required String idempotencyKey,
    String? clientVersion,
  });
}

/// Budget plan-fact, revision history, and versioned publish transport port (B47a).
///
/// Bound strictly to the live backend routes in `crates/aifina-api/src/routes/treasury.rs`:
/// - `GET /api/v1/treasury/bdds-limits` (`LIMITS`)
/// - `GET /api/v1/treasury/bdds-limits/{limitId}/plan-fact` (`LIMITS_PLAN_FACT`)
/// - `GET /api/v1/treasury/bdds-limits/{limitId}/history` (`LIMITS_HISTORY`)
/// - `POST /api/v1/treasury/bdds-limits/publish` (`LIMITS_PUBLISH`)
abstract interface class BudgetPlanFactApi {
  Future<PersonaJson> loadBddsLimits();

  Future<PersonaJson> loadBudgetPlanFact(
    String limitId, {
    int schemaVersion = 1,
    String? periodMonth,
    int? revisionNo,
    int? asOfEpochMs,
    int? orgTzOffsetMinutes,
    bool? reconciliationComplete,
    String? factSnapshotId,
    String? clientVersion,
  });

  Future<PersonaJson> loadBudgetHistory(
    String limitId, {
    int schemaVersion = 1,
    String? periodMonth,
    String? clientVersion,
  });

  Future<PersonaJson> publishBudgetLimit(
    PersonaJson body, {
    required String idempotencyKey,
    String? clientVersion,
  });
}

/// Interactive UKEP signing and receipt verification transport port (B62a).
///
/// Bound strictly to the live backend routes in:
/// - `crates/aifina-api/src/routes/edo.rs` (`GET /api/v1/edo/envelopes`)
/// - `crates/aifina-api/src/routes/ukep.rs`:
///   - `POST /api/v1/edo/envelopes/{envId}/prepare-sign`
///   - `POST /api/v1/edo/envelopes/{envId}/submit-signature`
///   - `GET  /api/v1/edo/mchd`
///   - `GET  /api/v1/edo/signatures`
abstract interface class UkepSigningApi {
  Future<PersonaJson> loadEdoEnvelopes({String? clientVersion});

  Future<PersonaJson> loadEdoMandates({String? clientVersion});

  Future<PersonaJson> loadUkepSignatures({
    String? envelopeId,
    String? clientVersion,
  });

  Future<PersonaJson> prepareUkepSign(
    String envelopeId, {
    required PersonaJson body,
    required String idempotencyKey,
    String? clientVersion,
    String? humanActorProof,
    String? origin,
    String? signingDeviceKey,
  });

  Future<PersonaJson> submitUkepSignature(
    String envelopeId, {
    required PersonaJson body,
    required String idempotencyKey,
    String? clientVersion,
    String? humanActorProof,
    String? origin,
    String? signingDeviceKey,
    String? signingIntent,
    String? signingApproval,
  });
}

/// Exchange history, delivery queue, and reply transport port (B64a).
///
/// Bound strictly to the live backend routes in `crates/aifina-api/src/routes/edo.rs`:
/// - `GET  /api/v1/edo/history`
/// - `GET  /api/v1/edo/deliveries`
/// - `GET  /api/v1/edo/deliveries/{deliveryKey}`
/// - `GET  /api/v1/edo/envelopes`
/// - `POST /api/v1/edo/sync/trigger`
/// - `POST /api/v1/edo/envelopes/{envId}/universal-message`
abstract interface class EdoHistoryApi {
  Future<PersonaJson> loadEdoHistory({
    String? documentId,
    String? clientVersion,
  });

  Future<PersonaJson> loadEdoDeliveries({String? clientVersion});

  Future<PersonaJson> getEdoDeliveryByKey(
    String deliveryKey, {
    String? clientVersion,
  });

  Future<PersonaJson> loadEdoEnvelopes({String? clientVersion});

  Future<PersonaJson> triggerEdoSync({
    required PersonaJson body,
    required String idempotencyKey,
    String? clientVersion,
  });

  Future<PersonaJson> sendEdoUniversalMessage(
    String envelopeId, {
    required PersonaJson body,
    required String idempotencyKey,
    String? humanActorProof,
    String? clientVersion,
  });
}

class HttpSeatLeaseApi implements SeatLeaseApi {
  HttpSeatLeaseApi(this.host);
  final HttpWsTransport host;

  @override
  Future<List<SeatSummary>> active() async {
    final reply = await host._sendJsonAny(
      method: 'GET',
      path: '/api/v1/licensing/seats',
    );
    final Object? raw = reply.body;
    if (raw is List<Object?>) return SeatSummary.parseList(raw);
    if (raw is Map<String, Object?>) {
      final Object? nested = raw['items'] ?? raw['seats'] ?? raw['data'];
      if (nested is List<Object?>) return SeatSummary.parseList(nested);
    }
    return const <SeatSummary>[];
  }

  @override
  Future<SeatLeaseGrant> acquire(
    String executionContextId, {
    SeatClientKind clientKind = SeatClientKind.flutterDesktop,
  }) async {
    final reply = await host._sendJson(
      method: 'POST',
      path: '/api/v1/licensing/seats/acquire',
      bodyJson: _formJson(<String, Object?>{
        'productCode': kSeatProductCode,
        'executionContextId': executionContextId,
        'clientKind': clientKind.wireValue,
      }),
    );
    return SeatLeaseGrant.fromJson(reply.body);
  }

  @override
  Future<SeatLeaseGrant> heartbeat(SeatLeaseGrant grant) async {
    final reply = await host._sendJson(
      method: 'POST',
      path: '/api/v1/licensing/seats/heartbeat',
      extraHeaders: <String, String>{
        'X-Seat-Grant': canonicalSeatGrantJson(grant),
      },
      bodyJson: '{}',
    );
    return SeatLeaseGrant.fromJson(reply.body);
  }

  @override
  Future<void> release(SeatLeaseGrant grant) async {
    await host._sendJson(
      method: 'POST',
      path: '/api/v1/licensing/seats/release',
      extraHeaders: <String, String>{
        'X-Seat-Grant': canonicalSeatGrantJson(grant),
      },
      bodyJson: '{}',
    );
  }
}

class HttpPersonaTransport
    implements
        PersonaTransport,
        SupplierPartyApi,
        ForecastSnapshotApi,
        DayCompositionApi,
        OwnerApprovalsApi,
        ActionResultApi,
        BankStatementsV2Api,
        BankPaymentOrderHandoffApi,
        HoldingConsolidatedApi,
        CalendarDeferralApi,
        BudgetPlanFactApi,
        UkepSigningApi,
        EdoHistoryApi,
        SeatLeaseProvider,
        SeatBoundDraftPoster {
  HttpPersonaTransport(this.host);
  final HttpWsTransport host;
  @override
  late final SeatLeaseApi seats = HttpSeatLeaseApi(host);
  Future<PersonaJson> request(
    String path, {
    PersonaJson? body,
    String? key,
    Map<String, String>? extraHeaders,
  }) async {
    final headers = <String, String>{
      if (key != null) 'Idempotency-Key': key,
      if (extraHeaders != null) ...extraHeaders,
    };
    final reply = await host._sendJson(
      method: body == null ? 'GET' : 'POST',
      path: '/api/v1/$path',
      bodyJson: body == null ? null : _formJson(body),
      extraHeaders: headers,
    );
    return reply.body;
  }

  /// Queries root-level read-only node probes (`/healthz`, `/readyz`).
  Future<PersonaJson> probeRoot(String path) async {
    if (path != '/healthz' && path != '/readyz') {
      throw ArgumentError.value(path, 'path', 'Only /healthz and /readyz probes are permitted.');
    }
    final reply = await host._sendJson(method: 'GET', path: path);
    return reply.body;
  }

  /// Sends an authenticated JSON request and returns raw status + body without stripping
  /// domain problem extensions (such as `lastConfirmedOp` on archive export errors).
  Future<({int statusCode, PersonaJson body})> requestRawJson(
    String path, {
    PersonaJson? body,
    String? key,
    Map<String, String>? extraHeaders,
  }) => host._sendJsonUnchecked(
    method: body == null ? 'GET' : 'POST',
    path: '/api/v1/$path',
    bodyJson: body == null ? null : _formJson(body),
    extraHeaders: <String, String>{
      if (key != null) 'Idempotency-Key': key,
      if (extraHeaders != null) ...extraHeaders,
    },
  );

  /// Sends an authenticated GET request for binary organization archive parts and returns headers.
  Future<({int statusCode, List<int> bytes, Map<String, String> headers})> requestArchiveBinary(
    String path,
  ) async {
    final reply = await host._sendBinaryWithHeaders(
      method: 'GET',
      path: '/api/v1/$path',
      accept: 'application/octet-stream',
    );
    return (statusCode: reply.statusCode, bytes: reply.bytes, headers: reply.headers);
  }

  @override
  Future<PersonaJson> load(String screen, [String term = '']) => switch (screen) {
    'studio.shell' => request('ui/shell'),
    'studio.palette' => request('ui/command-palette/search', body: {'query': term}),
    _ => request('ui/screens/${Uri.encodeComponent(screen)}?after=${Uri.encodeQueryComponent(term)}'),
  };
  @override
  Future<void> activate(String role) async {
    await request(
      'personas/activate',
      body: {'targetPersona': role},
      key: 'activate-$role-${DateTime.now().microsecondsSinceEpoch}',
    );
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson d) async {
    final ack = await host.dispatchCommand(
      CommandEnvelope(
        cmdId: (d['cmdId'] as String?) ?? (d['idempotencyKey'] as String),
        orgId: (d['orgId'] as String?) ?? host.activeScope?.orgId ?? '',
        idempotencyKey: d['idempotencyKey'] as String,
        commandType: _primaryPostCmd,
        payloadJcs: _formJson(<String, Object?>{
          'docId': d['id'],
          'expectedDraftRevision': d['revision'],
          'resources': d['resources'],
        }),
      ),
    );
    return {'cmdReceiptId': ack.cmdReceiptId, 'aggregateId': ack.aggregateId};
  }

  @override
  Future<PersonaJson> postDraftWithSeat(PersonaJson d, {SeatLeaseGrant? seatGrant}) async {
    final reply = await host._sendJson(
      method: 'POST',
      path: '/api/v1/docs/primary/${Uri.encodeComponent(d['id'] as String)}/post',
      bodyJson: _formJson(<String, Object?>{
        'expectedDraftRevision': d['revision'],
        'resources': d['resources'],
      }),
      extraHeaders: <String, String>{
        'Idempotency-Key': d['idempotencyKey'] as String,
        if (seatGrant != null) 'X-Seat-Grant': canonicalSeatGrantJson(seatGrant),
      },
    );
    final result = reply.body;
    return <String, Object?>{
      'cmdReceiptId': (result['meta'] as PersonaJson)['cmdReceiptId'],
      'aggregateId': (result['data'] as PersonaJson)['aggregateId'],
    };
  }

  @override
  Future<PersonaJson> upsertSupplierParty(PersonaJson payload, {required String idempotencyKey}) =>
      request('org/parties', body: payload, key: idempotencyKey);

  @override
  Future<PersonaJson> loadForecastSnapshot({
    required String asOfDay,
    required String currency,
    int horizonDays = 30,
    String? expectedSnapshotId,
  }) {
    final pin = expectedSnapshotId?.trim() ?? '';
    return request(
      'treasury/forecast'
      '?asOfDay=${Uri.encodeQueryComponent(asOfDay)}'
      '&horizonDays=$horizonDays'
      '&currency=${Uri.encodeQueryComponent(currency)}'
      '${pin.isNotEmpty ? '&snapshotId=${Uri.encodeQueryComponent(pin)}' : ''}',
    );
  }

  @override
  Future<PersonaJson> loadDayComposition({
    required String asOfDay,
    required String currency,
    required String day,
    int horizonDays = 30,
    String? snapshotId,
    String? expectedOrgId,
    int? expectedPolicyEpoch,
    String? expectedScope,
    String? expectedPurpose = 'cash_day_composition',
    String? expectedScenario = 'p50',
    int offset = 0,
    int limit = 50,
  }) {
    final params = <String>[
      'asOfDay=${Uri.encodeQueryComponent(asOfDay)}',
      'horizonDays=$horizonDays',
      'currency=${Uri.encodeQueryComponent(currency)}',
      'day=${Uri.encodeQueryComponent(day)}',
      if (snapshotId != null && snapshotId.trim().isNotEmpty)
        'snapshotId=${Uri.encodeQueryComponent(snapshotId.trim())}',
      if (expectedOrgId != null && expectedOrgId.trim().isNotEmpty)
        'expectedOrgId=${Uri.encodeQueryComponent(expectedOrgId.trim())}',
      if (expectedPolicyEpoch != null)
        'expectedPolicyEpoch=$expectedPolicyEpoch',
      if (expectedScope != null && expectedScope.trim().isNotEmpty)
        'expectedScope=${Uri.encodeQueryComponent(expectedScope.trim())}',
      if (expectedPurpose != null && expectedPurpose.trim().isNotEmpty)
        'expectedPurpose=${Uri.encodeQueryComponent(expectedPurpose.trim())}',
      if (expectedScenario != null && expectedScenario.trim().isNotEmpty)
        'expectedScenario=${Uri.encodeQueryComponent(expectedScenario.trim())}',
      'offset=$offset',
      'limit=$limit',
    ];
    return request('treasury/forecast/day-composition?${params.join('&')}');
  }

  @override
  Future<PersonaJson> loadApprovals() => request('personas/approvals');

  @override
  Future<PersonaJson> readActionResult(
    String attemptKey, {
    String? commandKey,
    String? clientVersion,
  }) {
    final encodedKey = Uri.encodeComponent(attemptKey);
    final query = (commandKey != null && commandKey.isNotEmpty)
        ? '?commandKey=${Uri.encodeQueryComponent(commandKey)}'
        : '';
    final ver = clientVersion?.trim() ?? '';
    return request(
      'actions/$encodedKey/result$query',
      extraHeaders: ver.isNotEmpty ? <String, String>{'X-Aifina-Client-Version': ver} : null,
    );
  }

  /// Calls `POST /api/v1/reports/export/{format}` (`pdf` or `xlsx`) returning full verified bytes.
  Future<({int statusCode, String contentType, List<int> bytes})> exportReportBytes(
    String format,
    PersonaJson body,
  ) {
    final fmt = format == 'xlsx' ? 'xlsx' : 'pdf';
    return host._sendBinary(
      method: 'POST',
      path: '/api/v1/reports/export/$fmt',
      bodyJson: _formJson(body),
    );
  }

  @override
  Future<PersonaJson> listBankConnections() => request('bank/connections');

  @override
  Future<PersonaJson> getPaymentOrder(String orderId, {String? clientVersion}) {
    final ver = clientVersion?.trim() ?? '';
    return request(
      'bank/payment-orders/${Uri.encodeComponent(orderId)}',
      extraHeaders: ver.isNotEmpty ? <String, String>{'X-Aifina-Client-Version': ver} : null,
    );
  }

  @override
  Future<PersonaJson> pushUnsignedPaymentDraft(
    String orderId, {
    required PersonaJson body,
    required String idempotencyKey,
    String? clientVersion,
  }) {
    final ver = clientVersion?.trim() ?? '';
    return request(
      'bank/payment-orders/${Uri.encodeComponent(orderId)}/push-unsigned',
      body: body,
      key: idempotencyKey,
      extraHeaders: ver.isNotEmpty ? <String, String>{'X-Aifina-Client-Version': ver} : null,
    );
  }

  @override
  Future<PersonaJson> reconcilePaymentOrderStatus(
    String orderId, {
    required PersonaJson body,
    required String idempotencyKey,
    String? clientVersion,
  }) {
    final ver = clientVersion?.trim() ?? '';
    return request(
      'bank/payment-orders/${Uri.encodeComponent(orderId)}/reconcile-status',
      body: body,
      key: idempotencyKey,
      extraHeaders: ver.isNotEmpty ? <String, String>{'X-Aifina-Client-Version': ver} : null,
    );
  }

  @override
  Future<PersonaJson> loadBddsLimits({String? clientVersion}) {
    final ver = clientVersion?.trim() ?? '';
    return request(
      'treasury/bdds-limits',
      extraHeaders: ver.isNotEmpty ? <String, String>{'X-Aifina-Client-Version': ver} : null,
    );
  }

  @override
  Future<PersonaJson> loadBudgetPlanFact(
    String limitId, {
    int schemaVersion = 1,
    String? periodMonth,
    int? revisionNo,
    int? asOfEpochMs,
    int? orgTzOffsetMinutes,
    bool? reconciliationComplete,
    String? factSnapshotId,
    String? clientVersion,
  }) {
    final params = <String>[
      'schemaVersion=$schemaVersion',
      if (periodMonth != null && periodMonth.trim().isNotEmpty)
        'periodMonth=${Uri.encodeQueryComponent(periodMonth.trim())}',
      if (revisionNo != null) 'revisionNo=$revisionNo',
      if (asOfEpochMs != null) 'asOfEpochMs=$asOfEpochMs',
      if (orgTzOffsetMinutes != null) 'orgTzOffsetMinutes=$orgTzOffsetMinutes',
      if (reconciliationComplete != null)
        'reconciliationComplete=$reconciliationComplete',
      if (factSnapshotId != null && factSnapshotId.trim().isNotEmpty)
        'factSnapshotId=${Uri.encodeQueryComponent(factSnapshotId.trim())}',
    ];
    final ver = clientVersion?.trim() ?? '';
    return request(
      'treasury/bdds-limits/${Uri.encodeComponent(limitId)}/plan-fact?${params.join('&')}',
      extraHeaders: ver.isNotEmpty
          ? <String, String>{'X-Aifina-Client-Version': ver}
          : null,
    );
  }

  @override
  Future<PersonaJson> loadBudgetHistory(
    String limitId, {
    int schemaVersion = 1,
    String? periodMonth,
    String? clientVersion,
  }) {
    final params = <String>[
      'schemaVersion=$schemaVersion',
      if (periodMonth != null && periodMonth.trim().isNotEmpty)
        'periodMonth=${Uri.encodeQueryComponent(periodMonth.trim())}',
    ];
    final ver = clientVersion?.trim() ?? '';
    return request(
      'treasury/bdds-limits/${Uri.encodeComponent(limitId)}/history?${params.join('&')}',
      extraHeaders: ver.isNotEmpty
          ? <String, String>{'X-Aifina-Client-Version': ver}
          : null,
    );
  }

  @override
  Future<PersonaJson> publishBudgetLimit(
    PersonaJson body, {
    required String idempotencyKey,
    String? clientVersion,
  }) {
    final ver = clientVersion?.trim() ?? '';
    return request(
      'treasury/bdds-limits/publish',
      body: body,
      key: idempotencyKey,
      extraHeaders: ver.isNotEmpty
          ? <String, String>{'X-Aifina-Client-Version': ver}
          : null,
    );
  }

  @override
  Future<PersonaJson> loadEdoEnvelopes({String? clientVersion}) {
    final ver = clientVersion?.trim() ?? '';
    return request(
      'edo/envelopes',
      extraHeaders: ver.isNotEmpty
          ? <String, String>{'X-Aifina-Client-Version': ver}
          : null,
    );
  }

  @override
  Future<PersonaJson> loadEdoMandates({String? clientVersion}) {
    final ver = clientVersion?.trim() ?? '';
    return request(
      'edo/mchd',
      extraHeaders: ver.isNotEmpty
          ? <String, String>{'X-Aifina-Client-Version': ver}
          : null,
    );
  }

  @override
  Future<PersonaJson> loadUkepSignatures({
    String? envelopeId,
    String? clientVersion,
  }) {
    final env = envelopeId?.trim() ?? '';
    final ver = clientVersion?.trim() ?? '';
    final query = env.isNotEmpty ? '?envelopeId=${Uri.encodeQueryComponent(env)}' : '';
    return request(
      'edo/signatures$query',
      extraHeaders: ver.isNotEmpty
          ? <String, String>{'X-Aifina-Client-Version': ver}
          : null,
    );
  }

  @override
  Future<PersonaJson> prepareUkepSign(
    String envelopeId, {
    required PersonaJson body,
    required String idempotencyKey,
    String? clientVersion,
    String? humanActorProof,
    String? origin,
    String? signingDeviceKey,
  }) {
    final ver = clientVersion?.trim() ?? '';
    final proof = humanActorProof?.trim() ?? '';
    final orig = origin?.trim() ?? '';
    final dev = signingDeviceKey?.trim() ?? '';
    final extra = <String, String>{
      if (ver.isNotEmpty) 'X-Aifina-Client-Version': ver,
      if (proof.isNotEmpty) 'X-Human-Actor-Proof': proof,
      if (orig.isNotEmpty) 'Origin': orig,
      if (dev.isNotEmpty) 'X-Signing-Device': dev,
    };
    return request(
      'edo/envelopes/${Uri.encodeComponent(envelopeId)}/prepare-sign',
      body: body,
      key: idempotencyKey,
      extraHeaders: extra.isEmpty ? null : extra,
    );
  }

  @override
  Future<PersonaJson> submitUkepSignature(
    String envelopeId, {
    required PersonaJson body,
    required String idempotencyKey,
    String? clientVersion,
    String? humanActorProof,
    String? origin,
    String? signingDeviceKey,
    String? signingIntent,
    String? signingApproval,
  }) {
    final ver = clientVersion?.trim() ?? '';
    final proof = humanActorProof?.trim() ?? '';
    final orig = origin?.trim() ?? '';
    final dev = signingDeviceKey?.trim() ?? '';
    final intent = signingIntent?.trim() ?? '';
    final approval = signingApproval?.trim() ?? '';
    final extra = <String, String>{
      if (ver.isNotEmpty) 'X-Aifina-Client-Version': ver,
      if (proof.isNotEmpty) 'X-Human-Actor-Proof': proof,
      if (orig.isNotEmpty) 'Origin': orig,
      if (dev.isNotEmpty) 'X-Signing-Device': dev,
      if (intent.isNotEmpty) 'X-Signing-Intent': intent,
      if (approval.isNotEmpty) 'X-Signing-Approval': approval,
    };
    return request(
      'edo/envelopes/${Uri.encodeComponent(envelopeId)}/submit-signature',
      body: body,
      key: idempotencyKey,
      extraHeaders: extra.isEmpty ? null : extra,
    );
  }

  @override
  Future<PersonaJson> loadEdoHistory({
    String? documentId,
    String? clientVersion,
  }) {
    final doc = documentId?.trim() ?? '';
    final ver = clientVersion?.trim() ?? '';
    final query = doc.isNotEmpty ? '?documentId=${Uri.encodeQueryComponent(doc)}' : '';
    return request(
      'edo/history$query',
      extraHeaders: ver.isNotEmpty
          ? <String, String>{'X-Aifina-Client-Version': ver}
          : null,
    );
  }

  @override
  Future<PersonaJson> loadEdoDeliveries({String? clientVersion}) {
    final ver = clientVersion?.trim() ?? '';
    return request(
      'edo/deliveries',
      extraHeaders: ver.isNotEmpty
          ? <String, String>{'X-Aifina-Client-Version': ver}
          : null,
    );
  }

  @override
  Future<PersonaJson> getEdoDeliveryByKey(
    String deliveryKey, {
    String? clientVersion,
  }) {
    final ver = clientVersion?.trim() ?? '';
    return request(
      'edo/deliveries/${Uri.encodeComponent(deliveryKey)}',
      extraHeaders: ver.isNotEmpty
          ? <String, String>{'X-Aifina-Client-Version': ver}
          : null,
    );
  }

  @override
  Future<PersonaJson> triggerEdoSync({
    required PersonaJson body,
    required String idempotencyKey,
    String? clientVersion,
  }) {
    final ver = clientVersion?.trim() ?? '';
    return request(
      'edo/sync/trigger',
      body: body,
      key: idempotencyKey,
      extraHeaders: ver.isNotEmpty
          ? <String, String>{'X-Aifina-Client-Version': ver}
          : null,
    );
  }

  @override
  Future<PersonaJson> sendEdoUniversalMessage(
    String envelopeId, {
    required PersonaJson body,
    required String idempotencyKey,
    String? humanActorProof,
    String? clientVersion,
  }) {
    final ver = clientVersion?.trim() ?? '';
    final proof = humanActorProof?.trim() ?? '';
    final extra = <String, String>{
      if (ver.isNotEmpty) 'X-Aifina-Client-Version': ver,
      if (proof.isNotEmpty) 'X-Human-Actor-Proof': proof,
    };
    return request(
      'edo/envelopes/${Uri.encodeComponent(envelopeId)}/universal-message',
      body: body,
      key: idempotencyKey,
      extraHeaders: extra.isEmpty ? null : extra,
    );
  }

  @override
  Future<PersonaJson> requestCalendarDeferral(
    PersonaJson body, {
    required String idempotencyKey,
    String? clientVersion,
  }) {
    final ver = clientVersion?.trim() ?? '';
    return request(
      'treasury/deferrals',
      body: body,
      key: idempotencyKey,
      extraHeaders: ver.isNotEmpty ? <String, String>{'X-Aifina-Client-Version': ver} : null,
    );
  }

  @override
  Future<PersonaJson> lookupCalendarDeferral(String attemptKey, {String? clientVersion}) {
    final ver = clientVersion?.trim() ?? '';
    return request(
      'treasury/deferrals/${Uri.encodeComponent(attemptKey)}',
      extraHeaders: ver.isNotEmpty ? <String, String>{'X-Aifina-Client-Version': ver} : null,
    );
  }

  @override
  Future<PersonaJson> decideCalendarDeferral(
    PersonaJson body, {
    required String idempotencyKey,
    String? clientVersion,
  }) {
    final ver = clientVersion?.trim() ?? '';
    return request(
      'treasury/deferrals/decide',
      body: body,
      key: idempotencyKey,
      extraHeaders: ver.isNotEmpty ? <String, String>{'X-Aifina-Client-Version': ver} : null,
    );
  }

  @override
  Future<PersonaJson> readHoldingConsolidated(
    PersonaJson body, {
    String? clientVersion,
  }) async {
    final trimmedVer = clientVersion?.trim() ?? '';
    final reply = await host._sendJson(
      method: 'POST',
      path: '/api/v1/reports/holding/consolidated',
      bodyJson: _formJson(body),
      extraHeaders: {
        if (trimmedVer.isNotEmpty) 'X-Aifina-Client-Version': trimmedVer,
      },
    );
    return reply.body;
  }

  @override
  Future<PersonaJson> bankV2Request(
    String method,
    String path, {
    PersonaJson? body,
    String? idempotencyKey,
    String? clientVersion,
  }) async {
    final ver = clientVersion?.trim() ?? '';
    final reply = await host._sendJson(
      method: method,
      path: path,
      bodyJson: body == null ? null : _formJson(body),
      extraHeaders: {
        if (idempotencyKey != null && idempotencyKey.isNotEmpty)
          'Idempotency-Key': idempotencyKey,
        if (ver.isNotEmpty) 'X-Aifina-Client-Version': ver,
      },
    );
    return reply.body;
  }
}

extension MigrationWizardTransport on PersonaTransport {
  Future<PersonaJson> migrationOperation(PersonaJson op,PersonaJson input,String orgId,String cmdId) async {
    final owner=this;
    if(owner is HttpPersonaTransport && op['key']=='ledger.red_storno'){
      final receipt=await owner.host.dispatchCommand(CommandEnvelope(cmdId:cmdId,idempotencyKey:cmdId,
        orgId:orgId,commandType:'ledger.red_storno',payloadJcs:_formJson(input)));
      return {'aggregateId':receipt.aggregateId,'cmdReceiptId':receipt.cmdReceiptId};
    }
    if(owner is HttpPersonaTransport) {
      return owner.request(op['path'] as String,body:input,key:op['write']==true?cmdId:null);
    }
    if(owner is NativePersonaTransport){
      final key=op['key'] as String;
      if(op['write']==true){
        final receipt=await owner.host.dispatchCommand(CommandEnvelope(cmdId:cmdId,idempotencyKey:cmdId,
          orgId:orgId,commandType:key,payloadJcs:_formJson(input)));
        return {'aggregateId':receipt.aggregateId,'cmdReceiptId':receipt.cmdReceiptId};
      }
      return owner.host._invoke(() => (owner.host._invoker as FrbNativeRustBridgeInvoker).readMigration(key,_formJson(input)));
    }
    throw StateError('Migration transport unavailable');
  }
}

/// Versioned (`aifina.search/v1`) global palette search extension keeping legacy
/// `PersonaTransport` fakes compiling without breaking changes.
extension GlobalPaletteSearchTransport on PersonaTransport {
  Future<PersonaJson> searchPaletteV1({
    required String query,
    int limit = 3,
    String? cursor,
    List<String>? kinds,
  }) async {
    final self = this;
    if (self is HttpPersonaTransport) {
      return self.request(
        'ui/command-palette/search',
        body: <String, Object?>{
          'schemaVersion': 'aifina.search/v1',
          'query': query,
          'limit': limit,
          if (cursor != null && cursor.isNotEmpty) 'cursor': cursor,
          if (kinds != null && kinds.isNotEmpty) 'kinds': kinds,
        },
      );
    }
    if (self is NativePersonaTransport) {
      // Strictly percent-encode (`%20`, `%3F`, Cyrillic UTF-8); never `+` for space,
      // matching `percent_decode_utf8` in `aifina-client-bridge`.
      final params = <String>[
        'schemaVersion=${Uri.encodeComponent('aifina.search/v1')}',
        'query=${Uri.encodeComponent(query)}',
        'limit=$limit',
        if (cursor != null && cursor.isNotEmpty)
          'cursor=${Uri.encodeComponent(cursor)}',
        if (kinds != null && kinds.isNotEmpty)
          'kinds=${Uri.encodeComponent(kinds.join(','))}',
      ];
      return self.host._invoke(
        () => self.host._invoker.fetchUiSchemaV2(
          'studio.palette.v1?${params.join('&')}',
        ),
      );
    }
    return load('studio.palette', query);
  }
}
