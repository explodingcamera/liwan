use std::{net::IpAddr, time::Duration};

use anyhow::{Result, ensure};
use serde::Deserialize;
use url::Url;

#[derive(Deserialize)]
pub(crate) struct Client {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    token_endpoint_auth_method: Option<String>,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
}

fn public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_link_local()
                || ip.is_documentation()
                || ip.is_loopback()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && ((b == 0 && c == 0) || (b == 88 && c == 99)))
                || (a == 198 && (b == 18 || b == 19)))
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..0x4000).contains(&a) && a != 0x2002 && a != 0x3fff && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
        }
    }
}

/// Fetch metadata without following redirects or resolving the host again.
pub(crate) async fn discover(id: &str, redirect: &str) -> Result<Client> {
    let url = Url::parse(id)?;
    ensure!(
        url.scheme() == "https"
            && url.path() != "/"
            && url.fragment().is_none()
            && url.query().is_none()
            && url.username().is_empty()
            && url.password().is_none(),
        "Invalid client ID"
    );
    let host = url.host_str().ok_or_else(|| anyhow::anyhow!("Missing client host"))?;
    let addresses: Vec<_> = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::net::lookup_host((host.trim_matches(['[', ']']), url.port_or_known_default().unwrap_or(443))),
    )
    .await??
    .collect();
    ensure!(!addresses.is_empty() && addresses.iter().all(|addr| public_address(addr.ip())), "Invalid client address");
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(host, &addresses)
        .timeout(Duration::from_secs(5))
        .build()?;
    let mut response = http.get(url).send().await?;
    ensure!(response.status().is_success(), "Metadata unavailable");
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(bytes.len() + chunk.len() <= 65536, "Metadata too large");
        bytes.extend_from_slice(&chunk);
    }
    Client::from_metadata(&bytes, id, redirect)
}

impl Client {
    fn from_metadata(body: &[u8], id: &str, redirect: &str) -> Result<Self> {
        let client: Self = serde_json::from_slice(body)?;
        client.validate(id, redirect)?;
        Ok(client)
    }

    fn validate(&self, id: &str, redirect: &str) -> Result<()> {
        let supports_public = match &self.token_endpoint_auth_methods_supported {
            Some(methods) => methods.iter().any(|method| method == "none"),
            None => self.token_endpoint_auth_method.as_deref().is_none_or(|method| method == "none"),
        };
        ensure!(
            supports_public
                && self.client_id == id
                && !self.client_name.trim().is_empty()
                && self.client_name.len() <= 256,
            "Invalid client metadata"
        );
        let callback = Url::parse(redirect)?;
        let loopback = matches!(callback.host(),Some(url::Host::Ipv4(ip)) if ip.is_loopback())
            || matches!(callback.host(),Some(url::Host::Ipv6(ip)) if ip.is_loopback())
            || callback.host_str() == Some("localhost");
        ensure!(
            (callback.scheme() == "https" || (callback.scheme() == "http" && loopback))
                && callback.fragment().is_none()
                && callback.username().is_empty()
                && callback.password().is_none()
                && !callback.query_pairs().any(|(key, _)| matches!(key.as_ref(), "code" | "state" | "error" | "iss"))
                && self.redirect_uris.iter().any(|uri| uri == redirect
                    || (loopback && callback.scheme() == "http" && {
                        // Native apps choose an available port on the registered loopback host.
                        let mut registered = Url::parse(uri).ok();
                        registered.as_mut().is_some_and(|url| url.set_port(callback.port()).is_ok() && *url == callback)
                    })),
            "Invalid callback"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_metadata_checks_callback_identity() {
        let id = "https://opencode.ai/oauth/opencode/client.json";
        let body = serde_json::json!({
            "client_id": id, "client_name": "OpenCode",
            "redirect_uris": ["http://127.0.0.1/callback", "https://example.com/callback"],
            "token_endpoint_auth_method": "private_key_jwt",
            "token_endpoint_auth_methods_supported": ["private_key_jwt", "none"]
        });
        let metadata =
            Client::from_metadata(body.to_string().as_bytes(), id, "http://127.0.0.1:49152/callback").unwrap();
        assert!(metadata.validate(id, "https://example.com/callback").is_ok());
        for callback in [
            "http://127.0.0.1:49152/other",
            "http://localhost:49152/callback",
            "https://example.com:8443/callback",
            "https://example.com/callback#fragment",
        ] {
            assert!(metadata.validate(id, callback).is_err(), "{callback}");
        }
        assert!(metadata.validate("https://example.com/client.json", "https://example.com/callback").is_err());
    }

    #[test]
    fn discovery_requires_a_public_address() {
        for address in [
            "0.0.0.0",
            "127.0.0.1",
            "10.0.0.1",
            "100.64.0.1",
            "169.254.169.254",
            "192.0.2.1",
            "198.18.0.1",
            "255.255.255.255",
            "::1",
            "::ffff:127.0.0.1",
            "fc00::1",
            "fe80::1",
            "2001:db8::1",
            "2002::1",
        ] {
            assert!(!public_address(address.parse().unwrap()), "{address}");
        }
        assert!(public_address("8.8.8.8".parse().unwrap()));
        assert!(public_address("2606:4700::1111".parse().unwrap()));
    }
}
