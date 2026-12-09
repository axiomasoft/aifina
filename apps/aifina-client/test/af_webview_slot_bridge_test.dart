import 'package:aifina_client/src/webview/af_webview_slot.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:telosnex_inappwebview/telosnex_inappwebview.dart';

void main() {
  test(
    'native bridge binds the main document and rejects scope substitution',
    () {
      final document = Uri.parse('aifina-ext://widget/main');
      final call = JavaScriptHandlerFunctionData(
        isMainFrame: true,
        origin: WebUri('aifina-ext://widget'),
        requestUrl: WebUri(document.toString()),
        args: [
          <String, Object?>{
            'jsonrpc': '2.0',
            'method': 'ui/initialize',
            'id': '1',
            'nonce': 'ok',
          },
        ],
      );
      expect(slotReply(document, 'wrong', call, (_) {}), isNull);
      call.isMainFrame = false;
      expect(slotReply(document, 'ok', call, (_) {}), isNull);
      call.isMainFrame = true;
      expect(slotReply(document, 'ok', call, (_) {})?['result'], {
        'protocolVersion': '2026-01-26',
      });
      (call.args.first as Map<String, Object?>)['params'] = {
        'arguments': {'tenant_id': 'spoof'},
      };
      expect(
        (slotReply(document, 'ok', call, (_) {})?['error'] as Map)['code'],
        -32602,
      );
    },
  );
}
