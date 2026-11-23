//! Running the LLM's tool calls: each [`ToolSpec`] is an HTTP endpoint. The URL
//! comes from the user's settings, so it may only reach the public internet: a
//! portal user must not reach the server's own network through it.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use serde_json::{json, Value};
use vesper::traits::ToolSpec;

const TIMEOUT: Duration = Duration::from_secs(10);
/// The most of a reply the LLM is given.
const MAX_REPLY_BYTES: usize = 8_000;

/// The tools as the chat API wants them.
pub(crate) fn declarations(tools: &[ToolSpec]) -> Vec<Value> {
    tools
        .iter()
        .map(|t| {
            let parameters: Value = serde_json::from_str(&t.parameters).unwrap_or_else(|_| json!({ "type": "object", "properties": {} }));
            json!({ "type": "function", "function": { "name": t.name, "description": t.description, "parameters": parameters } })
        })
        .collect()
}

/// Call the tool named `name` with `arguments` (JSON text); what goes back to
/// the LLM, failures included (it can then tell the user).
pub(crate) async fn call(tools: &[ToolSpec], runner: Option<&dyn vesper::traits::ToolRunner>, name: &str, arguments: &str, allow_local: bool) -> String {
    let Some(tool) = tools.iter().find(|t| t.name == name) else {
        return json!({ "error": format!("no tool named {name}") }).to_string();
    };
    let reply = match (tool.is_http() && !(tool.background && runner.is_some()), runner) {
        (true, _) => request(tool, arguments, allow_local).await,
        (false, Some(r)) => r.run(tool, arguments).await,
        (false, None) => Err(anyhow::anyhow!("nothing here runs {} tools", tool.kind)),
    };
    match reply {
        Ok(reply) => {
            tracing::info!(target: "llm_openai", tool = name, bytes = reply.len(), "🔧 tool called");
            reply
        }
        Err(e) => {
            tracing::warn!(target: "llm_openai", tool = name, "tool failed: {e:#}");
            json!({ "error": format!("the tool failed: {e}") }).to_string()
        }
    }
}

async fn request(tool: &ToolSpec, arguments: &str, allow_local: bool) -> anyhow::Result<String> {
    let args: Value = if arguments.trim().is_empty() { json!({}) } else { serde_json::from_str(arguments)? };
    let url = reqwest::Url::parse(&tool.url)?;
    anyhow::ensure!(matches!(url.scheme(), "http" | "https"), "only http and https");
    let host = url.host_str().ok_or_else(|| anyhow::anyhow!("no host"))?.to_string();
    let port = url.port_or_known_default().ok_or_else(|| anyhow::anyhow!("no port"))?;
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.trim_matches(['[', ']']), port)).await?.collect();
    anyhow::ensure!(!addrs.is_empty(), "{host} did not resolve");
    anyhow::ensure!(allow_local || addrs.iter().all(|a| public(a.ip())), "{host} is not on the public internet");
    // Pinned to the addresses just checked; redirects could lead anywhere.
    let client = reqwest::Client::builder().timeout(TIMEOUT).redirect(reqwest::redirect::Policy::none()).resolve_to_addrs(&host, &addrs).build()?;
    let mut req = if tool.method == "GET" {
        let query: Vec<(String, String)> = args.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.as_str().map_or_else(|| v.to_string(), str::to_string))).collect();
        client.get(url).query(&query)
    } else {
        client.post(url).json(&args)
    };
    if !tool.bearer_token.trim().is_empty() {
        req = req.bearer_auth(tool.bearer_token.trim());
    }
    let reply = req.send().await?;
    let status = reply.status();
    let bytes = reply.bytes().await?;
    let body = String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_REPLY_BYTES)]).into_owned();
    anyhow::ensure!(status.is_success(), "status {status}: {body}");
    Ok(body)
}

/// An address on the public internet: not this machine, a private network, a
/// link-local one (cloud metadata lives there) or anything reserved.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, ..] = v.octets();
            !(v.is_loopback() || v.is_private() || v.is_link_local() || v.is_broadcast() || v.is_multicast() || v.is_unspecified() || v.is_documentation() || a == 0 || (a == 100 && (64..128).contains(&b)) || a >= 240)
        }
        IpAddr::V6(v) => match v.to_ipv4_mapped() {
            Some(mapped) => public(IpAddr::V4(mapped)),
            None => {
                let first = v.segments()[0];
                !(v.is_loopback() || v.is_unspecified() || v.is_multicast() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80)
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::public;

    #[test]
    fn only_the_public_internet_is_reachable() {
        for bad in ["127.0.0.1", "10.0.0.8", "172.16.0.1", "192.168.1.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "::1", "fc00::1", "fe80::1", "::ffff:127.0.0.1", "::ffff:169.254.169.254"] {
            assert!(!public(bad.parse().unwrap()), "{bad}");
        }
        for good in ["8.8.8.8", "2606:4700:4700::1111"] {
            assert!(public(good.parse().unwrap()), "{good}");
        }
    }
}
