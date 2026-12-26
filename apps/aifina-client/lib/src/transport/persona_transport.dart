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

final RegExp _supplierCmdIdRe = RegExp(r'^cmd_[0-7][0-9A-HJKMNP-TV-Z]{25}$');
final UlidFactory _supplierUlids = UlidFactory(monotonic: true);
String _newSupplierCmdId() => 'cmd_${_supplierUlids.next().toString().toUpperCase()}';

bool _pageConfirmsSupplierMatch(PersonaJson? page) {
  if (page == null) return false;
  final caps = page['capabilities'];
  return caps is Map<Object?, Object?> && caps['supplierMatch'] == true;
}

/// Returns a user-facing reason when read-only supplier matching (`matchOnly`)
/// is unavailable on [api], preventing blind writes to incompatible routes.
///
/// For [HttpPersonaTransport], both the UI gate and `upsertSupplierParty` read
/// the single fail-closed authority [HttpPersonaTransport.hasConfirmedSupplierMatch],
/// populated from `ui/shell` / `ui/screens/...` `capabilities.supplierMatch === true`
/// (or an explicit constructor override).
String? supplierMatchingUnavailableReason(PersonaTransport api, {PersonaJson? page}) {
  if (api is NativePersonaTransport) {
    return 'Подбор и проверка дублей поставщика пока недоступны в автономном (native) режиме — используйте онлайн-подключение.';
  }
  if (api is HttpPersonaTransport) {
    if (api.hasConfirmedSupplierMatch) {
      return null;
    }
    return 'Сервер не подтвердил поддержку безопасного поиска поставщиков (matchOnly).';
  }
  return null;
}

ProblemDetails _supplierMatchUnsupportedProblem(String detail) => ProblemDetails(
  type: 'urn:aifina:problem:supplier:match_unsupported',
  code: 'aifina.supplier.match_unsupported',
  status: 501,
  title: 'Supplier matching unsupported',
  detail: detail,
);

/// Read-only forecast snapshot port (`GET /api/v1/treasury/forecast`).
///
/// The live backend `CashGapForecastQuery` enforces `#[serde(deny_unknown_fields)]`
/// with only `asOfDay`, `horizonDays` (30 or 90), and `currency`, so callers must
/// verify the returned snapshot `id` client-side against [expectedSnapshotId].
abstract interface class ForecastSnapshotApi {
  Future<PersonaJson> loadForecastSnapshot({
    required String asOfDay,
    required String currency,
    int horizonDays = 30,
    String? expectedSnapshotId,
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
  });
}

/// Payment-order draft handoff and reconciliation transport port
/// (`/api/v1/bank/payment-orders/{orderId}...` and `/api/v1/treasury/bdds-limits`).
abstract interface class BankPaymentOrderHandoffApi {
  Future<PersonaJson> getPaymentOrder(String orderId);
  Future<PersonaJson> pushUnsignedPaymentDraft(
    String orderId, {
    required PersonaJson body,
    required String idempotencyKey,
  });
  Future<PersonaJson> reconcilePaymentOrderStatus(
    String orderId, {
    required PersonaJson body,
    required String idempotencyKey,
  });
  Future<PersonaJson> loadBddsLimits();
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
    if (payload['matchOnly'] == true) {
      throw _supplierMatchUnsupportedProblem(
        'Native offline transport does not support read-only supplier matching yet.',
      );
    }
    final cmdId = _supplierCmdIdRe.hasMatch(idempotencyKey) ? idempotencyKey : _newSupplierCmdId();
    final ack = await host.dispatchCommand(
      CommandEnvelope(
        cmdId: cmdId,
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
}

class HttpPersonaTransport
    implements
        PersonaTransport,
        SupplierPartyApi,
        ForecastSnapshotApi,
        OwnerApprovalsApi,
        ActionResultApi,
        BankStatementsV2Api,
        BankPaymentOrderHandoffApi {
  HttpPersonaTransport(this.host, {this.supportsSupplierMatch});
  final HttpWsTransport host;

  /// Explicit capability override confirming whether the server implements
  /// read-only `matchOnly: true` on `POST /api/v1/org/parties` (`F02a`).
  /// When `null` (the default used by `main.dart`), capability starts
  /// fail-closed (`false`) and is negotiated dynamically from `ui/shell` and
  /// `ui/screens/...` responses carrying `capabilities.supplierMatch === true`.
  final bool? supportsSupplierMatch;
  bool _supplierMatchCapabilityConfirmed = false;

  /// Single source of truth for whether read-only `matchOnly` requests are
  /// permitted on this transport instance, shared by UI gating and transport
  /// enforcement.
  bool get hasConfirmedSupplierMatch =>
      supportsSupplierMatch == true ||
      (supportsSupplierMatch != false && _supplierMatchCapabilityConfirmed);

  /// Clears any negotiated `supplierMatch` capability confirmation (fail-closed).
  void resetSupplierMatchCapability() {
    _supplierMatchCapabilityConfirmed = false;
  }

  void _updateSupplierMatchCapability(
    PersonaJson payload, {
    required bool resetIfMissing,
  }) {
    if (payload.containsKey('capabilities')) {
      _supplierMatchCapabilityConfirmed = _pageConfirmsSupplierMatch(payload);
    } else if (resetIfMissing) {
      _supplierMatchCapabilityConfirmed = false;
    }
  }

  Future<PersonaJson> request(String path, {PersonaJson? body, String? key}) async {
    try {
      final reply = await host._sendJson(
        method: body == null ? 'GET' : 'POST',
        path: '/api/v1/$path',
        bodyJson: body == null ? null : _formJson(body),
        extraHeaders: {if (key != null) 'Idempotency-Key': key},
      );
      return reply.body;
    } on ProblemDetails catch (e) {
      if (e.status == 401 || e.status == 403) {
        resetSupplierMatchCapability();
      }
      rethrow;
    }
  }

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      final body = await request('ui/shell');
      _updateSupplierMatchCapability(body, resetIfMissing: true);
      return body;
    }
    if (screen == 'studio.palette') {
      return request('ui/command-palette/search', body: {'query': term});
    }
    final body = await request(
      'ui/screens/${Uri.encodeComponent(screen)}?after=${Uri.encodeQueryComponent(term)}',
    );
    _updateSupplierMatchCapability(body, resetIfMissing: false);
    return body;
  }

