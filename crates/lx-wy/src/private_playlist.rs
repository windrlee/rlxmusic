//! Keep an optional playlist credential out of shared cookies, redirects and diagnostics.
use super::{EAPI_BATCH, UA_LINUX};
use lx_core::{
    reqwest::{
        header::{HeaderValue, COOKIE},
        redirect::Policy,
        Client,
    },
    *,
};
use std::time::Duration;

pub(super) fn credential(value: &str) -> Result<String> {
    if value.is_empty()
        || value.len() > 4096
        || !value
            .bytes()
            .all(|c| c.is_ascii_graphic() && !matches!(c, b';' | b',' | b'"' | b'\\' | b'#'))
    {
        bail!("Invalid playlist credential");
    }
    Ok(format!("MUSIC_U={value}"))
}

fn request(params: &str, cookie: &str) -> Result<reqwest::RequestBuilder> {
    let mut header =
        HeaderValue::from_str(cookie).map_err(|_| anyhow!("Invalid playlist credential"))?;
    header.set_sensitive(true);
    Ok(Client::builder()
        .https_only(true)
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(20))
        .user_agent(UA_LINUX)
        .build()?
        .post(EAPI_BATCH)
        .header("Origin", "https://music.163.com")
        .header(COOKIE, header)
        .form(&[("params", params)]))
}

pub(super) async fn fetch(params: &str, cookie: &str) -> Result<Value> {
    let response = request(params, cookie)?
        .send()
        .await
        .map_err(|_| anyhow!("Private playlist request failed"))?;
    if !response.status().is_success() {
        bail!(
            "Private playlist unavailable ({})",
            response.status().as_u16()
        );
    }
    let body = response
        .json::<Value>()
        .await
        .map_err(|_| anyhow!("Invalid private playlist data"))?;
    if body["code"].as_i64() != Some(200) {
        bail!("Private playlist unavailable");
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credentials_are_isolated() {
        for token in ["", "a;b", "a\nb", "a###b", "a b", "a,b"] {
            assert!(credential(token).is_err());
        }
        let cookie = credential("fixture-123==").unwrap();
        let req = request("fixture", &cookie).unwrap().build().unwrap();
        assert_eq!(req.url().as_str(), EAPI_BATCH);
        assert!(req.headers()[COOKIE].is_sensitive());
        assert!(!format!("{req:?}").contains("fixture-123"));
    }
}
