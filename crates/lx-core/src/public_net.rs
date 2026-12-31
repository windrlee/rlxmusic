//! Network boundary for user-supplied scripts, their requests and media URLs.
use anyhow::{bail, Result};
use reqwest::{
    dns::{Addrs, Name, Resolve, Resolving},
    redirect::Policy,
    Client, Url,
};
use std::{net::IpAddr, sync::Arc, time::Duration};

fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !(v.is_loopback()
                || v.is_private()
                || v.is_link_local()
                || v.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && matches!(b, 18 | 19))
                || (a == 192 && b == 0 && c == 0))
        }
        IpAddr::V6(v) => {
            let [a, b, ..] = v.segments();
            (0x2000..0x4000).contains(&a)
                && a != 0x2002
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
        }
    }
}

pub fn validate(url: &Url) -> Result<()> {
    let host = url
        .host_str()
        .unwrap_or("")
        .trim_matches(['[', ']'])
        .trim_end_matches('.');
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.parse::<IpAddr>().is_ok_and(|ip| !public(ip))
    {
        bail!("仅允许不含登录信息的公网 HTTP(S) 地址");
    }
    Ok(())
}

struct PublicDns;
impl Resolve for PublicDns {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .filter(|a| public(a.ip()))
                .collect::<Vec<_>>();
            if addresses.is_empty() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "非公网地址",
                )
                .into());
            }
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

pub fn client(redirects: bool) -> Result<Client> {
    let policy = if redirects {
        Policy::custom(|p| {
            if p.previous().len() >= 5
                || validate(p.url()).is_err()
                || (p.url().scheme() == "http"
                    && p.previous().iter().any(|u| u.scheme() == "https"))
            {
                p.error("重定向不符合安全要求")
            } else {
                p.follow()
            }
        })
    } else {
        Policy::none()
    };
    Ok(Client::builder()
        .no_proxy()
        .referer(false)
        .redirect(policy)
        .dns_resolver(Arc::new(PublicDns))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .build()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn url_boundary() {
        for host in [
            "127.1",
            "0.0.0.0",
            "localhost.",
            "[::1]",
            "[::ffff:127.0.0.1]",
            "10.0.0.1",
            "169.254.169.254",
            "192.168.2.2",
            "[fd00::1]",
            "172.16.1.2",
            "100.64.1.1",
        ] {
            assert!(
                validate(&Url::parse(&format!("https://{host}/")).unwrap()).is_err(),
                "{host}"
            );
        }
        assert!(validate(&Url::parse("https://example.invalid/song").unwrap()).is_ok());
    }
}

pub fn share_link(raw: &str) -> Result<reqwest::RequestBuilder> {
    let mut url = Url::parse(raw)?;
    validate(&url)?;
    url.set_scheme("https").map_err(|_| anyhow::anyhow!("无效的分享链接"))?;
    Ok(client(true)?.get(url))
}
