/// Static ability map for HR & payroll write commands.
#[must_use]
pub fn command_ability(key: &str) -> Option<&'static str> {
    match key {
        "hr.staffing_slot.create"
        | "hr.order.hire"
        | "hr.order.terminate"
        | "payroll.benefit.event"
        | "payroll.benefit.reply"
        | "hr.efs1.submit_signed" => Some("hr.order.manage"),
        "payroll.run.calculate" => Some("payroll.run.calculate"),
        "payroll.retro.recalculate"
        | "payroll.average_earnings.post"
        | "payroll.tranche.post"
        | "payroll.run.post"
        | "payroll.npd.confirm_receipt"
        | "payroll.zup.import_reflection" => Some("payroll.run.post"),
        _ => None,
    }
}

/// Static query ability map for HR & payroll read views.
#[must_use]
pub fn query_ability(key: &str) -> Option<&'static str> {
    match key {
        "hr.person.read" | "hr.employment.list" | "hr.efs1.outbox" => Some("hr.employee.read"),
        "payroll.summary.read" => Some("payroll.summary.read"),
        "payroll.register.read" | "hr.pii_vault.reveal" => Some("payroll.sensitive.read"),
        _ => None,
    }
}
