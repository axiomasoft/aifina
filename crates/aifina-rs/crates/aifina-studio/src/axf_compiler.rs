//! Resolve a trusted Managed Forms template against the active shell and server policy.
#![forbid(unsafe_code)]

use crate::domain::catalog_guard::CatalogGuard;
use crate::personas::AxfBinding;
use crate::personas::owner_cockpit_schema::OwnerActionCenter;
use aifina_core::{PaymentId, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::{
    CommandBus, CommandEnvelope, CommandReceipt, HumanActorProof, UiSchemaDocument,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// One active shell per resolution.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ShellPersona {
    /// Financial overview and human approval.
    Owner,
    /// Document processing and posting preview.
    ChiefAccountant,
}

impl ShellPersona {
    /// Stable Managed Forms lookup key.
    pub fn form_key(self) -> &'static str {
        match self {
            Self::Owner => "studio.owner_cockpit",
            Self::ChiefAccountant => "studio.chief_workbench",
        }
    }
}

/// The only mutations offered in these shells. The command identifies the CommandBus route.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub enum ShellCommand {
    /// Queue an unsigned payment draft for human bank sign-off.
    #[serde(rename = "bank.push_payment_order_draft")]
    PushPaymentOrderDraft,
    /// Post a primary document through the guarded document command.
    #[serde(rename = "docs.post_primary")]
    PostPrimary,
}

impl ShellCommand {
    fn persona(self) -> ShellPersona {
        match self {
            Self::PushPaymentOrderDraft => ShellPersona::Owner,
            Self::PostPrimary => ShellPersona::ChiefAccountant,
        }
    }
}

/// Closed toolbar definition. Other transports and arbitrary renderer callbacks cannot decode.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ActionDef {
    action_id: String,
    label: String,
    emphasis: Emphasis,
    command: ShellCommand,
    #[serde(default)]
    requires_human_proof: bool,
    shortcut: Option<String>,
}

#[derive(Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Emphasis {
    Primary,
    Secondary,
    Destructive,
}

/// A rendered form plus only those AXF data bindings that survived resolution.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledShell {
    /// Catalog-checked schema, with the hash of the resolved tree.
    pub document: UiSchemaDocument,
    /// Supplemental data keyed by visible node ID.
    pub bindings: BTreeMap<String, AxfBinding>,
    /// Visible nodes rendered as confirmation dialogs.
    pub dialogs: BTreeSet<String>,
    /// Mutation transport shared by the two thin renderers.
    pub mutation_port: MutationPort,
    #[serde(skip)]
    actions: BTreeMap<String, ShellCommand>,
}

/// Inputs to the two command routes. Banking confirmation is supplied only at invocation.
pub enum ShellMutation<'a> {
    /// An unsigned draft for the bank sign-off queue.
    ConfirmDraft {
        /// Saved payment order to confirm.
        order: &'a PaymentId,
        /// Step-up evidence from the authenticated payment pipeline.
        proof: &'a HumanActorProof,
        /// Current server time in seconds.
        now: i64,
        /// Opaque retry key.
        idempotency_key: String,
    },
    /// Posting payload prepared by the primary-document form.
    PostPrimary(CommandEnvelope),
}

impl CompiledShell {
    /// Dispatch a visible action via the server's authenticated command bus. The host
    /// provides the same PDP, verified MFA and commit guards as for interactive HTTP.
    pub async fn dispatch(
        &self,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        action_id: &str,
        mutation: ShellMutation<'_>,
    ) -> Result<CommandReceipt, ProblemDetails> {
        let envelope = match (self.actions.get(action_id), mutation) {
            (
                Some(ShellCommand::PushPaymentOrderDraft),
                ShellMutation::ConfirmDraft {
                    order,
                    proof,
                    now,
                    idempotency_key,
                },
            ) => OwnerActionCenter::confirmed_draft(ctx, order, proof, now, idempotency_key)?,
            (Some(ShellCommand::PostPrimary), ShellMutation::PostPrimary(command))
                if command.command_key == "docs.post_primary" =>
            {
                command
            }
            _ => {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    "Unavailable AXF action",
                ));
            }
        };
        bus.dispatch(ctx, envelope).await
    }
}

/// The write capability in the AXF contract.
#[derive(Debug, Serialize)]
pub enum MutationPort {
    /// Submit to the authenticated command pipeline.
    CommandBus,
}

/// Server-side visibility decisions, keyed by stable node and action IDs.
/// A missing grant must return false. Ancestor grants are also required.
pub struct AxfCompiler<'a> {
    /// Persona selected by the authenticated shell.
    pub persona: ShellPersona,
    /// Organization configuration and feature eligibility.
    pub eligible: &'a dyn Fn(&str) -> bool,
    /// Decision from the authenticated policy context.
    pub pdp: &'a dyn Fn(&str) -> bool,
    /// Nodes allocated space by the shell configuration.
    pub in_budget: &'a dyn Fn(&str) -> bool,
}

pub(crate) fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
}

#[derive(Default)]
struct ScreenBudget {
    sections: usize,
    widgets: usize,
    primaries: usize,
    actions: BTreeMap<String, ShellCommand>,
    ids: BTreeSet<String>,
}

