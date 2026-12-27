//! Share a deck on sealeddeck.tech. Nothing is sent before the user asks.

use std::time::Duration;

use serde_json::{Value, json};

const API: &str = "https://sealeddeck.tech/api/pools";
const HOSTS: [&str; 2] = ["sealeddeck.tech", "www.sealeddeck.tech"];
const TIMEOUT: Duration = Duration::from_secs(10);

/// True only for an https link on sealeddeck.tech. The answer's link goes to
/// the desktop's opener, which would also start local files and programs.
/// Stricter than Python: no user name or port may surround the host.
pub fn is_sealeddeck_url(url: &str) -> bool {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    scheme.eq_ignore_ascii_case("https") && HOSTS.iter().any(|h| h.eq_ignore_ascii_case(host))
}

/// Upload a deck in Arena's format and return its page. `post` sends a JSON
/// body and returns the status and the answer.
pub fn upload(
    deck: &str,
    post: impl FnOnce(&str) -> Result<(u16, String), String>,
) -> Result<String, String> {
    let (status, answer) = post(&json!({ "pool": deck }).to_string())?;
    if status != 200 {
        return Err(format!("HTTP {status}"));
    }
    let answer: Value = serde_json::from_str(&answer).map_err(|e| e.to_string())?;
    match answer["url"].as_str().filter(|url| !url.is_empty()) {
        None => Err("the answer has no link".into()),
        Some(url) if is_sealeddeck_url(url) => Ok(url.to_owned()),
        Some(url) => Err(format!("refusing to open an unexpected link: {url:?}")),
    }
}

/// The real `post` for [`upload`].
pub fn post(body: &str) -> Result<(u16, String), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .build()
        .into();
    let mut response = agent
        .post(API)
        .header("Content-Type", "application/json")
        .send(body)
        .map_err(|e| e.to_string())?;
    let text = response.body_mut().read_to_string();
    Ok((response.status().as_u16(), text.map_err(|e| e.to_string())?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_links_on_the_site_are_accepted() {
        for url in [
            "https://sealeddeck.tech/abc123",
            "https://www.sealeddeck.tech/abc123",
            "HTTPS://SealedDeck.tech/abc123",
        ] {
            assert!(is_sealeddeck_url(url), "{url}");
        }
        for url in [
            r"C:\Windows\System32\calc.exe",
            r"\\attacker\share\payload.exe",
            "file:///C:/Windows/System32/calc.exe",
            "http://sealeddeck.tech/abc123",
            "https://evil.example/sealeddeck.tech",
            "https://sealeddeck.tech.evil.example/abc123",
            "https://sealeddeck.tech@evil.example/abc123",
            r"https://evil.example\@sealeddeck.tech/abc123",
            "https://sealeddeck.tech/abc 123",
            "https://sealeddeck.tech/abc\n123",
            "",
        ] {
            assert!(!is_sealeddeck_url(url), "{url}");
        }
    }

    #[test]
    fn upload_sends_the_pool_and_returns_the_link() {
        let link = upload("Deck\n2 Shock\n", |body| {
            assert_eq!(body, r#"{"pool":"Deck\n2 Shock\n"}"#);
            Ok((200, r#"{"url":"https://sealeddeck.tech/123"}"#.into()))
        });
        assert_eq!(link.unwrap(), "https://sealeddeck.tech/123");
    }

    #[test]
    fn upload_reports_every_failure() {
        let run = |answer: Result<(u16, &str), &str>| {
            upload("", |_| {
                answer
                    .map(|(status, text)| (status, text.to_owned()))
                    .map_err(str::to_owned)
            })
            .unwrap_err()
        };
        assert_eq!(run(Err("offline")), "offline");
        assert_eq!(run(Ok((201, "{}"))), "HTTP 201");
        assert!(run(Ok((200, "{}"))).contains("no link"));
        assert!(run(Ok((200, "<html>"))).contains("expected value"));
        let unsafe_link = r#"{"url":"file:///bin/sh"}"#;
        assert!(run(Ok((200, unsafe_link))).contains("unexpected link"));
    }
}
