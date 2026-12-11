import 'dart:convert';

import 'package:aifina_client/src/extensions/af_webview_sep1865_slot.dart';
import 'package:flutter_test/flutter_test.dart';

class _RecordingTransport implements AfWebViewTransport {
  final List<String> jsCalls = <String>[];
  int aboutBlankCount = 0;

  @override
  Future<void> evaluateJs(String source) async => jsCalls.add(source);

  @override
  Future<void> loadAboutBlank() async => aboutBlankCount += 1;
}

void main() {
  test('enforces aifina-ext traversal reject, iOS 2.5.2/4.7, and Linux PARSEC fail-closed', () {
    expect(AfWebViewBridgeValidator.isValidExtensionUri('aifina-ext://ext1/index.html'), isTrue);
    expect(AfWebViewBridgeValidator.isValidExtensionUri('aifina-ext://ext1/..%2fsecret'), isFalse);
    expect(AfWebViewBridgeValidator.isValidExtensionUri('aifina-ext://ext1/../secret'), isFalse);
    expect(AfWebViewBridgeValidator.isValidExtensionUri('https://evil.example/index.html'), isFalse);

    expect(
      AfWebViewBridgeValidator.canMountSlot(
        isThirdPartyMarketplace: true,
        linuxBwrapSandboxAvailable: true,
        isIosOverride: true,
        isLinuxOverride: false,
      ),
      isFalse,
    );
    expect(
      AfWebViewBridgeValidator.canMountSlot(
        isThirdPartyMarketplace: true,
        linuxBwrapSandboxAvailable: false,
        isIosOverride: false,
        isLinuxOverride: true,
      ),
      isFalse,
    );
    expect(
      AfWebViewBridgeValidator.canMountSlot(
        isThirdPartyMarketplace: true,
        linuxBwrapSandboxAvailable: true,
        isIosOverride: false,
        isLinuxOverride: true,
      ),
      isTrue,
    );
  });

  test('enforces SEP-1865 protocol bans, focus-exit/enter, 150ms debounce, and teardown', () async {
    final transport = _RecordingTransport();
    final appliedHeights = <double>[];
    final focusDirections = <String>[];
    final controller = AfWebViewSlotController(
      expectedOrigin: 'aifina-ext://ext1',
      onResizeApplied: appliedHeights.add,
      onFocusExit: focusDirections.add,
      onCapabilityMint: (scopes, ttl) async => <String, Object?>{
        'capabilityToken': 'af_cap_native',
        'expiresAtEpochMs': 1700000060000,
      },
      onToolCall: (name, args) async => <String, Object?>{'ok': true},
      transport: transport,
    );

    // Wrong origin / sub-frame ignored
    expect(
      await controller.handleIncomingRpc(
        jsonEncode(<String, Object?>{'jsonrpc': '2.0', 'id': 1, 'method': 'ui/initialize'}),
        origin: 'https://evil.example',
        isMainFrame: true,
      ),
      isNull,
    );
    expect(
      await controller.handleIncomingRpc(
        jsonEncode(<String, Object?>{'jsonrpc': '2.0', 'id': 1, 'method': 'ui/initialize'}),
        origin: 'aifina-ext://ext1',
        isMainFrame: false,
      ),
      isNull,
    );

    // ui/message -> -32601; nested org_id -> -32602; pre-init tools/call -> -32001
    final msgErr = await controller.handleIncomingRpc(
      jsonEncode(<String, Object?>{'jsonrpc': '2.0', 'id': 2, 'method': 'ui/message'}),
      origin: 'aifina-ext://ext1',
      isMainFrame: true,
    );
    expect((msgErr?['error'] as Map<Object?, Object?>?)?['code'], -32601);

    final scopeErr = await controller.handleIncomingRpc(
      jsonEncode(<String, Object?>{
        'jsonrpc': '2.0',
        'id': 3,
        'method': 'tools/call',
        'params': <String, Object?>{'arguments': <String, Object?>{'org_id': 'spoof'}},
      }),
      origin: 'aifina-ext://ext1',
      isMainFrame: true,
    );
    expect((scopeErr?['error'] as Map<Object?, Object?>?)?['code'], -32602);

    final preInit = await controller.handleIncomingRpc(
      jsonEncode(<String, Object?>{
        'jsonrpc': '2.0',
        'id': 4,
        'method': 'tools/call',
        'params': <String, Object?>{'name': 'aifina.query', 'arguments': <String, Object?>{}},
      }),
      origin: 'aifina-ext://ext1',
      isMainFrame: true,
    );
    expect((preInit?['error'] as Map<Object?, Object?>?)?['code'], -32001);

    // focus-enter & focus-exit
    await controller.dispatchFocusEnter(fromEnd: false);
    await controller.dispatchFocusEnter(fromEnd: true);
    expect(transport.jsCalls, contains("window.__afFocusEnter?.('first');"));
    expect(transport.jsCalls, contains("window.__afFocusEnter?.('last');"));

    await controller.handleIncomingRpc(
      jsonEncode(<String, Object?>{
        'jsonrpc': '2.0',
        'method': 'aifina/notifications/focus-exit',
        'params': <String, Object?>{'direction': 'forward'},
      }),
      origin: 'aifina-ext://ext1',
      isMainFrame: true,
    );
    expect(focusDirections, <String>['forward']);

    // 150ms trailing debounce
    await controller.handleIncomingRpc(
      jsonEncode(<String, Object?>{
        'jsonrpc': '2.0',
        'method': 'ui/notifications/size-changed',
        'params': <String, Object?>{'height': 240},
      }),
      origin: 'aifina-ext://ext1',
      isMainFrame: true,
      maxHeight: 500,
    );
    await Future<void>.delayed(const Duration(milliseconds: 80));
    await controller.handleIncomingRpc(
      jsonEncode(<String, Object?>{
        'jsonrpc': '2.0',
        'method': 'ui/notifications/size-changed',
        'params': <String, Object?>{'height': 900},
      }),
      origin: 'aifina-ext://ext1',
      isMainFrame: true,
      maxHeight: 500,
    );
    await Future<void>.delayed(const Duration(milliseconds: 180));
    expect(appliedHeights, <double>[500.0]);

    // Graceful Kill-Switch teardown delivers ui/resource-teardown then about:blank
    await controller.teardownOnKillSwitch(securityRevoked: false);
    expect(transport.jsCalls.any((c) => c.contains('ui/resource-teardown')), isTrue);
    expect(transport.aboutBlankCount, 1);

    // Bridge is dead after teardown
    expect(
      await controller.handleIncomingRpc(
        jsonEncode(<String, Object?>{'jsonrpc': '2.0', 'id': 9, 'method': 'ui/initialize'}),
        origin: 'aifina-ext://ext1',
        isMainFrame: true,
      ),
      isNull,
    );

    // Immediate teardown on securityRevoked skips ui/resource-teardown
    final t2 = _RecordingTransport();
    final c2 = AfWebViewSlotController(
      expectedOrigin: 'aifina-ext://ext2',
      onResizeApplied: (_) {},
      onFocusExit: (_) {},
      onCapabilityMint: (_, _) async => <String, Object?>{},
      onToolCall: (_, _) async => null,
      transport: t2,
    );
    await c2.teardownOnKillSwitch(securityRevoked: true);
    expect(t2.jsCalls, isEmpty);
    expect(t2.aboutBlankCount, 1);

    controller.dispose();
    c2.dispose();
  });
}
