//! Pin each feed to its official host and certificate public key before custody.
use super::Result;
use aifina_core::{OrgId, ProblemDetails};
use aifina_ports::{
    BoxFuture, EgressHttpMethod, EgressPort, EgressRequest, EgressResponse, FileCustodyPort,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::{collections::BTreeMap, process::Command};

#[derive(Deserialize)]
pub(super) struct Feed {
    pub channel: String,
    pub url: String,
    pub spki_sha256: String,
}
const CHANNELS: [(&str, &[&str]); 6] = [
    ("PRV_GOV", &["publication.pravo.gov.ru", "pravo.gov.ru"]),
    ("SOZD_DUMA", &["sozd.duma.gov.ru"]),
    ("REGULATION_ORV", &["regulation.gov.ru"]),
    ("FNS_SFND", &["nalog.gov.ru", "www.nalog.gov.ru"]),
    ("SFR_ROSSTAT_AF", &["sfr.gov.ru", "rosstat.gov.ru"]),
    ("FIAS_GAR_KBK", &["fias.nalog.ru", "budget.gov.ru"]),
];
fn official(channel: &str, url: &str) -> Option<&'static str> {
    let (host, path) = url.strip_prefix("https://")?.split_once('/')?;
    if path.contains(['\\', '#']) || url.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return None;
    }
    CHANNELS
        .iter()
        .find(|(code, _)| *code == channel)?
        .1
        .iter()
        .copied()
        .find(|allowed| *allowed == host)
}
struct PinnedHttps;
impl EgressPort for PinnedHttps {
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
                || official(&r.connector_key, &r.target_uri).is_none()
            {
                return Err(fail());
            }
            let mut pin = [0; 32];
            hex::decode_to_slice(r.tls_pin_sha256.as_deref().ok_or_else(fail)?, &mut pin)
                .map_err(|_| fail())?;
            // Disable curlrc, proxies, URL expansion and redirects. A 3xx is an unsuccessful feed.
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
pub(super) async fn ingest(
    org: &OrgId,
    feeds: &[Feed; 6],
    selected: &str,
    cas: &impl FileCustodyPort,
) -> Result<(&'static str, Vec<u8>)> {
    let mut source = None;
    for (channel, _) in CHANNELS {
        let f = feeds
            .iter()
            .find(|f| f.channel == channel)
            .ok_or("missing official channel")?;
        let host = official(channel, &f.url).ok_or("invalid official URL")?;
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
        let response = PinnedHttps.send_signed_or_pinned_request(&req).await?;
        let bytes = response.body_bytes;
        cas.put_immutable_blob(
            org,
            &bytes,
            "application/octet-stream",
            &super::hash(&bytes),
        )
        .await?;
        if channel == selected {
            source = Some((host, bytes));
        }
    }
    source.ok_or_else(|| "selected channel absent".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn law_watch_each_feed_accepts_only_its_official_authority() {
        for (code, hosts) in CHANNELS {
            for host in hosts {
                assert_eq!(official(code, &format!("https://{host}/feed")), Some(*host));
                for uri in [
                    format!("https://{host}@example.org/feed"),
                    format!("https://{host}.example.org/feed"),
                    format!("http://{host}/feed"),
                ] {
                    assert_eq!(official(code, &uri), None);
                }
            }
        }
        assert_eq!(official("FNS_SFND", "https://sozd.duma.gov.ru/feed"), None);
    }
}
