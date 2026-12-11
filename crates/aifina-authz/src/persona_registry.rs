//! Eight canonical business personas (`Access 01 §4`), built-in access-admin roles (`SOD-05`),
//! `|active_persona| == 1` persona mask registry, role cloning with provenance, and atomic
//! `authz_rules_version` invalidation (`0 TTL`).

use serde::{Deserialize, Serialize};

use crate::ability_catalog::AbilityBitMask;
use crate::persona_masks::build_persona_spec;

pub use crate::role_store::{
    PersonaRoleRegistry, RoleAbilityGrant, RoleKind, RoleRecord, UserRoleAssignment,
};

/// Maximum delegated expiry window for `external_auditor` (`90` days in seconds).
pub const EXTERNAL_AUDITOR_MAX_GRANT_SECS: i64 = 90 * 86_400;

/// UI row/control density mapped from the active persona (`Access 01 §4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiDensity {
    /// `44px` comfortable / touch density (`owner`, `warehouse_marketplace`).
    Comfortable,
    /// `28px` high-density keyboard-first table mode (`cfo`, `chief_accountant`, ...).
    Compact,
}

impl UiDensity {
    /// Target row/control height in logical pixels (`44` or `28`).
    #[must_use]
    pub const fn row_height_px(self) -> u16 {
        match self {
            Self::Comfortable => 44,
            Self::Compact => 28,
        }
    }
}

/// Canonical active persona identifiers (`8` business personas + `2` admin roles outside accounting).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonaId {
    /// `owner` (`builtin.owner`).
    Owner,
    /// `cfo` (`builtin.cfo`).
    Cfo,
    /// `chief_accountant` (`builtin.chief_accountant`).
    ChiefAccountant,
    /// `primary_accountant` (`builtin.accountant`).
    PrimaryAccountant,
    /// `bank_treasury_operator` (`builtin.treasury_operator`).
    BankTreasuryOperator,
    /// `hr_payroll` (`builtin.payroll_specialist`).
    HrPayroll,
    /// `warehouse_marketplace` (`builtin.warehouse_manager`).
    WarehouseMarketplace,
    /// `external_auditor` (`builtin.auditor`).
    ExternalAuditor,
    /// `org_admin` (`builtin.org_admin`).
    OrgAdmin,
    /// `instance_admin` (`builtin.instance_admin`).
    InstanceAdmin,
}

impl PersonaId {
    /// All 8 business personas.
    pub const BUSINESS_PERSONAS: [Self; 8] = [
        Self::Owner,
        Self::Cfo,
        Self::ChiefAccountant,
        Self::PrimaryAccountant,
        Self::BankTreasuryOperator,
        Self::HrPayroll,
        Self::WarehouseMarketplace,
        Self::ExternalAuditor,
    ];

    /// All 10 built-in personas (8 business + 2 access admins).
    pub const ALL: [Self; 10] = [
        Self::Owner,
        Self::Cfo,
        Self::ChiefAccountant,
        Self::PrimaryAccountant,
        Self::BankTreasuryOperator,
        Self::HrPayroll,
        Self::WarehouseMarketplace,
        Self::ExternalAuditor,
        Self::OrgAdmin,
        Self::InstanceAdmin,
    ];

    /// Canonical persona key propagated into `axioma.active_persona`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Cfo => "cfo",
            Self::ChiefAccountant => "chief_accountant",
            Self::PrimaryAccountant => "primary_accountant",
            Self::BankTreasuryOperator => "bank_treasury_operator",
            Self::HrPayroll => "hr_payroll",
            Self::WarehouseMarketplace => "warehouse_marketplace",
            Self::ExternalAuditor => "external_auditor",
            Self::OrgAdmin => "org_admin",
            Self::InstanceAdmin => "instance_admin",
        }
    }

    /// Built-in role key in `authz_role`.
    #[must_use]
    pub const fn builtin_role_key(self) -> &'static str {
        match self {
            Self::Owner => "builtin.owner",
            Self::Cfo => "builtin.cfo",
            Self::ChiefAccountant => "builtin.chief_accountant",
            Self::PrimaryAccountant => "builtin.accountant",
            Self::BankTreasuryOperator => "builtin.treasury_operator",
            Self::HrPayroll => "builtin.payroll_specialist",
            Self::WarehouseMarketplace => "builtin.warehouse_manager",
            Self::ExternalAuditor => "builtin.auditor",
            Self::OrgAdmin => "builtin.org_admin",
            Self::InstanceAdmin => "builtin.instance_admin",
        }
    }

    /// Parses either canonical persona key or `builtin.*` role key.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "owner" | "builtin.owner" => Some(Self::Owner),
            "cfo" | "builtin.cfo" => Some(Self::Cfo),
            "chief_accountant" | "builtin.chief_accountant" => Some(Self::ChiefAccountant),
            "primary_accountant" | "builtin.accountant" => Some(Self::PrimaryAccountant),
            "bank_treasury_operator" | "builtin.treasury_operator" => {
                Some(Self::BankTreasuryOperator)
            }
            "hr_payroll" | "builtin.payroll_specialist" => Some(Self::HrPayroll),
            "warehouse_marketplace" | "builtin.warehouse_manager" => {
                Some(Self::WarehouseMarketplace)
            }
            "external_auditor" | "builtin.auditor" => Some(Self::ExternalAuditor),
            "org_admin" | "builtin.org_admin" => Some(Self::OrgAdmin),
            "instance_admin" | "builtin.instance_admin" => Some(Self::InstanceAdmin),
            _ => None,
        }
    }

    /// Whether this persona is one of the 8 business accounting/operations personas.
    #[must_use]
    pub const fn is_business_persona(self) -> bool {
        !matches!(self, Self::OrgAdmin | Self::InstanceAdmin)
    }

    /// Whether this persona is a system/org access administrator (`SOD-05`).
    #[must_use]
    pub const fn is_admin_role(self) -> bool {
        matches!(self, Self::OrgAdmin | Self::InstanceAdmin)
    }

    /// Returns static persona spec (mask, density, nav rail budget, constraints).
    #[must_use]
    pub fn spec(self) -> PersonaSpec {
        build_persona_spec(self)
    }
}

