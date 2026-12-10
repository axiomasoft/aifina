use crate::domain::{displacement::Rules, payroll_err, retro, tranche};
use aifina_core::ProblemDetails;
use aifina_ports::ports::payroll::adjustment::{Adjustment, AdjustmentPlan, AdjustmentSnapshot};

pub(crate) fn calculate(
    snapshot: &AdjustmentSnapshot<'_>,
) -> Result<AdjustmentPlan, ProblemDetails> {
    let (owner, pack_sha256, catalog) = snapshot.active_policy;
    if owner != snapshot.org {
        return Err(payroll_err(
            "aifina.authz.access_denied",
            "foreign payroll installation",
            403,
        ));
    }
    let rules = Rules::load(catalog)?;
    let limits = tranche::Limits::load(catalog)?;
    let effects = match &snapshot.operation {
        Adjustment::Retro(r) => retro::calculate(snapshot, r, &rules)?,
        Adjustment::Tranche(p) => tranche::calculate(&snapshot.employment.person_id, p, &limits)?,
    };
    Ok(AdjustmentPlan {
        pack_sha256,
        effects,
    })
}
