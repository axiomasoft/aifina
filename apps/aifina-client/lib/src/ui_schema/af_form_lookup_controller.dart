import 'package:flutter/foundation.dart';

/// Option returned by an authorized host lookup provider for `ref` fields.
final class FormLookupOption {
  const FormLookupOption({
    required this.value,
    required this.label,
    this.basisValue,
  });

  final String value;
  final String label;
  final String? basisValue;
}

/// Request issued to the host lookup provider with explicit correlation metadata.
final class FormLookupRequest {
  const FormLookupRequest({
    required this.fieldId,
    required this.query,
    required this.requestId,
    this.basisField,
    this.basisValue,
    this.rowId,
  });

  final String fieldId;
  final String query;
  final int requestId;
  final String? basisField;
  final String? basisValue;
  final String? rowId;
}

typedef FormLookupProvider = Future<List<FormLookupOption>> Function(
  FormLookupRequest request,
);

/// Error summary item pointing at a specific form field (and optional row).
final class FormFieldErrorItem {
  const FormFieldErrorItem({
    required this.fieldId,
    required this.message,
    this.rowId,
  });

  final String fieldId;
  final String message;
  final String? rowId;
}

/// Tracks active lookup state and fences out stale async responses across queries,
/// basis changes, row switches, or panel closure.
final class FormLookupSession extends ChangeNotifier {
  bool _disposed = false;
  String? activeFieldId;
  String? activeRowId;
  String? activeBasisField;
  String? activeBasisValue;
  String query = '';
  bool loading = false;
  String? error;
  List<FormLookupOption> options = const <FormLookupOption>[];
  int _requestGen = 0;

  bool get isOpen => activeFieldId != null;

  void _notify() {
    if (!_disposed) notifyListeners();
  }

  /// Opens the lookup dialog for [fieldId], capturing its current basis and row.
  void open({
    required String fieldId,
    String? basisField,
    String? basisValue,
    String? rowId,
    String initialQuery = '',
  }) {
    _requestGen++;
    activeFieldId = fieldId;
    activeRowId = rowId;
    activeBasisField = basisField;
    activeBasisValue = basisValue;
    query = initialQuery;
    loading = false;
    error = null;
    options = const <FormLookupOption>[];
    _notify();
  }

  /// Runs an async lookup; stale replies from earlier requests, changed bases,
  /// closed dialogs, or different rows are ignored completely.
  Future<bool> search(FormLookupProvider provider, String nextQuery) async {
    final fieldId = activeFieldId;
    if (fieldId == null) return false;
    final basisField = activeBasisField;
    final basisValue = activeBasisValue;
    final rowId = activeRowId;
    final issued = ++_requestGen;
    query = nextQuery;
    loading = true;
    error = null;
    _notify();

    try {
      final result = await provider(
        FormLookupRequest(
          fieldId: fieldId,
          query: nextQuery,
          requestId: issued,
          basisField: basisField,
          basisValue: basisValue,
          rowId: rowId,
        ),
      );
      if (_isStale(issued, fieldId, basisValue, rowId)) return false;
      options = result;
      loading = false;
      error = null;
      _notify();
      return true;
    } catch (_) {
      if (_isStale(issued, fieldId, basisValue, rowId)) return false;
      loading = false;
      error = 'Не удалось загрузить варианты. Повторите поиск.';
      _notify();
      return false;
    }
  }

  bool _isStale(int issued, String fieldId, String? basisValue, String? rowId) =>
      _disposed ||
      issued != _requestGen ||
      activeFieldId != fieldId ||
      activeBasisValue != basisValue ||
      activeRowId != rowId;

  /// Invalidates any in-flight lookup when the active basis changes.
  void invalidateForBasis(String changedFieldId) {
    if (activeBasisField == changedFieldId) {
      close();
    }
  }

  /// Closes the lookup and invalidates any pending async response.
  void close() {
    _requestGen++;
    activeFieldId = null;
    activeRowId = null;
    activeBasisField = null;
    activeBasisValue = null;
    query = '';
    loading = false;
    error = null;
    options = const <FormLookupOption>[];
    _notify();
  }

  @override
  void dispose() {
    _disposed = true;
    super.dispose();
  }
}