/// Static definition of a persona and its UI/security mask.
#[derive(Debug, Clone)]
pub struct PersonaSpec {
    /// Persona identifier.
    pub id: PersonaId,
    /// Human-readable title.
    pub title: &'static str,
    /// UI density (`comfortable` 44px or `compact` 28px).
    pub density: UiDensity,
    /// Maximum `NAV-RAIL` sections allowed for this persona.
    pub nav_rail_limit: u8,
    /// Canonical ordered `NAV-RAIL` sections.
    pub nav_sections: &'static [&'static str],
    /// Keyboard-first navigation mode.
    pub keyboard_first: bool,
    /// Hide debit/credit GL columns from default shell (`owner`).
    pub hide_gl_debit_credit: bool,
    /// Whether this persona is scoped by `direction_id` (`warehouse_marketplace`).
    pub direction_scoped: bool,
    /// Strictly read-only (`write_tier == 0`, `external_auditor`).
    pub read_only: bool,
    /// Mandatory max grant window in days (`Some(90)` for `external_auditor`).
    pub max_grant_days: Option<u16>,
    /// Bitmask of abilities visible under this persona.
    pub ability_mask: AbilityBitMask,
}

/// Serializable server descriptor delivered to thin Flutter / React UI switchers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonaDescriptor {
    /// Canonical persona ID (`owner`, `chief_accountant`, ...).
    pub persona_id: String,
    /// Backing built-in role key (`builtin.owner`, ...).
    pub builtin_role_key: String,
    /// Display title.
    pub title: String,
    /// DTCG UI density (`comfortable` or `compact`).
    pub density: UiDensity,
    /// Row height in pixels (`44` or `28`).
    pub row_height_px: u16,
    /// `NAV-RAIL` section ceiling.
    pub nav_rail_limit: u8,
    /// Visible navigation sections.
    pub nav_sections: Vec<String>,
    /// Keyboard-first mode.
    pub keyboard_first: bool,
    /// Whether GL debit/credit accounts are hidden in this persona's cockpit.
    pub hide_gl_debit_credit: bool,
    /// Whether `payroll.sensitive.read` is present in effective abilities.
    pub read_sensitive: bool,
    /// Whether operations are restricted to assigned `direction_scope`.
    pub direction_scoped: bool,
    /// Whether strictly read-only (`external_auditor`).
    pub read_only: bool,
    /// Maximum grant expiry in days, if bounded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_grant_days: Option<u16>,
}

impl PersonaSpec {
    /// Converts this spec into a wire descriptor with server-derived `read_sensitive`.
    #[must_use]
    pub fn to_descriptor(&self, read_sensitive: bool) -> PersonaDescriptor {
        PersonaDescriptor {
            persona_id: self.id.as_str().to_owned(),
            builtin_role_key: self.id.builtin_role_key().to_owned(),
            title: self.title.to_owned(),
            density: self.density,
            row_height_px: self.density.row_height_px(),
            nav_rail_limit: self.nav_rail_limit,
            nav_sections: self.nav_sections.iter().map(|s| (*s).to_owned()).collect(),
            keyboard_first: self.keyboard_first,
            hide_gl_debit_credit: self.hide_gl_debit_credit,
            read_sensitive,
            direction_scoped: self.direction_scoped,
            read_only: self.read_only,
            max_grant_days: self.max_grant_days,
        }
    }
}
