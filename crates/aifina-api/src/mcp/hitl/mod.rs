//! Stateless prepare and decision for the catalogued primary-document posting tool.
mod codec;
use super::{McpServices, catalog::ToolDefinition, claim_check::ClaimCheckUri};
use aifina_core::{
    PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ports::{HitlDecision, HumanActorProof, Proposal, StructuredDiffPreview};
use aifina_store_sqlite::adapters::hitl::{Action, Source, TOOL, denied, invalid};
use codec::{Codec, State};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, ProblemDetails>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Signed {
    source: Source,
    signature: String,
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    request_state: Option<String>,
    action: Option<String>,
    cost_account: Option<String>,
    proof_token: Option<String>,
}

async fn source(host: &McpServices<'_>, ctx: &TenantCtx, args: &Value) -> Result<Source> {
    let uri = args["vaulter_blob_ref"]
        .as_str()
        .ok_or_else(|| invalid("verified document custody reference required"))?
        .parse::<ClaimCheckUri>()
        .map_err(invalid)?;
    let blob = uri.clone().into();
    let bytes = host
        .custody
        .get_blob_stream(&ctx.org_id, &blob, Some(0), Some(262144))
        .await?;
    use sha2::{Digest, Sha256};
    if bytes.len() > 262144 || hex::encode(Sha256::digest(&bytes)) != uri.sha256_hex() {
        return Err(denied());
    }
    aifina_core::scan_json_strict(&bytes).map_err(invalid)?;
    let signed: Signed = serde_json::from_slice(&bytes).map_err(invalid)?;
    let mut vk = [0; 32];
    hex::decode_to_slice(
        std::env::var("AIFINA_HITL_SOURCE_VERIFY_KEY_HEX").map_err(|_| denied())?,
        &mut vk,
    )
    .map_err(|_| denied())?;
    let sig = Signature::from_slice(&hex::decode(signed.signature).map_err(|_| denied())?)
        .map_err(|_| denied())?;
    VerifyingKey::from_bytes(&vk)
        .map_err(|_| denied())?
        .verify_strict(
            &canonicalize_jcs_bytes(&signed.source).map_err(invalid)?,
            &sig,
        )
        .map_err(|_| denied())?;
    let s = signed.source;
    let minor = |k: &str| args[k].as_str().and_then(|v| v.parse::<i64>().ok());
    if s.org_id != ctx.org_id
        || args["expected_revision"] != s.revision
        || minor("expected_gross_minor") != Some(s.gross.minor)
        || minor("expected_vat_minor") != Some(s.vat.minor)
        || s.gross.currency != s.vat.currency
        || args["vat_rate_code"] != s.rate_code
    {
        return Err(ProblemDetails::from_code(
            "aifina.tx2.doc_amount_mismatch",
            "Signed source differs from proposed facts",
        )
        .with_status(409)
        .with_hint("Refresh the source document."));
    }
    Ok(s)
}
pub(super) async fn invoke(
    host: &McpServices<'_>,
    ctx: &TenantCtx,
    tool: &ToolDefinition<'_>,
    params: &Value,
    id: &Value,
    now: i64,
) -> Result<Value> {
    let args = &params["arguments"];
    let meta = params
        .get("_meta")
        .and_then(|v| v.get("confirmation"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let input: Input = serde_json::from_value(meta).map_err(invalid)?;
    let source = source(host, ctx, args).await?;
    let initial = args["cost_account"].as_str().ok_or_else(denied)?;
    let account = input.cost_account.as_deref().unwrap_or(initial);
    let mut edited = args.clone();
    edited["cost_account"] = json!(account);
    tool.validate_arguments(&edited)?;
    let group = source
        .postings
        .get(account)
        .ok_or_else(|| invalid("account outside signed posting alternatives"))?;
    if group.document_id.as_ref().map(|d| d.as_str()) != args["doc_id"].as_str()
        || args["accounting_date"] != group.occurred_on.to_string()
    {
        return Err(denied());
    }
    let aad = canonicalize_jcs_bytes(&(
        &ctx.tenant_id,
        &ctx.org_id,
        ctx.policy_epoch,
        ctx.staff_epoch,
        source.engagement_epoch,
        source.placement_epoch,
        TOOL,
        tool.descriptor().map_err(invalid)?,
        args,
    ))
    .map_err(invalid)?;
    let codec = Codec::load()?;
    let (state, token_digest, sealed) = if let Some(token) = input.request_state {
        let (s, d) = codec.open(&token, &aad)?;
        (s, d, token)
    } else {
        if input.action.is_some() || input.cost_account.is_some() {
            return Err(denied());
        }
        let p = Proposal {
            plan_id: PrefixedUlid::generate("pln").map_err(invalid)?,
            org_id: ctx.org_id.clone(),
            initiator_actor_id: ctx.actor_id.clone(),
            source_session_id: ctx.session_id.clone(),
            ability_key: tool.ability.to_owned(),
            target_id: PrefixedUlid::parse(args["doc_id"].as_str().ok_or_else(denied)?)
                .map_err(invalid)?,
            revision: 1,
            preview: StructuredDiffPreview {
                before: aifina_core::Money::zero(source.gross.currency),
                after: source.gross,
                rate: Some(source.rate),
                rounding_mode: source.rounding,
            },
        };
        let expires = now
            .checked_add(300)
            .and_then(|v| v.checked_mul(1000))
            .ok_or_else(denied)?;
        let s = State {
            proposal: p,
            expires,
            persona: ctx.active_role_id.clone(),
        };
        let (token, d) = codec.seal(&s, &aad)?;
        (s, d, token)
    };
    let choice = match input.action.as_deref() {
        None | Some("approve") if initial == account => HitlDecision::Approve,
        Some("reject") if initial == account => HitlDecision::Reject,
        Some("edit_and_commit") => HitlDecision::EditAndCommit {
            after: source.gross,
        },
        _ => return Err(invalid("invalid confirmation decision")),
    };
    let journal = serde_json::to_value(group).map_err(invalid)?;
    let pdp = host.authz.clone();
    let mut action = Action {
        authorize: std::sync::Arc::new(move |subject, now| {
            let (_, denial) = pdp.evaluate_and_record_trace(
                subject,
                "doc.primary.post",
                &Default::default(),
                now / 1000,
            )?;
            denial.map_or(Ok(()), Err)
        }),
        proposal: state.proposal,
        token_digest,
        expires: state.expires,
        initial_account: initial.into(),
        account: account.into(),
        source,
        choice: None,
        response: String::new(),
    };
    let challenge = action.challenge(&choice)?;
    let pending =
        aifina_authz::xpia::FrozenPlanBounds::freeze(action.proposal.clone())?.decision(&choice)?;
    let key=if let Some(op)=input.action{
        let Some(token)=input.proof_token else {
            if ctx.actor_kind!=aifina_core::ActorKind::Human || ctx.actor_id==action.proposal.initiator_actor_id || now>=state.expires/1000{return Err(denied())}
            return Ok(json!({"resultType":"input_required","requestState":sealed,"proposal":pending.plan().proposal(),"journal":journal,"challenge":challenge}))
        };
        let evidence=host.authz.with_lock(|s|s.trusted_mfa.get(&token).cloned().ok_or_else(denied))?;
        let proof=HumanActorProof{actor_user_id:ctx.actor_id.clone(),session_id:ctx.session_id.clone(),proof_token:token,issued_at_epoch_seconds:evidence.issued_at_epoch_seconds,max_age_seconds:300};
        action.choice=Some((choice,proof,evidence));
        action.response=canonicalize_jcs_string(&json!({"resultType":"completed","decision":op,"planId":action.proposal.plan_id,"revision":pending.plan().proposal().revision})).map_err(invalid)?;
        jcs_sha256_hex(&(&ctx.org_id,&ctx.actor_id,&ctx.session_id,&action.proposal.plan_id,&challenge))
    }else{
        if !matches!(id,Value::Number(_) | Value::String(_)) || action.proposal.initiator_actor_id!=ctx.actor_id || state.persona!=ctx.active_role_id{return Err(denied())}
        action.response=canonicalize_jcs_string(&json!({"resultType":"input_required","requestState":sealed,"proposal":action.proposal,"arguments":args,"journal":journal,"challenge":challenge})).map_err(invalid)?;
        jcs_sha256_hex(&(&ctx.org_id,&ctx.session_id,&ctx.actor_id,&ctx.active_role_id,TOOL,id,&aad))
    }.map_err(invalid)?;
    action.dispatch(host.command_bus, ctx, key).await
}
