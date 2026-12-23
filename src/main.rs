// SPDX-License-Identifier: AGPL-3.0-or-later

mod auth;
mod db;
mod oidc;
mod opensearch;
mod similarity;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Json, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde_json::json;

use crate::db::config::{AppConfig, AuthConfig, DbConfig};
use crate::db::{Database, DeleteLinkResult, User};
use crate::oidc::{OidcError, OidcService, build_clear_state_cookie, sanitize_next_path};

const DEFAULT_FAVICON_ICO_BYTES: &[u8] = include_bytes!("../assets/favicon.ico");
const DEFAULT_FAVICON_PNG_BYTES: &[u8] = include_bytes!("../assets/favicon.png");
const MAX_LINK_KEY_CHARS: usize = 32;
const MAX_LINK_TARGET_CHARS: usize = 512;
const MAX_TAG_CHARS: usize = 32;
const PENDING_QUERY_COOKIE_NAME: &str = "golinks_pending_query";
const PENDING_QUERY_TTL_SECS: u64 = 60;
const MAX_PENDING_QUERY_COOKIE_BYTES: usize = 2048;
const SUGGEST_CANDIDATE_LIMIT: usize = 25;
const SUGGEST_RESULT_LIMIT: usize = 3;
const OPENSEARCH_GOLINKS_LIMIT: usize = 5;
const OPENSEARCH_TOTAL_LIMIT: usize = 10;

const FALLBACK_UI_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head><meta charset="utf-8"><title>Golinks</title><link rel="search" type="application/opensearchdescription+xml" title="Golinks" href="/o"></head>
<body><p>Frontend bundle not found. Build <code>frontend/</code> and place <code>index.html</code> in <code>public/</code> or <code>frontend/dist/</code>.</p></body>
</html>"#;

#[derive(Clone)]
pub enum AuthMode {
    SingleUser { active_user_id: i32 },
    Oidc(Arc<OidcService>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CliOptions {
    verbose: bool,
}

fn parse_cli_args<I, S>(args: I) -> Result<CliOptions, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut verbose = false;
    for arg in args.into_iter().skip(1) {
        match arg.as_ref() {
            "-v" | "--verbose" => verbose = true,
            other => {
                return Err(format!(
                    "Unknown argument '{other}'. Usage: golinks [-v|--verbose]"
                ));
            }
        }
    }
    Ok(CliOptions { verbose })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RedirectKind {
    Golinks,
    EditFallbackEmpty,
    Fallback,
}

fn format_verbose_redirect_log(
    full_path: &str,
    keyword: &str,
    resolved_template: Option<&str>,
    kind: RedirectKind,
    final_redirect: &str,
) -> String {
    let resolution = match resolved_template {
        Some(template) => format!("found (template={template:?})"),
        None => "not found".to_string(),
    };
    let redirect_label = match kind {
        RedirectKind::Golinks => "golinks",
        RedirectKind::EditFallbackEmpty => "edit (fallback empty)",
        RedirectKind::Fallback => "fallback",
    };
    format!(
        "[verbose] path={full_path:?} keyword={keyword:?} resolved={resolution} redirect={redirect_label} -> {final_redirect:?}"
    )
}

#[derive(Clone)]
pub struct AppState {
    pub db: Database,
    pub auth_mode: AuthMode,
    pub session_ttl_secs: u64,
    pub secure_cookie: bool,
    pub verbose: bool,
    pub public_url: Option<String>,
    pub http_client: reqwest::Client,
    pub ui_html: Arc<String>,
}

impl AppState {
    fn is_oidc(&self) -> bool {
        matches!(self.auth_mode, AuthMode::Oidc(_))
    }
}

#[derive(Deserialize)]
struct RootQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
    next: Option<String>,
}

#[derive(Deserialize)]
struct SearchQuery {
    q: Option<String>,
}

#[derive(Deserialize)]
struct SuggestLinksQuery {
    keyword: Option<String>,
}

#[derive(Deserialize)]
struct OpenSearchQuery {
    s: Option<String>,
}

#[derive(Deserialize)]
struct OpenSearchSuggestQuery {
    q: Option<String>,
    s: Option<String>,
}

#[derive(Deserialize)]
struct LoginRequest {
    secret: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveLinkRequest {
    original_key: Option<String>,
    original_target: Option<String>,
    key: String,
    target: String,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Deserialize)]
struct DeleteLinkRequest {
    key: String,
    target: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveConfigRequest {
    fallback_search_url: String,
    #[serde(default)]
    fallback_suggestions_url: String,
}

async fn add_security_headers(request: Request<axum::body::Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert_with(|| HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

fn json_error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

fn unauthorized_json(state: &AppState) -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({
            "error": "Unauthorized",
            "oidcEnabled": state.is_oidc(),
        })),
    )
        .into_response()
}

fn with_set_cookie(mut response: Response, cookie_val: HeaderValue) -> Response {
    response.headers_mut().append(header::SET_COOKIE, cookie_val);
    response
}

fn issue_session_cookie(state: &AppState, user: &User) -> HeaderValue {
    let now = auth::current_unix_secs();
    let jwt = auth::sign_session_jwt(&user.user_name, &user.user_secret, now, state.session_ttl_secs);
    let cookie = auth::build_auth_cookie(&jwt, state.session_ttl_secs, state.secure_cookie);
    HeaderValue::from_str(&cookie).expect("valid Set-Cookie header")
}

fn build_clear_pending_query_cookie(secure: bool) -> HeaderValue {
    let secure_attr = if secure { "; Secure" } else { "" };
    let cookie = format!(
        "{PENDING_QUERY_COOKIE_NAME}=; SameSite=Lax; Path=/; Max-Age=0{secure_attr}"
    );
    HeaderValue::from_str(&cookie).expect("valid clear pending query Set-Cookie header")
}

fn build_pending_query_cookie(key: &str, rest_raw: &str, secure: bool) -> HeaderValue {
    let payload = json!({ "key": key, "rest": rest_raw });
    let mut encoded = URL_SAFE_NO_PAD.encode(payload.to_string().as_bytes());
    if encoded.len() > MAX_PENDING_QUERY_COOKIE_BYTES {
        let fallback = json!({ "key": key, "rest": "" });
        encoded = URL_SAFE_NO_PAD.encode(fallback.to_string().as_bytes());
        if encoded.len() > MAX_PENDING_QUERY_COOKIE_BYTES {
            return build_clear_pending_query_cookie(secure);
        }
    }
    let secure_attr = if secure { "; Secure" } else { "" };
    let cookie = format!(
        "{PENDING_QUERY_COOKIE_NAME}={encoded}; SameSite=Lax; Path=/; Max-Age={PENDING_QUERY_TTL_SECS}{secure_attr}"
    );
    HeaderValue::from_str(&cookie).expect("valid pending query Set-Cookie header")
}

async fn load_single_user(state: &AppState, active_user_id: i32) -> Result<User, Response> {
    match state.db.get_user_by_id(active_user_id).await {
        Ok(Some(user)) => Ok(user),
        Ok(None) => {
            eprintln!("Database error: active user id {active_user_id} not found");
            Err(json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Database error",
            ))
        }
        Err(err) => {
            eprintln!("Database error loading active user: {err}");
            Err(json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Database error",
            ))
        }
    }
}

/// Authenticates the incoming request using the `golinks_auth` HS256 JWT cookie.
/// Returns `Ok(Some((user, refreshed_set_cookie)))` on success, `Ok(None)` if unauthenticated,
/// or `Err(Response)` on database error.
async fn authenticate_session(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<(User, HeaderValue)>, Response> {
    let now = auth::current_unix_secs();
    for token in auth::extract_cookie_values(headers, auth::AUTH_COOKIE_NAME) {
        let Some((claims, signing_input, sig_bytes)) = auth::parse_unverified_jwt(token) else {
            continue;
        };
        if claims.exp <= now {
            continue;
        }
        let user = match state.db.get_user_by_name(&claims.sub).await {
            Ok(Some(u)) => u,
            Ok(None) => continue,
            Err(err) => {
                eprintln!("Database error looking up session user: {err}");
                return Err(json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Database error",
                ));
            }
        };
        if let AuthMode::SingleUser { active_user_id } = state.auth_mode {
            if user.user_id != active_user_id {
                continue;
            }
        }
        if auth::verify_jwt_signature(&signing_input, &sig_bytes, &user.user_secret) {
            let refreshed = issue_session_cookie(state, &user);
            return Ok(Some((user, refreshed)));
        }
    }
    Ok(None)
}

/// Resolves a user from a per-user OpenSearch `access_secret` query parameter (`s`).
/// Enforces `active_user_id` in single-user mode and returns `None` on empty/unknown secrets.
async fn authenticate_access_secret(state: &AppState, raw_secret: &str) -> Option<User> {
    let secret = raw_secret.trim();
    if secret.is_empty() {
        return None;
    }
    let user = match state.db.get_user_by_access_secret(secret).await {
        Ok(Some(u)) => u,
        Ok(None) => return None,
        Err(err) => {
            eprintln!("Database error looking up access_secret: {err}");
            return None;
        }
    };
    if let AuthMode::SingleUser { active_user_id } = state.auth_mode {
        if user.user_id != active_user_id {
            return None;
        }
    }
    Some(user)
}

async fn render_ui_html(
    state: &AppState,
    headers: &HeaderMap,
    user_id: Option<i32>,
) -> String {
    let origin = opensearch::resolve_public_origin(
        state.public_url.as_deref(),
        headers,
        state.secure_cookie,
    );
    let access_secret = match user_id {
        Some(uid) => match state.db.ensure_user_access_secret(uid).await {
            Ok(secret) => Some(secret),
            Err(err) => {
                eprintln!("Database error ensuring user access_secret: {err}");
                None
            }
        },
        None => None,
    };
    opensearch::inject_opensearch_discovery_url(&state.ui_html, &origin, access_secret.as_deref())
}

async fn redirect_unauthenticated(state: &AppState, uri: &Uri) -> Response {
    let next = uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or("/");
    if let AuthMode::Oidc(oidc) = &state.auth_mode {
        let sanitized = sanitize_next_path(Some(next));
        return redirect_to_oidc_login(state, oidc, &sanitized).await;
    }
    let encoded_next: String = form_urlencoded::byte_serialize(next.as_bytes()).collect();
    (
        StatusCode::FOUND,
        [(header::LOCATION, format!("/?next={encoded_next}"))],
    )
        .into_response()
}

async fn redirect_to_oidc_login(
    state: &AppState,
    oidc: &OidcService,
    next_path: &str,
) -> Response {
    match oidc.start_login(next_path, state.secure_cookie).await {
        Ok((authorize_url, set_state_cookie)) => (
            StatusCode::FOUND,
            [
                (header::LOCATION, authorize_url),
                (header::SET_COOKIE, set_state_cookie),
            ],
        )
            .into_response(),
        Err(err) => {
            eprintln!("OIDC login redirect error: {err}");
            (
                StatusCode::BAD_GATEWAY,
                "Authentication provider is temporarily unavailable. Please try again.",
            )
                .into_response()
        }
    }
}

async fn handle_oidc_callback(
    state: &AppState,
    oidc: &OidcService,
    headers: &HeaderMap,
    query: &RootQuery,
) -> Response {
    let clear_state = build_clear_state_cookie(state.secure_cookie);

    if let Some(err_code) = query.error.as_deref() {
        let desc = query.error_description.as_deref().unwrap_or("");
        eprintln!("OIDC provider returned error: {err_code} {desc}");
        return (
            StatusCode::UNAUTHORIZED,
            [(header::SET_COOKIE, clear_state)],
            format!("OIDC authentication failed: {err_code}"),
        )
            .into_response();
    }

    let (Some(code), Some(state_param)) = (query.code.as_deref(), query.state.as_deref()) else {
        return (
            StatusCode::BAD_REQUEST,
            [(header::SET_COOKIE, clear_state)],
            "Missing OIDC code or state parameter.",
        )
            .into_response();
    };

    let (username, next_path) = match oidc.complete_callback(headers, code, state_param).await {
        Ok(res) => res,
        Err(err) => {
            eprintln!("OIDC callback failed: {err}");
            let status = match err {
                OidcError::InvalidState(_) => StatusCode::BAD_REQUEST,
                OidcError::MissingUsernameClaim(_) | OidcError::InvalidUsername(_) => {
                    StatusCode::FORBIDDEN
                }
                OidcError::ProviderUnavailable(_) => StatusCode::BAD_GATEWAY,
                OidcError::TokenExchange(_) | OidcError::InvalidIdToken(_) => {
                    StatusCode::UNAUTHORIZED
                }
            };
            return (
                status,
                [(header::SET_COOKIE, clear_state)],
                "OIDC authentication failed.",
            )
                .into_response();
        }
    };

    let random_secret = auth::generate_random_user_secret();
    let user = match state.db.get_or_create_user(&username, &random_secret).await {
        Ok(u) => u,
        Err(err) => {
            eprintln!("Database error provisioning OIDC user: {err}");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::SET_COOKIE, clear_state)],
                "Database error",
            )
                .into_response();
        }
    };

    let auth_cookie = issue_session_cookie(state, &user);
    let mut response = (
        StatusCode::FOUND,
        [(header::LOCATION, next_path)],
    )
        .into_response();
    response
        .headers_mut()
        .append(header::SET_COOKIE, auth_cookie);
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&clear_state).expect("valid clear state cookie"),
    );
    response
}

fn validate_link_key(key: &str) -> Result<(), &'static str> {
    if key.is_empty() {
        return Err("Keyword must not be empty.");
    }
    if key.chars().count() > MAX_LINK_KEY_CHARS {
        return Err("Keyword must be at most 32 characters.");
    }
    if key.starts_with('/') {
        return Err("Keyword must not start with '/'.");
    }
    if key.chars().any(|c| c.is_whitespace() || c == '?' || c == '#') {
        return Err("Keyword must not contain spaces, '?', or '#'.");
    }
    Ok(())
}

