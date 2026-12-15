part of '../transport/aifina_transport.dart';

extension ChatTransport on PersonaTransport {
  Future<PersonaJson> chatRpc(String id, String method, PersonaJson params, {String? proof}) async {
    final api = this;
    final rpc = <String, Object?>{
      'jsonrpc': '2.0',
      'id': id,
      'method': method,
      'params': {...params, if (proof != null && api is HttpPersonaTransport) 'proofToken': proof},
      if (proof != null && api is NativePersonaTransport) 'nativeApproval': jsonDecode(proof),
    };
    final PersonaJson response;
    if (api is NativePersonaTransport) {
      response = await api.host.confirmation(rpc);
    } else if (api is HttpPersonaTransport) {
      response = (await api.host._sendJson(
        method: 'POST',
        path: '/api/v1/ai/mcp',
        extraHeaders: {
          'MCP-Protocol-Version': '2026-07-28',
          'MCP-Method': method,
          'MCP-Name': params['name'] as String? ?? '-',
        },
        bodyJson: _formJson(rpc),
      )).body;
    } else {
      throw StateError('MCP unavailable');
    }
    if (response['status'] is int) throw ProblemDetails.fromJson(response);
    if (response['jsonrpc'] != '2.0' || response['id'] != id) throw const FormatException('correlation');
    return response['result'] as PersonaJson;
  }

  Future<void> cancelRun(String id) async {
    final api = this;
    if (api is HttpPersonaTransport) {
      await api.request('ai/runs/${Uri.encodeComponent(id)}/cancel', body: {});
    } else {
      await chatRpc('cancel', 'cancel_ai_run', {'id': id});
    }
  }

  Future<PersonaJson> chatAck(PersonaJson ack) => switch (this) {
    HttpPersonaTransport api => api.host.formRequest(true, ack),
    NativePersonaTransport api => api.host.formRequest(true, ack),
    _ => throw StateError('Form transport unavailable'),
  };

  // A separate client carries neither the application bearer nor conversation data.
  Future<String> cloudHelp(HttpClient client) async {
    final api = this;
    final origin = Platform.environment['AIFINA_KNOWLEDGE_ORIGIN'];
    final endpoint = origin != null
        ? HttpWsTransport._requireSecureBase(Uri.parse(origin)).resolve('/mcp/v1')
        : api is HttpPersonaTransport
        ? api.host._baseUri.resolve('/knowledge/mcp/v1')
        : throw StateError('Knowledge offline');
    final day = DateTime.now().toUtc().toIso8601String().substring(0, 10);
    final request = await client.postUrl(endpoint);
    request.followRedirects = false;
    request.headers.contentType = ContentType.json;
    request.add(
      utf8.encode(
        _formJson({
          'jsonrpc': '2.0',
          'id': 'search',
          'method': 'tools/call',
          'params': {
            'name': 'knowledge.search',
            'arguments': {'as_of': day, 'known_at': day, 'query': 'учёт'},
          },
        }),
      ),
    );
    final reply = await request.close();
    if (reply.statusCode != 200) throw const FormatException('knowledge');
    final response = jsonDecode(await utf8.decodeStream(reply)) as PersonaJson;
    if (response['id'] != 'search' || response['jsonrpc'] != '2.0') throw const FormatException('knowledge');
    final rows = ((response['result'] as PersonaJson)['content'] as List<Object?>).cast<PersonaJson>();
    return rows.isEmpty ? 'По этой теме ничего не найдено' : rows.map((r) => r['text'] as String).join('\n');
  }
}
