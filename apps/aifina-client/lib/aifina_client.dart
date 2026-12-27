/// Thin Flutter Native Desktop & Mobile client shell for AiFina 2.0
/// (`0%` business logic, `0%` direct SQLite/PG, `0%` Flutter Web).
library;

export 'main.dart'
    show AifinaApp, AifinaLaunchConfig, BootstrappedAifinaClient, bootstrapAifinaClient;
export 'main_desktop.dart';
export 'src/shell/af_persona_switcher_controller.dart';
export 'src/transport/aifina_transport.dart';
export 'src/shell/af_dual_persona_shell.dart';
export 'src/shell/owner_navigation.dart';
export 'src/cockpit/af_owner_cockpit_view.dart';
export 'src/cockpit/calendar_deferral_controller.dart';
export 'src/cockpit/af_calendar_deferral_panel.dart';
export 'src/docs/ocr_review_controller.dart';
export 'src/docs/ocr_review_sources.dart';
export 'src/docs/af_ocr_match_panel.dart';
export 'src/treasury/payment_approval_models.dart';
export 'src/treasury/payment_approval_controller.dart';
export 'src/treasury/live_payment_approval_transport.dart';
export 'src/treasury/af_payment_approval_panel.dart';