fn validate_link_target(target: &str) -> Result<(), &'static str> {
    if target.is_empty() {
        return Err("Target URL must not be empty.");
    }
    if target.chars().count() > MAX_LINK_TARGET_CHARS {
        return Err("Target URL must be at most 512 characters.");
    }
    if !(target.starts_with("http://") || target.starts_with("https://")) {
        return Err("Target URL must start with http:// or https://.");
    }
    Ok(())
}

fn validate_fallback_search_url(raw: &str) -> Result<Option<String>, String> {
    validate_template_url(raw, "Fallback search URL")
}

fn validate_template_url(raw: &str, field_name: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_LINK_TARGET_CHARS {
        return Err(format!("{field_name} must be at most 512 characters."));
    }
    if !trimmed.contains("%s") {
        return Err(format!("{field_name} must contain '%s'."));
    }
    if !trimmed.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(format!(
            "{field_name} must not contain whitespace, control, or non-ASCII characters."
        ));
    }
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        || trimmed.starts_with("http:///")
        || trimmed.starts_with("https:///")
    {
        return Err(format!(
            "{field_name} must be a valid http:// or https:// URL."
        ));
    }
    let parsed = url::Url::parse(trimmed)
        .map_err(|_| format!("{field_name} must be a valid http:// or https:// URL."))?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.has_host()
        || HeaderValue::from_str(&trimmed.replace("%s", "x")).is_err()
    {
        return Err(format!(
            "{field_name} must be a valid http:// or https:// URL."
        ));
    }
    Ok(Some(trimmed.to_string()))
}

fn normalize_and_validate_tags(raw_tags: &[String]) -> Result<Vec<String>, &'static str> {
    let mut normalized = BTreeSet::new();
    for raw in raw_tags {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().any(char::is_whitespace) {
            return Err("Tags must not contain whitespace.");
        }
        let lower = trimmed.to_lowercase();
        if lower.chars().count() > MAX_TAG_CHARS {
            return Err("Each tag must be at most 32 characters.");
        }
        normalized.insert(lower);
    }
    Ok(normalized.into_iter().collect())
}

async fn handle_root_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<RootQuery>,
) -> Response {
    if let AuthMode::Oidc(oidc) = &state.auth_mode {
        if query.code.is_some() || query.error.is_some() {
            return handle_oidc_callback(&state, oidc, &headers, &query).await;
        }
        match authenticate_session(&state, &headers).await {
            Ok(Some((user, refreshed_cookie))) => {
                let html = render_ui_html(&state, &headers, Some(user.user_id)).await;
                let resp = (StatusCode::OK, Html(html)).into_response();
                with_set_cookie(resp, refreshed_cookie)
            }
            Ok(None) => {
                let next = sanitize_next_path(query.next.as_deref());
                redirect_to_oidc_login(&state, oidc, &next).await
            }
            Err(resp) => resp,
        }
    } else {
        match authenticate_session(&state, &headers).await {
            Ok(Some((user, refreshed_cookie))) => {
                let html = render_ui_html(&state, &headers, Some(user.user_id)).await;
                let resp = (StatusCode::OK, Html(html)).into_response();
                with_set_cookie(resp, refreshed_cookie)
            }
            _ => {
                let html = render_ui_html(&state, &headers, None).await;
                (StatusCode::OK, Html(html)).into_response()
            }
        }
    }
}

async fn handle_search(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    Query(query): Query<SearchQuery>,
) -> Response {
    let (user, refreshed_cookie) = match authenticate_session(&state, &headers).await {
        Ok(Some(auth_res)) => auth_res,
        Ok(None) => return redirect_unauthenticated(&state, &uri).await,
        Err(resp) => return resp,
    };

    let raw_q = query.q.as_deref().unwrap_or("");
    if raw_q.trim().is_empty() {
        let resp = (StatusCode::FOUND, [(header::LOCATION, "/".to_string())]).into_response();
        return with_set_cookie(resp, refreshed_cookie);
    }

    let full_path = uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or_else(|| uri.path());
    let trimmed_start = raw_q.trim_start();
    let (link_key, decoded_rest) = match trimmed_start.find(' ') {
        Some(idx) => (&trimmed_start[..idx], &trimmed_start[idx + 1..]),
        None => (trimmed_start, ""),
    };
    let rest_for_cookie = utf8_percent_encode(decoded_rest, NON_ALPHANUMERIC).to_string();

    resolve_and_redirect(
        &state,
        &user,
        refreshed_cookie,
        full_path,
        trimmed_start,
        link_key,
        decoded_rest,
        &rest_for_cookie,
    )
    .await
}

async fn handle_get_links(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let (user, refreshed_cookie) = match authenticate_session(&state, &headers).await {
        Ok(Some(auth_res)) => auth_res,
        Ok(None) => return unauthorized_json(&state),
        Err(resp) => return resp,
    };
    match state.db.list_links(user.user_id).await {
        Ok(payload) => {
            let resp = (StatusCode::OK, Json(payload)).into_response();
            with_set_cookie(resp, refreshed_cookie)
        }
        Err(err) => {
            eprintln!("Database error listing links: {err}");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Database error")
        }
    }
}

async fn handle_suggest_links(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SuggestLinksQuery>,
) -> Response {
    let (user, refreshed_cookie) = match authenticate_session(&state, &headers).await {
        Ok(Some(auth_res)) => auth_res,
        Ok(None) => return unauthorized_json(&state),
        Err(resp) => return resp,
    };
    let keyword = query.keyword.as_deref().unwrap_or("").trim();
    if keyword.is_empty() {
        let resp = (StatusCode::OK, Json(json!({ "suggestions": [] }))).into_response();
        return with_set_cookie(resp, refreshed_cookie);
    }
    match state
        .db
        .find_similar_link_candidates(user.user_id, keyword, SUGGEST_CANDIDATE_LIMIT)
        .await
    {
        Ok(candidates) => {
            let suggestions =
                similarity::rank_suggestions(keyword, candidates, SUGGEST_RESULT_LIMIT);
            let resp =
                (StatusCode::OK, Json(json!({ "suggestions": suggestions }))).into_response();
            with_set_cookie(resp, refreshed_cookie)
        }
        Err(err) => {
            eprintln!("Database error suggesting links for '{keyword}': {err}");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Database error")
        }
    }
}

async fn handle_get_config(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let (user, refreshed_cookie) = match authenticate_session(&state, &headers).await {
        Ok(Some(auth_res)) => auth_res,
        Ok(None) => return unauthorized_json(&state),
        Err(resp) => return resp,
    };
    match state.db.get_user_config(user.user_id).await {
        Ok(cfg) => {
            let resp = (
                StatusCode::OK,
                Json(json!({
                    "fallbackSearchUrl": cfg.fallback_search_url.unwrap_or_default(),
                    "fallbackSuggestionsUrl": cfg.fallback_suggestions_url.unwrap_or_default(),
                })),
            )
                .into_response();
            with_set_cookie(resp, refreshed_cookie)
        }
        Err(err) => {
            eprintln!("Database error loading user config: {err}");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Database error")
        }
    }
}

async fn handle_opensearch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<OpenSearchQuery>,
) -> Response {
    let origin = opensearch::resolve_public_origin(
        state.public_url.as_deref(),
        &headers,
        state.secure_cookie,
    );
    let (access_secret, refreshed_cookie) = if let Some(raw_s) = query.s.as_deref() {
        let valid = authenticate_access_secret(&state, raw_s)
            .await
            .map(|_| raw_s.trim().to_string());
        (valid, None)
    } else if let Ok(Some((user, cookie))) = authenticate_session(&state, &headers).await {
        let secret = match state.db.ensure_user_access_secret(user.user_id).await {
            Ok(s) => Some(s),
            Err(err) => {
                eprintln!("Database error ensuring user access_secret: {err}");
                None
            }
        };
        (secret, Some(cookie))
    } else {
        (None, None)
    };

    let xml = opensearch::render_opensearch_xml(&origin, access_secret.as_deref());
    let resp = (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            "application/opensearchdescription+xml; charset=utf-8",
        )],
        xml,
    )
        .into_response();
    match refreshed_cookie {
        Some(cookie) => with_set_cookie(resp, cookie),
        None => resp,
    }
}

async fn handle_opensearch_suggest(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<OpenSearchSuggestQuery>,
) -> Response {
    let raw_q = query.q.as_deref().unwrap_or("");
    let trimmed_q = raw_q.trim();
    let make_suggest_resp = |suggestions: Vec<String>| {
        let body = serde_json::to_string(&json!([raw_q, suggestions]))
            .unwrap_or_else(|_| "[\"\",[]]".to_string());
        (
            StatusCode::OK,
            [(
                header::CONTENT_TYPE,
                "application/x-suggestions+json; charset=utf-8",
            )],
            body,
        )
            .into_response()
    };

    let (user, refreshed_cookie) = if let Some(raw_s) = query.s.as_deref() {
        match authenticate_access_secret(&state, raw_s).await {
            Some(user) => (user, None),
            None => return make_suggest_resp(Vec::new()),
        }
    } else {
        match authenticate_session(&state, &headers).await {
            Ok(Some((user, cookie))) => (user, Some(cookie)),
            Ok(None) | Err(_) => return make_suggest_resp(Vec::new()),
        }
    };

    let finish = |resp: Response| match refreshed_cookie {
        Some(cookie) => with_set_cookie(resp, cookie),
        None => resp,
    };

    if trimmed_q.is_empty() {
        return finish(make_suggest_resp(Vec::new()));
    }

    let user_cfg = state
        .db
        .get_user_config(user.user_id)
        .await
        .unwrap_or_default();
    let is_single_token = !trimmed_q.chars().any(char::is_whitespace);

    let suggestions = if is_single_token {
        let db_fut = state.db.find_similar_link_candidates(
            user.user_id,
            trimmed_q,
            SUGGEST_CANDIDATE_LIMIT,
        );
        let upstream_fut = async {
            match user_cfg.fallback_suggestions_url.as_deref() {
                Some(template) => {
                    opensearch::fetch_upstream_suggestions(
                        &state.http_client,
                        template,
                        trimmed_q,
                    )
                    .await
                }
                None => Vec::new(),
            }
        };
        let (db_res, upstream) = tokio::join!(db_fut, upstream_fut);
        let golink_keywords = match db_res {
            Ok(candidates) => similarity::rank_autocomplete_keywords(
                trimmed_q,
                candidates,
                OPENSEARCH_GOLINKS_LIMIT,
            ),
            Err(err) => {
                eprintln!("Database error suggesting opensearch links for '{trimmed_q}': {err}");
                Vec::new()
            }
        };
        opensearch::blend_suggestions(golink_keywords, upstream, OPENSEARCH_TOTAL_LIMIT)
    } else {
        match user_cfg.fallback_suggestions_url.as_deref() {
            Some(template) => {
                let upstream = opensearch::fetch_upstream_suggestions(
                    &state.http_client,
                    template,
                    trimmed_q,
                )
                .await;
                opensearch::blend_suggestions(Vec::new(), upstream, OPENSEARCH_TOTAL_LIMIT)
            }
            None => Vec::new(),
        }
    };

    finish(make_suggest_resp(suggestions))
}

async fn handle_login(State(state): State<AppState>, body: Bytes) -> Response {
    let active_user_id = match state.auth_mode {
        AuthMode::SingleUser { active_user_id } => active_user_id,
        AuthMode::Oidc(_) => {
            return json_error(
                StatusCode::FORBIDDEN,
                "Password login is disabled when OIDC is enabled.",
            );
        }
    };

    let req: LoginRequest = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "Invalid JSON payload"),
    };

    let user = match load_single_user(&state, active_user_id).await {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let candidate = auth::derive_auth_token(&req.secret);
    if !auth::constant_time_eq(&candidate, &user.user_secret) {
        return json_error(StatusCode::UNAUTHORIZED, "Invalid secret.");
    }

    let cookie = issue_session_cookie(&state, &user);
    let resp = (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    with_set_cookie(resp, cookie)
}

async fn handle_save_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (user, refreshed_cookie) = match authenticate_session(&state, &headers).await {
        Ok(Some(auth_res)) => auth_res,
        Ok(None) => return unauthorized_json(&state),
        Err(resp) => return resp,
    };

    let req: SaveLinkRequest = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "Invalid JSON payload"),
    };

    let key = req.key.trim().to_string();
    let target = req.target.trim().to_string();
    if let Err(msg) = validate_link_key(&key) {
        return json_error(StatusCode::BAD_REQUEST, msg);
    }
    if let Err(msg) = validate_link_target(&target) {
        return json_error(StatusCode::BAD_REQUEST, msg);
    }

    let tags = match normalize_and_validate_tags(&req.tags) {
        Ok(t) => t,
        Err(msg) => return json_error(StatusCode::BAD_REQUEST, msg),
    };

    match state
        .db
        .save_link(
            user.user_id,
            req.original_key.as_deref(),
            req.original_target.as_deref(),
            &key,
            &target,
            &tags,
        )
        .await
    {
        Ok(payload) => {
            let resp = (StatusCode::OK, Json(payload)).into_response();
            with_set_cookie(resp, refreshed_cookie)
        }
        Err(err) => {
            eprintln!("Database error saving link: {err}");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Database error")
        }
    }
}

async fn handle_delete_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (user, refreshed_cookie) = match authenticate_session(&state, &headers).await {
        Ok(Some(auth_res)) => auth_res,
        Ok(None) => return unauthorized_json(&state),
        Err(resp) => return resp,
    };

    let req: DeleteLinkRequest = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "Invalid JSON payload"),
    };

    let key = req.key.trim();
    if key.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Keyword must not be empty.");
    }

    match state
        .db
        .delete_link(user.user_id, key, req.target.as_deref())
        .await
    {
        Ok(DeleteLinkResult::Deleted(payload)) => {
            let resp = (StatusCode::OK, Json(payload)).into_response();
            with_set_cookie(resp, refreshed_cookie)
        }
        Ok(DeleteLinkResult::NotFound) => json_error(StatusCode::NOT_FOUND, "Link not found."),
        Ok(DeleteLinkResult::Ambiguous) => json_error(
            StatusCode::BAD_REQUEST,
            "Multiple links exist for this keyword; specify target to delete.",
        ),
        Err(err) => {
            eprintln!("Database error deleting link: {err}");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Database error")
        }
    }
}

