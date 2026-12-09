import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:telosnex_inappwebview/telosnex_inappwebview.dart';

bool _hasScope(Object? v) => switch (v) {
  Map() => v.entries.any(
    (e) =>
        const {'org_id', 'tenant_id', 'orgId', 'tenantId'}.contains(e.key) ||
        _hasScope(e.value),
  ),
  List() => v.any(_hasScope),
  _ => false,
};

/// Only the mounted extension's main document may use this per-view bridge.
Map<String, Object?>? slotReply(
  Uri document,
  String nonce,
  JavaScriptHandlerFunctionData call,
  void Function(bool backwards) exitFocus,
) {
  if (!call.isMainFrame ||
      call.requestUrl.removeFragment() != document ||
      call.origin.scheme != document.scheme ||
      call.origin.host != document.host ||
      call.args.length != 1)
    return null;
  final msg = call.args.single;
  if (msg is! Map || msg['nonce'] != nonce || msg['jsonrpc'] != '2.0')
    return null;
  final reply = <String, Object?>{
    'jsonrpc': '2.0',
    'id': msg['id'],
    'nonce': nonce,
  };
  if (_hasScope(msg)) {
    reply['error'] = {'code': -32602, 'message': 'Scope is host-owned'};
  } else if (msg['method'] == 'ui/initialize') {
    reply['result'] = {'protocolVersion': '2026-01-26'};
  } else if (msg['method'] == 'aifina/notifications/focus-exit' &&
      msg['params'] is Map) {
    final direction = (msg['params'] as Map)['direction'];
    if (direction == 'forward' || direction == 'backward')
      exitFocus(direction == 'backward');
    return null;
  } else {
    reply['error'] = {'code': -32601, 'message': 'Method unavailable'};
  }
  return reply;
}

class AfWebViewSlot extends StatefulWidget {
  const AfWebViewSlot({
    super.key,
    required this.extension,
    required this.resource,
    required this.height,
  });
  final String extension, resource;
  final int height;
  @override
  State<AfWebViewSlot> createState() => _SlotState();
}

class _SlotState extends State<AfWebViewSlot> {
  late final nonce = base64UrlEncode(
    List.generate(24, (_) => _random.nextInt(256)),
  );
  final _random = Random.secure();
  final _focus = FocusNode();
  static final _windowsEnvironment = WebViewEnvironment.create(
    settings: WebViewEnvironmentSettings(
      customSchemeRegistrations: [
        CustomSchemeRegistration(
          scheme: 'aifina-ext',
          hasAuthorityComponent: true,
        ),
      ],
    ),
  );
  @override
  void dispose() {
    _focus.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final resource = Uri.tryParse(widget.resource);
    if (!RegExp(r'^ext_[0-7][0-9A-HJKMNP-TV-Z]{25}$')
            .hasMatch(widget.extension) ||
        resource == null ||
        !RegExp(r'^(ui|aifina-ext)://[a-z0-9._/-]+$')
            .hasMatch(widget.resource) ||
        resource.pathSegments.any((s) => s == '..' || s == '.') ||
        // Admit the bundled WPE backend only in a bubblewrap-confined Flatpak.
        (Platform.isLinux &&
            (!File('/.flatpak-info').existsSync() ||
                FileSystemEntity.typeSync('/proc/parsec') !=
                    FileSystemEntityType.notFound ||
                Platform.environment.containsKey(
                  'WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS',
                ))))
      return const Text('Extension unavailable');
    final path = [resource.host, ...resource.pathSegments].join('/');
    final document = Uri(
      scheme: 'aifina-ext',
      host: widget.extension.toLowerCase(),
      path: '/$path',
    );
    if (Platform.isWindows) {
      return FutureBuilder<WebViewEnvironment>(
        future: _windowsEnvironment,
        builder: (_, state) => state.hasData
            ? _view(document, path, state.data)
            : const Text('Extension unavailable'),
      );
    }
    return _view(document, path, null);
  }

  Widget _view(Uri document, String path, WebViewEnvironment? environment) {
    return Focus(
      focusNode: _focus,
      child: SizedBox(
        height: widget.height.clamp(120, 2400).toDouble(),
        child: InAppWebView(
          webViewEnvironment: environment,
          initialUrlRequest: URLRequest(
            url: WebUri(document.replace(fragment: nonce).toString()),
          ),
          initialSettings: InAppWebViewSettings(
            incognito: true,
            allowFileAccess: false,
            allowContentAccess: false,
            allowUniversalAccessFromFileURLs: false,
            blockNetworkLoads: true,
            javaScriptCanOpenWindowsAutomatically: false,
            javaScriptHandlersForMainFrameOnly: true,
            javaScriptBridgeForMainFrameOnly: true,
            useShouldOverrideUrlLoading: true,
            resourceCustomSchemes: ['aifina-ext'],
          ),
          shouldOverrideUrlLoading: (_, action) async =>
              action.isForMainFrame &&
                  action.request.url?.removeFragment() == document
              ? NavigationActionPolicy.ALLOW
              : NavigationActionPolicy.CANCEL,
          onLoadResourceWithCustomScheme: (_, request) async {
            if (request.url.removeFragment() != document) return null;
            final source = await rootBundle.loadString(
              'assets/extensions/${widget.extension}/$path',
            );
            const policy =
                "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'none'; form-action 'none'; base-uri 'none'\">";
            return CustomSchemeResponse(
              data: Uint8List.fromList(utf8.encode(policy + source)),
              contentType: 'text/html',
              contentEncoding: 'utf-8',
            );
          },
          onWebViewCreated: (controller) => controller.addJavaScriptHandler(
            handlerName: 'afAppBridge',
            callback: (JavaScriptHandlerFunctionData call) =>
                slotReply(document, nonce, call, (backwards) {
                  _focus.requestFocus();
                  if (backwards) {
                    _focus.previousFocus();
                  } else {
                    _focus.nextFocus();
                  }
                }),
          ),
        ),
      ),
    );
  }
}
