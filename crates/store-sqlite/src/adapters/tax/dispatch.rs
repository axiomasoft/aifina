//! Shared transaction routing. Only operations requiring the host connection
//! return to the PG or SQLite adapter. Neither path opens a second transaction.
use super::{
    archive, assets_repo, authorize, bank, bfo, deal, edo, failure, handoff, ocr, seller_reports,
    stock, stock_command, ukep,
};
use crate::{
    adapters::{primary_docs, sibling},
    engines::{tks::submission_orchestrator as tks, usn::UsnStore},
};
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Execution context supplied by the transaction owner.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Host {
    /// Local writer with standalone capability semantics.
    Standalone,
    /// Authenticated server transaction with its current sandbox state.
    Server {
        /// Whether only sandbox writes are allowed.
        sandbox: bool,
    },
}

/// Operations that must finish on the host's specialized repository.
pub enum Dispatch {
    /// Canonical receipt from a shared handler.
    Complete(String),
    /// Create a deal through the metadata repository.
    Deal,
    /// Issue a filing on the host connection with the validated canonical input.
    Filing(String),
    /// Write a primary document with the validated canonical input.
    Primary(String),
    /// Verify and attach a qualified signature.
    Signature,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Route {
    Seller,
    Stock,
    Deal,
    Filing,
    Assets,
    Archive,
    Ocr,
    DocHandoff,
    Primary,
    Signature,
    Edo,
    Bank,
    Tax,
}

fn resolve(key: &str) -> Option<(Route, &'static str)> {
    matches!(
        key,
        ocr::INTAKE
            | ocr::REJECT
            | ocr::BIND_SOURCE
            | ocr::REPLACE_SOURCE
            | ocr::CONFIRM_FIELD
            | ocr::RECORD_LATE_REOCR
            | ocr::EXPORT_CONFIRMED_F06
            | ocr::EVALUATE_SOURCE_ARRIVAL
            | ocr::RESOLVE_PAIR
    )
    .then_some((Route::Ocr, "doc.primary.draft"))
    .or_else(|| seller_reports::ability(key).map(|a| (Route::Seller, a)))
    .or_else(|| stock::command_ability(key).map(|a| (Route::Stock, a)))
    .or_else(|| {
        sibling::command_ability(key).map(|a| {
            (
                if key == deal::CREATE {
                    Route::Deal
                } else {
                    Route::Tax
                },
                a,
            )
        })
    })
    .or_else(|| bfo::ability(key).map(|a| (Route::Filing, a)))
    .or_else(|| assets_repo::command_ability(key).map(|a| (Route::Assets, a)))
    .or_else(|| archive::command_ability(key).map(|a| (Route::Archive, a)))
    .or_else(|| handoff::command_ability(key).map(|a| (Route::DocHandoff, a)))
    .or_else(|| primary_docs::command_ability(key).map(|a| (Route::Primary, a)))
    .or_else(|| ukep::command_ability(key).map(|a| (Route::Signature, a)))
    .or_else(|| edo::command_ability(key).map(|a| (Route::Edo, a)))
    .or_else(|| bank::command_ability(key).map(|a| (Route::Bank, a)))
    .or_else(|| tks::command_ability(key).map(|a| (Route::Tax, a)))
}

/// The public capability lookup uses the same registry as the writer.
pub fn command_ability(key: &str) -> Option<&'static str> {
    resolve(key).map(|(_, ability)| ability)
}

impl Host {
    fn admit(self, route: Route) -> Result<(), ProblemDetails> {
        if !matches!(self, Self::Server { sandbox: true }) {
            return Ok(());
        }
        let detail = match route {
            Route::Deal => return Err(deal::hidden()),
            Route::Stock => "stock requires live scope",
            Route::Assets => "asset accounting requires a live organization",
            Route::Archive => "archive requires a live organization",
            Route::Ocr => "OCR requires a live organization",
            Route::Edo => "EDO requires a live organization",
            _ => return Ok(()),
        };
        Err(ProblemDetails::from_code("aifina.authz.access_denied", detail).with_status(403))
    }

    /// Stock reads have the same sandbox restriction as stock writes.
    pub fn stock_live(self) -> Result<(), ProblemDetails> {
        self.admit(Route::Stock)
    }
}