async fn handle_save_config(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (user, refreshed_cookie) = match authenticate_session(&state, &headers).await {
        Ok(Some(auth_res)) => auth_res,
        Ok(None) => return unauthorized_json(&state),
        Err(resp) => return resp,
    };

    let req: SaveConfigRequest = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "Invalid JSON payload"),
    };

    let validated_search = match validate_fallback_search_url(&req.fallback_search_url) {
        Ok(v) => v,
        Err(msg) => return json_error(StatusCode::BAD_REQUEST, msg),
    };
    let validated_suggestions = match validate_template_url(
        &req.fallback_suggestions_url,
        "Fallback suggestions URL",
    ) {
        Ok(v) => v,
        Err(msg) => return json_error(StatusCode::BAD_REQUEST, msg),
    };

    match state
        .db
        .save_user_config(
            user.user_id,
            validated_search.as_deref(),
            validated_suggestions.as_deref(),
        )
        .await
    {
        Ok(cfg) => {
            let resp = (
                StatusCode::OK,
                Json(json!({
                    "fallbackSearchUrl": cfg.fallback_search_url.unwrap_or_default(),
                    "fallbackSuggestionsUrl": cfg.fallback_suggestions_url.unwrap_or_default(),
                })),
            )
                .into_response();
            with_set_cookie(resp, refreshed_cookie)
        }
        Err(err) => {
            eprintln!("Database error saving user config: {err}");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Database error")
        }
    }
}

async fn handle_fallback(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    match authenticate_session(&state, &headers).await {
        Ok(Some((_user, refreshed_cookie))) => {
            with_set_cookie(json_error(StatusCode::NOT_FOUND, "Not found"), refreshed_cookie)
        }
        Ok(None) => {
            if let AuthMode::Oidc(oidc) = &state.auth_mode {
                let next = sanitize_next_path(uri.path_and_query().map(|pq| pq.as_str()));
                redirect_to_oidc_login(&state, oidc, &next).await
            } else {
                unauthorized_json(&state)
            }
        }
        Err(resp) => resp,
    }
}

#[allow(clippy::too_many_arguments)]
async fn resolve_and_redirect(
    state: &AppState,
    user: &User,
    refreshed_cookie: HeaderValue,
    full_path: &str,
    decoded_full_input: &str,
    link_key: &str,
    decoded_rest: &str,
    rest_raw_for_cookie: &str,
) -> Response {
    let has_param = !decoded_rest.trim().is_empty();
    let template = match state
        .db
        .get_link_target(user.user_id, link_key, has_param)
        .await
    {
        Ok(Some(t)) => t,
        Ok(None) => {
            let fallback_url = match state.db.get_user_config(user.user_id).await {
                Ok(cfg) => cfg.fallback_search_url,
                Err(err) => {
                    eprintln!("Database error loading user config: {err}");
                    return json_error(StatusCode::INTERNAL_SERVER_ERROR, "Database error");
                }
            };
            if let Some(fallback_template) = fallback_url {
                let target =
                    build_fallback_redirect_target(&fallback_template, decoded_full_input);
                if state.verbose {
                    eprintln!(
                        "{}",
                        format_verbose_redirect_log(
                            full_path,
                            link_key,
                            None,
                            RedirectKind::Fallback,
                            &target,
                        )
                    );
                }
                let resp = (StatusCode::FOUND, [(header::LOCATION, target)]).into_response();
                return with_set_cookie(resp, refreshed_cookie);
            }

            let encoded_key = utf8_percent_encode(link_key, NON_ALPHANUMERIC).to_string();
            let edit_location = format!("/#/edit/{encoded_key}");
            if state.verbose {
                eprintln!(
                    "{}",
                    format_verbose_redirect_log(
                        full_path,
                        link_key,
                        None,
                        RedirectKind::EditFallbackEmpty,
                        &edit_location,
                    )
                );
            }
            let resp = (StatusCode::FOUND, [(header::LOCATION, edit_location)]).into_response();
            let pending_cookie =
                build_pending_query_cookie(link_key, rest_raw_for_cookie, state.secure_cookie);
            let resp = with_set_cookie(resp, refreshed_cookie);
            return with_set_cookie(resp, pending_cookie);
        }
        Err(err) => {
            eprintln!("Database error looking up link '{}': {err}", link_key);
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "Database error");
        }
    };

    let (target, redirect_kind) = if has_param {
        let encoded_rest: String =
            form_urlencoded::byte_serialize(decoded_rest.as_bytes()).collect();
        (template.replace("%s", &encoded_rest), RedirectKind::Golinks)
    } else {
        (template.clone(), RedirectKind::Golinks)
    };

    if state.verbose {
        eprintln!(
            "{}",
            format_verbose_redirect_log(
                full_path,
                link_key,
                Some(&template),
                redirect_kind,
                &target,
            )
        );
    }

    let resp = (StatusCode::FOUND, [(header::LOCATION, target)]).into_response();
    with_set_cookie(resp, refreshed_cookie)
}

fn build_fallback_redirect_target(fallback_template: &str, decoded_input: &str) -> String {
    let encoded_input: String =
        form_urlencoded::byte_serialize(decoded_input.as_bytes()).collect();
    fallback_template.replace("%s", &encoded_input)
}

async fn handle_favicon_ico() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "image/x-icon"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        Bytes::from_static(DEFAULT_FAVICON_ICO_BYTES),
    )
        .into_response()
}

async fn handle_favicon_png() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        Bytes::from_static(DEFAULT_FAVICON_PNG_BYTES),
    )
        .into_response()
}

pub fn build_router(state: AppState) -> Router {
    let api_router = Router::new()
        .route("/getLinks", get(handle_get_links))
        .route("/suggestLinks", get(handle_suggest_links))
        .route("/getConfig", get(handle_get_config))
        .route("/login", post(handle_login))
        .route("/saveLink", post(handle_save_link))
        .route("/deleteLink", post(handle_delete_link))
        .route("/saveConfig", post(handle_save_config));

    Router::new()
        .route("/", get(handle_root_get))
        .route("/favicon.ico", get(handle_favicon_ico))
        .route("/favicon.png", get(handle_favicon_png))
        .route("/g", get(handle_search))
        .route("/o", get(handle_opensearch))
        .route("/s", get(handle_opensearch_suggest))
        .nest("/a", api_router)
        .fallback(handle_fallback)
        .layer(middleware::from_fn(add_security_headers))
        .with_state(state)
}

fn parse_bool_env(name: &str, default: bool) -> bool {
    match std::env::var(name) {
        Ok(val) => !matches!(
            val.trim().to_ascii_lowercase().as_str(),
            "false" | "0" | "no" | "off"
        ),
        Err(_) => default,
    }
}

