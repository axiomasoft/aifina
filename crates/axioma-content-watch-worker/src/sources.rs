//! Pin each feed to its policy-allowlisted host and certificate public key before custody.

use std::collections::BTreeMap;
use std::process::Command;

use aifina_core::{OrgId, ProblemDetails};
use aifina_ports::{
    BoxFuture, EgressHttpMethod, EgressPort, EgressRequest, EgressResponse, FileCustodyPort,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;

use super::Result;

#[derive(Deserialize)]
pub(super) struct Feed {
    pub channel: String,
    pub url: String,
    pub spki_sha256: String,
}

pub(super) fn allowlisted_host<'a>(url: &'a str, allowlisted_hosts: &[String]) -> Option<&'a str> {
    let (host, path) = url.strip_prefix("https://")?.split_once('/')?;
    if path.contains(['\\', '#']) || url.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return None;
    }
    allowlisted_hosts
        .iter()
        .any(|allowed| allowed == host)
        .then_some(host)
}

struct PinnedHttps<'a> {
    allowlisted_hosts: &'a [String],
}

impl EgressPort for PinnedHttps<'_> {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, std::result::Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let fail = || {
                ProblemDetails::from_code(
                    "aifina.regcontent.fetch_failed",
                    "official feed or its TLS pin failed",
                )
            };
            if r.method != EgressHttpMethod::Get
                || allowlisted_host(&r.target_uri, self.allowlisted_hosts).is_none()
            {
                return Err(fail());
            }
            let mut pin = [0; 32];
            hex::decode_to_slice(r.tls_pin_sha256.as_deref().ok_or_else(fail)?, &mut pin)
                .map_err(|_| fail())?;
            let reply = Command::new("/usr/bin/curl")
                .args([
                    "-q",
                    "--silent",
                    "--show-error",
                    "--fail",
                    "--globoff",
                    "--proto",
                    "=https",
                    "--noproxy",
                    "*",
                    "--max-filesize",
                    "4194304",
                    "--max-time",
                    "20",
                    "--pinnedpubkey",
                    &format!("sha256//{}", STANDARD.encode(pin)),
                    "--write-out",
                    "%{response_code}",
                    "--",
                    &r.target_uri,
                ])
                .output()
                .map_err(|_| fail())?;
            let mut bytes = reply.stdout;
            if !reply.status.success()
                || !bytes.ends_with(b"200")
                || bytes.len() <= 3
                || bytes.len() > 4_194_307
            {
                return Err(fail());
            }
            bytes.truncate(bytes.len() - 3);
            Ok(EgressResponse {
                status_code: 200,
                body_bytes: bytes,
                headers: BTreeMap::new(),
            })
        })
    }
}

pub(super) async fn ingest<'a>(
    org: &OrgId,
    feeds: &'a [Feed],
    allowlisted_hosts: &[String],
    selected: &str,
    cas: &impl FileCustodyPort,
) -> Result<(&'a str, &'a str, Vec<u8>)> {
    read_feeds(
        org,
        feeds,
        allowlisted_hosts,
        selected,
        cas,
        &PinnedHttps { allowlisted_hosts },
    )
    .await
}

async fn read_feeds<'a>(
    org: &OrgId,
    feeds: &'a [Feed],
    allowlisted_hosts: &[String],
    selected: &str,
    cas: &impl FileCustodyPort,
    client: &impl EgressPort,
) -> Result<(&'a str, &'a str, Vec<u8>)> {
    let mut source = None;
    for f in feeds {
        let host = allowlisted_host(&f.url, allowlisted_hosts).ok_or("invalid official URL")?;
        let req = EgressRequest {
            org_id: org.clone(),
            connector_key: f.channel.clone(),
            method: EgressHttpMethod::Get,
            target_uri: f.url.clone(),
            headers: BTreeMap::new(),
            body_bytes: None,
            enforce_draft_only_payload_guard: false,
            tls_pin_sha256: Some(f.spki_sha256.clone()),
        };
        let response = client.send_signed_or_pinned_request(&req).await?;
        let bytes = response.body_bytes;
        if response.status_code != 200 || bytes.is_empty() || bytes.len() > 4_194_304 {
            return Err("invalid official response".into());
        }
        cas.put_immutable_blob(
            org,
            &bytes,
            "application/octet-stream",
            &super::hash(&bytes),
        )
        .await?;
        if f.channel == selected && source.replace((host, f.url.as_str(), bytes)).is_some() {
            return Err("duplicate selected channel".into());
        }
    }
    source.ok_or_else(|| "selected channel absent".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_watch_feed_accepts_only_allowlisted_authority() {
        let hosts = vec!["official.example.org".to_owned()];
        assert_eq!(
            allowlisted_host("https://official.example.org/feed", &hosts),
            Some("official.example.org")
        );
        for uri in [
            "https://official.example.org@evil.example.org/feed",
            "https://official.example.org.evil.example.org/feed",
            "http://official.example.org/feed",
            "https://official.example.org/feed#frag",
        ] {
            assert_eq!(allowlisted_host(uri, &hosts), None);
        }
    }
}
