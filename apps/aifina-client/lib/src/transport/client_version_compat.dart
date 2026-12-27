/// Shared Z155 client-version compatibility helper mirroring
/// `crates/aifina-api/src/routes/action_results.rs::evaluate_compatibility`.
library;

enum ClientCompatibilityMode {
  newClientNewCore,
  oldClientNewCore,
  incompatibleClientCore,
}

final class ClientCompatibilityDecision {
  const ClientCompatibilityDecision({
    required this.mode,
    required this.readAllowed,
    required this.writeAllowed,
    this.actionPrompt,
  });

  final ClientCompatibilityMode mode;
  final bool readAllowed;
  final bool writeAllowed;
  final String? actionPrompt;

  bool get blocksWrite => !writeAllowed;
}

const String kIncompatibleClientVersionPrompt =
    'Версия клиента не поддерживается. Откройте поддерживаемый вход контракта v1.';

const String kOldClientReadOnlyPrompt =
    'Чтение прежнего результата разрешено; для новых записей обновите клиент до v1.';

ClientCompatibilityDecision evaluateClientVersionCompatibility(String clientVersion) {
  switch (clientVersion.trim()) {
    case '1':
    case '1.0':
      return const ClientCompatibilityDecision(
        mode: ClientCompatibilityMode.newClientNewCore,
        readAllowed: true,
        writeAllowed: true,
      );
    case '0.9':
      return const ClientCompatibilityDecision(
        mode: ClientCompatibilityMode.oldClientNewCore,
        readAllowed: true,
        writeAllowed: false,
        actionPrompt: kOldClientReadOnlyPrompt,
      );
    default:
      return const ClientCompatibilityDecision(
        mode: ClientCompatibilityMode.incompatibleClientCore,
        readAllowed: false,
        writeAllowed: false,
        actionPrompt: kIncompatibleClientVersionPrompt,
      );
  }
}