fn load_ui_html() -> Arc<String> {
    let candidates = [
        std::env::var("GOLINKS_UI_FILE").ok().map(PathBuf::from),
        Some(PathBuf::from("public/index.html")),
        Some(PathBuf::from("frontend/dist/index.html")),
    ];

    for path in candidates.into_iter().flatten() {
        if let Ok(html) = std::fs::read_to_string(&path) {
            eprintln!("Loaded UI bundle from {}", path.display());
            return Arc::new(html);
        }
    }

    eprintln!("Warning: UI bundle not found; serving fallback page on /");
    Arc::new(FALLBACK_UI_HTML.to_string())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[tokio::main]
async fn main() {
    let cli = match parse_cli_args(std::env::args()) {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("Startup failed: {err}");
            std::process::exit(1);
        }
    };

    let app_cfg = match AppConfig::from_env() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("Startup failed: {err}");
            std::process::exit(1);
        }
    };

    let db = match Database::connect(&app_cfg.db).await {
        Ok(db) => db,
        Err(err) => {
            eprintln!("Startup failed: {err}");
            std::process::exit(1);
        }
    };

    if let Err(err) = db.run_migrations().await {
        eprintln!("Startup failed: {err}");
        std::process::exit(1);
    }

    let (auth_mode, auth_desc) = match app_cfg.auth {
        AuthConfig::SingleUser {
            username,
            user_secret_key,
        } => {
            let derived_secret = auth::derive_auth_token(&user_secret_key);
            let user = match db.sync_user(&username, &derived_secret).await {
                Ok(user) => user,
                Err(err) => {
                    eprintln!("Startup failed: {err}");
                    std::process::exit(1);
                }
            };
            (
                AuthMode::SingleUser {
                    active_user_id: user.user_id,
                },
                format!("user={username}"),
            )
        }
        AuthConfig::Oidc(oidc_cfg) => {
            let issuer = oidc_cfg.issuer_url.clone();
            let service = match OidcService::new(oidc_cfg) {
                Ok(s) => Arc::new(s),
                Err(err) => {
                    eprintln!("Startup failed: {err}");
                    std::process::exit(1);
                }
            };
            service.warm_discovery().await;
            (AuthMode::Oidc(service), format!("oidc={issuer}"))
        }
    };

    let session_ttl_secs = app_cfg.session_ttl_days.saturating_mul(86_400);
    let addr = std::env::var("GOLINKS_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".to_string());
    let secure_cookie = parse_bool_env("GOLINKS_SECURE_COOKIE", true);
    let ui_html = load_ui_html();

    let db_desc = match &app_cfg.db {
        DbConfig::Sqlite { path } => format!("sqlite:{path}"),
        DbConfig::Postgresql {
            host,
            port,
            database,
            ..
        } => format!("postgresql://{host}:{port}/{database}"),
    };

    let state = AppState {
        db,
        auth_mode,
        session_ttl_secs,
        secure_cookie,
        verbose: cli.verbose,
        public_url: app_cfg.public_url,
        http_client: opensearch::build_http_client(),
        ui_html,
    };

    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(err) => {
            eprintln!("Failed to bind to {addr}: {err}");
            std::process::exit(1);
        }
    };

    eprintln!(
        "Listening on {addr} (db={db_desc}, {auth_desc}, session_ttl_days={}, verbose={})",
        app_cfg.session_ttl_days, cli.verbose
    );
    if let Err(err) = axum::serve(listener, build_router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await
    {
        eprintln!("Server error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::config::DbConfig;
    use crate::db::Database;
    use axum::body::Body;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    const TEST_SESSION_TTL_SECS: u64 = 30 * 86_400;

    fn make_jwt_cookie(username: &str, raw_secret: &str) -> String {
        let derived = auth::derive_auth_token(raw_secret);
        let jwt = auth::sign_session_jwt(
            username,
            &derived,
            auth::current_unix_secs(),
            TEST_SESSION_TTL_SECS,
        );
        format!("golinks_auth={jwt}")
    }

    async fn test_state(secure_cookie: bool) -> (AppState, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("golinks.db");
        let db = Database::connect(&DbConfig::Sqlite {
            path: db_path.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
        db.run_migrations().await.unwrap();

        let derived = auth::derive_auth_token("someSuperSecretValue");
        let user = db.sync_user("golinks", &derived).await.unwrap();

        db.save_link(
            user.user_id,
            None,
            None,
            "google",
            "https://www.google.com/search?q=%s",
            &[],
        )
        .await
        .unwrap();
        db.save_link(
            user.user_id,
            None,
            None,
            "docs",
            "https://docs.example.com",
            &[],
        )
        .await
        .unwrap();
        db.save_link(
            user.user_id,
            None,
            None,
            "m",
            "https://www.google.com/maps/preview?authuser=%s",
            &[],
        )
        .await
        .unwrap();
        db.save_link(
            user.user_id,
            None,
            None,
            "key1/subitem",
            "https://example.com/search?q=%s",
            &[],
        )
        .await
        .unwrap();

        let state = AppState {
            db,
            auth_mode: AuthMode::SingleUser {
                active_user_id: user.user_id,
            },
            session_ttl_secs: TEST_SESSION_TTL_SECS,
            secure_cookie,
            verbose: false,
            public_url: None,
            http_client: opensearch::build_http_client(),
            ui_html: Arc::new("<!DOCTYPE html><html><body>UI</body></html>".to_string()),
        };
        (state, dir)
    }

    fn assert_security_headers(headers: &HeaderMap) {
        assert_eq!(
            headers
                .get(header::REFERRER_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("no-referrer")
        );
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        assert_eq!(
            headers
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
    }

    async fn body_text(response: Response) -> String {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn unauthenticated_root_serves_ui_and_links_redirect_to_next() {
        let (state, _dir) = test_state(true).await;
        let app = build_router(state);

        let root_resp = app
            .clone()
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(root_resp.status(), StatusCode::OK);
        assert_security_headers(root_resp.headers());
        assert!(body_text(root_resp).await.contains("<body>UI</body>"));

        let link_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=google%2Fuse%20curl%2Fwget")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(link_resp.status(), StatusCode::FOUND);
        assert_security_headers(link_resp.headers());
        assert_eq!(
            link_resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/?next=%2Fg%3Fq%3Dgoogle%252Fuse%2520curl%252Fwget")
        );

        let api_resp = app
            .oneshot(
                Request::builder()
                    .uri("/a/getLinks")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(api_resp.status(), StatusCode::UNAUTHORIZED);
        assert_security_headers(api_resp.headers());
    }

    #[tokio::test]
    async fn login_api_validates_secret_and_sets_cookie() {
        let (state, _dir) = test_state(true).await;
        let app = build_router(state);

        let bad = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"secret":"wrong"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);
        assert_security_headers(bad.headers());

        let good = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"secret":"someSuperSecretValue"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(good.status(), StatusCode::OK);
        assert_security_headers(good.headers());
        let cookie = good
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .unwrap();
        assert!(cookie.contains("golinks_auth="));
        assert!(cookie.contains("HttpOnly"));
        assert!(cookie.contains("SameSite=Lax"));
        assert!(cookie.contains("Path=/"));
        assert!(cookie.contains("Max-Age=2592000"));
        assert!(cookie.contains("Secure"));
        let jwt = cookie
            .split(';')
            .next()
            .unwrap()
            .strip_prefix("golinks_auth=")
            .unwrap();
        let (claims, _, _) = auth::parse_unverified_jwt(jwt).expect("login sets valid JWT");
        assert_eq!(claims.sub, "golinks");
    }

    #[tokio::test]
    async fn authenticated_redirects_url_encoding_and_unknown_redirect_to_edit() {
        let (state, _dir) = test_state(false).await;
        let cookie_hdr = make_jwt_cookie("golinks", "someSuperSecretValue");
        let app = build_router(state);

        let cases = [
            (
                "/g?q=google%20use%20curl/wget",
                Some("https://www.google.com/search?q=use+curl%2Fwget"),
                StatusCode::FOUND,
            ),
            (
                "/g?q=google/use%20curl/wget",
                Some("/#/edit/google%2Fuse"),
                StatusCode::FOUND,
            ),
            (
                "/g?q=key1/subitem%20something%20else",
                Some("https://example.com/search?q=something+else"),
                StatusCode::FOUND,
            ),
            (
                "/g?q=key1%2Fsubitem%20something%20else",
                Some("https://example.com/search?q=something+else"),
                StatusCode::FOUND,
            ),
            (
                "/g?q=key1/subitem",
                Some("/#/edit/key1%2Fsubitem"),
                StatusCode::FOUND,
            ),
            (
                "/g?q=google%20",
                Some("/#/edit/google"),
                StatusCode::FOUND,
            ),
            (
                "/g?q=docs%20extra",
                Some("/#/edit/docs"),
                StatusCode::FOUND,
            ),
            (
                "/g?q=google",
                Some("/#/edit/google"),
                StatusCode::FOUND,
            ),
            (
                "/g?q=google/",
                Some("/#/edit/google%2F"),
                StatusCode::FOUND,
            ),
            (
                "/g?q=docs",
                Some("https://docs.example.com"),
                StatusCode::FOUND,
            ),
            (
                "/g?q=docs/",
                Some("/#/edit/docs%2F"),
                StatusCode::FOUND,
            ),
            (
                "/g?q=docs/extra/segments",
                Some("/#/edit/docs%2Fextra%2Fsegments"),
                StatusCode::FOUND,
            ),
            (
                "/g?q=m%201",
                Some("https://www.google.com/maps/preview?authuser=1"),
                StatusCode::FOUND,
            ),
            ("/", None, StatusCode::OK),
            ("/g?q=newLink", Some("/#/edit/newLink"), StatusCode::FOUND),
        ];

        for (path, expected_loc, expected_status) in cases {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .header(header::COOKIE, &cookie_hdr)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), expected_status, "path={path}");
            assert_security_headers(resp.headers());
            let loc = resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok());
            assert_eq!(loc, expected_loc, "path={path}");
        }
    }

    #[tokio::test]
    async fn api_get_save_rename_and_delete_links_persists_db() {
        let (state, dir) = test_state(false).await;
        let user_id = match &state.auth_mode {
            AuthMode::SingleUser { active_user_id } => *active_user_id,
            AuthMode::Oidc(_) => unreachable!(),
        };
        let db_path = dir.path().join("golinks.db");
        let cookie_hdr = make_jwt_cookie("golinks", "someSuperSecretValue");
        let app = build_router(state);

        // getLinks
        let get_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/a/getLinks")
                    .header(header::COOKIE, &cookie_hdr)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_resp.status(), StatusCode::OK);
        let get_body: serde_json::Value =
            serde_json::from_str(&body_text(get_resp).await).unwrap();
        let docs_entry = get_body["links"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["key"] == "docs")
            .unwrap();
        assert_eq!(docs_entry["target"], "https://docs.example.com");
        assert_eq!(docs_entry["tags"], json!([]));
        assert!(docs_entry.get("is_parametrized").is_none());
        assert!(docs_entry.get("isParametrized").is_none());
        assert_eq!(get_body["tags"], json!([]));

        // saveLink (create)
        let create_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"key":"gh","target":"https://github.com/%s"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_resp.status(), StatusCode::OK);

        // saveLink (rename gh -> github)
        let rename_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"originalKey":"gh","originalTarget":"https://github.com/%s","key":"github","target":"https://github.com/%s"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rename_resp.status(), StatusCode::OK);

        // saveLink (rename github onto existing key docs)
        let overwrite_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"originalKey":"github","originalTarget":"https://github.com/%s","key":"docs","target":"https://new-docs.example.com"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(overwrite_resp.status(), StatusCode::OK);

        // deleteLink (missing returns 404)
        let missing_del_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/deleteLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"key":"github"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing_del_resp.status(), StatusCode::NOT_FOUND);

        // deleteLink (existing m)
        let del_resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/deleteLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"key":"m"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_resp.status(), StatusCode::OK);

        // Reopen a fresh Database connection to verify persistence on disk.
        let reopened = Database::connect(&DbConfig::Sqlite {
            path: db_path.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
        let payload = reopened.list_links(user_id).await.unwrap();
        assert!(!payload.links.iter().any(|e| e.key == "gh"));
        assert!(!payload.links.iter().any(|e| e.key == "github"));
        assert!(!payload.links.iter().any(|e| e.key == "m"));
        assert_eq!(
            payload
                .links
                .iter()
                .find(|e| e.key == "docs")
                .map(|e| e.target.as_str()),
            Some("https://new-docs.example.com")
        );
        assert_eq!(
            payload
                .links
                .iter()
                .find(|e| e.key == "google")
                .map(|e| e.target.as_str()),
            Some("https://www.google.com/search?q=%s")
        );
    }

    #[tokio::test]
    async fn dual_keyword_parametrized_and_static_links_route_and_crud_independently() {
        let (state, _dir) = test_state(false).await;
        let cookie_hdr = make_jwt_cookie("golinks", "someSuperSecretValue");
        let app = build_router(state);

        // Add non-parametrized "google" alongside existing parametrized "google"
        let add_static = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"key":"google","target":"https://www.google.com","tags":["home"]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(add_static.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_str(&body_text(add_static).await).unwrap();
        let google_entries: Vec<&serde_json::Value> = body["links"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["key"] == "google")
            .collect();
        assert_eq!(google_entries.len(), 2);
        assert_eq!(google_entries[0]["target"], "https://www.google.com");
        assert_eq!(
            google_entries[1]["target"],
            "https://www.google.com/search?q=%s"
        );

        // Search without param -> static link
        let no_param = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=google")
                    .header(header::COOKIE, &cookie_hdr)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(no_param.status(), StatusCode::FOUND);
        assert_eq!(
            no_param.headers().get(header::LOCATION).unwrap(),
            "https://www.google.com"
        );

        // Search with trailing space only -> static link
        let trailing_space = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=google%20")
                    .header(header::COOKIE, &cookie_hdr)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(trailing_space.status(), StatusCode::FOUND);
        assert_eq!(
            trailing_space.headers().get(header::LOCATION).unwrap(),
            "https://www.google.com"
        );

        // Search with param -> parametrized link
        let with_param = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=google%20rust%20lang")
                    .header(header::COOKIE, &cookie_hdr)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(with_param.status(), StatusCode::FOUND);
        assert_eq!(
            with_param.headers().get(header::LOCATION).unwrap(),
            "https://www.google.com/search?q=rust+lang"
        );

        // Delete without target is ambiguous (400)
        let ambiguous_del = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/deleteLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"key":"google"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ambiguous_del.status(), StatusCode::BAD_REQUEST);

        // Delete static variant by passing target; parametrized variant remains
        let del_static = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/deleteLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"key":"google","target":"https://www.google.com"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_static.status(), StatusCode::OK);
        let after_del: serde_json::Value =
            serde_json::from_str(&body_text(del_static).await).unwrap();
        let remaining_google: Vec<&serde_json::Value> = after_del["links"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["key"] == "google")
            .collect();
        assert_eq!(remaining_google.len(), 1);
        assert_eq!(
            remaining_google[0]["target"],
            "https://www.google.com/search?q=%s"
        );

        // Now searching without param misses and redirects to edit
        let miss_no_param = app
            .oneshot(
                Request::builder()
                    .uri("/g?q=google")
                    .header(header::COOKIE, &cookie_hdr)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(miss_no_param.status(), StatusCode::FOUND);
        assert_eq!(
            miss_no_param.headers().get(header::LOCATION).unwrap(),
            "/#/edit/google"
        );
    }

    #[tokio::test]
    async fn validation_enforces_32_and_512_unicode_char_limits() {
        let (state, _dir) = test_state(false).await;
        let cookie_hdr = make_jwt_cookie("golinks", "someSuperSecretValue");
        let app = build_router(state);

        let key_32 = "é".repeat(32);
        let target_512 = format!("https://example.com/{}", "é".repeat(512 - 20));
        assert_eq!(key_32.chars().count(), 32);
        assert_eq!(target_512.chars().count(), 512);

        let ok_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_string(&json!({
                            "key": key_32,
                            "target": target_512,
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_resp.status(), StatusCode::OK);

        let key_33 = "é".repeat(33);
        let bad_key_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_string(&json!({
                            "key": key_33,
                            "target": "https://example.com",
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_key_resp.status(), StatusCode::BAD_REQUEST);

        let target_513 = format!("https://example.com/{}", "é".repeat(513 - 20));
        assert_eq!(target_513.chars().count(), 513);
        let bad_target_resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_string(&json!({
                            "key": "valid",
                            "target": target_513,
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_target_resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn validation_allows_slash_in_keyword_and_rejects_leading_slash_or_space() {
        let (state, _dir) = test_state(false).await;
        let cookie_hdr = make_jwt_cookie("golinks", "someSuperSecretValue");
        let app = build_router(state);

        let slash_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"key":"team/docs","target":"https://docs.example.com/%s"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(slash_resp.status(), StatusCode::OK);

        for invalid_key in ["/leading", "has space", "has?query", "has#frag"] {
            let bad_resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/a/saveLink")
                        .header(header::COOKIE, &cookie_hdr)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            serde_json::to_string(&json!({
                                "key": invalid_key,
                                "target": "https://example.com",
                            }))
                            .unwrap(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                bad_resp.status(),
                StatusCode::BAD_REQUEST,
                "invalid_key={invalid_key}"
            );
        }
    }

    #[tokio::test]
    async fn redirect_returns_500_with_security_headers_on_db_error() {
        let (state, _dir) = test_state(false).await;
        let cookie_hdr = make_jwt_cookie("golinks", "someSuperSecretValue");

        sqlx::query("DROP TABLE links")
            .execute(state.db.sqlite_pool())
            .await
            .unwrap();

        let app = build_router(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/g?q=google")
                    .header(header::COOKIE, &cookie_hdr)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_security_headers(resp.headers());
        assert!(resp.headers().get(header::LOCATION).is_none());
    }

    #[tokio::test]
    async fn secret_rotation_via_sync_user_invalidates_old_cookie() {
        let (state, _dir) = test_state(false).await;
        let old_cookie = make_jwt_cookie("golinks", "someSuperSecretValue");
        let new_token = auth::derive_auth_token("secondSecret");

        state.db.sync_user("golinks", &new_token).await.unwrap();
        let new_cookie = make_jwt_cookie("golinks", "secondSecret");

        let app = build_router(state);

        let old_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=docs")
                    .header(header::COOKIE, &old_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(old_resp.status(), StatusCode::FOUND);
        assert_security_headers(old_resp.headers());
        assert_eq!(
            old_resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/?next=%2Fg%3Fq%3Ddocs")
        );

        let new_resp = app
            .oneshot(
                Request::builder()
                    .uri("/g?q=docs")
                    .header(header::COOKIE, &new_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(new_resp.status(), StatusCode::FOUND);
        assert_security_headers(new_resp.headers());
        assert_eq!(
            new_resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("https://docs.example.com")
        );
    }

    #[tokio::test]
    async fn single_user_jwt_sliding_window_and_rejects_expired_or_other_user_jwt() {
        let (state, _dir) = test_state(false).await;
        let derived = auth::derive_auth_token("someSuperSecretValue");

        // Create another user "bob" in DB; bob's valid JWT must be rejected in single-user mode.
        let bob_secret = auth::generate_random_user_secret();
        state.db.get_or_create_user("bob", &bob_secret).await.unwrap();
        let bob_jwt = auth::sign_session_jwt(
            "bob",
            &bob_secret,
            auth::current_unix_secs(),
            TEST_SESSION_TTL_SECS,
        );

        // Near-expiry valid JWT for "golinks" (exp = now + 60s)
        let now = auth::current_unix_secs();
        let short_jwt = auth::sign_session_jwt("golinks", &derived, now - 100, 160);
        let (short_claims, _, _) = auth::parse_unverified_jwt(&short_jwt).unwrap();

        // Expired JWT for "golinks"
        let expired_jwt = auth::sign_session_jwt("golinks", &derived, now - 1000, 500);

        let app = build_router(state);

        // Sliding window refreshes Set-Cookie with exp > old_exp on getLinks and /g?q=docs
        for uri in ["/a/getLinks", "/g?q=docs"] {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(uri)
                        .header(header::COOKIE, format!("golinks_auth={short_jwt}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let set_cookie = resp
                .headers()
                .get(header::SET_COOKIE)
                .and_then(|v| v.to_str().ok())
                .expect("expected refreshed Set-Cookie");
            let refreshed_jwt = set_cookie
                .split(';')
                .next()
                .unwrap()
                .strip_prefix("golinks_auth=")
                .unwrap();
            let (new_claims, _, _) = auth::parse_unverified_jwt(refreshed_jwt).unwrap();
            assert!(
                new_claims.exp > short_claims.exp,
                "expected sliding window exp to advance for {uri}"
            );
        }

        // Expired JWT rejected
        let expired_api = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/a/getLinks")
                    .header(header::COOKIE, format!("golinks_auth={expired_jwt}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(expired_api.status(), StatusCode::UNAUTHORIZED);

        // Other user's valid JWT rejected in single-user mode
        let bob_api = app
            .oneshot(
                Request::builder()
                    .uri("/a/getLinks")
                    .header(header::COOKIE, format!("golinks_auth={bob_jwt}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bob_api.status(), StatusCode::UNAUTHORIZED);
    }

    async fn oidc_test_state() -> (
        AppState,
        crate::oidc::test_support::MockOidcServer,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("golinks_oidc.db");
        let db = Database::connect(&DbConfig::Sqlite {
            path: db_path.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
        db.run_migrations().await.unwrap();

        let server = crate::oidc::test_support::MockOidcServer::start("golinks-client").await;
        let cfg = server.oidc_config("golinks-client", "oidc-secret", "https://go.example.com/");
        let service = Arc::new(crate::oidc::OidcService::new(cfg).unwrap());

        let state = AppState {
            db,
            auth_mode: AuthMode::Oidc(service),
            session_ttl_secs: TEST_SESSION_TTL_SECS,
            secure_cookie: false,
            verbose: false,
            public_url: None,
            http_client: opensearch::build_http_client(),
            ui_html: Arc::new("<!DOCTYPE html><html><body>UI</body></html>".to_string()),
        };
        (state, server, dir)
    }

    #[tokio::test]
    async fn oidc_unauthenticated_root_and_keyword_redirect_directly_to_provider() {
        let (state, server, _dir) = oidc_test_state().await;
        let app = build_router(state);

        // GET / redirects directly to OIDC provider
        let root_resp = app
            .clone()
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(root_resp.status(), StatusCode::FOUND);
        assert_security_headers(root_resp.headers());
        let loc = root_resp
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(loc.starts_with(&format!("{}/authorize", server.issuer_url)));
        let state_cookie = root_resp
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(state_cookie.contains("golinks_oidc_state="));

        // GET /docs redirects directly to OIDC provider
        let docs_resp = app
            .clone()
            .oneshot(Request::builder().uri("/docs").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(docs_resp.status(), StatusCode::FOUND);
        assert!(
            docs_resp
                .headers()
                .get(header::LOCATION)
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(&format!("{}/authorize", server.issuer_url))
        );

        // GET /a/getLinks returns 401 with oidcEnabled: true
        let api_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/a/getLinks")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(api_resp.status(), StatusCode::UNAUTHORIZED);
        let api_body: serde_json::Value =
            serde_json::from_str(&body_text(api_resp).await).unwrap();
        assert_eq!(api_body["oidcEnabled"], true);

        // POST /a/login is disabled (403)
        let login_resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"secret":"anything"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(login_resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn oidc_callback_provisions_users_preserves_secret_and_isolates_links() {
        use crate::oidc::test_support::{MockUserBehavior, extract_query_param};

        let (state, server, _dir) = oidc_test_state().await;
        let db = state.db.clone();
        let app = build_router(state);

        // Helper to complete an OIDC login flow targeting `initial_uri`
        let complete_login = |initial_uri: String, code: String, behavior_user: String, in_id: bool| {
            let app = app.clone();
            let server_ref = &server;
            async move {
                let start_resp = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .uri(&initial_uri)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(start_resp.status(), StatusCode::FOUND);
                let auth_url = start_resp
                    .headers()
                    .get(header::LOCATION)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_string();
                let state_cookie = start_resp
                    .headers()
                    .get(header::SET_COOKIE)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .split(';')
                    .next()
                    .unwrap()
                    .to_string();
                let state_param = extract_query_param(&auth_url, "state").unwrap();
                let nonce = extract_query_param(&auth_url, "nonce").unwrap();

                server_ref.register_code(
                    &code,
                    MockUserBehavior {
                        username: behavior_user,
                        include_in_id_token: in_id,
                        include_in_userinfo: !in_id,
                        nonce,
                    },
                );

                let cb_resp = app
                    .oneshot(
                        Request::builder()
                            .uri(format!("/?code={code}&state={state_param}"))
                            .header(header::COOKIE, state_cookie)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(cb_resp.status(), StatusCode::FOUND);
                assert_security_headers(cb_resp.headers());
                let redirect_to = cb_resp
                    .headers()
                    .get(header::LOCATION)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_string();
                let mut auth_cookie = None;
                let mut cleared_state = false;
                for val in cb_resp.headers().get_all(header::SET_COOKIE) {
                    let s = val.to_str().unwrap();
                    if s.starts_with("golinks_auth=") {
                        auth_cookie = Some(s.split(';').next().unwrap().to_string());
                    } else if s.starts_with("golinks_oidc_state=") && s.contains("Max-Age=0") {
                        cleared_state = true;
                    }
                }
                assert!(cleared_state, "expected golinks_oidc_state to be cleared");
                (auth_cookie.expect("expected golinks_auth cookie"), redirect_to)
            }
        };

        // 1. Alice logs in targeting /docs (claim in ID token)
        let (alice_cookie, alice_next) =
            complete_login("/docs".into(), "code-a1".into(), "alice".into(), true).await;
        assert_eq!(alice_next, "/docs");
        let alice_user = db.get_user_by_name("alice").await.unwrap().unwrap();
        assert_eq!(alice_user.user_secret.len(), 64);

        // 2. Alice logs in again -> user_secret preserved; open-redirect next=//evil.com sanitized to /
        let (_alice_cookie2, sanitized_next) =
            complete_login("/?next=//evil.com".into(), "code-a2".into(), "alice".into(), true)
                .await;
        assert_eq!(sanitized_next, "/");
        let alice_user2 = db.get_user_by_name("alice").await.unwrap().unwrap();
        assert_eq!(alice_user2.user_secret, alice_user.user_secret);

        // 3. Bob logs in (claim via userinfo fallback)
        let (bob_cookie, bob_next) =
            complete_login("/".into(), "code-b1".into(), "bob".into(), false).await;
        assert_eq!(bob_next, "/");
        let bob_user = db.get_user_by_name("bob").await.unwrap().unwrap();
        assert_ne!(bob_user.user_secret, alice_user.user_secret);

        // 4. Alice and Bob save conflicting link keyword "docs" -> strictly isolated
        let save_alice = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &alice_cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"key":"docs","target":"https://alice.example.com"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_alice.status(), StatusCode::OK);
        assert!(save_alice.headers().get(header::SET_COOKIE).is_some());

        let save_bob = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &bob_cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"key":"docs","target":"https://bob.example.com"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_bob.status(), StatusCode::OK);

        let alice_go = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=docs")
                    .header(header::COOKIE, &alice_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            alice_go.headers().get(header::LOCATION).unwrap(),
            "https://alice.example.com"
        );
        assert!(alice_go.headers().get(header::SET_COOKIE).is_some());

        let bob_go = app
            .oneshot(
                Request::builder()
                    .uri("/g?q=docs")
                    .header(header::COOKIE, &bob_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            bob_go.headers().get(header::LOCATION).unwrap(),
            "https://bob.example.com"
        );
        assert!(bob_go.headers().get(header::SET_COOKIE).is_some());
    }

    #[tokio::test]
    async fn oidc_callback_errors_do_not_loop() {
        let (state, _server, _dir) = oidc_test_state().await;
        let app = build_router(state);

        // Provider error param returns 401 (no redirect loop) and clears state cookie
        let err_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/?error=access_denied&state=abc")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(err_resp.status(), StatusCode::UNAUTHORIZED);
        assert_security_headers(err_resp.headers());
        assert!(
            err_resp
                .headers()
                .get(header::SET_COOKIE)
                .unwrap()
                .to_str()
                .unwrap()
                .contains("Max-Age=0")
        );

        // Mismatched/missing state cookie returns 400 and clears state cookie
        let bad_state = app
            .oneshot(
                Request::builder()
                    .uri("/?code=abc&state=wrong")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_state.status(), StatusCode::BAD_REQUEST);
        assert_security_headers(bad_state.headers());
        assert!(
            bad_state
                .headers()
                .get(header::SET_COOKIE)
                .unwrap()
                .to_str()
                .unwrap()
                .contains("Max-Age=0")
        );
    }

    #[tokio::test]
    async fn favicon_endpoints_serve_embedded_ico_and_png_without_auth() {
        let (single_state, _dir1) = test_state(false).await;
        let (oidc_state, _server, _dir2) = oidc_test_state().await;

        for app in [build_router(single_state), build_router(oidc_state)] {
            let ico_resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/favicon.ico")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(ico_resp.status(), StatusCode::OK);
            assert_eq!(
                ico_resp
                    .headers()
                    .get(header::REFERRER_POLICY)
                    .and_then(|v| v.to_str().ok()),
                Some("no-referrer")
            );
            assert_eq!(
                ico_resp
                    .headers()
                    .get(header::X_CONTENT_TYPE_OPTIONS)
                    .and_then(|v| v.to_str().ok()),
                Some("nosniff")
            );
            assert_eq!(
                ico_resp
                    .headers()
                    .get(header::CACHE_CONTROL)
                    .and_then(|v| v.to_str().ok()),
                Some("public, max-age=86400")
            );
            assert_eq!(
                ico_resp
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok()),
                Some("image/x-icon")
            );
            let ico_body = ico_resp.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(ico_body.as_ref(), DEFAULT_FAVICON_ICO_BYTES);

            let png_resp = app
                .oneshot(
                    Request::builder()
                        .uri("/favicon.png")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(png_resp.status(), StatusCode::OK);
            assert_eq!(
                png_resp
                    .headers()
                    .get(header::REFERRER_POLICY)
                    .and_then(|v| v.to_str().ok()),
                Some("no-referrer")
            );
            assert_eq!(
                png_resp
                    .headers()
                    .get(header::X_CONTENT_TYPE_OPTIONS)
                    .and_then(|v| v.to_str().ok()),
                Some("nosniff")
            );
            assert_eq!(
                png_resp
                    .headers()
                    .get(header::CACHE_CONTROL)
                    .and_then(|v| v.to_str().ok()),
                Some("public, max-age=86400")
            );
            assert_eq!(
                png_resp
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok()),
                Some("image/png")
            );
            let png_body = png_resp.into_body().collect().await.unwrap().to_bytes();
            assert!(png_body.starts_with(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]));
            let width = u32::from_be_bytes(png_body[16..20].try_into().unwrap());
            let height = u32::from_be_bytes(png_body[20..24].try_into().unwrap());
            assert_eq!((width, height), (512, 512));
            assert_eq!(png_body.as_ref(), DEFAULT_FAVICON_PNG_BYTES);
        }
    }

    #[tokio::test]
    async fn tag_normalization_validation_and_lifecycle() {
        let (state, _dir) = test_state(false).await;
        let cookie_hdr = make_jwt_cookie("golinks", "someSuperSecretValue");
        let app = build_router(state);

        // Save with mixed case, padding, duplicates, and empty entries -> normalized & sorted
        let save_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_string(&json!({
                            "key": "gh",
                            "target": "https://github.com/%s",
                            "tags": [" Work ", "work", "", "  ", "DOCS"],
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_resp.status(), StatusCode::OK);
        let save_body: serde_json::Value =
            serde_json::from_str(&body_text(save_resp).await).unwrap();
        let gh_entry = save_body["links"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["key"] == "gh")
            .unwrap();
        assert_eq!(gh_entry["target"], "https://github.com/%s");
        assert_eq!(gh_entry["tags"], json!(["docs", "work"]));
        assert_eq!(save_body["tags"], json!(["docs", "work"]));

        // Redirect behavior is unaffected by tags
        let redir_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=gh%20rust")
                    .header(header::COOKIE, &cookie_hdr)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(redir_resp.status(), StatusCode::FOUND);
        assert_eq!(
            redir_resp.headers().get(header::LOCATION).unwrap(),
            "https://github.com/rust"
        );

        // Tag with internal whitespace -> 400
        let bad_ws_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_string(&json!({
                            "key": "gh",
                            "target": "https://github.com/%s",
                            "tags": ["bad tag"],
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_ws_resp.status(), StatusCode::BAD_REQUEST);

        // Tag exceeding 32 Unicode chars -> 400
        let long_tag = "é".repeat(33);
        let bad_len_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_string(&json!({
                            "key": "gh",
                            "target": "https://github.com/%s",
                            "tags": [long_tag],
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_len_resp.status(), StatusCode::BAD_REQUEST);

        // Omitting tags clears them and auto-deletes unused tags
        let clear_resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &cookie_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_string(&json!({
                            "originalKey": "gh",
                            "key": "gh",
                            "target": "https://github.com/%s",
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(clear_resp.status(), StatusCode::OK);
        let clear_body: serde_json::Value =
            serde_json::from_str(&body_text(clear_resp).await).unwrap();
        let cleared_gh = clear_body["links"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["key"] == "gh")
            .unwrap();
        assert_eq!(cleared_gh["tags"], json!([]));
        assert_eq!(clear_body["tags"], json!([]));
    }

    #[tokio::test]
    async fn oidc_multi_user_tags_are_isolated() {
        let (state, _server, _dir) = oidc_test_state().await;
        let alice_secret = auth::generate_random_user_secret();
        let bob_secret = auth::generate_random_user_secret();
        state
            .db
            .get_or_create_user("alice", &alice_secret)
            .await
            .unwrap();
        state
            .db
            .get_or_create_user("bob", &bob_secret)
            .await
            .unwrap();

        let now = auth::current_unix_secs();
        let alice_cookie = format!(
            "golinks_auth={}",
            auth::sign_session_jwt("alice", &alice_secret, now, TEST_SESSION_TTL_SECS)
        );
        let bob_cookie = format!(
            "golinks_auth={}",
            auth::sign_session_jwt("bob", &bob_secret, now, TEST_SESSION_TTL_SECS)
        );
        let app = build_router(state);

        let save_alice = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &alice_cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"key":"docs","target":"https://alice.example.com","tags":["work","alice-only"]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_alice.status(), StatusCode::OK);

        let save_bob = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveLink")
                    .header(header::COOKIE, &bob_cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"key":"docs","target":"https://bob.example.com","tags":["work","bob-only"]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_bob.status(), StatusCode::OK);

        // Alice deletes her link -> Alice has no tags, Bob still has ["bob-only", "work"]
        let del_alice = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/deleteLink")
                    .header(header::COOKIE, &alice_cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"key":"docs"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_alice.status(), StatusCode::OK);
        let del_body: serde_json::Value =
            serde_json::from_str(&body_text(del_alice).await).unwrap();
        assert_eq!(del_body["tags"], json!([]));

        let bob_get = app
            .oneshot(
                Request::builder()
                    .uri("/a/getLinks")
                    .header(header::COOKIE, &bob_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bob_get.status(), StatusCode::OK);
        let bob_body: serde_json::Value = serde_json::from_str(&body_text(bob_get).await).unwrap();
        assert_eq!(bob_body["tags"], json!(["bob-only", "work"]));
        let bob_docs = bob_body["links"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["key"] == "docs")
            .unwrap();
        assert_eq!(bob_docs["tags"], json!(["bob-only", "work"]));
    }

    #[test]
    fn normalize_and_validate_tags_checks_length_after_lowercasing() {
        // U+0130 ('İ') expands to 2 Unicode scalar values ("i\u{307}") on to_lowercase().
        let expanding = "\u{0130}".repeat(20);
        assert_eq!(expanding.chars().count(), 20);
        assert_eq!(expanding.to_lowercase().chars().count(), 40);
        assert!(normalize_and_validate_tags(&[expanding]).is_err());
    }

    #[tokio::test]
    async fn suggest_links_requires_auth_and_returns_top_three_for_current_user() {
        let (state, _server, _dir) = oidc_test_state().await;
        let alice_secret = auth::generate_random_user_secret();
        let bob_secret = auth::generate_random_user_secret();
        let alice = state
            .db
            .get_or_create_user("alice", &alice_secret)
            .await
            .unwrap();
        let bob = state
            .db
            .get_or_create_user("bob", &bob_secret)
            .await
            .unwrap();

        for (k, t) in [
            ("google", "https://example.com/google"),
            ("gdocs", "https://example.com/gdocs"),
            ("docs", "https://example.com/docs"),
            ("api-docs", "https://example.com/api-docs"),
            ("work-docs", "https://example.com/work-docs"),
            ("notes", "https://example.com/notes"),
        ] {
            state
                .db
                .save_link(alice.user_id, None, None, k, t, &[])
                .await
                .unwrap();
        }
        state
            .db
            .save_link(
                bob.user_id,
                None,
                None,
                "calendar",
                "https://bob.example.com/cal",
                &[],
            )
            .await
            .unwrap();

        let now = auth::current_unix_secs();
        let alice_cookie = format!(
            "golinks_auth={}",
            auth::sign_session_jwt("alice", &alice_secret, now, TEST_SESSION_TTL_SECS)
        );
        let bob_cookie = format!(
            "golinks_auth={}",
            auth::sign_session_jwt("bob", &bob_secret, now, TEST_SESSION_TTL_SECS)
        );
        let app = build_router(state);

        // Unauthenticated -> 401 with oidcEnabled
        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/a/suggestLinks?keyword=gogle")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
        let unauth_body: serde_json::Value =
            serde_json::from_str(&body_text(unauth).await).unwrap();
        assert_eq!(unauth_body["oidcEnabled"], json!(true));

        // Authenticated typo match -> google first, refreshes golinks_auth
        let typo_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/a/suggestLinks?keyword=gogle")
                    .header(header::COOKIE, &alice_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(typo_resp.status(), StatusCode::OK);
        let set_cookies: Vec<&str> = typo_resp
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        assert!(set_cookies.iter().any(|c| c.starts_with("golinks_auth=")));
        let typo_body: serde_json::Value =
            serde_json::from_str(&body_text(typo_resp).await).unwrap();
        let suggestions = typo_body["suggestions"].as_array().unwrap();
        assert_eq!(suggestions[0]["key"], json!("google"));
        assert_eq!(suggestions[0]["target"], json!("https://example.com/google"));

        // Partial match capped at 3
        let partial_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/a/suggestLinks?keyword=doc")
                    .header(header::COOKIE, &alice_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(partial_resp.status(), StatusCode::OK);
        let partial_body: serde_json::Value =
            serde_json::from_str(&body_text(partial_resp).await).unwrap();
        assert_eq!(partial_body["suggestions"].as_array().unwrap().len(), 3);

        // Multi-user isolation: Bob must not see Alice's google link
        let bob_resp = app
            .oneshot(
                Request::builder()
                    .uri("/a/suggestLinks?keyword=gogle")
                    .header(header::COOKIE, &bob_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bob_resp.status(), StatusCode::OK);
        let bob_body: serde_json::Value =
            serde_json::from_str(&body_text(bob_resp).await).unwrap();
        assert_eq!(bob_body["suggestions"], json!([]));
    }

    #[tokio::test]
    async fn redirect_miss_sets_pending_query_cookie_with_param_and_clears_without_param() {
        use base64::Engine as _;
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;

        let (state, _dir) = test_state(true).await;
        let cookie = make_jwt_cookie("golinks", "someSuperSecretValue");
        let app = build_router(state);

        // Miss with %s parameter containing special characters -> clean /#/edit/gogle + pending cookie
        let resp_with_param = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=gogle%20c%2B%2B%20docs")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp_with_param.status(), StatusCode::FOUND);
        assert_eq!(
            resp_with_param.headers().get(header::LOCATION).unwrap(),
            "/#/edit/gogle"
        );
        let pending_header = resp_with_param
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|c| c.starts_with("golinks_pending_query="))
            .expect("expected golinks_pending_query Set-Cookie")
            .to_string();
        assert!(pending_header.contains("SameSite=Lax"));
        assert!(pending_header.contains("Path=/"));
        assert!(pending_header.contains("Max-Age=60"));
        assert!(pending_header.contains("; Secure"));
        assert!(!pending_header.contains("HttpOnly"));

        let raw_val = pending_header
            .strip_prefix("golinks_pending_query=")
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let decoded_bytes = URL_SAFE_NO_PAD.decode(raw_val).expect("valid base64url");
        let payload: serde_json::Value = serde_json::from_slice(&decoded_bytes).unwrap();
        assert_eq!(payload["key"], json!("gogle"));
        assert_eq!(payload["rest"], json!("c%2B%2B%20docs"));

        // Miss without parameter -> clean /#/edit/gogle + pending cookie with empty rest
        let resp_no_param = app
            .oneshot(
                Request::builder()
                    .uri("/g?q=gogle")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp_no_param.status(), StatusCode::FOUND);
        assert_eq!(
            resp_no_param.headers().get(header::LOCATION).unwrap(),
            "/#/edit/gogle"
        );
        let no_param_header = resp_no_param
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|c| c.starts_with("golinks_pending_query="))
            .expect("expected golinks_pending_query Set-Cookie on parameterless miss")
            .to_string();
        assert!(no_param_header.contains("Max-Age=60"));
        assert!(no_param_header.contains("; Secure"));
        let no_param_val = no_param_header
            .strip_prefix("golinks_pending_query=")
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let no_param_bytes = URL_SAFE_NO_PAD
            .decode(no_param_val)
            .expect("valid base64url");
        let no_param_payload: serde_json::Value =
            serde_json::from_slice(&no_param_bytes).unwrap();
        assert_eq!(no_param_payload["key"], json!("gogle"));
        assert_eq!(no_param_payload["rest"], json!(""));
    }

    #[test]
    fn validate_fallback_search_url_rules() {
        assert_eq!(validate_fallback_search_url(""), Ok(None));
        assert_eq!(validate_fallback_search_url("   \t\n  "), Ok(None));
        assert_eq!(
            validate_fallback_search_url("https://search.example.com/?q=%s"),
            Ok(Some("https://search.example.com/?q=%s".to_string()))
        );
        assert_eq!(
            validate_fallback_search_url("  http://search.example.com/q/%s  "),
            Ok(Some("http://search.example.com/q/%s".to_string()))
        );

        assert!(validate_fallback_search_url("https://search.example.com/?q=test").is_err());
        assert!(validate_fallback_search_url("javascript:alert(%s)").is_err());
        assert!(validate_fallback_search_url("ftp://example.com/%s").is_err());
        assert!(validate_fallback_search_url("https:///search?q=%s").is_err());
        assert!(validate_fallback_search_url("not a url %s").is_err());
        assert!(validate_fallback_search_url("https://search.example.com/\n?q=%s").is_err());
        assert!(validate_fallback_search_url("https://search.example.com/\r\n?q=%s").is_err());
        assert!(validate_fallback_search_url("https://search.example.com/\t?q=%s").is_err());
        assert!(validate_fallback_search_url("https://search.example.com/ ?q=%s").is_err());
        assert!(validate_fallback_search_url("https://search.example.com/café?q=%s").is_err());

        let too_long = format!("https://search.example.com/?q=%s&pad={}", "a".repeat(500));
        assert!(too_long.chars().count() > MAX_LINK_TARGET_CHARS);
        assert!(validate_fallback_search_url(&too_long).is_err());
    }

    #[tokio::test]
    async fn config_api_get_save_validate_and_clear() {
        let (state, _dir) = test_state(true).await;
        let cookie = make_jwt_cookie("golinks", "someSuperSecretValue");
        let app = build_router(state);

        // Unauthenticated requests are rejected with 401 + security headers
        let unauth_get = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/a/getConfig")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth_get.status(), StatusCode::UNAUTHORIZED);
        assert_security_headers(unauth_get.headers());

        let unauth_post = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveConfig")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"fallbackSearchUrl":"https://search.example.com/?q=%s"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth_post.status(), StatusCode::UNAUTHORIZED);
        assert_security_headers(unauth_post.headers());

        // Default config is empty and refreshes session cookie
        let initial = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/a/getConfig")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(initial.status(), StatusCode::OK);
        assert_security_headers(initial.headers());
        assert!(
            initial
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .any(|c| c.starts_with("golinks_auth="))
        );
        let initial_body: serde_json::Value =
            serde_json::from_str(&body_text(initial).await).unwrap();
        assert_eq!(
            initial_body,
            json!({ "fallbackSearchUrl": "", "fallbackSuggestionsUrl": "" })
        );

        // Invalid URL is rejected with 400
        let invalid = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveConfig")
                    .header(header::COOKIE, &cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"fallbackSearchUrl":"https://search.example.com/?q=missing"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        assert_security_headers(invalid.headers());

        // Valid URL saves and persists
        let saved = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveConfig")
                    .header(header::COOKIE, &cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"fallbackSearchUrl":"https://search.example.com/?q=%s"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(saved.status(), StatusCode::OK);
        assert_security_headers(saved.headers());
        let saved_body: serde_json::Value = serde_json::from_str(&body_text(saved).await).unwrap();
        assert_eq!(
            saved_body,
            json!({
                "fallbackSearchUrl": "https://search.example.com/?q=%s",
                "fallbackSuggestionsUrl": "",
            })
        );

        let fetched = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/a/getConfig")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(fetched.status(), StatusCode::OK);
        let fetched_body: serde_json::Value =
            serde_json::from_str(&body_text(fetched).await).unwrap();
        assert_eq!(
            fetched_body,
            json!({
                "fallbackSearchUrl": "https://search.example.com/?q=%s",
                "fallbackSuggestionsUrl": "",
            })
        );

        // Clearing with empty string resets back to empty
        let cleared = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveConfig")
                    .header(header::COOKIE, &cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"fallbackSearchUrl":""}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cleared.status(), StatusCode::OK);
        let cleared_body: serde_json::Value =
            serde_json::from_str(&body_text(cleared).await).unwrap();
        assert_eq!(
            cleared_body,
            json!({ "fallbackSearchUrl": "", "fallbackSuggestionsUrl": "" })
        );
    }

    #[tokio::test]
    async fn redirect_miss_uses_fallback_search_url_when_configured() {
        let (state, _dir) = test_state(true).await;
        let cookie = make_jwt_cookie("golinks", "someSuperSecretValue");
        let app = build_router(state);

        // Configure fallback search URL
        let save_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveConfig")
                    .header(header::COOKIE, &cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"fallbackSearchUrl":"https://search.example.com/?q=%s"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_resp.status(), StatusCode::OK);

        // Single-word miss -> fallback search URL, no pending cookie, session refreshed
        let single_miss = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=unknown")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(single_miss.status(), StatusCode::FOUND);
        assert_security_headers(single_miss.headers());
        assert_eq!(
            single_miss.headers().get(header::LOCATION).unwrap(),
            "https://search.example.com/?q=unknown"
        );
        let set_cookies: Vec<&str> = single_miss
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        assert!(set_cookies.iter().any(|c| c.starts_with("golinks_auth=")));
        assert!(
            !set_cookies
                .iter()
                .any(|c| c.starts_with("golinks_pending_query="))
        );

        // Multi-word miss -> entire text substituted
        let multi_miss = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=rust%20axum%20guide")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(multi_miss.status(), StatusCode::FOUND);
        assert_eq!(
            multi_miss.headers().get(header::LOCATION).unwrap(),
            "https://search.example.com/?q=rust+axum+guide"
        );

        // Special characters and raw query string preserved and URL-encoded
        let special_miss = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=c%2B%2B%20%26%20rust%3Fa%3D1%26b%3D2")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(special_miss.status(), StatusCode::FOUND);
        assert_eq!(
            special_miss.headers().get(header::LOCATION).unwrap(),
            "https://search.example.com/?q=c%2B%2B+%26+rust%3Fa%3D1%26b%3D2"
        );

        // Matched link still redirects normally (not fallback)
        let matched = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=docs")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(matched.status(), StatusCode::FOUND);
        assert_eq!(
            matched.headers().get(header::LOCATION).unwrap(),
            "https://docs.example.com"
        );

        // Matched parameterized link still redirects normally
        let matched_param = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=google%20hello")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(matched_param.status(), StatusCode::FOUND);
        assert_eq!(
            matched_param.headers().get(header::LOCATION).unwrap(),
            "https://www.google.com/search?q=hello"
        );

        // Clearing fallback URL restores /#/edit/<key> + golinks_pending_query behavior
        let clear_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveConfig")
                    .header(header::COOKIE, &cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"fallbackSearchUrl":""}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(clear_resp.status(), StatusCode::OK);

        let restored_miss = app
            .oneshot(
                Request::builder()
                    .uri("/g?q=unknown%20arg")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(restored_miss.status(), StatusCode::FOUND);
        assert_eq!(
            restored_miss.headers().get(header::LOCATION).unwrap(),
            "/#/edit/unknown"
        );
        assert!(
            restored_miss
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .any(|c| c.starts_with("golinks_pending_query="))
        );
    }

    #[tokio::test]
    async fn fallback_search_url_is_isolated_per_user() {
        let (state, _server, _dir) = oidc_test_state().await;
        let alice_secret = auth::derive_auth_token("alice-secret");
        let bob_secret = auth::derive_auth_token("bob-secret");
        let alice = state.db.sync_user("alice", &alice_secret).await.unwrap();
        let _bob = state.db.sync_user("bob", &bob_secret).await.unwrap();

        state
            .db
            .save_user_config(
                alice.user_id,
                Some("https://alice-search.example.com/?q=%s"),
                None,
            )
            .await
            .unwrap();

        let alice_cookie = make_jwt_cookie("alice", "alice-secret");
        let bob_cookie = make_jwt_cookie("bob", "bob-secret");
        let app = build_router(state);

        let alice_miss = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=something%20else")
                    .header(header::COOKIE, &alice_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(alice_miss.status(), StatusCode::FOUND);
        assert_eq!(
            alice_miss.headers().get(header::LOCATION).unwrap(),
            "https://alice-search.example.com/?q=something+else"
        );

        let bob_miss = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=something%20else")
                    .header(header::COOKIE, &bob_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bob_miss.status(), StatusCode::FOUND);
        assert_eq!(
            bob_miss.headers().get(header::LOCATION).unwrap(),
            "/#/edit/something"
        );

        let bob_cfg = app
            .oneshot(
                Request::builder()
                    .uri("/a/getConfig")
                    .header(header::COOKIE, &bob_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bob_cfg.status(), StatusCode::OK);
        let bob_body: serde_json::Value = serde_json::from_str(&body_text(bob_cfg).await).unwrap();
        assert_eq!(
            bob_body,
            json!({ "fallbackSearchUrl": "", "fallbackSuggestionsUrl": "" })
        );
    }

    #[test]
    fn parse_cli_args_supports_verbose_flag_and_rejects_unknown() {
        assert_eq!(
            parse_cli_args(["golinks"]),
            Ok(CliOptions { verbose: false })
        );
        assert_eq!(
            parse_cli_args(["golinks", "-v"]),
            Ok(CliOptions { verbose: true })
        );
        assert_eq!(
            parse_cli_args(["golinks", "--verbose"]),
            Ok(CliOptions { verbose: true })
        );
        assert!(parse_cli_args(["golinks", "--unknown"]).is_err());
    }

    #[test]
    fn format_verbose_redirect_log_covers_golinks_edit_and_fallback() {
        let golinks_line = format_verbose_redirect_log(
            "/google%20rust",
            "google",
            Some("https://www.google.com/search?q=%s"),
            RedirectKind::Golinks,
            "https://www.google.com/search?q=rust",
        );
        assert!(golinks_line.contains("path=\"/google%20rust\""));
        assert!(golinks_line.contains("keyword=\"google\""));
        assert!(golinks_line.contains("resolved=found (template=\"https://www.google.com/search?q=%s\")"));
        assert!(golinks_line.contains("redirect=golinks -> \"https://www.google.com/search?q=rust\""));

        let edit_line = format_verbose_redirect_log(
            "/unknown%20arg",
            "unknown",
            None,
            RedirectKind::EditFallbackEmpty,
            "/#/edit/unknown",
        );
        assert!(edit_line.contains("path=\"/unknown%20arg\""));
        assert!(edit_line.contains("keyword=\"unknown\""));
        assert!(edit_line.contains("resolved=not found"));
        assert!(edit_line.contains("redirect=edit (fallback empty) -> \"/#/edit/unknown\""));

        let fallback_line = format_verbose_redirect_log(
            "/rust%20axum?tab=1",
            "rust",
            None,
            RedirectKind::Fallback,
            "https://search.example.com/?q=rust+axum%3Ftab%3D1",
        );
        assert!(fallback_line.contains("path=\"/rust%20axum?tab=1\""));
        assert!(fallback_line.contains("keyword=\"rust\""));
        assert!(fallback_line.contains("resolved=not found"));
        assert!(fallback_line.contains("redirect=fallback -> \"https://search.example.com/?q=rust+axum%3Ftab%3D1\""));
    }

    #[tokio::test]
    async fn opensearch_xml_infers_proxy_origin_and_respects_public_url_override() {
        let (mut state, _dir) = test_state(true).await;
        let app = build_router(state.clone());

        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/o")
                    .header("x-forwarded-proto", "https")
                    .header("x-forwarded-host", "go.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_security_headers(resp.headers());
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/opensearchdescription+xml; charset=utf-8")
        );
        let xml = body_text(resp).await;
        assert!(xml.contains(
            "<Image width=\"512\" height=\"512\" type=\"image/png\">https://go.example.com/favicon.png</Image>"
        ));
        assert!(xml.contains("<Query role=\"example\" searchTerms=\"docs\" />"));
        assert!(!xml.contains("method="));
        assert!(xml.contains(
            "template=\"https://go.example.com/g?q={searchTerms}\""
        ));
        assert!(xml.contains(
            "template=\"https://go.example.com/s?q={searchTerms}\""
        ));

        state.public_url = Some("https://override.example.com".to_string());
        let app2 = build_router(state);
        let resp2 = app2
            .oneshot(
                Request::builder()
                    .uri("/o")
                    .header("x-forwarded-proto", "http")
                    .header("x-forwarded-host", "ignored.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp2.status(), StatusCode::OK);
        let xml2 = body_text(resp2).await;
        assert!(xml2.contains(
            "template=\"https://override.example.com/g?q={searchTerms}\""
        ));
    }

    #[tokio::test]
    async fn opensearch_suggest_returns_empty_when_unauthenticated_and_golinks_only_without_fallback()
    {
        let (state, _dir) = test_state(false).await;
        let app = build_router(state);

        // Unauthenticated omnibox request returns 200 OK with empty suggestions (never 401/302).
        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/s?q=doc")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::OK);
        assert_security_headers(unauth.headers());
        assert_eq!(
            unauth
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/x-suggestions+json; charset=utf-8")
        );
        let unauth_json: serde_json::Value =
            serde_json::from_str(&body_text(unauth).await).unwrap();
        assert_eq!(unauth_json, json!(["doc", []]));

        // Authenticated without fallbackSuggestionsUrl returns matching go-links only.
        let cookie = make_jwt_cookie("golinks", "someSuperSecretValue");
        let authed = app
            .oneshot(
                Request::builder()
                    .uri("/s?q=doc")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(authed.status(), StatusCode::OK);
        assert!(authed.headers().get(header::SET_COOKIE).is_some());
        let authed_json: serde_json::Value =
            serde_json::from_str(&body_text(authed).await).unwrap();
        assert_eq!(authed_json, json!(["doc", ["docs"]]));
    }

    #[tokio::test]
    async fn opensearch_suggest_blends_single_token_and_uses_upstream_only_for_multi_token() {
        let mock_app = Router::new()
            .route(
                "/suggest",
                get(|Query(params): Query<std::collections::HashMap<String, String>>| async move {
                    let q = params.get("q").cloned().unwrap_or_default();
                    let body = if q == "doc" {
                        json!([q, ["docs", "docker", "documentation"]])
                    } else {
                        json!([q, ["docs tutorial rust", "docs tutorial guide"]])
                    };
                    (StatusCode::OK, Json(body))
                }),
            )
            .route(
                "/fail",
                get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, mock_app).await.unwrap();
        });

        let (state, _dir) = test_state(false).await;
        let app = build_router(state);
        let cookie = make_jwt_cookie("golinks", "someSuperSecretValue");

        let save_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveConfig")
                    .header(header::COOKIE, &cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "fallbackSearchUrl": "https://search.example.com/?q=%s",
                            "fallbackSuggestionsUrl": format!("http://{addr}/suggest?q=%s"),
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_resp.status(), StatusCode::OK);

        // Single-token: go-links first, deduplicated with upstream suggestions.
        let single = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/s?q=doc")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(single.status(), StatusCode::OK);
        let single_json: serde_json::Value =
            serde_json::from_str(&body_text(single).await).unwrap();
        assert_eq!(
            single_json,
            json!(["doc", ["docs", "docker", "documentation"]])
        );

        // Multi-token: skips go-link matching and returns upstream suggestions only.
        let multi = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/s?q=docs%20tutorial")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(multi.status(), StatusCode::OK);
        let multi_json: serde_json::Value = serde_json::from_str(&body_text(multi).await).unwrap();
        assert_eq!(
            multi_json,
            json!(["docs tutorial", ["docs tutorial rust", "docs tutorial guide"]])
        );

        // Upstream error gracefully falls back to go-link suggestions only.
        let save_fail = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveConfig")
                    .header(header::COOKIE, &cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "fallbackSearchUrl": "https://search.example.com/?q=%s",
                            "fallbackSuggestionsUrl": format!("http://{addr}/fail?q=%s"),
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_fail.status(), StatusCode::OK);

        let degraded = app
            .oneshot(
                Request::builder()
                    .uri("/s?q=doc")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(degraded.status(), StatusCode::OK);
        let degraded_json: serde_json::Value =
            serde_json::from_str(&body_text(degraded).await).unwrap();
        assert_eq!(degraded_json, json!(["doc", ["docs"]]));

        server.abort();
    }

    #[tokio::test]
    async fn config_api_validates_and_persists_fallback_suggestions_url() {
        let (state, _dir) = test_state(false).await;
        let app = build_router(state);
        let cookie = make_jwt_cookie("golinks", "someSuperSecretValue");

        // Reject missing %s
        let bad_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveConfig")
                    .header(header::COOKIE, &cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"fallbackSearchUrl":"","fallbackSuggestionsUrl":"https://suggest.example.com/?q=missing"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

        // Accept valid URLs
        let save_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveConfig")
                    .header(header::COOKIE, &cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"fallbackSearchUrl":"https://search.example.com/?q=%s","fallbackSuggestionsUrl":"https://suggest.example.com/?q=%s"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_resp.status(), StatusCode::OK);
        let saved: serde_json::Value = serde_json::from_str(&body_text(save_resp).await).unwrap();
        assert_eq!(
            saved,
            json!({
                "fallbackSearchUrl": "https://search.example.com/?q=%s",
                "fallbackSuggestionsUrl": "https://suggest.example.com/?q=%s",
            })
        );

        let get_resp = app
            .oneshot(
                Request::builder()
                    .uri("/a/getConfig")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_resp.status(), StatusCode::OK);
        let fetched: serde_json::Value = serde_json::from_str(&body_text(get_resp).await).unwrap();
        assert_eq!(fetched, saved);
    }

    #[tokio::test]
    async fn redirect_routes_static_link_with_parameters_to_fallback_when_configured() {
        let (state, _dir) = test_state(false).await;
        let app = build_router(state);
        let cookie = make_jwt_cookie("golinks", "someSuperSecretValue");

        // Without fallbackSearchUrl: static link with extra parameters misses (no parametrized variant) and redirects to edit.
        let no_fb = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=docs%20how%20to")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(no_fb.status(), StatusCode::FOUND);
        assert_eq!(
            no_fb
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/#/edit/docs")
        );

        // Configure fallbackSearchUrl
        let save_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveConfig")
                    .header(header::COOKIE, &cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"fallbackSearchUrl":"https://search.example.com/?q=%s"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_resp.status(), StatusCode::OK);

        // Static link + non-empty parameters -> fallback URL with full query.
        let with_params = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=docs%20how%20to")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(with_params.status(), StatusCode::FOUND);
        assert_eq!(
            with_params
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("https://search.example.com/?q=docs+how+to")
        );

        // Static link without parameters -> still redirects to static link.
        let no_params = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=docs")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(no_params.status(), StatusCode::FOUND);
        assert_eq!(
            no_params
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("https://docs.example.com")
        );

        // Static link with trailing space only -> still redirects to static link.
        let trailing_space = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=docs%20")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(trailing_space.status(), StatusCode::FOUND);
        assert_eq!(
            trailing_space
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("https://docs.example.com")
        );

        // Parameterized link (%s) + parameters -> still uses the go-link with %s substituted.
        let param_link = app
            .oneshot(
                Request::builder()
                    .uri("/g?q=google%20rust")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(param_link.status(), StatusCode::FOUND);
        assert_eq!(
            param_link
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("https://www.google.com/search?q=rust")
        );
    }

    #[tokio::test]
    async fn root_html_injects_access_secret_only_when_authenticated() {
        let (mut state, _dir) = test_state(false).await;
        state.ui_html = Arc::new(
            r#"<!DOCTYPE html><html><head><link rel="search" type="application/opensearchdescription+xml" title="Golinks" href="/o"></head><body>UI</body></html>"#
                .to_string(),
        );
        let app = build_router(state.clone());

        // Unauthenticated GET / uses full origin and must NOT leak access_secret.
        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header("x-forwarded-proto", "https")
                    .header("x-forwarded-host", "go.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::OK);
        let unauth_html = body_text(unauth).await;
        assert!(unauth_html.contains(r#"href="https://go.example.com/o""#));
        assert!(!unauth_html.contains("&amp;s="));

        // Authenticated GET / generates and injects full-origin URL + access_secret consistently.
        let cookie = make_jwt_cookie("golinks", "someSuperSecretValue");
        let authed1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(header::COOKIE, &cookie)
                    .header("x-forwarded-proto", "https")
                    .header("x-forwarded-host", "go.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(authed1.status(), StatusCode::OK);
        let html1 = body_text(authed1).await;
        let user = state.db.get_user_by_name("golinks").await.unwrap().unwrap();
        let secret = state
            .db
            .ensure_user_access_secret(user.user_id)
            .await
            .unwrap();
        assert_eq!(secret.len(), 64);
        assert!(html1.contains(&format!(
            r#"href="https://go.example.com/o?s={secret}""#
        )));

        let authed2 = app
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(header::COOKIE, &cookie)
                    .header("x-forwarded-proto", "https")
                    .header("x-forwarded-host", "go.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(authed2.status(), StatusCode::OK);
        let html2 = body_text(authed2).await;
        assert!(html2.contains(&format!(
            r#"href="https://go.example.com/o?s={secret}""#
        )));
    }

    #[tokio::test]
    async fn opensearch_xml_embeds_validated_access_secret_from_query_or_cookie_and_ignores_invalid(
    ) {
        let (state, _dir) = test_state(true).await;
        let user = state.db.get_user_by_name("golinks").await.unwrap().unwrap();
        let secret = state
            .db
            .ensure_user_access_secret(user.user_id)
            .await
            .unwrap();
        let app = build_router(state);

        // Unauthenticated with valid ?s= embeds &amp;s=<secret> in the suggestion template.
        let by_param = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/o?s={secret}"))
                    .header("x-forwarded-proto", "https")
                    .header("x-forwarded-host", "go.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(by_param.status(), StatusCode::OK);
        let xml_param = body_text(by_param).await;
        assert!(xml_param.contains(&format!(
            "template=\"https://go.example.com/s?q={{searchTerms}}&amp;s={secret}\""
        )));

        // Hostile / invalid ?s= is rejected and omitted from XML.
        let hostile = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/o?s=evil%22%3E%3Cscript%3E")
                    .header("x-forwarded-proto", "https")
                    .header("x-forwarded-host", "go.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(hostile.status(), StatusCode::OK);
        let xml_hostile = body_text(hostile).await;
        assert!(!xml_hostile.contains("&amp;s="));
        assert!(!xml_hostile.contains("evil"));

        // Authenticated via cookie without ?s= also embeds &amp;s=<secret>.
        let cookie = make_jwt_cookie("golinks", "someSuperSecretValue");
        let by_cookie = app
            .oneshot(
                Request::builder()
                    .uri("/o")
                    .header(header::COOKIE, &cookie)
                    .header("x-forwarded-proto", "https")
                    .header("x-forwarded-host", "go.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(by_cookie.status(), StatusCode::OK);
        assert!(by_cookie.headers().get(header::SET_COOKIE).is_some());
        let xml_cookie = body_text(by_cookie).await;
        assert!(xml_cookie.contains(&format!(
            "template=\"https://go.example.com/s?q={{searchTerms}}&amp;s={secret}\""
        )));
    }

    #[tokio::test]
    async fn opensearch_suggest_authenticates_via_access_secret_without_cookies_and_scopes_strictly(
    ) {
        let (state, _dir) = test_state(false).await;
        let user = state.db.get_user_by_name("golinks").await.unwrap().unwrap();
        let secret = state
            .db
            .ensure_user_access_secret(user.user_id)
            .await
            .unwrap();
        let app = build_router(state);
        let cookie = make_jwt_cookie("golinks", "someSuperSecretValue");

        // Cookie-less request with valid ?s= returns suggestions and sets NO Set-Cookie.
        let by_secret = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/s?q=doc&s={secret}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(by_secret.status(), StatusCode::OK);
        assert!(by_secret.headers().get(header::SET_COOKIE).is_none());
        let body: serde_json::Value = serde_json::from_str(&body_text(by_secret).await).unwrap();
        assert_eq!(body, json!(["doc", ["docs"]]));

        // Explicit invalid ?s= does NOT fall back to cookies and sets NO Set-Cookie.
        let wrong_secret = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/s?q=doc&s=wrong")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(wrong_secret.status(), StatusCode::OK);
        assert!(wrong_secret.headers().get(header::SET_COOKIE).is_none());
        let wrong_body: serde_json::Value =
            serde_json::from_str(&body_text(wrong_secret).await).unwrap();
        assert_eq!(wrong_body, json!(["doc", []]));

        // Privilege escalation checks: ?s= must NOT authenticate getLinks, getConfig, or /docs.
        let links_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/a/getLinks?s={secret}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(links_resp.status(), StatusCode::UNAUTHORIZED);

        let cfg_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/a/getConfig?s={secret}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cfg_resp.status(), StatusCode::UNAUTHORIZED);

        let redir_resp = app
            .oneshot(
                Request::builder()
                    .uri(format!("/g?q=docs&s={secret}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(redir_resp.status(), StatusCode::FOUND);
        assert!(
            redir_resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .starts_with("/?next=")
        );
    }

    #[tokio::test]
    async fn oidc_opensearch_access_secret_isolates_users() {
        let (state, _server, _dir) = oidc_test_state().await;
        let alice = state
            .db
            .get_or_create_user("alice", &auth::generate_random_user_secret())
            .await
            .unwrap();
        let bob = state
            .db
            .get_or_create_user("bob", &auth::generate_random_user_secret())
            .await
            .unwrap();
        state
            .db
            .save_link(
                alice.user_id,
                None,
                None,
                "alpha",
                "https://alpha.example.com",
                &[],
            )
            .await
            .unwrap();
        state
            .db
            .save_link(
                bob.user_id,
                None,
                None,
                "almanac",
                "https://almanac.example.com",
                &[],
            )
            .await
            .unwrap();

        let alice_s = state
            .db
            .ensure_user_access_secret(alice.user_id)
            .await
            .unwrap();
        let bob_s = state
            .db
            .ensure_user_access_secret(bob.user_id)
            .await
            .unwrap();

        let app = build_router(state);

        let alice_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/s?q=al&s={alice_s}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(alice_resp.status(), StatusCode::OK);
        let alice_json: serde_json::Value =
            serde_json::from_str(&body_text(alice_resp).await).unwrap();
        assert_eq!(alice_json, json!(["al", ["alpha"]]));

        let bob_resp = app
            .oneshot(
                Request::builder()
                    .uri(format!("/s?q=al&s={bob_s}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bob_resp.status(), StatusCode::OK);
        let bob_json: serde_json::Value =
            serde_json::from_str(&body_text(bob_resp).await).unwrap();
        assert_eq!(bob_json, json!(["al", ["almanac"]]));
    }

    #[tokio::test]
    async fn action_search_handles_auth_links_params_special_chars_fallback_and_edit() {
        let (state, _dir) = test_state(false).await;
        let app = build_router(state);
        let cookie = make_jwt_cookie("golinks", "someSuperSecretValue");

        // Unauthenticated single-user redirects to /?next=... preserving full search query.
        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=docs")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::FOUND);
        assert_eq!(
            unauth
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/?next=%2Fg%3Fq%3Ddocs")
        );

        // Unauthenticated OIDC redirects directly to OIDC provider.
        let (oidc_state, _server, _oidc_dir) = oidc_test_state().await;
        let oidc_app = build_router(oidc_state);
        let oidc_unauth = oidc_app
            .oneshot(
                Request::builder()
                    .uri("/g?q=docs")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(oidc_unauth.status(), StatusCode::FOUND);
        assert!(
            oidc_unauth
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .contains("/authorize?")
        );

        // Empty/whitespace q redirects to / with refreshed cookie.
        let empty = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=%20%20")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(empty.status(), StatusCode::FOUND);
        assert_eq!(
            empty
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/")
        );
        assert!(empty.headers().get(header::SET_COOKIE).is_some());

        // Static link match
        let static_hit = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=docs")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(static_hit.status(), StatusCode::FOUND);
        assert_eq!(
            static_hit
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("https://docs.example.com")
        );

        // Parameterized link with &, ?, =, and literal % (no double-decoding!)
        let param_hit = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=google+rust+%26+axum%3Fv%3D1%25")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(param_hit.status(), StatusCode::FOUND);
        assert_eq!(
            param_hit
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("https://www.google.com/search?q=rust+%26+axum%3Fv%3D1%25")
        );

        // Static link + extra params WITHOUT fallback -> misses (no parametrized variant) and redirects to /#/edit/docs.
        let static_no_fb = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=docs+how+to")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(static_no_fb.status(), StatusCode::FOUND);
        assert_eq!(
            static_no_fb
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/#/edit/docs")
        );

        // Miss with params WITHOUT fallback -> /#/edit/unknown + pending query cookie.
        let miss_edit = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=unknown+arg+two")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(miss_edit.status(), StatusCode::FOUND);
        assert_eq!(
            miss_edit
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/#/edit/unknown")
        );
        assert!(
            miss_edit
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .any(|c| c.starts_with("golinks_pending_query="))
        );

        // Configure fallbackSearchUrl
        let save_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/a/saveConfig")
                    .header(header::COOKIE, &cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"fallbackSearchUrl":"https://search.example.com/?q=%s"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_resp.status(), StatusCode::OK);

        // Static link + extra params WITH fallback -> redirects to fallback with full query.
        let static_with_fb = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=docs+how+to")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(static_with_fb.status(), StatusCode::FOUND);
        assert_eq!(
            static_with_fb
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("https://search.example.com/?q=docs+how+to")
        );

        // Static link + trailing space only WITH fallback -> still redirects to static link.
        let static_trailing = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/g?q=docs+")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(static_trailing.status(), StatusCode::FOUND);
        assert_eq!(
            static_trailing
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("https://docs.example.com")
        );

        // Miss WITH fallback -> redirects to fallback with full query.
        let miss_fb = app
            .oneshot(
                Request::builder()
                    .uri("/g?q=unknown+arg")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(miss_fb.status(), StatusCode::FOUND);
        assert_eq!(
            miss_fb
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("https://search.example.com/?q=unknown+arg")
        );
    }

    #[tokio::test]
    async fn fallback_returns_404_when_authed_401_single_user_and_oidc_redirect() {
        // Single-user mode
        let (state, _dir) = test_state(false).await;
        let app = build_router(state);
        let cookie = make_jwt_cookie("golinks", "someSuperSecretValue");

        for (method, uri) in [
            ("GET", "/docs"),
            ("GET", "/a/unknown"),
            ("POST", "/unknown"),
        ] {
            let unauth = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(uri)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                unauth.status(),
                StatusCode::UNAUTHORIZED,
                "expected 401 for unauthed {method} {uri}"
            );
            assert_security_headers(unauth.headers());
        }

        for uri in ["/docs", "/a/unknown"] {
            let authed = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(uri)
                        .header(header::COOKIE, &cookie)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                authed.status(),
                StatusCode::NOT_FOUND,
                "expected 404 for authed GET {uri}"
            );
            assert_security_headers(authed.headers());
            assert!(
                authed.headers().get(header::SET_COOKIE).is_some(),
                "expected refreshed Set-Cookie on authed 404 for {uri}"
            );
        }

        // OIDC mode
        let (oidc_state, server, _oidc_dir) = oidc_test_state().await;
        let oidc_app = build_router(oidc_state.clone());

        let unauth_oidc = oidc_app
            .clone()
            .oneshot(Request::builder().uri("/docs").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(unauth_oidc.status(), StatusCode::FOUND);
        assert_security_headers(unauth_oidc.headers());
        let loc = unauth_oidc
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(loc.starts_with(&format!("{}/authorize", server.issuer_url)));
        assert!(
            unauth_oidc
                .headers()
                .get(header::SET_COOKIE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .contains("golinks_oidc_state=")
        );

        // Once authenticated in OIDC mode, /docs returns 404 with refreshed cookie.
        let user = oidc_state
            .db
            .get_or_create_user("alice", &auth::generate_random_user_secret())
            .await
            .unwrap();
        let jwt = auth::sign_session_jwt(
            &user.user_name,
            &user.user_secret,
            auth::current_unix_secs(),
            TEST_SESSION_TTL_SECS,
        );
        let authed_oidc = oidc_app
            .oneshot(
                Request::builder()
                    .uri("/docs")
                    .header(header::COOKIE, format!("golinks_auth={jwt}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(authed_oidc.status(), StatusCode::NOT_FOUND);
        assert_security_headers(authed_oidc.headers());
        assert!(authed_oidc.headers().get(header::SET_COOKIE).is_some());
    }

    #[tokio::test]
    async fn legacy_action_query_and_wrong_methods_are_rejected() {
        let (state, _dir) = test_state(false).await;
        let app = build_router(state);
        let cookie = make_jwt_cookie("golinks", "someSuperSecretValue");

        // Legacy GET /?action=getLinks serves UI HTML, not JSON API.
        let legacy_get = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/?action=getLinks")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(legacy_get.status(), StatusCode::OK);
        assert_security_headers(legacy_get.headers());
        let ct = legacy_get
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(ct.starts_with("text/html"), "expected text/html, got {ct}");

        // Wrong HTTP methods on known routes -> 405 Method Not Allowed.
        for (method, uri) in [
            ("POST", "/"),
            ("GET", "/a/login"),
            ("POST", "/a/getLinks"),
            ("POST", "/g"),
        ] {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(uri)
                        .header(header::COOKIE, &cookie)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::METHOD_NOT_ALLOWED,
                "expected 405 for {method} {uri}"
            );
            assert_security_headers(resp.headers());
        }
    }
}
