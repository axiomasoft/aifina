/// Thin Flutter view for OCR review next to original and scan-EDO match comparison.
///
/// Built strictly with `aifina_ui` primitives (zero Material/Cupertino, zero business logic,
/// zero `double`/`num` for money). State lives in [OcrReviewController] outside this widget so
/// resize, collapse, and narrow/wide navigation preserve edits, `attemptKey`, and focus return.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'ocr_review_controller.dart';

const double _kWideReviewBreakpointPx = 1366;

class AfOcrMatchPanel extends StatefulWidget {
  const AfOcrMatchPanel({
    super.key,
    required this.controller,
    required this.onUpload,
    required this.onReplaceFile,
    required this.onSaveCorrection,
    required this.onRecover,
    required this.onOpenMatch,
    required this.onConfirmBasis,
    required this.onPost,
    required this.onRefresh,
    this.onBackToList,
    this.isWide,
    this.keyPrefix = 'ocr',
  });

  final OcrReviewController controller;
  final VoidCallback onUpload;
  final VoidCallback onReplaceFile;
  final VoidCallback onSaveCorrection;
  final VoidCallback onRecover;
  final VoidCallback onOpenMatch;
  final VoidCallback onConfirmBasis;
  final VoidCallback onPost;
  final VoidCallback onRefresh;
  final VoidCallback? onBackToList;
  final bool? isWide;
  final String keyPrefix;

  @override
  State<AfOcrMatchPanel> createState() => _AfOcrMatchPanelState();
}

class _AfOcrMatchPanelState extends State<AfOcrMatchPanel> {
  late final TextEditingController _minorCtrl;
  final FocusNode _minorFocus = FocusNode(debugLabel: 'ocr_line_minor_input');
  final Map<String, FocusNode> _lineFocusNodes = <String, FocusNode>{};

  FocusNode _lineFocus(String lineId) =>
      _lineFocusNodes.putIfAbsent(lineId, () => FocusNode(debugLabel: 'ocr_line_$lineId'));

  @override
  void initState() {
    super.initState();
    _minorCtrl = TextEditingController(text: widget.controller.draftLineMinorText);
  }

