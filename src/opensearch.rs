use std::collections::HashSet;
use std::time::Duration;

use axum::http::HeaderMap;

pub const DEFAULT_UPSTREAM_TIMEOUT: Duration = Duration::from_millis(1500);

/// Builds a shared `reqwest::Client` configured for fast, non-redirecting upstream suggestion fetches.
pub fn build_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(DEFAULT_UPSTREAM_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("failed to build HTTP client")
}

fn first_header_token<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)?
        .to_str()
        .ok()?
        .split(',')
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn is_valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 255
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']'))
}

/// Resolves the public origin (`scheme://host[:port]`) for OpenSearch templates.
/// Prefers `GOLINKS_PUBLIC_URL`, then `X-Forwarded-Proto`/`X-Forwarded-Host`, then `Host`,
/// falling back safely to `http://localhost` or `https://localhost`.
pub fn resolve_public_origin(
    configured_public_url: Option<&str>,
    headers: &HeaderMap,
    secure_cookie: bool,
) -> String {
    if let Some(url) = configured_public_url {
        let trimmed = url.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    let scheme = first_header_token(headers, "x-forwarded-proto")
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| s == "http" || s == "https")
        .unwrap_or_else(|| if secure_cookie { "https" } else { "http" }.to_string());

    let host = first_header_token(headers, "x-forwarded-host")
        .filter(|h| is_valid_host(h))
        .or_else(|| first_header_token(headers, "host").filter(|h| is_valid_host(h)))
        .unwrap_or("localhost");

    format!("{scheme}://{host}")
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Renders the OpenSearch description XML document for the resolved origin.
/// When `access_secret` is `Some(secret)` (non-empty), appends `&amp;s=<secret>` to the
/// suggestions URL template so cookie-less clients (e.g., Firefox) can identify the user.
pub fn render_opensearch_xml(origin: &str, access_secret: Option<&str>) -> String {
    let escaped_origin = xml_escape(origin.trim_end_matches('/'));
    let secret_suffix = match access_secret.map(str::trim).filter(|s| !s.is_empty()) {
        Some(secret) => format!("&amp;s={}", xml_escape(secret)),
        None => String::new(),
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<OpenSearchDescription xmlns="http://a9.com/-/spec/opensearch/1.1/">
<ShortName>Golinks</ShortName>
<Description>Search your go-links</Description>
<InputEncoding>UTF-8</InputEncoding>
<Image width="512" height="512" type="image/png">{escaped_origin}/favicon.png</Image>
<Query role="example" searchTerms="docs" />
<Url type="text/html" template="{escaped_origin}/?action=search&amp;q={{searchTerms}}"/>
<Url type="application/x-suggestions+json" template="{escaped_origin}/?action=opensearchSuggest&amp;q={{searchTerms}}{secret_suffix}"/>
</OpenSearchDescription>
"#
    )
}

/// Rewrites the OpenSearch discovery `<link>` href in the served HTML to use the full public
/// origin (`{origin}/?action=opensearch`), optionally appending `&amp;s=<secret>` when authenticated.
pub fn inject_opensearch_discovery_url(
    html: &str,
    origin: &str,
    access_secret: Option<&str>,
) -> String {
    let escaped_origin = xml_escape(origin.trim_end_matches('/'));
    let secret_suffix = match access_secret.map(str::trim).filter(|s| !s.is_empty()) {
        Some(secret) => format!("&amp;s={}", xml_escape(secret)),
        None => String::new(),
    };
    html.replace(
        "href=\"/?action=opensearch\"",
        &format!("href=\"{escaped_origin}/?action=opensearch{secret_suffix}\""),
    )
}

/// Parses an OpenSearch Suggestions JSON payload (`[query, [suggestions...], ...]`).
pub fn parse_upstream_suggestions(body: &[u8]) -> Vec<String> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(items) = value.as_array().and_then(|arr| arr.get(1)).and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Fetches OpenSearch suggestions from an upstream URL template containing `%s`.
/// Returns an empty list on any network error, timeout, non-2xx response, or malformed payload.
pub async fn fetch_upstream_suggestions(
    client: &reqwest::Client,
    template: &str,
    query: &str,
) -> Vec<String> {
    let encoded: String = form_urlencoded::byte_serialize(query.as_bytes()).collect();
    let url = template.replace("%s", &encoded);

    let resp = match client.get(&url).send().await {
        Ok(r) if r.status().is_success() => r,
        _ => return Vec::new(),
    };

    match resp.bytes().await {
        Ok(bytes) => parse_upstream_suggestions(&bytes),
        Err(_) => Vec::new(),
    }
}

/// Blends go-link keywords first with upstream suggestions, deduplicating case-insensitively
/// and capping the total length at `max_total`.
pub fn blend_suggestions(
    golink_keywords: Vec<String>,
    upstream: Vec<String>,
    max_total: usize,
) -> Vec<String> {
    if max_total == 0 {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(max_total);

    for item in golink_keywords.into_iter().chain(upstream) {
        if out.len() >= max_total {
            break;
        }
        let key = item.to_lowercase();
        if seen.insert(key) {
            out.push(item);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::http::{HeaderMap, HeaderValue};
    use axum::routing::get;
    use std::time::Duration;

    #[test]
    fn resolve_public_origin_prefers_env_then_forwarded_headers_then_host_and_rejects_malformed() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-proto",
            HeaderValue::from_static("https, http"),
        );
        headers.insert(
            "x-forwarded-host",
            HeaderValue::from_static("go.example.com, internal:8080"),
        );
        headers.insert("host", HeaderValue::from_static("fallback.example.com"));

        assert_eq!(
            resolve_public_origin(Some("https://override.example.com/"), &headers, true),
            "https://override.example.com"
        );
        assert_eq!(
            resolve_public_origin(None, &headers, false),
            "https://go.example.com"
        );

        let mut host_only = HeaderMap::new();
        host_only.insert("host", HeaderValue::from_static("go.local:8080"));
        assert_eq!(
            resolve_public_origin(None, &host_only, false),
            "http://go.local:8080"
        );
        assert_eq!(
            resolve_public_origin(None, &host_only, true),
            "https://go.local:8080"
        );

        let mut hostile = HeaderMap::new();
        hostile.insert("host", HeaderValue::from_static("evil.com\"><script>"));
        assert_eq!(
            resolve_public_origin(None, &hostile, true),
            "https://localhost"
        );
        assert_eq!(
            resolve_public_origin(None, &hostile, false),
            "http://localhost"
        );
    }

    #[test]
    fn render_opensearch_xml_includes_urls_and_escapes_special_chars() {
        let xml = render_opensearch_xml("https://go.example.com", None);
        assert!(xml.contains("<ShortName>Golinks</ShortName>"));
        assert!(xml.contains(
            "<Image width=\"512\" height=\"512\" type=\"image/png\">https://go.example.com/favicon.png</Image>"
        ));
        assert!(xml.contains("<Query role=\"example\" searchTerms=\"docs\" />"));
        assert!(xml.contains(
            "<Url type=\"text/html\" template=\"https://go.example.com/?action=search&amp;q={searchTerms}\"/>"
        ));
        assert!(xml.contains(
            "<Url type=\"application/x-suggestions+json\" template=\"https://go.example.com/?action=opensearchSuggest&amp;q={searchTerms}\"/>"
        ));
        assert!(!xml.contains("method="));
        assert!(!xml.contains("&amp;s="));

        let xml_with_secret =
            render_opensearch_xml("https://go.example.com", Some("deadbeef1234"));
        assert!(xml_with_secret.contains(
            "<Url type=\"application/x-suggestions+json\" template=\"https://go.example.com/?action=opensearchSuggest&amp;q={searchTerms}&amp;s=deadbeef1234\"/>"
        ));

        let escaped = render_opensearch_xml("https://go.example.com", Some("a&b\"<c>"));
        assert!(escaped.contains("&amp;s=a&amp;b&quot;&lt;c&gt;\""));
    }

    #[test]
    fn inject_opensearch_discovery_url_rewrites_with_full_origin_and_optional_secret() {
        let html = r#"<html><head><link rel="search" type="application/opensearchdescription+xml" title="Golinks" href="/?action=opensearch"></head><body></body></html>"#;

        let unauthed = inject_opensearch_discovery_url(html, "https://go.example.com/", None);
        assert!(unauthed.contains(r#"href="https://go.example.com/?action=opensearch""#));
        assert!(!unauthed.contains("&amp;s="));

        let authed =
            inject_opensearch_discovery_url(html, "https://go.example.com/", Some("abc123def456"));
        assert!(authed.contains(
            r#"href="https://go.example.com/?action=opensearch&amp;s=abc123def456""#
        ));
        assert!(!authed.contains(r#"href="/?action=opensearch""#));
    }

    #[test]
    fn parse_upstream_suggestions_handles_google_format_and_malformed_json() {
        let google_body = br#"["rust", ["rust lang", "rustup"], [], {"google:suggestsubtypes": []}]"#;
        assert_eq!(
            parse_upstream_suggestions(google_body),
            vec!["rust lang", "rustup"]
        );
        assert!(parse_upstream_suggestions(b"not json").is_empty());
        assert!(parse_upstream_suggestions(br#"{"error": true}"#).is_empty());
        assert!(parse_upstream_suggestions(br#"["only-one-element"]"#).is_empty());
    }

    #[test]
    fn blend_suggestions_puts_golinks_first_dedups_case_insensitively_and_caps() {
        let blended = blend_suggestions(
            vec!["Docs".to_string(), "docs/api".to_string()],
            vec![
                "docs".to_string(),
                "docker".to_string(),
                "dogs".to_string(),
                "extra".to_string(),
            ],
            4,
        );
        assert_eq!(blended, vec!["Docs", "docs/api", "docker", "dogs"]);
    }

    #[tokio::test]
    async fn fetch_upstream_suggestions_handles_ok_error_and_timeout() {
        let app = Router::new()
            .route(
                "/ok",
                get(|| async {
                    (
                        axum::http::StatusCode::OK,
                        r#"["doc", ["docker", "documentation"]]"#,
                    )
                }),
            )
            .route(
                "/err",
                get(|| async { axum::http::StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    (axum::http::StatusCode::OK, r#"["doc", ["late"]]"#)
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let _default_client = build_http_client();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(100))
            .build()
            .unwrap();

        let ok = fetch_upstream_suggestions(&client, &format!("http://{addr}/ok?q=%s"), "doc").await;
        assert_eq!(ok, vec!["docker", "documentation"]);

        let err = fetch_upstream_suggestions(&client, &format!("http://{addr}/err?q=%s"), "doc").await;
        assert!(err.is_empty());

        let slow =
            fetch_upstream_suggestions(&client, &format!("http://{addr}/slow?q=%s"), "doc").await;
        assert!(slow.is_empty());

        server.abort();
    }
}
