/// Desktop & Mobile WAL Lifecycle Coordinator (`window_manager ^0.7.2` nativeapi, zero `destroy`).
library;

import 'dart:async';
import 'dart:io';
import 'dart:ui';

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:window_manager/window_manager.dart';

import 'src/transport/aifina_transport.dart';

/// Coordinates deterministic WAL flush & FD release on Desktop close and Mobile backgrounding
/// (`0xdead10cc` iOS guard, Android `onPause`, macOS `Cmd+Q`, Windows safe close).
final class AifinaLifecycleCoordinator {
  AifinaLifecycleCoordinator(this._transport);

  final AifinaTransport _transport;
  static const MethodChannel _iosBgChannel =
      MethodChannel('ru.aifina.client/bg_task');

  AppLifecycleListener? _appLifecycle;
  Window? _desktopWindow;
  ListenerId? _closeListenerId;
  bool _closing = false;
  bool _allowClose = false;
  Future<void>? _shutdownOnce;
  Future<void> _storageChain = Future<void>.value();

  Future<void> _serialStorage(Future<Object?> Function() op) =>
      _storageChain = _storageChain
          .then<void>((_) async {
            await op();
          })
          .catchError((Object _) {});

  /// Attaches platform lifecycle hooks (`window_manager ^0.7.2` on Desktop + `AppLifecycleListener`).
  Future<void> attach() async {
    if (Platform.isWindows || Platform.isMacOS || Platform.isLinux) {
      try {
        final Window? current = WindowManager.instance.getCurrent();
        if (current != null) {
          _desktopWindow = current;
          _closeListenerId = current.addListener((WindowEvent event) {
            if (event is WindowCloseRequestedEvent) {
              if (_allowClose) return;
              event.request.cancel();
              unawaited(_onWindowClose(current));
            }
          });
        }
      } catch (_) {
        // Headless test runner without a native OS desktop window: fall back to AppLifecycleListener.
      }
    }

    _appLifecycle = AppLifecycleListener(
      onExitRequested: () async {
        await _gracefulDesktopShutdown();
        return AppExitResponse.exit;
      },
      onHide: () {
        if (Platform.isIOS) {
          unawaited(_suspendIosWithBgTask());
        }
      },
      onPause: () {
        if (Platform.isAndroid) {
          unawaited(_serialStorage(_transport.suspendStorage));
        }
      },
      onResume: () {
        if (Platform.isIOS || Platform.isAndroid) {
          unawaited(_serialStorage(_transport.resumeStorage));
        }
      },
    );
  }

  Future<void> _onWindowClose(Window window) async {
    if (_closing) return;
    _closing = true;
    await _gracefulDesktopShutdown();
    // Safe close flow without calling `destroy` (prevents flutter_windows.dll 0xC0000005).
    _allowClose = true;
    window.close();
  }

  Future<void> _gracefulDesktopShutdown() => _shutdownOnce ??= () async {
        try {
          await _transport.shutdownGraceful(timeoutMs: 2500);
        } catch (_) {
          // Failure recorded in Rust crash-journal; window must still close cleanly.
        }
      }();

  Future<void> _suspendIosWithBgTask() => _serialStorage(() async {
        final int? taskId = await _iosBgChannel.invokeMethod<int>(
          'beginBackgroundTask',
          'aifina_wal_suspend',
        );
        try {
          await _transport.suspendStorage();
        } finally {
          if (taskId != null) {
            await _iosBgChannel.invokeMethod<void>('endBackgroundTask', taskId);
          }
        }
        return null;
      });

  /// Detaches window and app lifecycle listeners.
  void dispose() {
    final Window? window = _desktopWindow;
    final ListenerId? listenerId = _closeListenerId;
    if (window != null && listenerId != null) {
      window.removeListener(listenerId);
    }
    _closeListenerId = null;
    _desktopWindow = null;
    _appLifecycle?.dispose();
  }
}
