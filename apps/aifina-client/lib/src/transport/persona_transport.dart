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
        SeatLeaseProvider,
        SeatBoundDraftPoster {
  HttpPersonaTransport(this.host);
  final HttpWsTransport host;
  @override
  late final SeatLeaseApi seats = HttpSeatLeaseApi(host);
  Future<PersonaJson> request(String path, {PersonaJson? body, String? key}) async {
    final reply = await host._sendJson(
      method: body == null ? 'GET' : 'POST',
      path: '/api/v1/$path',
      bodyJson: body == null ? null : _formJson(body),
      extraHeaders: {if (key != null) 'Idempotency-Key': key},
    );
    return reply.body;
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
  Future<PersonaJson> postDraft(PersonaJson d) => postDraftWithSeat(d);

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
  }) => request(
    'treasury/forecast'
    '?asOfDay=${Uri.encodeQueryComponent(asOfDay)}'
    '&horizonDays=$horizonDays'
    '&currency=${Uri.encodeQueryComponent(currency)}',
  );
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
