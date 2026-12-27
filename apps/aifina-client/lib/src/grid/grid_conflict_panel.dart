import 'package:aifina_ui/aifina_ui.dart';

import 'grid_edit_session.dart';

/// Recovery panel displaying preserved paste drafts, targeted single-cell error correction,
/// and per-cell revision conflicts outside the scrolled `TableView`.
class GridConflictPanel extends StatefulWidget {
  const GridConflictPanel({
    super.key,
    required this.batch,
    required this.correctionFocus,
    required this.retryFocus,
    required this.choiceFocusNode,
    required this.onTsvChanged,
    required this.onChoice,
    required this.onRetry,
    required this.onDiscard,
    required this.onFocusError,
    this.busy = false,
  });

  final GridPendingPaste batch;
  final FocusNode correctionFocus;
  final FocusNode retryFocus;
  final FocusNode Function(String path) choiceFocusNode;
  final ValueChanged<String> onTsvChanged;
  final void Function(String path, GridConflictChoice choice) onChoice;
  final VoidCallback onRetry;
  final VoidCallback onDiscard;
  final ValueChanged<GridPasteCellError?> onFocusError;
  final bool busy;

  @override
  State<GridConflictPanel> createState() => _GridConflictPanelState();
}

class _GridConflictPanelState extends State<GridConflictPanel> {
  int _selectedErrorIndex = 0;
  late TextEditingController _cellController;
  late TextEditingController _tsvController;

  GridPasteCellError? get _activeError {
    final errors = widget.batch.errors;
    if (errors.isEmpty) return null;
    final idx = _selectedErrorIndex.clamp(0, errors.length - 1);
    return errors[idx];
  }

  TextSelection _selectionForActiveError(String tsv) {
    final err = _activeError;
    if (err == null) {
      return TextSelection.collapsed(offset: tsv.length);
    }
    final span = locatePasteCellSpan(tsv, err.rowIndex, err.colIndex);
    if (span == null) {
      return TextSelection.collapsed(offset: tsv.length);
    }
    return TextSelection(baseOffset: span.start, extentOffset: span.end);
  }

  @override
  void initState() {
    super.initState();
    _cellController = TextEditingController(text: _activeError?.rawValue ?? '');
    _tsvController = TextEditingController.fromValue(
      TextEditingValue(
        text: widget.batch.rawTsv,
        selection: _selectionForActiveError(widget.batch.rawTsv),
      ),
    );
  }

  @override
  void didUpdateWidget(covariant GridConflictPanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    final batchChanged = oldWidget.batch.clientOpId != widget.batch.clientOpId;
    final errorsChanged = oldWidget.batch.errors != widget.batch.errors;
    if (batchChanged || errorsChanged) {
      _selectedErrorIndex = 0;
      final active = _activeError;
      _cellController.text = active?.rawValue ?? '';
    }
    if (batchChanged || _tsvController.text != widget.batch.rawTsv) {
      _tsvController.value = TextEditingValue(
        text: widget.batch.rawTsv,
        selection: _selectionForActiveError(widget.batch.rawTsv),
      );
    }
  }

  @override
  void dispose() {
    _cellController.dispose();
    _tsvController.dispose();
    super.dispose();
  }