impl ScreenBudget {
    fn record_id(&mut self, id: &str) -> Result<(), ProblemDetails> {
        if id.is_empty() || !self.ids.insert(id.to_owned()) {
            return Err(invalid("Empty or duplicate AXF identifier"));
        }
        Ok(())
    }
}

impl AxfCompiler<'_> {
    fn visible(&self, id: &str) -> bool {
        (self.eligible)(id) && (self.pdp)(id) && (self.in_budget)(id)
    }

    /// Compile one built-in template. Counts apply to the entire visible page.
    /// If nothing can be shown, fail closed instead of returning the unfiltered form.
    pub fn compile(
        &self,
        mut document: UiSchemaDocument,
        mut bindings: BTreeMap<String, AxfBinding>,
        mut dialogs: BTreeSet<String>,
    ) -> Result<CompiledShell, ProblemDetails> {
        if document.form_key != self.persona.form_key()
            || document.schema_json["schemaId"] != document.form_key
        {
            return Err(invalid("AXF template belongs to another persona"));
        }
        let guard = CatalogGuard::from_schema().map_err(|e| invalid(format!("{e:?}")))?;
        guard
            .validate_document(&document)
            .map_err(|e| invalid(format!("{e:?}")))?;
        let mut budget = ScreenBudget::default();
        if !self.resolve_node(
            &mut document.schema_json["root"],
            0,
            false,
            &dialogs,
            &bindings,
            &mut budget,
        )? {
            return Err(invalid("No visible AXF content"));
        }
        guard
            .validate_document(&document)
            .map_err(|e| invalid(format!("{e:?}")))?;
        document.schema_sha256 = jcs_sha256_hex(&document.schema_json).map_err(invalid)?;
        bindings.retain(|id, _| budget.ids.contains(id));
        dialogs.retain(|id| budget.ids.contains(id));
        for (id, command) in &budget.actions {
            if *command == ShellCommand::PushPaymentOrderDraft {
                dialogs.insert(id.clone());
            }
        }
        Ok(CompiledShell {
            document,
            bindings,
            dialogs,
            mutation_port: MutationPort::CommandBus,
            actions: budget.actions,
        })
    }

    fn resolve_node(
        &self,
        node: &mut Value,
        depth: usize,
        in_dialog: bool,
        dialogs: &BTreeSet<String>,
        bindings: &BTreeMap<String, AxfBinding>,
        budget: &mut ScreenBudget,
    ) -> Result<bool, ProblemDetails> {
        let id = node["id"]
            .as_str()
            .ok_or_else(|| invalid("Missing node ID"))?
            .to_owned();
        if !self.visible(&id)
            || bindings
                .get(&id)
                .is_some_and(|b| b.required_nodes().iter().any(|key| !self.visible(key)))
        {
            return Ok(false);
        }
        let is_dialog = dialogs.contains(&id);
        if is_dialog && in_dialog {
            return Err(invalid("Stacked AXF dialogs"));
        }
        let in_dialog = is_dialog || in_dialog;
        let component = node["component"]
            .as_str()
            .ok_or_else(|| invalid("Missing component"))?;
        let root = component == "AfPage";
        let section = component == "AfSection";
        let toolbar = component == "AfToolbar";
        if let Some(children) = node.get_mut("children").and_then(Value::as_array_mut) {
            let next_depth = depth + usize::from(!root);
            if next_depth > 2 {
                return Err(invalid("AXF container depth exceeds two"));
            }
            for mut child in std::mem::take(children) {
                if self
                    .resolve_node(&mut child, next_depth, in_dialog, dialogs, bindings, budget)?
                {
                    children.push(child);
                }
            }
            if children.is_empty() {
                return Ok(false);
            }
        }
        if toolbar {
            let actions = node["actions"]
                .as_array_mut()
                .ok_or_else(|| invalid("Missing toolbar actions"))?;
            for action in std::mem::take(actions) {
                let def: ActionDef = serde_json::from_value(action.clone()).map_err(invalid)?;
                if def.command.persona() != self.persona || !self.visible(&def.action_id) {
                    continue;
                }
                if def.label.is_empty()
                    || def.shortcut.as_deref() == Some("")
                    || def.requires_human_proof
                        != (def.command == ShellCommand::PushPaymentOrderDraft)
                {
                    return Err(invalid("Invalid AXF command or confirmation contract"));
                }
                if (def.requires_human_proof || dialogs.contains(&def.action_id)) && in_dialog {
                    return Err(invalid("Stacked AXF dialogs"));
                }
                budget.record_id(&def.action_id)?;
                budget.actions.insert(def.action_id, def.command);
                budget.primaries += usize::from(def.emphasis == Emphasis::Primary);
                actions.push(action);
            }
            if actions.is_empty() {
                return Ok(false);
            }
        } else if node.get("actions").is_some() {
            return Err(invalid("Actions must use a command toolbar"));
        }
        budget.record_id(&id)?;
        budget.sections += usize::from(section);
        budget.widgets += usize::from(!root && !section);
        if budget.sections > 9 || budget.widgets > 25 || budget.primaries > 1 {
            return Err(invalid(
                "AXF screen exceeds its section, widget or primary action budget",
            ));
        }
        Ok(true)
    }
}
