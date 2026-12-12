import 'dart:io';

import 'package:aifina_client/src/webview/af_webview_slot.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:telosnex_inappwebview/telosnex_inappwebview.dart';

import '../integration_test/webview_confinement_test.dart' as confinement;

void main() {
  if (Platform.isLinux && !File('/.flatpak-info').existsSync())
    confinement.main();

  test(
    'native bridge binds the main document and rejects scope substitution',
    () {
      final document = Uri.parse('aifina-ext://widget/main');
      final message = <String, Object?>{
        'jsonrpc': '2.0',
        'method': 'ui/initialize',
        'id': '1',
        'nonce': 'ok',
      };
      final call = JavaScriptHandlerFunctionData(
        isMainFrame: true,
        origin: WebUri('aifina-ext://widget'),
        requestUrl: WebUri('aifina-ext://widget/main#ok'),
        args: [message],
      );
      final exits = <bool>[];
      Map<String, Object?>? send() =>
          slotReply(document, 'ok', call, exits.add);
      expect(send(), {
        'id': '1',
        'jsonrpc': '2.0',
        'nonce': 'ok',
        'result': {'protocolVersion': '2026-01-26'},
      });
      expect(slotReply(document, 'wrong', call, exits.add), isNull);
      call.isMainFrame = false;
      expect(send(), isNull);
      call.isMainFrame = true;
      for (final origin in [
        'https://widget',
        'aifina-ext://other',
        'aifina-ext://widget:123',
      ]) {
        call.origin = WebUri(origin);
        expect(send(), isNull);
      }
      call.origin = WebUri('aifina-ext://widget');
      call.requestUrl = WebUri('aifina-ext://widget/other');
      expect(send(), isNull);
      call.requestUrl = WebUri('aifina-ext://widget/main#stale');
      expect(send(), isNull);
      call.requestUrl = WebUri('aifina-ext://widget/main');
      message['jsonrpc'] = '1.0';
      expect(send(), isNull);
      message['jsonrpc'] = '2.0';
      message['method'] = 'unknown';
      for (final key in ['org_id', 'orgId', 'tenant_id', 'tenantId']) {
        message['params'] = {
          'arguments': [
            {key: 'spoof'},
          ],
        };
        expect(send()?['error'], {
          'code': -32602,
          'message': 'Scope is host-owned',
        });
      }
      message.remove('params');
      expect(send()?['error'], {
        'code': -32601,
        'message': 'Method unavailable',
      });
      message['method'] = 'aifina/notifications/focus-exit';
      for (final direction in ['forward', 'invalid', 'backward']) {
        message['params'] = {'direction': direction};
        expect(send(), isNull);
      }
      expect(exits, [false, true]);
    },
  );
}
