import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:telosnex_inappwebview/telosnex_inappwebview.dart';

import '../extensions/af_webview_sep1865_slot.dart'
    show AfWebViewBridgeValidator;

/// Only the mounted extension's main document may use this per-view bridge.
Map<String, Object?>? slotReply(
  Uri document,
  String nonce,
  JavaScriptHandlerFunctionData call,
  void Function(bool backwards) exitFocus,
) {
  if (document.scheme != 'aifina-ext' ||
      document.host.isEmpty ||
      document.hasPort ||
      nonce.isEmpty ||
      !call.isMainFrame ||
      call.requestUrl.removeFragment() != document ||
      (call.requestUrl.hasFragment && call.requestUrl.fragment != nonce) ||
      call.origin.scheme != document.scheme ||
      call.origin.host != document.host ||
      call.origin.hasPort ||
      call.origin.userInfo.isNotEmpty ||
      call.origin.hasQuery ||
      call.origin.hasFragment ||
      (call.origin.path.isNotEmpty && call.origin.path != '/') ||
      call.args.length != 1)
    return null;
  final msg = call.args.single;
  if (msg is! Map || msg['nonce'] != nonce || msg['jsonrpc'] != '2.0')
    return null;
  final id = msg['id'];
  if (id != null && id is! String && id is! int) return null;
  final reply = <String, Object?>{
    'jsonrpc': '2.0',
    'id': msg['id'],
    'nonce': nonce,
  };
  if (AfWebViewBridgeValidator.hasForbiddenTenantKey(msg)) {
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
  bool _served = false;
  bool _initialized = false;
  bool _failed = false;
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
    _initialized = false;
    _served = false;
    _focus.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final resource = Uri.tryParse(widget.resource);
    if (_failed ||
        !RegExp(r'^ext_[0-7][0-9A-HJKMNP-TV-Z]{25}$')
            .hasMatch(widget.extension) ||
        resource == null ||
        !RegExp(r'^(ui|axioma-ext|aifina-ext)://[a-z0-9._/-]+$')
            .hasMatch(widget.resource) ||
        widget.resource
            .split('/')
            .skip(2)
            .any((s) => s.isEmpty || s == '..' || s == '.') ||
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
            cacheEnabled: false,
            domStorageEnabled: false,
            allowFileAccessFromFileURLs: false,
            supportMultipleWindows: true,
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
          onCreateWindow: (_, _) async => false,
          shouldOverrideUrlLoading: (_, action) async =>
              mounted &&
                  !_served &&
                  action.isForMainFrame &&
                  action.request.url?.uriValue ==
                      document.replace(fragment: nonce)
              ? NavigationActionPolicy.ALLOW
              : NavigationActionPolicy.CANCEL,
          onLoadResourceWithCustomScheme: (_, request) async {
            if (!mounted || _served || request.url.removeFragment() != document)
              return null;
            _served = true;
            final String source;
            try {
              source = await rootBundle.loadString(
                'assets/extensions/${widget.extension}/$path',
              );
            } on FlutterError {
              if (mounted) setState(() => _failed = true);
              return null;
            }
            if (!mounted) return null;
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
            callback: (JavaScriptHandlerFunctionData call) {
              if (!mounted || !_served || _failed) return null;
              final reply = slotReply(document, nonce, call, (backwards) {
                if (!_initialized) return;
                if (backwards) {
                  _focus.previousFocus();
                } else {
                  _focus.nextFocus();
                }
              });
              if (reply?.containsKey('result') ?? false) {
                if (_initialized || reply?['id'] == null) return null;
                _initialized = true;
              }
              return reply;
            },
          ),
        ),
      ),
    );
  }
}