  @override
  void didUpdateWidget(covariant AfOcrMatchPanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_minorCtrl.text != widget.controller.draftLineMinorText) {
      _minorCtrl.text = widget.controller.draftLineMinorText;
    }
  }

  @override
  void dispose() {
    _minorCtrl.dispose();
    _minorFocus.dispose();
    for (final node in _lineFocusNodes.values) {
      node.dispose();
    }
    _lineFocusNodes.clear();
    super.dispose();
  }

  void _syncMinorText(String target) {
    if (_minorCtrl.text != target) {
      _minorCtrl.value = TextEditingValue(
        text: target,
        selection: TextSelection.collapsed(offset: target.length),
      );
    }
  }

  @override
  Widget build(BuildContext context) {
    final c = widget.controller;
    final p = widget.keyPrefix;
    return ListenableBuilder(
      listenable: c,
      builder: (context, _) {
        _syncMinorText(c.draftLineMinorText);
        return LayoutBuilder(
          builder: (context, constraints) {
            final isWide = widget.isWide ?? (constraints.maxWidth >= _kWideReviewBreakpointPx);
            return Shortcuts(
              shortcuts: const <ShortcutActivator, Intent>{
                SingleActivator(LogicalKeyboardKey.escape): DismissIntent(),
              },
              child: Actions(
                actions: <Type, Action<Intent>>{
                  DismissIntent: CallbackAction<DismissIntent>(
                    onInvoke: (_) {
                      if (!isWide && c.narrowDetailsOpen) {
                        final lid = c.selectedLineId;
                        c.closeNarrowDetails();
                        if (lid.isNotEmpty) {
                          WidgetsBinding.instance.addPostFrameCallback((_) {
                            if (mounted) _lineFocus(lid).requestFocus();
                          });
                        }
                      } else if (widget.onBackToList != null) {
                        widget.onBackToList!();
                      }
                      return null;
                    },
                  ),
                },
                child: AfCard(
                  key: ValueKey('${p}_panel'),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    spacing: 8,
                    children: [
                      _buildHeader(c, p),
                      if (c.incompatibleReadOnly || c.compatibility.blocksWrite)
                        AfCard(
                          key: ValueKey('${p}_compat_banner'),
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              const AfBadge('Режим только чтения (несовместимая версия клиента)', role: 'tax.urgent'),
                              Text(c.compatibilityPrompt ?? kIncompatibleClientVersionPrompt, softWrap: true),
                            ],
                          ),
                        ),
                      if (c.uploadError.isNotEmpty && !c.isForbidden)
                        _buildUploadErrorBanner(c, p),
                      if (c.notice.isNotEmpty && !c.isForbidden)
                        Text(c.notice, key: ValueKey('${p}_notice'), softWrap: true),
                      if (c.stage == OcrPanelStage.forbidden)
                        _buildForbidden(c, p)
                      else if (c.stage == OcrPanelStage.pendingUnknown)
                        _buildPending(c, p)
                      else if (c.stage == OcrPanelStage.conflict)
                        _buildConflict(c, p)
                      else if (c.stage == OcrPanelStage.error)
                        _buildError(c, p)
                      else if (c.stage == OcrPanelStage.loading)
                        Text('Обработка документа…', key: ValueKey('${p}_loading'), softWrap: true),
                      if (!c.isForbidden && c.snapshot != null)
                        isWide
                            ? _buildWideLayout(c, p, c.snapshot!)
                            : _buildNarrowLayout(c, p, c.snapshot!),
                    ],
                  ),
                ),
              ),
            );
          },
        );
      },
    );
  }

  Widget _buildHeader(OcrReviewController c, String p) => Wrap(
    spacing: 8,
    runSpacing: 6,
    crossAxisAlignment: WrapCrossAlignment.center,
    children: [
      const Text('Документы · Распознавание и совпадение', softWrap: true),
      if (c.permissionsVersion.isNotEmpty)
        AfBadge('Права: ${c.permissionsVersion}', key: ValueKey('${p}_perm_badge')),
      if (c.lastConfirmedRevision.isNotEmpty && !c.isForbidden)
        Text(
          'Подтверждённая редакция: ${c.lastConfirmedRevision}',
          key: ValueKey('${p}_confirmed_revision'),
          softWrap: true,
        ),
      if (c.attemptKey.isNotEmpty && !c.isForbidden)
        Text(
          'Ключ попытки: ${c.attemptKey}',
          key: ValueKey('${p}_attempt_key'),
          softWrap: true,
        ),
      if (c.allowUpload)
        AfButton(
          key: ValueKey('${p}_upload_btn'),
          onPressed: c.busy ? null : widget.onUpload,
          child: const Text('Документы → Загрузить'),
        )
      else
        AfBadge('Режим возврата: только просмотр', key: ValueKey('${p}_rollback_badge')),
      if (!c.isForbidden && c.snapshot != null)
        AfButton(
          key: ValueKey('${p}_match_btn'),
          onPressed: c.busy ? null : widget.onOpenMatch,
          child: const Text('Проверить совпадение'),
        ),
    ],
  );

  Widget _buildUploadErrorBanner(OcrReviewController c, String p) => AfCard(
    key: ValueKey('${p}_upload_error_banner'),
    child: Wrap(
      spacing: 8,
      runSpacing: 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Text(c.uploadError, key: ValueKey('${p}_upload_error_text'), softWrap: true),
        if (c.allowUpload)
          AfButton(
            key: ValueKey('${p}_replace_file_btn'),
            primary: true,
            onPressed: c.busy ? null : widget.onReplaceFile,
            child: const Text('Заменить файл'),
          ),
      ],
    ),
  );

  Widget _buildForbidden(OcrReviewController c, String p) => Column(
    key: ValueKey('${p}_forbidden_view'),
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 6,
    children: [
      Text(c.errorMessage, key: ValueKey('${p}_error_text'), softWrap: true),
      if (c.errorCode.isNotEmpty)
        Text('Код отказа: ${c.errorCode}', key: ValueKey('${p}_error_code'), softWrap: true),
      if (c.supportRef.isNotEmpty)
        Text('Код обращения: ${c.supportRef}', key: ValueKey('${p}_support_ref'), softWrap: true),
    ],
  );

  Widget _buildPending(OcrReviewController c, String p) => Column(
    key: ValueKey('${p}_pending_view'),
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 6,
    children: [
      Text(c.errorMessage, key: ValueKey('${p}_error_text'), softWrap: true),
      if (c.draftLineMinorText.isNotEmpty)
        Text(
          'Сохранённый черновик суммы: ${c.draftLineMinorText} ${c.draftCurrency}',
          key: ValueKey('${p}_preserved_draft'),
          softWrap: true,
        ),
      AfButton(
        key: ValueKey('${p}_recover_btn'),
        primary: true,
        onPressed: c.busy ? null : widget.onRecover,
        child: const Text('Найти черновик по ключу'),
      ),
    ],
  );

  Widget _buildConflict(OcrReviewController c, String p) {
    final latest = c.serverConflictSnapshot;
    return Column(
      key: ValueKey('${p}_conflict_view'),
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Text(c.errorMessage, key: ValueKey('${p}_error_text'), softWrap: true),
        if (latest != null)
          Text(
            'Актуальная редакция на сервере: ${latest.revision}',
            key: ValueKey('${p}_server_revision'),
            softWrap: true,
          ),
        AfButton(
          key: ValueKey('${p}_refresh_btn'),
          primary: true,
          onPressed: c.busy ? null : widget.onRefresh,
          child: const Text('Сравнить с актуальной редакцией'),
        ),
      ],
    );
  }

  Widget _buildError(OcrReviewController c, String p) => Column(
    key: ValueKey('${p}_error_view'),
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 6,
    children: [
      Text(c.errorMessage, key: ValueKey('${p}_error_text'), softWrap: true),
      if (c.errorCode.isNotEmpty)
        Text('Код: ${c.errorCode}', key: ValueKey('${p}_error_code'), softWrap: true),
      if (!c.missingDocBlocked && c.attemptKey.isNotEmpty)
        AfButton(
          key: ValueKey('${p}_retry_btn'),
          onPressed: c.busy ? null : widget.onRecover,
          child: const Text('Проверить результат'),
        ),
    ],
  );

  Widget _buildWideLayout(OcrReviewController c, String p, OcrDocumentSnapshotDto snap) => Row(
    key: ValueKey('${p}_wide_layout'),
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 12,
    children: [
      Expanded(child: _buildOriginalPreview(c, p, snap)),
      Expanded(
        flex: 2,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 8,
          children: [
            _buildLinesList(c, p, snap, isWide: true),
            _buildLineEditor(c, p, snap),
            _buildMatchSection(c, p, snap),
          ],
        ),
      ),
    ],
  );

  Widget _buildNarrowLayout(OcrReviewController c, String p, OcrDocumentSnapshotDto snap) {
    if (!c.narrowDetailsOpen) {
      return Column(
        key: ValueKey('${p}_narrow_list'),
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 8,
        children: [
          _buildLinesList(c, p, snap, isWide: false),
          _buildMatchSection(c, p, snap),
        ],
      );
    }
    return Column(
      key: ValueKey('${p}_narrow_details'),
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 8,
      children: [
        AfButton(
          key: ValueKey('${p}_narrow_back_btn'),
          onPressed: () {
            final lid = c.selectedLineId;
            c.closeNarrowDetails();
            if (lid.isNotEmpty) {
              WidgetsBinding.instance.addPostFrameCallback((_) {
                if (mounted) _lineFocus(lid).requestFocus();
              });
            }
          },
          child: const Text('Назад к строке'),
        ),
        _buildOriginalPreview(c, p, snap),
        _buildLineEditor(c, p, snap),
      ],
    );
  }

  Widget _buildOriginalPreview(OcrReviewController c, String p, OcrDocumentSnapshotDto snap) =>
      AfCard(
        key: ValueKey('${p}_original_preview'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 6,
          children: [
            Text('Источники документа (${snap.sources.length})', softWrap: true),
            for (final src in snap.sources)
              AfCard(
                key: ValueKey('${p}_source_${src.artifactId}'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 4,
                  children: [
                    Wrap(
                      spacing: 6,
                      runSpacing: 4,
                      children: [
                        AfBadge(src.source.label),
                        if (src.isPrintableView)
                          AfBadge('Печатное представление', key: ValueKey('${p}_print_${src.artifactId}')),
                        if (src.unreadable) const AfBadge('Нечитаемо'),
                      ],
                    ),
                    Text('${src.fileName} · №${src.documentNumber} · ${src.documentDate}', softWrap: true),
                    Text('Сумма источника: ${src.totalAmount.minorString} ${src.totalAmount.currency}', softWrap: true),
                    Text('Редакция: ${src.revision}', softWrap: true),
                    if (src.thumbnailRef.isNotEmpty)
                      Text('Миниатюра: ${src.thumbnailRef}', key: ValueKey('${p}_thumb_${src.artifactId}'), softWrap: true),
                  ],
                ),
              ),
          ],
        ),
      );

  Widget _buildLinesList(
    OcrReviewController c,
    String p,
    OcrDocumentSnapshotDto snap, {
    required bool isWide,
  }) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 6,
    children: [
      for (final line in snap.lines)
        AfButton(
          key: ValueKey('${p}_line_${line.lineId}'),
          focusNode: _lineFocus(line.lineId),
          onPressed: () {
            c.selectLine(line.lineId, openNarrowDetails: !isWide);
            if (isWide) {
              WidgetsBinding.instance.addPostFrameCallback((_) {
                if (mounted) _minorFocus.requestFocus();
              });
            }
          },
          child: Text(
            '${line.label} · OCR: ${line.proposedAmount.minorString} ${line.proposedAmount.currency}'
            '${line.confirmedAmount != null ? ' · Подтверждено: ${line.confirmedAmount!.minorString} ${line.confirmedAmount!.currency}' : ''}',
            softWrap: true,
          ),
        ),
    ],
  );

  Widget _buildLineEditor(OcrReviewController c, String p, OcrDocumentSnapshotDto snap) {
    final line = c.selectedLine;
    if (line == null) return const SizedBox.shrink();
    return AfCard(
      key: ValueKey('${p}_line_editor'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 6,
        children: [
          Text(
            'Исходное предложение OCR: ${line.proposedAmount.minorString} ${line.proposedAmount.currency}',
            key: ValueKey('${p}_proposed_value'),
            softWrap: true,
          ),
          if (line.confirmedAmount != null)
            Text(
              'Подтверждённое значение: ${line.confirmedAmount!.minorString} ${line.confirmedAmount!.currency}',
              key: ValueKey('${p}_confirmed_value'),
              softWrap: true,
            ),
          AfTextField(
            key: ValueKey('${p}_minor_input'),
            controller: _minorCtrl,
            focusNode: _minorFocus,
            label: 'Подтверждённая сумма (${c.draftCurrency}, мин. ед.)',
            onChanged: c.updateDraftMinor,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: ValueKey('${p}_save_line_btn'),
                primary: true,
                onPressed: c.busy ? null : widget.onSaveCorrection,
                child: const Text('Сохранить черновик'),
              ),
              if (snap.hasPostRight && !snap.isPosted)
                AfButton(
                  key: ValueKey('${p}_post_btn'),
                  onPressed: c.busy ? null : widget.onPost,
                  child: const Text('Провести'),
                ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _buildMatchSection(OcrReviewController c, String p, OcrDocumentSnapshotDto snap) => AfCard(
    key: ValueKey('${p}_match_section'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Wrap(
          spacing: 8,
          runSpacing: 4,
          children: [
            AfBadge(snap.dedupStatus.label, key: ValueKey('${p}_dedup_status')),
            AfBadge('Событий ЭДО: ${snap.events.length}', key: ValueKey('${p}_event_count')),
            AfBadge('Групп проводок: ${snap.journalGroupCount}', key: ValueKey('${p}_group_count')),
          ],
        ),
        if (snap.blockReason.isNotEmpty)
          Text(
            'Причина остановки: ${snap.blockReason}',
            key: ValueKey('${p}_block_reason'),
            softWrap: true,
          ),
        for (final diff in snap.diffs)
          Text(
            '${diff.label}: скан=${diff.scanValue} / ЭДО=${diff.edoValue}',
            key: ValueKey('${p}_diff_${diff.field}'),
            softWrap: true,
          ),
        if (snap.dedupStatus == DedupMatchStatus.hardBlock)
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              for (final src in snap.sources)
                AfButton(
                  key: ValueKey('${p}_choose_basis_${src.artifactId}'),
                  onPressed: snap.hasManualDecisionRight && !c.busy
                      ? () => c.selectBasisArtifact(src.artifactId)
                      : null,
                  child: Text('Основание: ${src.source.label} (${src.totalAmount.minorString})'),
                ),
              if (snap.hasManualDecisionRight && c.chosenBasisArtifactId.isNotEmpty)
                AfButton(
                  key: ValueKey('${p}_confirm_basis_btn'),
                  primary: true,
                  onPressed: c.busy ? null : widget.onConfirmBasis,
                  child: const Text('Подтвердить основание'),
                ),
            ],
          ),
      ],
    ),
  );
}
