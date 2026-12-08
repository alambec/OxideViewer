//! OpenID Connect sign-in (Authorization Code flow with PKCE) for a public
//! browser client. The pure parts (PKCE, URLs, token responses, ID token
//! claims) are tested natively; `browser` drives the redirects.
//!
//! Tokens are kept in `sessionStorage` (cleared when the tab closes) so that
//! a reload does not sign the user in again; no patient data is stored.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// `oidc` section of `config.json`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OidcConfig {
    /// Issuer URL; `/.well-known/openid-configuration` is read below it.
    pub authority: String,
    pub client_id: String,
    /// Defaults to `openid profile`.
    #[serde(default)]
    pub scope: Option<String>,
    /// Defaults to the app origin followed by `/`.
    #[serde(default)]
    pub redirect_uri: Option<String>,
    /// Defaults to the app origin followed by `/`.
    #[serde(default)]
    pub post_logout_redirect_uri: Option<String>,
}

impl OidcConfig {
    pub fn scope(&self) -> &str {
        self.scope.as_deref().unwrap_or("openid profile")
    }

    pub fn discovery_url(&self) -> String {
        format!(
            "{}/.well-known/openid-configuration",
            self.authority.trim_end_matches('/')
        )
    }
}

/// Endpoints from the provider's discovery document.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Discovery {
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    #[serde(default)]
    pub end_session_endpoint: Option<String>,
}

/// Token endpoint response.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TokenResponse {
    pub access_token: String,
    #[serde(default)]
    pub id_token: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    /// Lifetime of the access token in seconds.
    #[serde(default)]
    pub expires_in: Option<f64>,
}

/// A signed-in user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub access_token: String,
    pub id_token: Option<String>,
    pub refresh_token: Option<String>,
    /// When the access token expires (ms since the epoch).
    pub expires_at_ms: f64,
    /// Name to show and to write as report author.
    pub user: Option<String>,
    /// `Family^Given^Middle` (DICOM PN) from the ID token, if it names them.
    #[serde(default)]
    pub person_name: Option<String>,
    /// Stable id of the user (`iss#sub` of the ID token, [`user_id`]).
    #[serde(default)]
    pub user_id: Option<String>,
}

/// Access tokens without `expires_in` are assumed to last this long.
const DEFAULT_LIFETIME_S: f64 = 300.0;

impl Session {
    pub fn from_response(response: TokenResponse, now_ms: f64) -> Session {
        let claims = response.id_token.as_deref().and_then(jwt_claims);
        let user = claims.as_ref().and_then(user_name);
        let person_name = claims.as_ref().and_then(person_name);
        let user_id = claims.as_ref().and_then(user_id);
        Session {
            expires_at_ms: now_ms + response.expires_in.unwrap_or(DEFAULT_LIFETIME_S) * 1000.0,
            access_token: response.access_token,
            id_token: response.id_token,
            refresh_token: response.refresh_token,
            user,
            person_name,
            user_id,
        }
    }

    /// A refreshed session keeps what the provider did not send again.
    pub fn refreshed(&self, response: TokenResponse, now_ms: f64) -> Session {
        let mut next = Session::from_response(response, now_ms);
        next.id_token = next.id_token.or_else(|| self.id_token.clone());
        next.refresh_token = next.refresh_token.or_else(|| self.refresh_token.clone());
        next.user = next.user.or_else(|| self.user.clone());
        next.person_name = next.person_name.or_else(|| self.person_name.clone());
        next.user_id = next.user_id.or_else(|| self.user_id.clone());
        next
    }

    pub fn is_valid(&self, now_ms: f64) -> bool {
        now_ms < self.expires_at_ms - 5_000.0
    }

    pub fn authorization_header(&self) -> String {
        format!("Bearer {}", self.access_token)
    }
}

/// PKCE S256 challenge of a code verifier.
pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// A random string of 64 unreserved characters (PKCE verifier, state, nonce).
pub fn random_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn form(pairs: &[(&str, &str)]) -> String {
    let mut serializer = reqwest::Url::parse("http://x/").expect("valid URL");
    serializer.query_pairs_mut().extend_pairs(pairs);
    serializer.query().unwrap_or_default().to_owned()
}

