/// Thin server-driven Active Persona shell controller for Flutter Native Desktop/Mobile
/// (`0%` business logic, `0%` local authz evaluation; consumes server `PersonaDescriptor`).
library;

import 'package:aifina_contracts/aifina_contracts.dart' show ProblemDetails;
import 'package:flutter/foundation.dart';

/// UI density profile driven strictly by the server persona descriptor (`44px` vs `28px`).
enum AfUiDensity {
  comfortable(44),
  compact(28);

  const AfUiDensity(this.rowHeightPx);

  /// Target row/control height in logical pixels (`44` for Owner/CFO/Director, `28` for Accountant/Operator).
  final int rowHeightPx;

  static AfUiDensity parse(String? raw, int? fallbackPx) {
    if (raw == 'compact' || fallbackPx == 28) {
      return AfUiDensity.compact;
    }
    return AfUiDensity.comfortable;
  }
}

/// Read-only projection of a server-issued `PersonaDescriptor` (`POST /api/v1/personas/activate`).
@immutable
class AfPersonaDescriptor {
  const AfPersonaDescriptor({
    required this.personaId,
    required this.displayTitle,
    required this.density,
    required this.rowHeightPx,
    required this.navRailLimit,
    required this.navSections,
    required this.keyboardFirst,
    required this.hideGlDebitCredit,
    required this.readSensitive,
    required this.catalogMerkleRoot,
  });

  factory AfPersonaDescriptor.fromServerJson(
    Map<String, Object?> json, {
    String? catalogMerkleRoot,
  }) {
    final rawDensity = json['density'] as String?;
    final rawHeight = (json['rowHeightPx'] as num?)?.toInt();
    final density = AfUiDensity.parse(rawDensity, rawHeight);
    final rawSections = json['navSections'];
    final sections = rawSections is List<Object?>
        ? rawSections.whereType<String>().toList(growable: false)
        : const <String>[];
    return AfPersonaDescriptor(
      personaId: (json['personaId'] as String?) ?? '',
      displayTitle: (json['displayTitle'] as String?) ?? '',
      density: density,
      rowHeightPx: rawHeight ?? density.rowHeightPx,
      navRailLimit: (json['navRailLimit'] as num?)?.toInt() ?? 5,
      navSections: sections,
      keyboardFirst: json['keyboardFirst'] == true,
      hideGlDebitCredit: json['hideGlDebitCredit'] == true,
      readSensitive: json['readSensitive'] == true,
      catalogMerkleRoot: catalogMerkleRoot ?? (json['catalogMerkleRoot'] as String? ?? ''),
    );
  }

  final String personaId;
  final String displayTitle;
  final AfUiDensity density;
  final int rowHeightPx;
  final int navRailLimit;
  final List<String> navSections;
  final bool keyboardFirst;
  final bool hideGlDebitCredit;
  final bool readSensitive;
  final String catalogMerkleRoot;
}

/// Callback fetching updated server descriptor on persona switch (`POST /api/v1/personas/activate`).
typedef PersonaActivateInvoker = Future<Map<String, Object?>> Function(String targetPersona);

/// Lightweight `ChangeNotifier` updating UI shell density, nav rail, and Merkle root cleanly in
/// under 20 ms without performing any local authorization decision.
final class AfPersonaSwitcherController extends ChangeNotifier {
  AfPersonaSwitcherController({
    required AfPersonaDescriptor initialDescriptor,
    List<AfPersonaDescriptor> availablePersonas = const <AfPersonaDescriptor>[],
  })  : _active = initialDescriptor,
        _available = List<AfPersonaDescriptor>.unmodifiable(availablePersonas);

  AfPersonaDescriptor _active;
  List<AfPersonaDescriptor> _available;
  bool _switching = false;
  bool _disposed = false;
  String? _lastErrorCode;

  /// Currently active server-verified persona descriptor.
  AfPersonaDescriptor get activeDescriptor => _active;

  /// Personas allowed by the server for the current user (`GET /api/v1/personas/available`).
  List<AfPersonaDescriptor> get availablePersonas => _available;

  /// Whether a server switch request is currently in flight.
  bool get isSwitching => _switching;

  /// Latest server `ProblemDetails.code` if switching failed.
  String? get lastErrorCode => _lastErrorCode;

  /// Current row height (`44` vs `28` px) for `AxDataGrid` & form rows.
  int get rowHeightPx => _active.rowHeightPx;

  /// Current density preset.
  AfUiDensity get density => _active.density;

  /// Current top-level navigation rail sections capped at `navRailLimit`.
  List<String> get visibleNavSections {
    if (_active.navSections.length <= _active.navRailLimit) {
      return _active.navSections;
    }
    return _active.navSections.sublist(0, _active.navRailLimit);
  }

  /// Applies an updated list of server-allowed persona descriptors.
  void setAvailableFromServer(List<Map<String, Object?>> rawList) {
    if (_disposed) return;
    _available = List<AfPersonaDescriptor>.unmodifiable(
      rawList.map((m) => AfPersonaDescriptor.fromServerJson(m)),
    );
    notifyListeners();
  }

  /// Requests server-side persona activation and synchronously updates the local shell descriptor
  /// from the verified `CommandReceipt` / `SuccessEnvelope.data`.
  Future<AfPersonaDescriptor> switchPersona(
    String targetPersona,
    PersonaActivateInvoker activateOnServer,
  ) async {
    if (_disposed) throw StateError('Persona controller is disposed');
    if (_switching) throw StateError('Persona activation in progress');
    _switching = true;
    _lastErrorCode = null;
    notifyListeners();
    try {
      final response = await activateOnServer(targetPersona);
      final rawDesc = response['descriptor'];
      final merkle = response['catalogMerkleRoot'] as String?;
      final next = rawDesc is Map<String, Object?>
          ? AfPersonaDescriptor.fromServerJson(rawDesc, catalogMerkleRoot: merkle)
          : AfPersonaDescriptor.fromServerJson(response, catalogMerkleRoot: merkle);
      if (!_disposed) _active = next;
      return next;
    } catch (err) {
      if (!_disposed) {
        _lastErrorCode = err is ProblemDetails ? err.code : 'aifina.client.activation_failed';
      }
      rethrow;
    } finally {
      _switching = false;
      if (!_disposed) notifyListeners();
    }
  }

  @override
  void dispose() {
    _disposed = true;
    super.dispose();
  }
}