  void _selectError(int index, GridPasteCellError err) {
    setState(() {
      _selectedErrorIndex = index;
      final span = locatePasteCellSpan(
        _tsvController.text,
        err.rowIndex,
        err.colIndex,
      );
      final currentCell = span != null
          ? _tsvController.text.substring(span.start, span.end)
          : err.rawValue;
      _cellController.value = TextEditingValue(
        text: currentCell,
        selection: TextSelection(baseOffset: 0, extentOffset: currentCell.length),
      );
      if (span != null) {
        _tsvController.selection = TextSelection(
          baseOffset: span.start,
          extentOffset: span.end,
        );
      }
    });
    widget.onFocusError(err);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && widget.correctionFocus.canRequestFocus) {
        widget.correctionFocus.requestFocus();
      }
    });
  }

  void _onCellEdited(String value) {
    final err = _activeError;
    if (err == null) return;
    final updated = replacePasteCell(
      _tsvController.text,
      err.rowIndex,
      err.colIndex,
      value,
    );
    if (updated != _tsvController.text) {
      final span = locatePasteCellSpan(updated, err.rowIndex, err.colIndex);
      _tsvController.value = TextEditingValue(
        text: updated,
        selection: span != null
            ? TextSelection(baseOffset: span.start, extentOffset: span.end)
            : TextSelection.collapsed(offset: updated.length),
      );
      widget.onTsvChanged(updated);
    }
  }

  void _onFullTsvEdited(String value) {
    widget.onTsvChanged(value);
    final err = _activeError;
    if (err != null) {
      final span = locatePasteCellSpan(value, err.rowIndex, err.colIndex);
      if (span != null) {
        final nextCell = value.substring(span.start, span.end);
        if (_cellController.text != nextCell) {
          _cellController.text = nextCell;
        }
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final batch = widget.batch;
    final busy = widget.busy;
    final isConflict = batch.status == GridPasteOutcomeStatus.revisionConflict;
    final isUnknown = batch.status == GridPasteOutcomeStatus.unknownOutcome;
    final isForbidden = batch.status == GridPasteOutcomeStatus.forbidden;
    final activeErr = _activeError;
    final canRetry = !busy &&
        !isForbidden &&
        (!isConflict || batch.allConflictsResolved);
    final retryLabel = isUnknown
        ? 'Проверить результат'
        : isConflict
        ? 'Применить выбранные версии'
        : 'Повторить вставку';

    return Semantics(
      liveRegion: true,
      label: isConflict ? 'Конфликт ревизий вставки' : 'Ошибка вставки',
      child: Container(
        key: const ValueKey('grid-recovery-panel'),
        width: double.infinity,
        padding: const EdgeInsets.all(8),
        decoration: BoxDecoration(
          border: Border.all(
            color: afColor(context, isForbidden ? 'status.danger' : 'focus'),
          ),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              batch.errorSummary,
              key: const ValueKey('grid-recovery-summary'),
            ),
            if (batch.errors.isNotEmpty)
              for (final (i, err) in batch.errors.indexed)
                AfButton(
                  key: ValueKey('grid-error-${err.path}'),
                  selected: activeErr?.path == err.path,
                  onPressed: () => _selectError(i, err),
                  child: Text(
                    'Строка ${err.rowIndex + 1}, ${err.column}: «${err.rawValue}» — ${err.reason}',
                  ),
                ),
            if (isConflict)
              for (final conflict in batch.conflicts)
                Padding(
                  key: ValueKey('grid-conflict-${conflict.path}'),
                  padding: const EdgeInsets.only(top: 6),
                  child: Wrap(
                    spacing: 8,
                    runSpacing: 4,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      Text(
                        '${conflict.rowId} · ${conflict.field} '
                        '(${conflict.expectedRevision} → ${conflict.currentRevision})',
                      ),
                      Text(
                        'Введено: ${formatGridServerValue(conflict.enteredValue, batch.currency)}',
                        key: ValueKey('grid-entered-${conflict.path}'),
                      ),
                      Text(
                        'Текущее: ${formatGridServerValue(conflict.currentValue, batch.currency)}',
                        key: ValueKey('grid-current-${conflict.path}'),
                      ),
                      AfButton(
                        key: ValueKey('grid-keep-${conflict.path}'),
                        focusNode: widget.choiceFocusNode(conflict.path),
                        selected:
                            conflict.choice == GridConflictChoice.keepEntered,
                        onPressed: busy
                            ? null
                            : () => widget.onChoice(
                                conflict.path,
                                GridConflictChoice.keepEntered,
                              ),
                        child: const Text('Оставить введённое'),
                      ),
                      AfButton(
                        key: ValueKey('grid-accept-${conflict.path}'),
                        selected:
                            conflict.choice == GridConflictChoice.acceptCurrent,
                        onPressed: busy
                            ? null
                            : () => widget.onChoice(
                                conflict.path,
                                GridConflictChoice.acceptCurrent,
                              ),
                        child: const Text('Принять серверное'),
                      ),
                    ],
                  ),
                ),
            if (!isConflict && !isUnknown && activeErr != null)
              Padding(
                padding: const EdgeInsets.only(top: 6),
                child: SizedBox(
                  width: 360,
                  child: AfTextField(
                    key: ValueKey('grid-cell-fix-${activeErr.path}'),
                    label:
                        'Строка ${activeErr.rowIndex + 1}, колонка ${activeErr.column}',
                    controller: _cellController,
                    focusNode: widget.correctionFocus,
                    onChanged: _onCellEdited,
                    onEditingComplete: canRetry ? widget.onRetry : null,
                  ),
                ),
              ),
            if (!isConflict && !isUnknown)
              Padding(
                padding: const EdgeInsets.only(top: 6),
                child: SizedBox(
                  width: 360,
                  child: AfTextField(
                    key: ValueKey('grid-correction-${batch.clientOpId}'),
                    label: 'Исходный диапазон для исправления',
                    controller: _tsvController,
                    focusNode: activeErr == null ? widget.correctionFocus : null,
                    maxLines: 3,
                    onChanged: _onFullTsvEdited,
                  ),
                ),
              ),
            Padding(
              padding: const EdgeInsets.only(top: 6),
              child: Wrap(
                spacing: 8,
                children: [
                  AfButton(
                    key: const ValueKey('grid-retry-paste'),
                    focusNode: widget.retryFocus,
                    primary: canRetry,
                    busy: busy,
                    showReasonInline: true,
                    reason: isConflict && !batch.allConflictsResolved
                        ? 'Выберите версию для каждой конфликтной ячейки'
                        : isForbidden
                        ? 'Недостаточно прав'
                        : null,
                    onPressed: canRetry ? widget.onRetry : null,
                    child: Text(retryLabel),
                  ),
                  AfButton(
                    key: const ValueKey('grid-discard-paste'),
                    onPressed: busy ? null : widget.onDiscard,
                    child: const Text('Отменить пакет'),
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}