/// Where to send the browser to sign in.
pub fn authorize_url(
    discovery: &Discovery,
    config: &OidcConfig,
    redirect_uri: &str,
    state: &str,
    nonce: &str,
    verifier: &str,
) -> String {
    let challenge = pkce_challenge(verifier);
    let query = form(&[
        ("response_type", "code"),
        ("client_id", &config.client_id),
        ("redirect_uri", redirect_uri),
        ("scope", config.scope()),
        ("state", state),
        ("nonce", nonce),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);
    let separator = if discovery.authorization_endpoint.contains('?') {
        '&'
    } else {
        '?'
    };
    format!("{}{separator}{query}", discovery.authorization_endpoint)
}

/// Form body exchanging an authorization code.
pub fn token_request(code: &str, redirect_uri: &str, client_id: &str, verifier: &str) -> String {
    form(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", client_id),
        ("code_verifier", verifier),
    ])
}

/// Form body of a refresh token grant.
pub fn refresh_request(refresh_token: &str, client_id: &str) -> String {
    form(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", client_id),
    ])
}

/// Where to send the browser to sign out, if the provider supports it.
pub fn logout_url(
    discovery: &Discovery,
    session: &Session,
    config: &OidcConfig,
    return_to: &str,
) -> Option<String> {
    let endpoint = discovery.end_session_endpoint.as_ref()?;
    let mut pairs = vec![
        ("client_id", config.client_id.as_str()),
        ("post_logout_redirect_uri", return_to),
    ];
    if let Some(hint) = &session.id_token {
        pairs.push(("id_token_hint", hint));
    }
    let separator = if endpoint.contains('?') { '&' } else { '?' };
    Some(format!("{endpoint}{separator}{}", form(&pairs)))
}

/// What the provider sent back on the redirect URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Callback {
    Code { code: String, state: String },
    Error(String),
}

/// Reads the redirect query string (`?code=…&state=…` or `?error=…`).
pub fn parse_callback(search: &str) -> Option<Callback> {
    let url = reqwest::Url::parse(&format!("http://x/{search}")).ok()?;
    let get = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    if let Some(error) = get("error") {
        let description = get("error_description").unwrap_or_default();
        return Some(Callback::Error(
            format!("{error} {description}").trim().to_owned(),
        ));
    }
    Some(Callback::Code {
        code: get("code")?,
        state: get("state")?,
    })
}

/// Query (`?…`, without the fragment) of the URL a native host returns after sign-in
/// (`com.oxideviewer.app:/oidc-callback?code=…&state=…`), for `parse_callback`.
pub fn callback_query(url: &str) -> Option<&str> {
    let start = url.find('?')?;
    let query = &url[start..];
    Some(query.split('#').next().unwrap_or(query))
}

