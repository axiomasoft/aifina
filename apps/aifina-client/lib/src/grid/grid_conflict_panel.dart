import 'package:aifina_ui/aifina_ui.dart';

import 'grid_edit_session.dart';

/// Stateless recovery panel displaying preserved paste drafts, validation errors,
/// and per-cell revision conflicts outside the scrolled `TableView`.
class GridConflictPanel extends StatelessWidget {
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
  final VoidCallback onFocusError;
  final bool busy;

  @override
  Widget build(BuildContext context) {
    final isConflict = batch.status == GridPasteOutcomeStatus.revisionConflict;
    final isUnknown = batch.status == GridPasteOutcomeStatus.unknownOutcome;
    final isForbidden = batch.status == GridPasteOutcomeStatus.forbidden;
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
              for (final err in batch.errors)
                AfButton(
                  key: ValueKey('grid-error-${err.path}'),
                  onPressed: onFocusError,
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
                        focusNode: choiceFocusNode(conflict.path),
                        selected:
                            conflict.choice == GridConflictChoice.keepEntered,
                        onPressed: busy
                            ? null
                            : () => onChoice(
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
                            : () => onChoice(
                                conflict.path,
                                GridConflictChoice.acceptCurrent,
                              ),
                        child: const Text('Принять серверное'),
                      ),
                    ],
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
                    initialValue: batch.rawTsv,
                    focusNode: correctionFocus,
                    maxLines: 3,
                    onChanged: onTsvChanged,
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
                    focusNode: retryFocus,
                    primary: canRetry,
                    busy: busy,
                    showReasonInline: true,
                    reason: isConflict && !batch.allConflictsResolved
                        ? 'Выберите версию для каждой конфликтной ячейки'
                        : isForbidden
                        ? 'Недостаточно прав'
                        : null,
                    onPressed: canRetry ? onRetry : null,
                    child: Text(retryLabel),
                  ),
                  AfButton(
                    key: const ValueKey('grid-discard-paste'),
                    onPressed: busy ? null : onDiscard,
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