/// Admit the command once and execute the dialect-independent part on this writer.
pub async fn command_in_tx(
    tx: &mut (impl seller_reports::SellerWriter + UsnStore),
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now: i64,
    host: Host,
) -> Result<Dispatch, ProblemDetails> {
    sibling::admit_unsigned_command(key)?;
    let resolved = resolve(key);
    let local = host == Host::Standalone;
    authorize(ctx, resolved.map(|(_, a)| a), local)?;
    let raw = canonicalize_jcs_string(payload).map_err(failure)?;
    let route = resolved.map_or(Route::Tax, |(route, _)| route);
    host.admit(route)?;
    let result = match route {
        Route::Seller => seller_reports::command(tx, ctx, key, payload, idempotency, now).await?,
        Route::Stock => {
            let run = stock::Execution {
                ctx,
                key: idempotency,
                now,
                hash: hex::encode(Sha256::digest(raw.as_bytes())),
            };
            stock_command(tx, &run, key, payload, &raw).await?
        }
        Route::Deal => return Ok(Dispatch::Deal),
        Route::Filing => return Ok(Dispatch::Filing(raw)),
        Route::Assets => assets_repo::command(tx, ctx, key, &raw, now).await?,
        Route::Archive => archive::command(tx, ctx, key, &raw, now, !local).await?,
        Route::Ocr if key == ocr::REJECT => ocr::storage::rejection(tx, ctx, now).await?,
        Route::Ocr if key == ocr::BIND_SOURCE => {
            ocr::attempt_binding::command_bind_source(tx, ctx, &raw, now, local).await?
        }
        Route::Ocr if key == ocr::REPLACE_SOURCE => {
            ocr::attempt_binding::command_replace_source(tx, ctx, &raw, now, local).await?
        }
        Route::Ocr if key == ocr::CONFIRM_FIELD => {
            ocr::verified_fields::command_confirm_field(tx, ctx, &raw, now, local).await?
        }
        Route::Ocr if key == ocr::RECORD_LATE_REOCR => {
            ocr::verified_fields::command_late_reocr(tx, ctx, &raw, now, local).await?
        }
        Route::Ocr if key == ocr::EXPORT_CONFIRMED_F06 => {
            ocr::verified_fields::command_export_confirmed_for_f06(tx, ctx, &raw, now, local)
                .await?
        }
        Route::Ocr if key == ocr::EVALUATE_SOURCE_ARRIVAL => {
            ocr::verified_fields::command_evaluate_source_arrival(tx, ctx, &raw, local).await?
        }
        Route::Ocr if key == ocr::RESOLVE_PAIR => {
            ocr::pair_resolution::command_resolve_pair(tx, ctx, &raw, now, local).await?
        }
        Route::Ocr => ocr::storage::save(tx, ctx, &raw, now).await?,
        Route::DocHandoff => handoff::command(tx, ctx, key, payload).await?,
        Route::Primary => return Ok(Dispatch::Primary(raw)),
        Route::Signature => return Ok(Dispatch::Signature),
        Route::Edo => edo::enqueue(tx, ctx, key, payload, idempotency).await?,
        Route::Bank => bank::enqueue(tx, ctx, key, &raw, idempotency, now).await?,
        Route::Tax => {
            tks::command(
                tx,
                &aifina_tax_host::CountryPackHost,
                ctx,
                key,
                &raw,
                idempotency,
                now,
                if local {
                    "hex(f.payload)"
                } else {
                    "encode(f.payload,'hex')"
                },
            )
            .await?
        }
    };
    Ok(Dispatch::Complete(result))
}

#[test]
fn command_routes_preserve_capabilities_and_sandbox_denials() -> Result<(), ProblemDetails> {
    let sandbox = Host::Server { sandbox: true };
    assert_eq!(
        resolve(ocr::INTAKE),
        Some((Route::Ocr, "doc.primary.draft"))
    );
    assert_eq!(
        resolve(bank::DRAFT),
        Some((Route::Bank, "bank.draft.push_unsigned"))
    );
    assert!(matches!(resolve(deal::CREATE), Some((Route::Deal, _))));
    assert_eq!(resolve("unregistered"), None);
    for route in [
        Route::Stock,
        Route::Assets,
        Route::Archive,
        Route::Ocr,
        Route::Edo,
    ] {
        assert!(
            matches!(sandbox.admit(route),Err(e) if e.status==403 && e.code=="aifina.authz.access_denied")
        );
        Host::Standalone.admit(route)?;
        Host::Server { sandbox: false }.admit(route)?;
    }
    assert_eq!(sandbox.admit(Route::Deal), Err(deal::hidden()));
    sandbox.admit(Route::Bank)
}
