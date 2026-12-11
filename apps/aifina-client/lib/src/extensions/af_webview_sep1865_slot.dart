import 'dart:async';
import 'dart:convert';
import 'dart:io' show Platform;

import 'package:telosnex_inappwebview/telosnex_inappwebview.dart';

const Duration kResizeDebounce = Duration(milliseconds: 150);
const Duration kTeardownBudget = Duration(milliseconds: 200);
const Set<String> kForbiddenBoundaryKeys = <String>{
  'org_id',
  'orgId',
  'tenant_id',
  'tenantId',
};

/// Focus Sentinel injected at document start to guarantee Zero Tab-Traps.
const String kFocusSentinelUserScript = r'''
(() => {
  const SEL = 'a[href],button:not(:disabled),input:not(:disabled):not([type="hidden"]),select:not(:disabled),textarea:not(:disabled),[tabindex]:not([tabindex="-1"])';
  const visible = () => Array.from(document.querySelectorAll(SEL)).filter((el) => {
    const s = getComputedStyle(el);
    return s.display !== 'none' && s.visibility !== 'hidden' && el.getClientRects().length > 0;
  });
  const send = (msg) => window.flutter_inappwebview?.callHandler('afAppBridge', JSON.stringify(msg));
  window.addEventListener('keydown', (e) => {
    if (e.key !== 'Tab' || e.altKey || e.ctrlKey || e.metaKey) return;
    const list = visible();
    if (list.length === 0) {
      e.preventDefault();
      send({ jsonrpc: '2.0', method: 'aifina/notifications/focus-exit', params: { direction: e.shiftKey ? 'backward' : 'forward' } });
      return;
    }
    const first = list[0], last = list[list.length - 1], active = document.activeElement;
    if (!e.shiftKey && active === last) {
      e.preventDefault(); active?.blur?.();
      send({ jsonrpc: '2.0', method: 'aifina/notifications/focus-exit', params: { direction: 'forward' } });
    } else if (e.shiftKey && (active === first || active === document.body || active === document.documentElement)) {
      e.preventDefault(); active?.blur?.();
      send({ jsonrpc: '2.0', method: 'aifina/notifications/focus-exit', params: { direction: 'backward' } });
    }
  }, true);
  window.__afFocusEnter = (target) => {
    const list = visible();
    const el = target === 'last' ? list[list.length - 1] : list[0];
    (el || document.body)?.focus();
  };
  window.__afBridgeDeliver = (msg) => window.dispatchEvent(new MessageEvent('message', { data: msg }));
})();
''';

class AfWebViewBridgeValidator {
  static final RegExp _scopeRe = RegExp(r'^[a-z]+:[a-z_]+:(read|write_draft)$');
  static final RegExp _idemRe = RegExp(r'^[\x21-\x7E]{16,128}$');

  static bool hasForbiddenTenantKey(Object? node, {int depth = 0}) {
    if (depth > 32) return true;
    if (node is Map<Object?, Object?>) {
      for (final entry in node.entries) {
        if (kForbiddenBoundaryKeys.contains(entry.key.toString())) return true;
        if (hasForbiddenTenantKey(entry.value, depth: depth + 1)) return true;
      }
    } else if (node is List<Object?>) {
      return node.any((item) => hasForbiddenTenantKey(item, depth: depth + 1));
    }
    return false;
  }

  /// Validates an `aifina-ext://` URI rejecting any raw or percent-encoded path traversal.
  static bool isValidExtensionUri(String rawUri) {
    final lower = rawUri.toLowerCase();
    if (lower.contains('..') ||
        lower.contains('%2e') ||
        lower.contains('%2f') ||
        lower.contains('%5c') ||
        lower.contains('\\')) {
      return false;
    }
    final uri = Uri.tryParse(rawUri);
    if (uri == null || uri.scheme != 'aifina-ext' || uri.host.isEmpty) {
      return false;
    }
    return !uri.pathSegments.any((seg) => seg == '..' || seg == '.');
  }

  static bool isValidCapabilityScope(String scope) => _scopeRe.hasMatch(scope);

  static bool isValidIdempotencyKey(String key) => _idemRe.hasMatch(key);

