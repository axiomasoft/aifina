/// Pure abstract interface ports and DTOs for the AiFina monorepo.
library;

export 'src/compute/rust_compute_port.dart';
export 'src/domain/bank_connector_port.dart';
export 'src/domain/edo_provider_port.dart';
export 'src/domain/gost_signer_port.dart';
export 'src/domain/human_actor_proof.dart';
export 'src/domain/tax_submission_port.dart';
export 'src/infra/document_render_port.dart';
export 'src/infra/egress_port.dart';
export 'src/infra/entitlement_port.dart';
export 'src/infra/file_custody_port.dart';
export 'src/infra/ocr_port.dart';
export 'src/infra/tabular_parser_port.dart';
export 'src/testing/in_memory_port_fakes.dart';
