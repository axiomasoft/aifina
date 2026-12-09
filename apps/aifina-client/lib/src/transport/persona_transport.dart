part of 'aifina_transport.dart';

typedef PersonaJson = Map<String, Object?>;

abstract interface class PersonaTransport {
  Future<PersonaJson> load(String screen, [String term = '']);
  Future<void> activate(String role);
  Future<PersonaJson> postDraft(PersonaJson draft);
}

class NativePersonaTransport implements PersonaTransport {
  NativePersonaTransport(this.host);
  final FrbNativeTransport host;
  String activeRole = 'owner';
  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    final page = await host._invoker.fetchUiSchemaV2(term.isEmpty ? screen : '$screen?$term');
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
}

class HttpPersonaTransport implements PersonaTransport {
  HttpPersonaTransport(this.host);
  final HttpWsTransport host;
  Future<PersonaJson> request(String path, {PersonaJson? body, String? key}) async {
    final reply = await host._sendJson(
      method: body == null ? 'GET' : 'POST',
      path: '/api/v1/$path',
      bodyJson: body == null ? null : _formJson(body),
      extraHeaders: {if (key != null) 'Idempotency-Key': key},
    );
    host._throwIfError(reply.statusCode, reply.body);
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
}
