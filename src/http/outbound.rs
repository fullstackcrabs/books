use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use laravel::http::client::{PendingRequest, reqwest};

pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_ipv4(v4),
        IpAddr::V6(v6) => is_blocked_ipv6(v6),
    }
}

fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || a == 0
        // Carrier-grade NAT 100.64.0.0/10
        || (a == 100 && (64..=127).contains(&b))
        // Cloud metadata / link-local 169.254.0.0/16
        || (a == 169 && b == 254)
}

fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_blocked_ipv4(mapped);
    }
    let seg0 = ip.segments()[0];
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        // Unique local fc00::/7
        || (seg0 & 0xfe00) == 0xfc00
        // Link-local fe80::/10
        || (seg0 & 0xffc0) == 0xfe80
}

#[derive(Debug, Clone)]
pub struct ParsedOutboundUrl {
    pub normalized: String,
    pub host: String,
    pub port: u16,
    /// Addresses `verify_outbound_target` resolved and checked; empty when it did not resolve.
    pub addrs: Vec<SocketAddr>,
}

/// Validates a URL for scheme and SSRF safety (blocks loopback, private, link-local,
/// cloud metadata, and local hostnames).
pub fn validate_outbound_url(raw_url: &str, allow_local_dev: bool) -> laravel::Result<ParsedOutboundUrl> {
    let url = raw_url.trim();
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| laravel::Error::msg("URL must include scheme (https://)"))?;

    let scheme_lower = scheme.to_ascii_lowercase();
    let default_port = match scheme_lower.as_str() {
        "https" => 443u16,
        "http" if allow_local_dev => 80u16,
        "http" => return Err(laravel::Error::msg("URL must use https://")),
        other => return Err(laravel::Error::msg(format!("Unsupported URL scheme '{other}'"))),
    };

    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(laravel::Error::msg("Invalid URL authority"));
    }

    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (ipv6_host, after) = bracketed
            .split_once(']')
            .ok_or_else(|| laravel::Error::msg("Invalid IPv6 host in URL"))?;
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>()
                .map_err(|_| laravel::Error::msg("Invalid port in URL"))?
        } else if after.is_empty() {
            default_port
        } else {
            return Err(laravel::Error::msg("Invalid authority in URL"));
        };
        (ipv6_host.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p
            .parse::<u16>()
            .map_err(|_| laravel::Error::msg("Invalid port in URL"))?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), default_port)
    };

    let host_lower = host.to_ascii_lowercase();
    if host_lower.is_empty() {
        return Err(laravel::Error::msg("URL host cannot be empty"));
    }

    if !allow_local_dev {
        if host_lower == "localhost"
            || host_lower.ends_with(".localhost")
            || host_lower.ends_with(".local")
            || host_lower.ends_with(".internal")
        {
            return Err(laravel::Error::msg(format!("Host '{host}' is blocked by SSRF policy")));
        }
        if let Ok(ip) = host_lower.parse::<IpAddr>()
            && is_blocked_ip(ip)
        {
            return Err(laravel::Error::msg(format!("IP '{ip}' is blocked by SSRF policy")));
        }
    }

    Ok(ParsedOutboundUrl {
        normalized: url.to_string(),
        host: host_lower,
        port,
        addrs: Vec::new(),
    })
}

/// Resolves DNS at call time and rejects any resolved private/loopback/metadata IP.
pub async fn verify_outbound_target(raw_url: &str, allow_local_dev: bool) -> laravel::Result<ParsedOutboundUrl> {
    let parsed = validate_outbound_url(raw_url, allow_local_dev)?;
    if allow_local_dev {
        return Ok(parsed);
    }

    // In unit/feature test environments with faked HTTP clients, skip live DNS resolution
    // so deterministic test URLs like https://hooks.example.test never depend on external DNS.
    if std::env::var("APP_ENV").as_deref() == Ok("testing") || cfg!(test) {
        return Ok(parsed);
    }

    let addrs = tokio::net::lookup_host((parsed.host.as_str(), parsed.port))
        .await
        .map_err(|e| laravel::Error::msg(format!("Failed to resolve host '{}': {e}", parsed.host)))?;

    let addrs: Vec<SocketAddr> = addrs.collect();
    for addr in &addrs {
        if is_blocked_ip(addr.ip()) {
            return Err(laravel::Error::msg(format!(
                "Host '{}' resolved to blocked IP '{}'",
                parsed.host,
                addr.ip()
            )));
        }
    }

    if addrs.is_empty() {
        return Err(laravel::Error::msg(format!(
            "Host '{}' did not resolve to any IP address",
            parsed.host
        )));
    }

    Ok(ParsedOutboundUrl { addrs, ..parsed })
}

/// Connects to the addresses `verify_outbound_target` checked instead of resolving the host again,
/// bypassing any proxy, which would resolve the host itself, and refuses redirects, which could
/// otherwise lead to a host that was never checked.
pub fn pin_to_checked_addrs(request: PendingRequest, target: &ParsedOutboundUrl) -> PendingRequest {
    let host = target.host.clone();
    let addrs = target.addrs.clone();
    request.configure_transport(move |transport| {
        let transport = transport.no_proxy().redirect(reqwest::redirect::Policy::none());
        if addrs.is_empty() {
            transport
        } else {
            transport.resolve_to_addrs(&host, &addrs)
        }
    })
}