  /// Platform admission gate:
  /// - iOS App Store (Apple 2.5.2 / 4.7): third-party marketplace slots disabled (`false`).
  /// - Linux Astra PARSEC without trusted `bwrap`: fail-closed (`false`).
  static bool canMountSlot({
    required bool isThirdPartyMarketplace,
    required bool linuxBwrapSandboxAvailable,
    bool? isIosOverride,
    bool? isLinuxOverride,
  }) {
    final isIos = isIosOverride ?? Platform.isIOS;
    final isLinux = isLinuxOverride ?? Platform.isLinux;
    if (isIos && isThirdPartyMarketplace) return false;
    if (isLinux && !linuxBwrapSandboxAvailable) return false;
    return true;
  }
}

/// Thin transport interface decoupled from platform WebView handles for deterministic tests.
abstract class AfWebViewTransport {
  Future<void> evaluateJs(String source);
  Future<void> loadAboutBlank();
}

class TelosnexWebViewTransport implements AfWebViewTransport {
  TelosnexWebViewTransport(this._controller);
  final InAppWebViewController _controller;

  @override
  Future<void> evaluateJs(String source) async {
    await _controller.evaluateJavascript(source: source);
  }

  @override
  Future<void> loadAboutBlank() async {
    await _controller.loadUrl(urlRequest: URLRequest(url: WebUri('about:blank')));
  }
}

class AfWebViewSlotController {
  AfWebViewSlotController({
    required this.expectedOrigin,
    required this.onResizeApplied,
    required this.onFocusExit,
    required this.onCapabilityMint,
    required this.onToolCall,
    AfWebViewTransport? transport,
  }) : _transport = transport;

  final String expectedOrigin;
  final void Function(double clampedHeight) onResizeApplied;
  final void Function(String direction) onFocusExit;
  final Future<Map<String, Object?>> Function(List<String> scopes, int ttlSeconds) onCapabilityMint;
  final Future<Object?> Function(String name, Map<String, Object?> arguments) onToolCall;

  Timer? _resizeDebounce;
  bool _initialized = false;
  bool _killed = false;
  AfWebViewTransport? _transport;

  void attachController(InAppWebViewController controller) {
    _transport = TelosnexWebViewTransport(controller);
  }

  Future<void> dispatchFocusEnter({bool fromEnd = false}) async {
    if (_killed) return;
    final target = fromEnd ? 'last' : 'first';
    await _transport?.evaluateJs("window.__afFocusEnter?.('$target');");
  }