  @override
  Future<void> activate(String role) async {
    resetSupplierMatchCapability();
    await request(
      'personas/activate',
      body: {'targetPersona': role},
      key: 'activate-$role-${DateTime.now().microsecondsSinceEpoch}',
    );
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson d) async {
    final result = await request(
      'docs/primary/${Uri.encodeComponent(d['id'] as String)}/post',
      body: {'expectedDraftRevision': d['revision'], 'resources': d['resources']},
      key: d['idempotencyKey'] as String,
    );
    return {
      'cmdReceiptId': (result['meta'] as PersonaJson)['cmdReceiptId'],
      'aggregateId': (result['data'] as PersonaJson)['aggregateId'],
    };
  }

  @override
  Future<PersonaJson> upsertSupplierParty(PersonaJson payload, {required String idempotencyKey}) async {
    final isMatchOnly = payload['matchOnly'] == true;
    if (isMatchOnly && !hasConfirmedSupplierMatch) {
      throw _supplierMatchUnsupportedProblem(
        'Server capability for read-only supplier matching is not confirmed; POST /api/v1/org/parties was not sent.',
      );
    }
    final ({int statusCode, Map<String, Object?> body}) reply;
    try {
      reply = await host._sendJson(
        method: 'POST',
        path: '/api/v1/org/parties',
        bodyJson: _formJson(payload),
        extraHeaders: {'Idempotency-Key': idempotencyKey},
      );
    } on ProblemDetails catch (e) {
      if (e.status == 401 || e.status == 403) {
        resetSupplierMatchCapability();
      }
      rethrow;
    }
    if (isMatchOnly) {
      final rawData = reply.body['data'];
      final data = rawData is PersonaJson ? rawData : reply.body;
      if (reply.statusCode != 200 ||
          data['matches'] is! List<Object?> ||
          data['created'] != false) {
        resetSupplierMatchCapability();
        throw _supplierMatchUnsupportedProblem(
          'Unexpected response from /api/v1/org/parties for matchOnly request (status ${reply.statusCode}).',
        );
      }
    }
    return reply.body;
  }

  @override
  Future<PersonaJson> loadForecastSnapshot({
    required String asOfDay,
    required String currency,
    int horizonDays = 30,
    String? expectedSnapshotId,
  }) => request(
    'treasury/forecast'
    '?asOfDay=${Uri.encodeQueryComponent(asOfDay)}'
    '&horizonDays=$horizonDays'
    '&currency=${Uri.encodeQueryComponent(currency)}',
  );

  @override
  Future<PersonaJson> loadApprovals() => request('personas/approvals');

  @override
  Future<PersonaJson> readActionResult(
    String attemptKey, {
    String? commandKey,
  }) {
    final encodedKey = Uri.encodeComponent(attemptKey);
    final query = (commandKey != null && commandKey.isNotEmpty)
        ? '?commandKey=${Uri.encodeQueryComponent(commandKey)}'
        : '';
    return request('actions/$encodedKey/result$query');
  }

  @override
  Future<PersonaJson> listBankConnections() => request('bank/connections');

  @override
  Future<PersonaJson> getPaymentOrder(String orderId) =>
      request('bank/payment-orders/${Uri.encodeComponent(orderId)}');

  @override
  Future<PersonaJson> pushUnsignedPaymentDraft(
    String orderId, {
    required PersonaJson body,
    required String idempotencyKey,
  }) => request(
    'bank/payment-orders/${Uri.encodeComponent(orderId)}/push-unsigned',
    body: body,
    key: idempotencyKey,
  );

  @override
  Future<PersonaJson> reconcilePaymentOrderStatus(
    String orderId, {
    required PersonaJson body,
    required String idempotencyKey,
  }) => request(
    'bank/payment-orders/${Uri.encodeComponent(orderId)}/reconcile-status',
    body: body,
    key: idempotencyKey,
  );

  @override
  Future<PersonaJson> loadBddsLimits() => request('treasury/bdds-limits');

  @override
  Future<PersonaJson> bankV2Request(
    String method,
    String path, {
    PersonaJson? body,
    String? idempotencyKey,
  }) async {
    final reply = await host._sendJson(
      method: method,
      path: path,
      bodyJson: body == null ? null : _formJson(body),
      extraHeaders: {
        if (idempotencyKey != null && idempotencyKey.isNotEmpty)
          'Idempotency-Key': idempotencyKey,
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