/// Claims of a JWT (signature not checked: only used for display).
pub fn jwt_claims(token: &str) -> Option<serde_json::Value> {
    let payload = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Display name from ID token claims.
pub fn user_name(claims: &serde_json::Value) -> Option<String> {
    ["name", "preferred_username", "email", "sub"]
        .iter()
        .find_map(|k| claims.get(*k)?.as_str().filter(|v| !v.is_empty()))
        .map(str::to_owned)
}

/// Stable id of a user from JWT claims: `iss#sub` (the subject is unique
/// only within its issuer), `None` unless both are given. Never the display
/// name, which another user may share or which may change.
pub fn user_id(claims: &serde_json::Value) -> Option<String> {
    let claim = |k: &str| {
        claims
            .get(k)?
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    Some(format!("{}#{}", claim("iss")?, claim("sub")?))
}

/// DICOM person name (`Family^Given^Middle`) from the standard OIDC claims,
/// `None` when they name neither family nor given name.
pub fn person_name(claims: &serde_json::Value) -> Option<String> {
    let component = |key: &str| {
        claims
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .chars()
            .map(|c| match c {
                '^' | '=' | '\\' => ' ',
                c if c.is_control() => ' ',
                c => c,
            })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let components = ["family_name", "given_name", "middle_name"].map(component);
    if components[0].is_empty() && components[1].is_empty() {
        return None;
    }
    let mut name = components.join("^");
    while name.ends_with('^') {
        name.pop();
    }
    Some(name)
}

/// A return path safe to navigate to after signing in: a same-origin
/// absolute path. Anything that could leave the origin — a protocol-relative
/// `//host` or `/\host`, a full URL, or an empty value — becomes `/`, so a
/// crafted address bar (e.g. opening the app at `https://viewer//evil.test/`)
/// cannot turn the post-login redirect into an open redirect.
pub fn safe_return_path(path: &str) -> String {
    let safe = path.starts_with('/') && !path.starts_with("//") && !path.starts_with("/\\");
    if safe { path.to_owned() } else { "/".into() }
}

/// Whether the ID token's `nonce` matches the one sent in the authorization
/// request, binding the token to this sign-in (replay protection, OIDC
/// §3.1.3.7). An access-token-only response, or a provider that returns no
/// `nonce`, cannot be checked, so it passes; a token that carries a nonce
/// must carry the expected one.
pub fn nonce_ok(id_token: Option<&str>, expected: &str) -> bool {
    match id_token
        .and_then(jwt_claims)
        .and_then(|c| c.get("nonce").and_then(|v| v.as_str()).map(str::to_owned))
    {
        Some(nonce) => nonce == expected,
        None => true,
    }
}

/// Browser side: redirects, storage and token requests.
pub mod browser {
    use super::*;
    use crate::host::{Feature, HostInfo};
    use crate::i18n::tr;
    use leptos::prelude::window;

    const STATE: &str = "oxideviewer.oidc.state";
    const VERIFIER: &str = "oxideviewer.oidc.verifier";
    const NONCE: &str = "oxideviewer.oidc.nonce";
    const RETURN_TO: &str = "oxideviewer.oidc.return";
    const SESSION: &str = "oxideviewer.oidc.session";

    fn storage() -> Option<web_sys::Storage> {
        window().session_storage().ok().flatten()
    }

    fn now_ms() -> f64 {
        js_sys::Date::now()
    }

    /// The native host's signing-in sheet, when the viewer runs under one that offers it.
    fn host_sign_in() -> Option<HostInfo> {
        crate::host::browser::current().filter(|host| host.has(Feature::SignIn))
    }

    /// The host's URI under a native host (`<scheme>:/oidc-callback`), else the web one.
    pub fn redirect_uri(config: &OidcConfig) -> String {
        if let Some(host) = host_sign_in() {
            return host.redirect_uri();
        }
        config
            .redirect_uri
            .clone()
            .unwrap_or_else(crate::base_path::root_url)
    }

    pub async fn discover(config: &OidcConfig) -> Result<Discovery, String> {
        let response = reqwest::get(config.discovery_url())
            .await
            .map_err(|e| format!("fournisseur d'identité injoignable : {e}"))?;
        let text = response.text().await.map_err(|e| e.to_string())?;
        serde_json::from_str(&text)
            .map_err(|e| format!("document de découverte OIDC invalide : {e}"))
    }

    async fn post_token(discovery: &Discovery, body: String) -> Result<TokenResponse, String> {
        let response = reqwest::Client::new()
            .post(&discovery.token_endpoint)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(|e| format!("jeton : {e}"))?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let text = response.text().await.unwrap_or_default();
            return Err(format!("jeton refusé (HTTP {status}) {text}"));
        }
        let text = response.text().await.map_err(|e| e.to_string())?;
        serde_json::from_str(&text).map_err(|e| format!("réponse de jeton invalide : {e}"))
    }

    fn save(session: &Session) {
        if let (Some(storage), Ok(json)) = (storage(), serde_json::to_string(session)) {
            let _ = storage.set_item(SESSION, &json);
        }
    }

    fn take(key: &str) -> Option<String> {
        let storage = storage()?;
        let value = storage.get_item(key).ok().flatten();
        let _ = storage.remove_item(key);
        value
    }

    /// Outcome of `sign_in`.
    #[derive(Debug, Clone, PartialEq)]
    pub enum SignIn {
        /// Signed in; `return_to` is the page to show after a redirect back
        /// from the provider (the address bar still holds the code).
        Ready {
            session: Session,
            return_to: Option<String>,
        },
        /// The browser is being sent to the provider.
        Redirecting,
    }

    /// Returns the session: from the redirect back from the provider, from
    /// this tab's storage (refreshed if needed), or by redirecting to the
    /// provider.
    pub async fn sign_in(config: &OidcConfig, discovery: &Discovery) -> Result<SignIn, String> {
        let location = window().location();
        let search = location.search().unwrap_or_default();
        if host_sign_in().is_none()
            && let Some(callback) = parse_callback(&search)
        {
            let (session, return_to) = complete(config, discovery, callback).await?;
            return Ok(SignIn::Ready {
                session,
                return_to: Some(return_to),
            });
        }
        let stored: Option<Session> = storage()
            .and_then(|s| s.get_item(SESSION).ok().flatten())
            .and_then(|json| serde_json::from_str(&json).ok());
        if let Some(session) = stored {
            if session.is_valid(now_ms()) {
                return Ok(SignIn::Ready {
                    session,
                    return_to: None,
                });
            }
            if let Ok(fresh) = refresh(config, discovery, &session).await {
                return Ok(SignIn::Ready {
                    session: fresh,
                    return_to: None,
                });
            }
        }
        match start(config, discovery) {
            Start::Redirecting => Ok(SignIn::Redirecting),
            Start::Host => Ok(SignIn::Ready {
                session: sign_in_through_host(config, discovery).await?,
                return_to: None,
            }),
        }
    }

    /// Ends a sign-in from the provider's answer (redirect query, or the URL a native host
    /// returns): `state`, PKCE `verifier` and `nonce` checked, tokens fetched, session kept.
    /// Gives the session and the app path to go back to.
    pub async fn complete(
        config: &OidcConfig,
        discovery: &Discovery,
        callback: Callback,
    ) -> Result<(Session, String), String> {
        let (code, state) = match callback {
            Callback::Error(e) => {
                return Err(format!("connexion refusée par le fournisseur : {e}"));
            }
            Callback::Code { code, state } => (code, state),
        };
        let expected = take(STATE);
        let verifier = take(VERIFIER).ok_or("connexion expirée : recommencer")?;
        let expected_nonce = take(NONCE);
        if expected.as_deref() != Some(state.as_str()) {
            return Err("réponse de connexion inattendue (state)".into());
        }
        let body = token_request(&code, &redirect_uri(config), &config.client_id, &verifier);
        let session = Session::from_response(post_token(discovery, body).await?, now_ms());
        if let Some(nonce) = expected_nonce
            && !nonce_ok(session.id_token.as_deref(), &nonce)
        {
            return Err("réponse de connexion inattendue (nonce)".into());
        }
        save(&session);
        // Back to the page that required signing in, without the code,
        // and never off-origin (safe_return_path).
        let return_to = safe_return_path(&take(RETURN_TO).unwrap_or_else(|| "/".into()));
        Ok((session, return_to))
    }

    /// Signs in through the native host's system sheet (ASWebAuthenticationSession): the page
    /// never leaves the viewer, so there is no page to go back to.
    pub async fn sign_in_through_host(
        config: &OidcConfig,
        discovery: &Discovery,
    ) -> Result<Session, String> {
        let url = authorization(config, discovery);
        let reply = crate::host::browser::call("signIn", serde_json::json!({ "url": url }))
            .await
            .map_err(|e| {
                if e.is_cancelled() {
                    tr("Connexion annulée.").to_string()
                } else if e.message.is_empty() {
                    e.code
                } else {
                    e.message
                }
            })?;
        let callback = reply
            .get("callbackUrl")
            .and_then(serde_json::Value::as_str)
            .and_then(callback_query)
            .and_then(parse_callback)
            .ok_or("réponse de connexion inattendue (application)")?;
        let (session, _) = complete(config, discovery, callback).await?;
        Ok(session)
    }

    /// What `start` did.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Start {
        /// The browser is being sent to the provider.
        Redirecting,
        /// Under a native host: nothing yet, the caller signs in again (`sign_in`), which asks
        /// the host; the page never goes to the provider.
        Host,
    }

    /// Keeps `state`, `nonce` and the PKCE verifier for the answer, and gives the
    /// authorization URL.
    fn authorization(config: &OidcConfig, discovery: &Discovery) -> String {
        let (state, nonce, verifier) = (random_token(), random_token(), random_token());
        if let Some(storage) = storage() {
            let _ = storage.set_item(STATE, &state);
            let _ = storage.set_item(VERIFIER, &verifier);
            let _ = storage.set_item(NONCE, &nonce);
            let _ = storage.remove_item(SESSION);
        }
        authorize_url(
            discovery,
            config,
            &redirect_uri(config),
            &state,
            &nonce,
            &verifier,
        )
    }

    /// Sends the browser to the provider's sign-in page (`Start::Host` under a native host).
    pub fn start(config: &OidcConfig, discovery: &Discovery) -> Start {
        if host_sign_in().is_some() {
            return Start::Host;
        }
        let location = window().location();
        // App path: the router puts the base back when returning there.
        // Sanitized so a protocol-relative location cannot become an open
        // redirect once the provider sends the browser back.
        let here = safe_return_path(&format!(
            "{}{}",
            crate::base_path::strip(
                &crate::base_path::current(),
                &location.pathname().unwrap_or_default()
            ),
            location.search().unwrap_or_default()
        ));
        let url = authorization(config, discovery);
        if let Some(storage) = storage() {
            let _ = storage.set_item(RETURN_TO, &here);
        }
        let _ = location.assign(&url);
        Start::Redirecting
    }

    /// A new access token from the refresh token.
    pub async fn refresh(
        config: &OidcConfig,
        discovery: &Discovery,
        session: &Session,
    ) -> Result<Session, String> {
        let token = session
            .refresh_token
            .as_deref()
            .ok_or("pas de jeton de rafraîchissement")?;
        let response = post_token(discovery, refresh_request(token, &config.client_id)).await?;
        let fresh = session.refreshed(response, now_ms());
        save(&fresh);
        Ok(fresh)
    }

    /// Forgets the session and signs out at the provider if it can.
    pub fn sign_out(config: &OidcConfig, discovery: &Discovery, session: &Session) {
        if let Some(storage) = storage() {
            let _ = storage.remove_item(SESSION);
        }
        if let Some(host) = host_sign_in() {
            // The host signs out at the provider in its sheet; the page goes back to the
            // viewer's root, never to the provider.
            let target = logout_url(discovery, session, config, &host.post_logout_uri());
            leptos::task::spawn_local(async move {
                if let Some(url) = target {
                    let _ =
                        crate::host::browser::call("signOut", serde_json::json!({ "url": url }))
                            .await;
                }
                let _ = window().location().assign(&crate::base_path::root_url());
            });
            return;
        }
        let home = config
            .post_logout_redirect_uri
            .clone()
            .unwrap_or_else(crate::base_path::root_url);
        let target = logout_url(discovery, session, config, &home).unwrap_or(home);
        let _ = window().location().assign(&target);
    }

    /// Milliseconds until the session should be refreshed (a minute early).
    pub fn refresh_delay_ms(session: &Session) -> f64 {
        (session.expires_at_ms - now_ms() - 60_000.0).max(5_000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> OidcConfig {
        OidcConfig {
            authority: "https://idp.example/realms/r/".into(),
            client_id: "oxideviewer".into(),
            scope: None,
            redirect_uri: None,
            post_logout_redirect_uri: None,
        }
    }

    fn discovery() -> Discovery {
        Discovery {
            authorization_endpoint: "https://idp.example/auth".into(),
            token_endpoint: "https://idp.example/token".into(),
            end_session_endpoint: Some("https://idp.example/logout".into()),
        }
    }

    #[test]
    fn pkce_challenge_matches_rfc_7636() {
        // Appendix B of RFC 7636.
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let token = random_token();
        assert_eq!(token.len(), 64);
        assert!(token.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(token, random_token());
    }

    #[test]
    fn authorize_url_carries_the_pkce_challenge() {
        let url = authorize_url(&discovery(), &config(), "http://app/", "s1", "n1", "v1");
        let parsed = reqwest::Url::parse(&url).unwrap();
        let get = |k: &str| {
            parsed
                .query_pairs()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.into_owned())
        };
        assert!(url.starts_with("https://idp.example/auth?"));
        assert_eq!(get("response_type").as_deref(), Some("code"));
        assert_eq!(get("redirect_uri").as_deref(), Some("http://app/"));
        assert_eq!(get("scope").as_deref(), Some("openid profile"));
        assert_eq!(get("code_challenge"), Some(pkce_challenge("v1")));
        assert_eq!(get("code_challenge_method").as_deref(), Some("S256"));
        assert_eq!(
            config().discovery_url(),
            "https://idp.example/realms/r/.well-known/openid-configuration"
        );
        assert!(
            token_request("c", "http://app/", "oxideviewer", "v1").contains("code_verifier=v1")
        );
        assert!(refresh_request("r", "oxideviewer").contains("grant_type=refresh_token"));
    }

    #[test]
    fn callback_query_is_parsed() {
        assert_eq!(
            parse_callback("?code=abc&state=xyz&session_state=1"),
            Some(Callback::Code {
                code: "abc".into(),
                state: "xyz".into()
            })
        );
        assert_eq!(
            parse_callback("?error=access_denied&error_description=Non"),
            Some(Callback::Error("access_denied Non".into()))
        );
        assert_eq!(parse_callback("?StudyInstanceUIDs=1.2"), None);
        assert_eq!(parse_callback(""), None);
    }

    #[test]
    fn person_name_is_family_and_given_names_in_dicom_form() {
        let name = |claims| person_name(&claims);
        assert_eq!(
            name(serde_json::json!({"family_name": "Dupont", "given_name": "Jeanne"})).as_deref(),
            Some("Dupont^Jeanne")
        );
        assert_eq!(
            name(
                serde_json::json!({"family_name": "Dupont", "given_name": "Jeanne",
                "middle_name": "Marie"})
            )
            .as_deref(),
            Some("Dupont^Jeanne^Marie")
        );
        assert_eq!(
            name(serde_json::json!({"family_name": "Dupont"})).as_deref(),
            Some("Dupont")
        );
        assert_eq!(
            name(serde_json::json!({"given_name": "Jeanne", "family_name": " "})).as_deref(),
            Some("^Jeanne")
        );
        // Delimiters of PN (and of multiple values) cannot appear in a component.
        assert_eq!(
            name(serde_json::json!({"family_name": "A^B=C\\D", "given_name": "E"})).as_deref(),
            Some("A B C D^E")
        );
        assert_eq!(name(serde_json::json!({"name": "Jeanne Dupont"})), None);
    }

    #[test]
    fn session_takes_the_user_from_the_id_token() {
        let claims =
            URL_SAFE_NO_PAD.encode(r#"{"sub":"42","preferred_username":"jdoe","name":"Jane Doe","family_name":"Doe","given_name":"Jane"}"#);
        let response = TokenResponse {
            access_token: "at".into(),
            id_token: Some(format!("h.{claims}.s")),
            refresh_token: Some("rt".into()),
            expires_in: Some(60.0),
        };
        let session = Session::from_response(response, 1_000.0);
        assert_eq!(session.user.as_deref(), Some("Jane Doe"));
        assert_eq!(session.person_name.as_deref(), Some("Doe^Jane"));
        // No `iss` in this token: no stable id.
        assert_eq!(session.user_id, None);
        assert_eq!(session.expires_at_ms, 61_000.0);
        assert_eq!(session.authorization_header(), "Bearer at");
        assert!(session.is_valid(50_000.0) && !session.is_valid(57_000.0));
        let refreshed = session.refreshed(
            TokenResponse {
                access_token: "at2".into(),
                id_token: None,
                refresh_token: None,
                expires_in: None,
            },
            100_000.0,
        );
        assert_eq!(refreshed.refresh_token.as_deref(), Some("rt"));
        assert_eq!(refreshed.user.as_deref(), Some("Jane Doe"));
        assert_eq!(refreshed.person_name.as_deref(), Some("Doe^Jane"));
        assert_eq!(refreshed.expires_at_ms, 400_000.0);
        let url = logout_url(&discovery(), &session, &config(), "http://app/").unwrap();
        assert!(url.contains("id_token_hint=h.") && url.contains("post_logout_redirect_uri=http"));
        assert_eq!(
            user_name(&serde_json::json!({"sub": "42"})).as_deref(),
            Some("42")
        );
        assert_eq!(jwt_claims("not a jwt"), None);
    }

    #[test]
    fn the_user_id_is_issuer_and_subject_never_the_name() {
        let claims =
            serde_json::json!({"iss": "https://idp.test", "sub": "42", "name": "Jane Doe"});
        assert_eq!(user_id(&claims).as_deref(), Some("https://idp.test#42"));
        assert_eq!(
            user_id(&serde_json::json!({"sub": "42", "name": "Jane"})),
            None
        );
        assert_eq!(
            user_id(&serde_json::json!({"iss": "https://idp.test", "sub": ""})),
            None
        );
        let token = format!(
            "h.{}.s",
            URL_SAFE_NO_PAD.encode(r#"{"iss":"https://idp.test","sub":"42","name":"Jane Doe"}"#)
        );
        let session = Session::from_response(
            TokenResponse {
                access_token: "at".into(),
                id_token: Some(token),
                refresh_token: None,
                expires_in: None,
            },
            0.0,
        );
        assert_eq!(session.user_id.as_deref(), Some("https://idp.test#42"));
        // A refresh without ID token keeps it.
        let refreshed = session.refreshed(
            TokenResponse {
                access_token: "at2".into(),
                id_token: None,
                refresh_token: None,
                expires_in: None,
            },
            1.0,
        );
        assert_eq!(refreshed.user_id.as_deref(), Some("https://idp.test#42"));
    }

    #[test]
    fn safe_return_path_keeps_local_paths_and_drops_off_origin_ones() {
        assert_eq!(
            safe_return_path("/viewer?StudyInstanceUIDs=1.2"),
            "/viewer?StudyInstanceUIDs=1.2"
        );
        assert_eq!(safe_return_path("/"), "/");
        // Off-origin escapes all collapse to the home page.
        assert_eq!(safe_return_path("//evil.test/"), "/");
        assert_eq!(safe_return_path("/\\evil.test/"), "/");
        assert_eq!(safe_return_path("https://evil.test/"), "/");
        assert_eq!(safe_return_path(""), "/");
    }

    #[test]
    fn nonce_ok_binds_the_id_token_to_the_request() {
        let token = |nonce: &str| {
            format!(
                "h.{}.s",
                URL_SAFE_NO_PAD.encode(format!(r#"{{"sub":"1","nonce":"{nonce}"}}"#))
            )
        };
        assert!(nonce_ok(Some(&token("abc")), "abc"));
        assert!(!nonce_ok(Some(&token("abc")), "xyz"));
        // No ID token, or an ID token without a nonce: nothing to check.
        assert!(nonce_ok(None, "abc"));
        let no_nonce = format!("h.{}.s", URL_SAFE_NO_PAD.encode(r#"{"sub":"1"}"#));
        assert!(nonce_ok(Some(&no_nonce), "abc"));
    }

    #[test]
    fn logout_url_with_the_native_post_logout_uri() {
        let session = Session::from_response(
            TokenResponse {
                access_token: "at".into(),
                id_token: None,
                refresh_token: None,
                expires_in: None,
            },
            0.0,
        );
        let url = logout_url(
            &discovery(),
            &session,
            &config(),
            "com.oxideviewer.app:/oidc-logout",
        )
        .unwrap();
        assert!(url.starts_with("https://idp.example/logout?"), "{url}");
        assert!(
            url.contains("post_logout_redirect_uri=com.oxideviewer.app%3A%2Foidc-logout"),
            "{url}"
        );
    }

    #[test]
    fn callback_url_query_parses() {
        let query = callback_query("com.oxideviewer.app:/oidc-callback?code=c0de&state=s");
        assert_eq!(query, Some("?code=c0de&state=s"));
        assert_eq!(
            parse_callback(query.unwrap()),
            Some(Callback::Code {
                code: "c0de".into(),
                state: "s".into()
            })
        );
        let query = callback_query("com.oxideviewer.app:/oidc-callback?error=access_denied#x");
        assert_eq!(query, Some("?error=access_denied"));
        assert_eq!(
            parse_callback(query.unwrap()),
            Some(Callback::Error("access_denied".into()))
        );
        assert_eq!(callback_query("com.oxideviewer.app:/oidc-callback"), None);
    }
}