  Future<Map<String, Object?>?> handleIncomingRpc(
    String rawJson, {
    required String origin,
    required bool isMainFrame,
    double maxHeight = 640,
  }) async {
    if (_killed || !isMainFrame || origin != expectedOrigin) return null;
    final Object? decoded;
    try {
      decoded = jsonDecode(rawJson);
    } on FormatException {
      return null;
    }
    if (decoded is! Map<Object?, Object?> || decoded['jsonrpc'] != '2.0') return null;
    final method = decoded['method'];
    if (method is! String) return null;
    final id = decoded['id'];
    if (id != null && id is! String && id is! int) return null;
    final rawParams = decoded['params'];
    final params = rawParams is Map<Object?, Object?>
        ? rawParams.map((k, v) => MapEntry(k.toString(), v))
        : const <String, Object?>{};

    if (method == 'ui/message') {
      return id == null ? null : _rpcErr(id, -32601, 'Method ui/message is forbidden');
    }
    if (AfWebViewBridgeValidator.hasForbiddenTenantKey(params)) {
      return id == null ? null : _rpcErr(id, -32602, 'Forbidden org_id/tenant_id in params');
    }

    switch (method) {
      case 'ui/initialize':
        if (id == null) return null;
        return <String, Object?>{
          'jsonrpc': '2.0',
          'id': id,
          'result': <String, Object?>{
            'protocolVersion': '2026-01-26',
            'hostInfo': <String, Object?>{'name': 'aifina-client', 'version': '2.0.0'},
            'hostCapabilities': <String, Object?>{
              'openLinks': <String, Object?>{},
              'serverTools': <String, Object?>{'listChanged': false},
              'sandbox': <String, Object?>{'cspEnforced': true},
            },
          },
        };
      case 'ui/notifications/initialized':
        if (id == null) _initialized = true;
        return null;
      case 'ui/notifications/size-changed':
        if (id != null) return null;
        final rawH = params['height'];
        final h = rawH is num ? rawH.toDouble() : null;
        if (h != null && h >= 64) {
          _resizeDebounce?.cancel();
          _resizeDebounce = Timer(kResizeDebounce, () {
            onResizeApplied(h > maxHeight ? maxHeight : h);
          });
        }
        return null;
      case 'aifina/notifications/focus-exit':
        if (id != null) return null;
        final dir = params['direction'];
        if (dir == 'forward' || dir == 'backward') onFocusExit(dir as String);
        return null;
      case 'tools/call':
        if (id == null) return null;
        if (!_initialized) return _rpcErr(id, -32001, 'Bridge not initialized');
        final name = params['name'];
        final rawArgs = params['arguments'];
        if (name != 'aifina.query' && name != 'aifina.command') {
          return _rpcErr(id, -32602, 'Tool not allowed: $name');
        }
        if (rawArgs is! Map<Object?, Object?> ||
            AfWebViewBridgeValidator.hasForbiddenTenantKey(rawArgs)) {
          return _rpcErr(id, -32602, 'Invalid or forbidden tool arguments');
        }
        final args = rawArgs.map((k, v) => MapEntry(k.toString(), v));
        final idem = args['idempotencyKey'];
        if (name == 'aifina.command' &&
            (idem is! String || !AfWebViewBridgeValidator.isValidIdempotencyKey(idem))) {
          return _rpcErr(id, -32602, 'aifina.command requires idempotencyKey');
        }
        try {
          final result = await onToolCall(name as String, args);
          return _killed ? null : <String, Object?>{'jsonrpc': '2.0', 'id': id, 'result': result};
        } on Object catch (e) {
          return _killed ? null : _rpcErr(id, -32003, 'Tool call denied: $e');
        }
      case 'aifina/capability/mint':
        if (id == null) return null;
        if (!_initialized) return _rpcErr(id, -32001, 'Bridge not initialized');
        final rawScopes = params['scopes'];
        final ttl = params['ttlSeconds'];
        final scopes = rawScopes is List<Object?>
            ? rawScopes.whereType<String>().toList()
            : const <String>[];
        if (rawScopes is! List<Object?> ||
            scopes.length != rawScopes.length ||
            scopes.isEmpty ||
            scopes.length > 8 ||
            !scopes.every(AfWebViewBridgeValidator.isValidCapabilityScope) ||
            ttl is! int ||
            ttl < 15 ||
            ttl > 300) {
          return _rpcErr(id, -32602, 'Invalid capability scopes or ttlSeconds');
        }
        final minted = await onCapabilityMint(scopes, ttl);
        return _killed ? null : <String, Object?>{'jsonrpc': '2.0', 'id': id, 'result': minted};
      default:
        return id == null ? null : _rpcErr(id, -32601, 'Unknown method: $method');
    }
  }

  /// Barrier 4 Kill-Switch teardown: immediate `about:blank` when `securityRevoked`,
  /// otherwise `ui/resource-teardown` + 200ms budget then `about:blank`.
  Future<void> teardownOnKillSwitch({required bool securityRevoked}) async {
    _killed = true;
    _initialized = false;
    _resizeDebounce?.cancel();
    if (!securityRevoked) {
      final msg = jsonEncode(<String, Object?>{
        'jsonrpc': '2.0',
        'id': 'teardown-${DateTime.now().millisecondsSinceEpoch}',
        'method': 'ui/resource-teardown',
        'params': <String, Object?>{'reason': 'PARKED_BY_KILL_SWITCH'},
      });
      await _transport?.evaluateJs('window.__afBridgeDeliver?.($msg);');
      await Future<void>.delayed(kTeardownBudget);
    }
    await _transport?.loadAboutBlank();
  }

  void dispose() => _resizeDebounce?.cancel();

  Map<String, Object?> _rpcErr(Object id, int code, String message) => <String, Object?>{
    'jsonrpc': '2.0',
    'id': id,
    'error': <String, Object?>{'code': code, 'message': message},
  };
}
