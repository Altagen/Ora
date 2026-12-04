use anyhow::{Context, Result};
use reqwest::{Client, Response};
use std::net::{IpAddr, ToSocketAddrs};
use std::time::Duration;

use crate::config::security_config::NetworkSecurityConfig;

pub struct HttpClient {
    client: Client,
    /// The network policy every request — and every redirect hop — is held to.
    net: NetworkSecurityConfig,
}

impl HttpClient {
    pub fn new() -> Result<Self> {
        let config = crate::config::SecurityConfig::load().unwrap_or_default();
        Self::with_policy(config.network)
    }

    /// A client held to an explicit policy, rather than the one in security.toml.
    pub fn with_policy(net: NetworkSecurityConfig) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(net.timeout_seconds))
            // Use curl-like user agent for better compatibility with websites
            // that serve different content based on user agent
            .user_agent("curl/8.0.0")
            // reqwest would follow up to ten redirects on its own, and only the first URL
            // had been checked: a public URL could send the request to 127.0.0.1 or a
            // private address. `get` follows them itself, one hop at a time, each one
            // through the same checks as the first.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("Failed to create HTTP client")?;

        Ok(Self { client, net })
    }

    #[cfg(test)]
    /// Validates URL for security before making requests, under the security config's
    /// network policy.
    fn validate_url(url: &str) -> Result<url::Url> {
        let config = crate::config::SecurityConfig::load().unwrap_or_default();
        Self::validate_url_with(url, &config.network)
    }

    /// The checks themselves, against an explicit policy.
    ///
    /// Each address class answers to its own setting. Loopback used to be refused here
    /// whatever `block_localhost` said, and again as a "private" range, so the setting
    /// changed nothing — and a test could not serve a package from 127.0.0.1. The
    /// defaults still block all four classes.
    fn validate_url_with(url: &str, net: &NetworkSecurityConfig) -> Result<url::Url> {
        let parsed = url::Url::parse(url).context(format!("Invalid URL: {}", url))?;

        // Only allow HTTP and HTTPS schemes, whatever the config lists
        let scheme = parsed.scheme();
        if !matches!(scheme, "http" | "https") {
            anyhow::bail!(
                "Unsupported URL scheme '{}'. Only HTTP(S) is allowed for security reasons.",
                scheme
            );
        }
        // …and of those, only what the policy allows. Both settings were shown by
        // `ora security` and read by nothing; a redirect hop goes through here too, so
        // `https_only` also refuses a redirect down to plain http.
        if !net
            .allowed_schemes
            .iter()
            .any(|s| s.eq_ignore_ascii_case(scheme))
        {
            anyhow::bail!(
                "'{}://' is not in network.allowed_schemes ({:?}): {}",
                scheme,
                net.allowed_schemes,
                url
            );
        }
        if net.https_only && scheme != "https" {
            anyhow::bail!("network.https_only refuses a plain http URL: {}", url);
        }

        let host = match parsed.host() {
            Some(host) => host,
            None => anyhow::bail!("URL must have a valid host"),
        };
        let ip: Option<IpAddr> = match host {
            url::Host::Ipv4(v4) => Some(IpAddr::V4(v4)),
            url::Host::Ipv6(v6) => Some(IpAddr::V6(v6)),
            url::Host::Domain(_) => None,
        };
        let domain = match host {
            url::Host::Domain(d) => Some(d),
            _ => None,
        };
        let is_localhost_name = domain.is_some_and(|d| d.eq_ignore_ascii_case("localhost"));

        // Metadata endpoints first: no trusted_hosts entry opens them.
        if let Some(ip) = ip {
            if net.block_metadata_endpoints && Self::is_metadata_ip(&ip) {
                anyhow::bail!(
                    "Access to cloud metadata endpoints is not allowed for security reasons"
                );
            }
        }
        if Self::is_trusted(net, domain, ip) {
            log::debug!("{} is in network.trusted_hosts", url);
            return Ok(parsed);
        }

        if net.block_localhost && (is_localhost_name || ip.is_some_and(|ip| ip.is_loopback())) {
            anyhow::bail!(
                "Access to localhost is not allowed for security reasons \
                 (list it in network.trusted_hosts to allow it)"
            );
        }
        if let Some(ip) = ip {
            if net.block_link_local && Self::is_link_local_ip(&ip) {
                anyhow::bail!("Access to link-local addresses is not allowed for security reasons");
            }
            if net.block_private_ips && Self::is_private_ip(&ip) {
                anyhow::bail!(
                    "Access to private IP addresses is not allowed for security reasons: {} \
                     (list it in network.trusted_hosts to allow it)",
                    ip
                );
            }
        }

        Ok(parsed)
    }

    fn is_metadata_ip(ip: &IpAddr) -> bool {
        matches!(ip, IpAddr::V4(v4) if v4.octets() == [169, 254, 169, 254])
    }

    /// Whether `network.trusted_hosts` names this host — by name, by IP, or by a CIDR
    /// range containing the IP. A name matches exactly (case-insensitive, a trailing dot
    /// ignored): `nexus.lan` does not trust `evil.nexus.lan`.
    fn is_trusted(net: &NetworkSecurityConfig, domain: Option<&str>, ip: Option<IpAddr>) -> bool {
        let domain = domain.map(|d| d.trim_end_matches('.'));
        net.trusted_hosts.iter().any(|entry| {
            let entry = entry.trim();
            if let Some((base, prefix)) = entry.split_once('/') {
                return match (ip, base.parse::<IpAddr>(), prefix.parse::<u8>()) {
                    (Some(ip), Ok(base), Ok(prefix)) => Self::in_cidr(ip, base, prefix),
                    _ => false,
                };
            }
            if let Ok(entry_ip) = entry
                .trim_matches(|c| c == '[' || c == ']')
                .parse::<IpAddr>()
            {
                return ip == Some(entry_ip);
            }
            domain.is_some_and(|d| d.eq_ignore_ascii_case(entry.trim_end_matches('.')))
        })
    }

    /// `ip` within `base/prefix`. A family mismatch or an out-of-range prefix is no match.
    fn in_cidr(ip: IpAddr, base: IpAddr, prefix: u8) -> bool {
        match (ip, base) {
            (IpAddr::V4(ip), IpAddr::V4(base)) if prefix <= 32 => {
                let mask = if prefix == 0 {
                    0
                } else {
                    u32::MAX << (32 - prefix)
                };
                u32::from(ip) & mask == u32::from(base) & mask
            }
            (IpAddr::V6(ip), IpAddr::V6(base)) if prefix <= 128 => {
                let mask = if prefix == 0 {
                    0
                } else {
                    u128::MAX << (128 - prefix)
                };
                u128::from(ip) & mask == u128::from(base) & mask
            }
            _ => false,
        }
    }

    /// Checks if an IP address is in a private range. Loopback is not one: it has its
    /// own setting, `block_localhost`.
    fn is_private_ip(ip: &IpAddr) -> bool {
        match ip {
            IpAddr::V4(ipv4) => {
                // 10.0.0.0/8
                ipv4.octets()[0] == 10
                    // 172.16.0.0/12
                    || (ipv4.octets()[0] == 172 && (ipv4.octets()[1] >= 16 && ipv4.octets()[1] <= 31))
                    // 192.168.0.0/16
                    || (ipv4.octets()[0] == 192 && ipv4.octets()[1] == 168)
            }
            IpAddr::V6(ipv6) => {
                // fc00::/7 (Unique Local Addresses)
                (ipv6.segments()[0] & 0xfe00) == 0xfc00
            }
        }
    }

    /// Validate DNS resolution to prevent DNS rebinding attacks
    ///
    /// **SECURITY**: DNS rebinding attack works by:
    /// 1. Attacker returns safe public IP on first DNS lookup
    /// 2. DNS TTL expires quickly (e.g., 1 second)
    /// 3. On second lookup, attacker returns private IP (e.g., 127.0.0.1)
    /// 4. Application makes request to private IP thinking it's safe
    ///
    /// This function re-resolves DNS just before making the request and validates
    /// that all resolved IPs are safe.
    fn validate_dns_resolution(url: &url::Url, net: &NetworkSecurityConfig) -> Result<()> {
        // Check if DNS validation is enabled
        if !net.validate_dns_resolution {
            log::warn!("DNS validation is disabled - vulnerable to DNS rebinding attacks");
            return Ok(());
        }

        // Get hostname
        let host = url.host_str().context("URL must have a valid host")?;

        // A trusted name may resolve to a private address — that is what listing it is
        // for. Metadata stays refused below whatever the name.
        let name_trusted = Self::is_trusted(net, Some(host), None);

        // If host is already an IP address, validate it directly
        if let Ok(ip) = host.parse::<IpAddr>() {
            if net.block_metadata_endpoints && Self::is_metadata_ip(&ip) {
                anyhow::bail!("Access to cloud metadata endpoints is blocked: {}", ip);
            }
            if Self::is_trusted(net, None, Some(ip)) {
                return Ok(());
            }
            if net.block_localhost && ip.is_loopback() {
                anyhow::bail!("Access to localhost IP is blocked: {}", ip);
            }
            if net.block_private_ips && Self::is_private_ip(&ip) {
                anyhow::bail!("Access to private IP is blocked: {}", ip);
            }
            return Ok(());
        }

        // Resolve hostname to IP addresses
        let port = url.port_or_known_default().unwrap_or(80);
        let socket_addr = format!("{}:{}", host, port);

        let resolved_ips: Vec<IpAddr> = match socket_addr.to_socket_addrs() {
            Ok(addrs) => addrs.map(|addr| addr.ip()).collect(),
            Err(e) => {
                log::warn!("DNS resolution failed for {}: {}", host, e);
                anyhow::bail!("DNS resolution failed for {}: {}", host, e);
            }
        };

        if resolved_ips.is_empty() {
            anyhow::bail!("DNS resolution returned no IP addresses for {}", host);
        }

        log::debug!("DNS resolved {} to IPs: {:?}", host, resolved_ips);

        // Validate each resolved IP
        for ip in resolved_ips {
            // Cloud metadata: refused whatever trusted_hosts says.
            if net.block_metadata_endpoints && Self::is_metadata_ip(&ip) {
                anyhow::bail!(
                    "SSRF attack detected: hostname '{}' resolved to cloud metadata endpoint {}",
                    host,
                    ip
                );
            }
            if name_trusted || Self::is_trusted(net, None, Some(ip)) {
                continue;
            }

            // Check for localhost
            if net.block_localhost && ip.is_loopback() {
                log::error!("❌ DNS rebinding attack detected!");
                log::error!("Hostname '{}' resolved to localhost IP: {}", host, ip);
                anyhow::bail!(
                    "DNS rebinding attack detected: hostname '{}' resolved to localhost IP {}",
                    host,
                    ip
                );
            }

            // Check for private IPs
            if net.block_private_ips && Self::is_private_ip(&ip) {
                log::error!("❌ DNS rebinding attack detected!");
                log::error!("Hostname '{}' resolved to private IP: {}", host, ip);
                anyhow::bail!(
                    "DNS rebinding attack detected: hostname '{}' resolved to private IP {}",
                    host,
                    ip
                );
            }

            // Check for link-local addresses
            if net.block_link_local && Self::is_link_local_ip(&ip) {
                log::error!("❌ DNS rebinding attack detected!");
                log::error!("Hostname '{}' resolved to link-local IP: {}", host, ip);
                anyhow::bail!(
                    "DNS rebinding attack detected: hostname '{}' resolved to link-local IP {}",
                    host,
                    ip
                );
            }

            // Check for cloud metadata endpoints
            if net.block_metadata_endpoints
                && matches!(ip, IpAddr::V4(ipv4) if ipv4.octets() == [169, 254, 169, 254])
            {
                log::error!("❌ SSRF attack attempt detected!");
                log::error!(
                    "Hostname '{}' resolved to cloud metadata endpoint: {}",
                    host,
                    ip
                );
                anyhow::bail!(
                    "SSRF attack detected: hostname '{}' resolved to cloud metadata endpoint {}",
                    host,
                    ip
                );
            }
        }

        Ok(())
    }

    /// Check if IP is link-local
    fn is_link_local_ip(ip: &IpAddr) -> bool {
        match ip {
            IpAddr::V4(ipv4) => {
                // 169.254.0.0/16
                ipv4.octets()[0] == 169 && ipv4.octets()[1] == 254
            }
            IpAddr::V6(ipv6) => {
                // fe80::/10
                let segments = ipv6.segments();
                (segments[0] & 0xffc0) == 0xfe80
            }
        }
    }

    /// GET `url`, following redirects one hop at a time.
    ///
    /// Every hop's target goes through `validate_url_with` and the DNS check before it is
    /// requested, so a redirect cannot reach an address the first URL could not.
    /// `allow_redirects = false` refuses the first redirect; `max_redirects` caps the
    /// chain.
    pub async fn get(&self, url: &str) -> Result<Response> {
        let mut current = Self::validate_url_with(url, &self.net)?;
        let mut hops = 0usize;
        loop {
            // SECURITY: DNS rebinding protection, re-validated just before each request
            Self::validate_dns_resolution(&current, &self.net)?;

            let response = self
                .client
                .get(current.clone())
                .send()
                .await
                .context(format!("Failed to GET {}", current))?;

            let status = response.status().as_u16();
            if !matches!(status, 301 | 302 | 303 | 307 | 308) {
                return Ok(response);
            }

            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .context(format!(
                    "{} answered {} without a usable Location header",
                    current, status
                ))?;
            let next = current.join(location).context(format!(
                "Invalid redirect target from {}: {}",
                current, location
            ))?;

            if !self.net.allow_redirects {
                anyhow::bail!(
                    "{} redirects to {}, and redirects are refused \
                     (network.allow_redirects = false in security.toml)",
                    current,
                    next
                );
            }
            hops += 1;
            if hops > self.net.max_redirects {
                anyhow::bail!(
                    "{} redirected more than {} times (network.max_redirects in security.toml)",
                    url,
                    self.net.max_redirects
                );
            }
            log::debug!("Redirect {}: {} -> {}", hops, current, next);
            current = Self::validate_url_with(next.as_str(), &self.net)
                .context(format!("Refused the redirect from {}", current))?;
        }
    }

    /// Download `url` to `dest`, refusing more than `network.max_download_size` bytes.
    ///
    /// The body is counted as it arrives: a `Content-Length` can be absent or wrong, and
    /// reading the whole body into memory first put no bound on it at all. A refused or
    /// failed download leaves no partial file behind.
    pub async fn download_file(&self, url: &str, dest: &std::path::Path) -> Result<()> {
        self.download_file_with_progress(url, dest, None)
            .await
            .map(|_| ())
    }

    /// [`download_file`](Self::download_file), advancing `progress` as the bytes arrive.
    /// Returns how many were written.
    pub async fn download_file_with_progress(
        &self,
        url: &str,
        dest: &std::path::Path,
        progress: Option<&indicatif::ProgressBar>,
    ) -> Result<u64> {
        use tokio::io::AsyncWriteExt;
        log::debug!("Downloading {} to {:?}", url, dest);

        let mut response = self.get(url).await?;
        if !response.status().is_success() {
            anyhow::bail!("HTTP error: {}", response.status());
        }

        let limit = self.net.max_download_size;
        let too_big = |size: u64| {
            anyhow::anyhow!(
                "Download size ({} bytes) exceeds the maximum allowed ({} bytes, \
                 network.max_download_size in security.toml)",
                size,
                limit
            )
        };
        if let Some(length) = response.content_length() {
            if length > limit {
                return Err(too_big(length));
            }
            if let Some(pb) = progress {
                pb.set_length(length);
            }
        }

        let result: Result<u64> = async {
            let mut file = tokio::fs::File::create(dest)
                .await
                .context("Failed to create download file")?;
            let mut total: u64 = 0;
            while let Some(chunk) = response
                .chunk()
                .await
                .context("Failed to read response body")?
            {
                total += chunk.len() as u64;
                if total > limit {
                    return Err(too_big(total));
                }
                file.write_all(&chunk)
                    .await
                    .context("Failed to write file")?;
                if let Some(pb) = progress {
                    pb.inc(chunk.len() as u64);
                }
            }
            file.flush().await.context("Failed to write file")?;
            Ok(total)
        }
        .await;

        if result.is_err() {
            let _ = tokio::fs::remove_file(dest).await;
        }
        result
    }

    pub async fn get_text(&self, url: &str) -> Result<String> {
        let response = self.get(url).await?;

        if !response.status().is_success() {
            anyhow::bail!("HTTP error: {}", response.status());
        }

        response
            .text()
            .await
            .context("Failed to read response text")
    }

    pub async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T> {
        let response = self.get(url).await?;

        if !response.status().is_success() {
            anyhow::bail!("HTTP error: {}", response.status());
        }

        response
            .json::<T>()
            .await
            .context("Failed to parse JSON response")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_url_validation_allowed() {
        // Should allow HTTPS
        assert!(HttpClient::validate_url("https://github.com/user/repo").is_ok());

        // Should allow HTTP
        assert!(HttpClient::validate_url("http://example.com/file.tar.gz").is_ok());
    }

    #[test]
    fn test_url_validation_blocked_schemes() {
        // Should block file://
        assert!(HttpClient::validate_url("file:///etc/passwd").is_err());

        // Should block ftp://
        assert!(HttpClient::validate_url("ftp://example.com/file").is_err());

        // Should block data://
        assert!(HttpClient::validate_url("data:text/plain,hello").is_err());
    }

    #[test]
    fn test_url_validation_blocked_private_ips() {
        // Should block localhost
        assert!(HttpClient::validate_url("http://localhost/test").is_err());
        assert!(HttpClient::validate_url("http://127.0.0.1/test").is_err());

        // Should block private IPs
        assert!(HttpClient::validate_url("http://192.168.1.1/test").is_err());
        assert!(HttpClient::validate_url("http://10.0.0.1/test").is_err());
        assert!(HttpClient::validate_url("http://172.16.0.1/test").is_err());

        // Should block AWS metadata endpoint
        assert!(HttpClient::validate_url("http://169.254.169.254/latest/meta-data/").is_err());

        // Should block link-local
        assert!(HttpClient::validate_url("http://169.254.1.1/test").is_err());
    }

    #[test]
    fn test_private_ip_detection() {
        // Private ranges
        assert!(HttpClient::is_private_ip(
            &"10.0.0.1".parse().expect("valid IP")
        ));
        assert!(HttpClient::is_private_ip(
            &"192.168.1.1".parse().expect("valid IP")
        ));
        assert!(HttpClient::is_private_ip(
            &"172.16.0.1".parse().expect("valid IP")
        ));
        // Loopback is its own class, under block_localhost.
        assert!(!HttpClient::is_private_ip(
            &"127.0.0.1".parse().expect("valid IP")
        ));

        // Public IPs
        assert!(!HttpClient::is_private_ip(
            &"8.8.8.8".parse().expect("valid IP")
        ));
        assert!(!HttpClient::is_private_ip(
            &"1.1.1.1".parse().expect("valid IP")
        ));
    }

    #[test]
    fn test_each_address_class_follows_its_own_setting() {
        let defaults = NetworkSecurityConfig::default();
        for url in [
            "http://127.0.0.1:8080/x",
            "http://localhost/x",
            "http://[::1]/x",
        ] {
            assert!(
                HttpClient::validate_url_with(url, &defaults).is_err(),
                "{url}"
            );
        }

        let open_loopback = NetworkSecurityConfig {
            block_localhost: false,
            ..NetworkSecurityConfig::default()
        };
        for url in [
            "http://127.0.0.1:8080/x",
            "http://localhost/x",
            "http://[::1]/x",
        ] {
            assert!(
                HttpClient::validate_url_with(url, &open_loopback).is_ok(),
                "{url}"
            );
        }
        // Opening loopback opens nothing else.
        for url in [
            "http://10.0.0.1/x",
            "http://192.168.1.1/x",
            "http://169.254.169.254/latest",
            "http://169.254.1.1/x",
            "http://[fc00::1]/x",
            "http://[fe80::1]/x",
        ] {
            assert!(
                HttpClient::validate_url_with(url, &open_loopback).is_err(),
                "{url}"
            );
        }
    }

    /// The policy these tests serve under: everything the default blocks stays blocked,
    /// except loopback, where the mock server listens.
    fn loopback_policy() -> NetworkSecurityConfig {
        NetworkSecurityConfig {
            block_localhost: false,
            ..NetworkSecurityConfig::default()
        }
    }

    #[tokio::test]
    async fn test_a_redirect_is_followed_to_its_target() {
        let mut server = mockito::Server::new_async().await;
        let _a = server
            .mock("GET", "/a")
            .with_status(302)
            .with_header("location", "/final")
            .create_async()
            .await;
        let _f = server
            .mock("GET", "/final")
            .with_body("ok")
            .create_async()
            .await;

        let client = HttpClient::with_policy(loopback_policy()).unwrap();
        let body = client
            .get_text(&format!("{}/a", server.url()))
            .await
            .unwrap();
        assert_eq!(body, "ok");
    }

    #[tokio::test]
    async fn test_a_redirect_into_a_blocked_address_is_refused() {
        let mut server = mockito::Server::new_async().await;
        let client = HttpClient::with_policy(loopback_policy()).unwrap();
        for target in [
            "http://10.0.0.1/x",
            "http://192.168.1.1/x",
            "http://169.254.169.254/latest/meta-data/",
            "file:///etc/passwd",
        ] {
            let _m = server
                .mock("GET", "/hop")
                .with_status(302)
                .with_header("location", target)
                .create_async()
                .await;
            let err = client
                .get(&format!("{}/hop", server.url()))
                .await
                .expect_err(target);
            assert!(
                format!("{err:#}").contains("Refused the redirect"),
                "{target}: {err:#}"
            );
        }
    }

    #[tokio::test]
    async fn test_redirects_refused_when_allow_redirects_is_false() {
        let mut server = mockito::Server::new_async().await;
        let _a = server
            .mock("GET", "/a")
            .with_status(301)
            .with_header("location", "/b")
            .create_async()
            .await;
        let _b = server
            .mock("GET", "/b")
            .with_body("never")
            .create_async()
            .await;
        let client = HttpClient::with_policy(NetworkSecurityConfig {
            allow_redirects: false,
            ..loopback_policy()
        })
        .unwrap();
        let err = client
            .get(&format!("{}/a", server.url()))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("allow_redirects"), "{err}");
    }

    #[tokio::test]
    async fn test_max_redirects_caps_the_chain() {
        let mut server = mockito::Server::new_async().await;
        let mut mocks = Vec::new();
        for (from, to) in [("/r1", "/r2"), ("/r2", "/r3"), ("/r3", "/end")] {
            mocks.push(
                server
                    .mock("GET", from)
                    .with_status(307)
                    .with_header("location", to)
                    .create_async()
                    .await,
            );
        }
        mocks.push(
            server
                .mock("GET", "/end")
                .with_body("end")
                .create_async()
                .await,
        );
        let url = format!("{}/r1", server.url());

        let three = HttpClient::with_policy(NetworkSecurityConfig {
            max_redirects: 3,
            ..loopback_policy()
        })
        .unwrap();
        assert_eq!(three.get_text(&url).await.unwrap(), "end");

        let two = HttpClient::with_policy(NetworkSecurityConfig {
            max_redirects: 2,
            ..loopback_policy()
        })
        .unwrap();
        let err = two.get(&url).await.unwrap_err();
        assert!(err.to_string().contains("max_redirects"), "{err}");
    }

    #[tokio::test]
    async fn test_max_download_size_applies_with_and_without_content_length() {
        let mut server = mockito::Server::new_async().await;
        let _sized = server
            .mock("GET", "/sized")
            .with_body(vec![b'x'; 64])
            .create_async()
            .await;
        // Chunked: no Content-Length, so only counting the body can catch it.
        let _chunked = server
            .mock("GET", "/chunked")
            .with_chunked_body(|w| w.write_all(&[b'y'; 64]))
            .create_async()
            .await;
        let _small = server
            .mock("GET", "/small")
            .with_body(vec![b'z'; 8])
            .create_async()
            .await;

        let client = HttpClient::with_policy(NetworkSecurityConfig {
            max_download_size: 16,
            ..loopback_policy()
        })
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        for path in ["/sized", "/chunked"] {
            let dest = dir.path().join(path.trim_start_matches('/'));
            let err = client
                .download_file(&format!("{}{path}", server.url()), &dest)
                .await
                .expect_err(path);
            assert!(
                err.to_string().contains("max_download_size"),
                "{path}: {err}"
            );
            assert!(!dest.exists(), "{path}: no partial file is left behind");
        }
        let dest = dir.path().join("small");
        client
            .download_file(&format!("{}/small", server.url()), &dest)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), vec![b'z'; 8]);
    }

    #[test]
    fn test_https_only_and_allowed_schemes_apply() {
        let https_only = NetworkSecurityConfig {
            https_only: true,
            ..NetworkSecurityConfig::default()
        };
        assert!(HttpClient::validate_url_with("http://example.com/x", &https_only).is_err());
        assert!(HttpClient::validate_url_with("https://example.com/x", &https_only).is_ok());

        let https_listed = NetworkSecurityConfig {
            allowed_schemes: vec!["https".to_string()],
            ..NetworkSecurityConfig::default()
        };
        assert!(HttpClient::validate_url_with("http://example.com/x", &https_listed).is_err());
        assert!(HttpClient::validate_url_with("https://example.com/x", &https_listed).is_ok());

        // Listing a scheme Ora does not speak does not open it.
        let file_listed = NetworkSecurityConfig {
            allowed_schemes: vec!["https".to_string(), "file".to_string()],
            ..NetworkSecurityConfig::default()
        };
        assert!(HttpClient::validate_url_with("file:///etc/passwd", &file_listed).is_err());
    }

    #[tokio::test]
    async fn test_timeout_seconds_applies() {
        let mut server = mockito::Server::new_async().await;
        let _slow = server
            .mock("GET", "/slow")
            .with_chunked_body(|w| {
                std::thread::sleep(std::time::Duration::from_secs(3));
                w.write_all(b"late")
            })
            .create_async()
            .await;
        let client = HttpClient::with_policy(NetworkSecurityConfig {
            timeout_seconds: 1,
            ..loopback_policy()
        })
        .unwrap();
        assert!(client
            .get_text(&format!("{}/slow", server.url()))
            .await
            .is_err());
    }

    fn trusting(entries: &[&str]) -> NetworkSecurityConfig {
        NetworkSecurityConfig {
            trusted_hosts: entries.iter().map(|e| e.to_string()).collect(),
            ..NetworkSecurityConfig::default()
        }
    }

    #[test]
    fn test_trusted_hosts_match_by_name_ip_and_cidr() {
        let net = trusting(&[
            "nexus.lan",
            "192.168.1.20",
            "10.42.0.0/16",
            "fd00::/8",
            "junk/99",
        ]);
        let ip = |s: &str| Some(s.parse::<IpAddr>().unwrap());

        assert!(HttpClient::is_trusted(&net, Some("nexus.lan"), None));
        assert!(HttpClient::is_trusted(&net, Some("NEXUS.lan."), None));
        // A name is exact: a subdomain is another host.
        assert!(!HttpClient::is_trusted(&net, Some("evil.nexus.lan"), None));
        assert!(!HttpClient::is_trusted(
            &net,
            Some("nexus.lan.evil.com"),
            None
        ));

        assert!(HttpClient::is_trusted(&net, None, ip("192.168.1.20")));
        assert!(!HttpClient::is_trusted(&net, None, ip("192.168.1.21")));
        assert!(HttpClient::is_trusted(&net, None, ip("10.42.255.1")));
        assert!(!HttpClient::is_trusted(&net, None, ip("10.43.0.1")));
        assert!(HttpClient::is_trusted(&net, None, ip("fd12::1")));
        assert!(!HttpClient::is_trusted(&net, None, ip("fe80::1")));
        // A malformed entry trusts nothing rather than everything.
        assert!(!HttpClient::is_trusted(
            &trusting(&["junk/99", "/"]),
            None,
            ip("10.0.0.1")
        ));
    }

    #[test]
    fn test_trusted_hosts_open_private_addresses_but_never_metadata() {
        let net = trusting(&["192.168.1.20", "10.42.0.0/16", "nexus.lan", "127.0.0.1"]);
        for ok in [
            "http://192.168.1.20/pkg.tar.gz",
            "http://10.42.3.4:8081/repository/x.tar.gz",
            "http://nexus.lan/x",
            "http://127.0.0.1:9000/x",
        ] {
            assert!(HttpClient::validate_url_with(ok, &net).is_ok(), "{ok}");
        }
        for refused in [
            "http://192.168.1.21/x",
            "http://10.43.0.1/x",
            "http://localhost/x",
        ] {
            assert!(
                HttpClient::validate_url_with(refused, &net).is_err(),
                "{refused}"
            );
        }
        let metadata = trusting(&["169.254.169.254", "169.254.0.0/16"]);
        assert!(HttpClient::validate_url_with("http://169.254.169.254/latest", &metadata).is_err());
    }

    #[test]
    fn test_a_trusted_name_may_resolve_to_a_local_address() {
        // `localhost` resolves to loopback on every machine, so it stands in for a LAN
        // name resolving to 192.168.x here.
        let url = url::Url::parse("http://localhost/x").unwrap();
        assert!(
            HttpClient::validate_dns_resolution(&url, &NetworkSecurityConfig::default()).is_err()
        );
        assert!(HttpClient::validate_dns_resolution(&url, &trusting(&["localhost"])).is_ok());
    }

    #[tokio::test]
    async fn test_a_trusted_server_serves_and_cannot_redirect_elsewhere_private() {
        let mut server = mockito::Server::new_async().await;
        let _pkg = server
            .mock("GET", "/pkg")
            .with_body("archive")
            .create_async()
            .await;
        let _away = server
            .mock("GET", "/away")
            .with_status(302)
            .with_header("location", "http://10.0.0.1/x")
            .create_async()
            .await;
        // Loopback stays blocked by policy; only the listed address is let through.
        let client = HttpClient::with_policy(trusting(&["127.0.0.1"])).unwrap();
        assert_eq!(
            client
                .get_text(&format!("{}/pkg", server.url()))
                .await
                .unwrap(),
            "archive"
        );
        let err = client
            .get(&format!("{}/away", server.url()))
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("Refused the redirect"),
            "{err:#}"
        );
    }
}
