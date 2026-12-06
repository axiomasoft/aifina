/// Thin Flutter Native Desktop & Mobile client shell for AiFina 2.0
/// (`0%` business logic, `0%` direct SQLite/PG, `0%` Flutter Web).
library;

export 'main.dart'
    show AifinaApp, AifinaLaunchConfig, BootstrappedAifinaClient, bootstrapAifinaClient;
export 'main_desktop.dart';
export 'src/transport/aifina_transport.dart';
