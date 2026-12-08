//! Launch from a portal, after SMART App Launch (HL7 "EHR launch"): the
//! portal opens the viewer with `?iss=<portal>&launchToken=<opaque>`. The
//! viewer removes both from the address bar, refuses an `iss` missing from
//! `trustedIssuers`, reads `{iss}/.well-known/dicomweb-launch` for the
//! portal's launch endpoint, and exchanges the token there for the DICOMweb
//! roots of one collection and a JWT. The JWT must have been issued by `iss`
//! and its `aud` must cover every root; it is only sent to URLs under `aud`.
//!
//! Without `iss`, the token is exchanged at `launch.configUrl` of
//! `config.json` (one portal, configured by the deployment).

use oxideviewer_dicomweb::{DicomWebClient, DicomWebConfig, url_within};
use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::auth::{jwt_claims, person_name, user_id, user_name};
use crate::config::resolve_root;

/// Query parameter carrying the launch token.
pub const LAUNCH_PARAM: &str = "launchToken";
/// Query parameter carrying the portal that launched the viewer.
pub const ISSUER_PARAM: &str = "iss";
/// Discovery document of a portal, under its `iss`.
pub const DISCOVERY_PATH: &str = ".well-known/dicomweb-launch";
/// JWT scope allowing STOW-RS; `dicomweb.read` alone is read-only.
pub const SCOPE_WRITE: &str = "dicomweb.write";
/// Query parameter of the viewer naming the study to open (as in OHIF).
pub const STUDY_PARAM: &str = "StudyInstanceUIDs";
/// Viewer route.
const VIEWER_PATH: &str = "/viewer";

/// Launch parameters taken from the address bar.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LaunchParams {
    pub token: Option<String>,
    pub issuer: Option<String>,
}

/// Why the viewer could not open the collection.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum LaunchError {
    #[error("aucun jeton de lancement")]
    MissingToken,
    #[error("accès expiré")]
    Expired,
    #[error("jeton de lancement refusé (HTTP {0})")]
    Denied(u16),
    #[error("API de configuration injoignable : {0}")]
    Unreachable(String),
    #[error("configuration de lancement invalide : {0}")]
    Invalid(String),
    /// Typically the viewer's own origin serving `index.html` because
    /// `launch.configUrl` is missing or wrong.
    #[error(
        "{0} a renvoyé une page HTML au lieu du JSON attendu : vérifier launch.configUrl dans config.json, ou l'iss du lancement"
    )]
    NotJson(String),
    #[error("émetteur non autorisé : {0}")]
    UntrustedIssuer(String),
    #[error("découverte du lancement impossible : {0}")]
    Discovery(String),
    /// The configuration does not match its JWT: never retried.
    #[error("configuration de lancement refusée : {0}")]
    Refused(String),
}

impl LaunchError {
    /// The access itself is refused: launching again from the portal is the
    /// only way out (retrying would not help).
    pub fn is_denied(&self) -> bool {
        matches!(
            self,
            LaunchError::MissingToken
                | LaunchError::Expired
                | LaunchError::Denied(_)
                | LaunchError::UntrustedIssuer(_)
                | LaunchError::Refused(_)
        )
    }

    /// Error for a non-success response of the configuration API.
    pub fn from_status(status: u16) -> LaunchError {
        match status {
            400 | 401 | 403 | 404 | 410 => LaunchError::Denied(status),
            _ => LaunchError::Unreachable(format!("HTTP {status}")),
        }
    }
}

/// DICOMweb roots of the collection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteDicomWeb {
    pub qido_root: String,
    pub wado_root: String,
    /// Defaults to `wado_root`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stow_root: Option<String>,
}

/// Credentials sent to the DICOMweb server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteAuthorization {
    pub token: String,
    /// Authorization scheme, `Bearer` by default.
    #[serde(rename = "type", default = "bearer")]
    pub kind: String,
}

fn bearer() -> String {
    "Bearer".into()
}

/// Configuration returned by the portal for a launch token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteConfig {
    pub dicomweb: RemoteDicomWeb,
    pub authorization: RemoteAuthorization,
    /// Name of the collection, shown in the top bar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Parses and checks the configuration API response.
pub fn parse_remote(json: &str) -> Result<RemoteConfig, LaunchError> {
    let remote: RemoteConfig =
        serde_json::from_str(json).map_err(|e| LaunchError::Invalid(e.to_string()))?;
    remote.authorization_header()?;
    Ok(remote)
}

/// Parses the response of the configuration API at `endpoint`, telling a
/// web page apart from a malformed configuration.
pub fn parse_response(endpoint: &str, body: &str) -> Result<RemoteConfig, LaunchError> {
    if body.trim_start().starts_with('<') {
        return Err(LaunchError::NotJson(endpoint.into()));
    }
    parse_remote(body)
}

/// `issuer` without trailing slash if it is one of `trusted` (compared the
/// same way); a forged link must not make the viewer load another server's
/// collection.
pub fn trusted_issuer(issuer: &str, trusted: &[String]) -> Result<String, LaunchError> {
    let normalized = issuer.trim().trim_end_matches('/');
    let web = Url::parse(normalized).is_ok_and(|u| matches!(u.scheme(), "http" | "https"));
    if web
        && trusted
            .iter()
            .any(|t| t.trim().trim_end_matches('/') == normalized)
    {
        Ok(normalized.to_owned())
    } else {
        Err(LaunchError::UntrustedIssuer(issuer.into()))
    }
}

/// Discovery document of the (trusted, normalized) `issuer`.
pub fn discovery_url(issuer: &str) -> String {
    format!("{}/{DISCOVERY_PATH}", issuer.trim_end_matches('/'))
}

#[derive(Deserialize)]
struct LaunchDiscovery {
    launch_endpoint: String,
}

/// Launch endpoint announced by the discovery document of `issuer`,
/// absolute (a relative one is resolved against the issuer).
pub fn parse_discovery(issuer: &str, body: &str) -> Result<String, LaunchError> {
    if body.trim_start().starts_with('<') {
        return Err(LaunchError::NotJson(discovery_url(issuer)));
    }
    let discovery: LaunchDiscovery =
        serde_json::from_str(body).map_err(|e| LaunchError::Discovery(e.to_string()))?;
    let base = Url::parse(&format!("{}/", issuer.trim_end_matches('/')))
        .map_err(|e| LaunchError::Discovery(e.to_string()))?;
    let endpoint = discovery.launch_endpoint.trim();
    match base.join(endpoint) {
        Ok(url) if !endpoint.is_empty() && matches!(url.scheme(), "http" | "https") => {
            Ok(url.into())
        }
        _ => Err(LaunchError::Discovery(format!(
            "launch_endpoint invalide : {endpoint:?}"
        ))),
    }
}

/// `aud` claim, a string or an array of strings.
fn audiences(claims: &serde_json::Value) -> Vec<String> {
    let values = match claims.get("aud") {
        Some(serde_json::Value::Array(values)) => values.iter().collect(),
        Some(value) => vec![value],
        None => Vec::new(),
    };
    values
        .into_iter()
        .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
        .map(str::to_owned)
        .collect()
}

/// Value of a header made of visible ASCII characters only.
fn is_token_text(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic())
}

impl RemoteConfig {
    /// `Authorization` header value, e.g. `Bearer eyJ…`.
    pub fn authorization_header(&self) -> Result<String, LaunchError> {
        let kind = self.authorization.kind.trim();
        let kind = if kind.eq_ignore_ascii_case("bearer") {
            "Bearer"
        } else {
            kind
        };
        let token = self.authorization.token.trim();
        if !is_token_text(kind) || !is_token_text(token) {
            return Err(LaunchError::Invalid(
                "jeton d'accès vide ou mal formé".into(),
            ));
        }
        Ok(format!("{kind} {token}"))
    }

    /// Service roots, resolved against the app origin, without credentials.
    pub fn to_dicomweb(&self, origin: &str) -> DicomWebConfig {
        let d = &self.dicomweb;
        DicomWebConfig {
            qido_root: resolve_root(origin, &d.qido_root),
            wado_root: resolve_root(origin, &d.wado_root),
            stow_root: resolve_root(origin, d.stow_root.as_deref().unwrap_or(&d.wado_root)),
            auth_header: None,
            auth_scope: Vec::new(),
        }
    }

    /// Checks the configuration against its JWT and returns the URLs the JWT
    /// may be sent to. Launched by `issuer`, the JWT must be one (claims read
    /// without verifying the signature: the DICOMweb server does) whose `iss`
    /// is `issuer` and whose `aud` covers every root. Without an issuer, an
    /// `aud` still binds the roots; with none, the scope is the roots.
    pub fn check(&self, issuer: Option<&str>, origin: &str) -> Result<Vec<String>, LaunchError> {
        let claims = jwt_claims(self.authorization.token.trim());
        let audiences = claims.as_ref().map(audiences).unwrap_or_default();
        if let Some(issuer) = issuer {
            let Some(claims) = &claims else {
                return Err(LaunchError::Refused(
                    "le jeton d'accès n'est pas un JWT".into(),
                ));
            };
            let iss = claims
                .get("iss")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if iss.trim_end_matches('/') != issuer.trim_end_matches('/') {
                return Err(LaunchError::Refused(format!(
                    "iss du JWT ({iss}) différent de l'émetteur du lancement ({issuer})"
                )));
            }
            if audiences.is_empty() {
                return Err(LaunchError::Refused("JWT sans aud".into()));
            }
        }
        let config = self.to_dicomweb(origin);
        let roots = [
            ("qidoRoot", &config.qido_root),
            ("wadoRoot", &config.wado_root),
            ("stowRoot", &config.stow_root),
        ];
        if audiences.is_empty() {
            let mut scope: Vec<String> = roots.iter().map(|(_, r)| r.to_string()).collect();
            scope.dedup();
            return Ok(scope);
        }
        for (name, root) in roots {
            if !audiences.iter().any(|aud| url_within(root, aud)) {
                return Err(LaunchError::Refused(format!(
                    "{name} ({root}) hors de l'aud du JWT ({})",
                    audiences.join(", ")
                )));
            }
        }
        Ok(audiences)
    }

    /// When the JWT expires (ms since the epoch), from its `exp` claim; `None`
    /// for an opaque token. The claim is not verified: the DICOMweb server
    /// checks the token, this only tells the user early.
    pub fn expires_at_ms(&self) -> Option<f64> {
        let exp = jwt_claims(self.authorization.token.trim())?
            .get("exp")?
            .as_f64()?;
        Some(exp * 1000.0)
    }

    pub fn is_expired(&self, now_ms: f64) -> bool {
        self.expires_at_ms().is_some_and(|at| at <= now_ms)
    }

    /// Scopes of the JWT: its `scope` claim, space-separated as in an
    /// OAuth 2.0 access token (RFC 9068).
    pub fn scopes(&self) -> Vec<String> {
        jwt_claims(self.authorization.token.trim())
            .and_then(|claims| claims.get("scope")?.as_str().map(str::to_owned))
            .map(|scope| scope.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// Whether the collection accepts writes (SEG and SR sent with STOW-RS):
    /// only with the `dicomweb.write` scope. Like the expiry, a hint for the
    /// interface: the DICOMweb server enforces it.
    pub fn can_write(&self) -> bool {
        self.scopes().iter().any(|s| s == SCOPE_WRITE)
    }

    /// User named by the JWT, written as report author.
    pub fn user(&self) -> Option<String> {
        user_name(&jwt_claims(self.authorization.token.trim())?)
    }

    /// Stable id of the user: `iss#sub` of the JWT, if it gives both (the
    /// reading drafts are kept per user under it).
    pub fn user_id(&self) -> Option<String> {
        user_id(&jwt_claims(self.authorization.token.trim())?)
    }

    /// DICOM person name of the user from the `family_name` / `given_name`
    /// claims of the JWT, if the portal gives them.
    pub fn person_name(&self) -> Option<String> {
        person_name(&jwt_claims(self.authorization.token.trim())?)
    }

    /// Studies the portal launched the viewer on, comma separated as the
    /// viewer's address takes them (the first is the current study, BF-06):
    /// the list `context.study_uids` of the JWT when it gives one, else its
    /// `context.study_uid`, as SMART App Launch carries its launch context.
    pub fn study_uids(&self) -> Option<String> {
        let claims = jwt_claims(self.authorization.token.trim())?;
        study_uids_of(claims.get("context")?)
    }
}

/// The studies of a JWT launch context, comma separated: `study_uids` (a
/// list of strings; blanks dropped) wins over `study_uid`; `None` when
/// neither names a study.
fn study_uids_of(context: &serde_json::Value) -> Option<String> {
    let listed: Vec<&str> = context
        .get("study_uids")
        .and_then(serde_json::Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|uid| !uid.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if !listed.is_empty() {
        return Some(listed.join(","));
    }
    let uid = context.get("study_uid")?.as_str()?.trim();
    (!uid.is_empty()).then(|| uid.to_owned())
}

/// Where a new launch lands, given the page it was opened on (`path`,
/// `search`, without the launch parameters) and the study of the JWT: the
/// viewer on the study named by the link (`StudyInstanceUIDs`), else on the
/// study of the JWT, the other parameters kept. `None` to stay: no study, a
/// deep link already on the viewer, or another page.
pub fn launch_target(path: &str, search: &str, jwt_study: Option<&str>) -> Option<String> {
    let (linked, rest) = strip_param(search, STUDY_PARAM);
    let on_viewer = match path.trim_end_matches('/') {
        "" => false,
        p if p == VIEWER_PATH => true,
        _ => return None,
    };
    if on_viewer && linked.is_some() {
        return None;
    }
    let study = linked.or_else(|| jwt_study.map(str::to_owned))?;
    let mut url = Url::parse(&format!("http://x{VIEWER_PATH}")).ok()?;
    url.set_query(rest.strip_prefix('?').filter(|q| !q.is_empty()));
    url.query_pairs_mut().append_pair(STUDY_PARAM, &study);
    Some(format!(
        "{}?{}",
        url.path(),
        url.query().unwrap_or_default()
    ))
}

/// A launch as kept by the tab: the configuration and the issuer that
/// launched it (`None` for `launch.configUrl`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaunchSession {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    pub remote: RemoteConfig,
}

impl LaunchSession {
    /// The DICOMweb client of the collection, sending the JWT only within
    /// the scope of `RemoteConfig::check`. The issuer is checked against
    /// `trusted` again: a session kept by the tab may predate the list.
    pub fn client(&self, origin: &str, trusted: &[String]) -> Result<DicomWebClient, LaunchError> {
        if let Some(issuer) = &self.issuer {
            trusted_issuer(issuer, trusted)?;
        }
        let scope = self.remote.check(self.issuer.as_deref(), origin)?;
        Ok(DicomWebClient::new(DicomWebConfig {
            auth_header: Some(self.remote.authorization_header()?),
            auth_scope: scope,
            ..self.remote.to_dicomweb(origin)
        }))
    }
}

/// URL of the configuration API call for `token`.
pub fn config_request_url(
    origin: &str,
    config_url: &str,
    token: &str,
) -> Result<String, LaunchError> {
    let mut url = Url::parse(&resolve_root(origin, config_url))
        .map_err(|e| LaunchError::Invalid(format!("configUrl : {e}")))?;
    url.query_pairs_mut().append_pair(LAUNCH_PARAM, token);
    Ok(url.into())
}

/// The configuration API as shown to the user: without the query, which
/// holds the launch token in the actual request.
pub fn config_endpoint(origin: &str, config_url: &str) -> String {
    let url = resolve_root(origin, config_url);
    url.split(['?', '#']).next().unwrap_or_default().to_string()
}

/// Decoded name and value of one `name=value` query segment.
fn decode_pair(segment: &str) -> Option<(String, String)> {
    let url = Url::parse(&format!("http://x/?{segment}")).ok()?;
    url.query_pairs()
        .next()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
}

/// Removes every `name` parameter from a query string (`?a=1&b=2`), keeping
/// the other parameters byte for byte. Returns the first non-empty value of
/// `name`, decoded, and the remaining query string (`""` or `"?…"`).
pub fn strip_param(search: &str, name: &str) -> (Option<String>, String) {
    let query = search.strip_prefix('?').unwrap_or(search);
    let mut value = None;
    let mut kept = Vec::new();
    for segment in query.split('&').filter(|s| !s.is_empty()) {
        match decode_pair(segment) {
            Some((key, v)) if key == name => {
                if value.is_none() && !v.is_empty() {
                    value = Some(v);
                }
            }
            _ => kept.push(segment),
        }
    }
    let rest = if kept.is_empty() {
        String::new()
    } else {
        format!("?{}", kept.join("&"))
    };
    (value, rest)
}

/// Browser side: address bar, discovery, configuration request and tab
/// storage.
pub mod browser {
    use super::*;
    use crate::config::LaunchSettings;
    use leptos::prelude::window;
    use wasm_bindgen::JsValue;

    /// Launch of this tab, kept for this tab only so that a reload does not
    /// need the (already removed) launch token.
    const SESSION: &str = "oxideviewer.launch.session";

    fn storage() -> Option<web_sys::Storage> {
        window().session_storage().ok().flatten()
    }

    pub fn now_ms() -> f64 {
        js_sys::Date::now()
    }

    /// Reads `iss` and the launch token and removes them from the address
    /// bar at once, so the token is neither kept in the history nor copied
    /// with the URL. Must run before the router reads the location.
    pub fn take_launch_params() -> LaunchParams {
        let window = window();
        let location = window.location();
        let search = location.search().unwrap_or_default();
        let (token, rest) = strip_param(&search, LAUNCH_PARAM);
        let (issuer, rest) = strip_param(&rest, ISSUER_PARAM);
        if rest != search {
            let url = format!(
                "{}{rest}{}",
                location.pathname().unwrap_or_default(),
                location.hash().unwrap_or_default()
            );
            if let Ok(history) = window.history() {
                let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(&url));
            }
        }
        LaunchParams { token, issuer }
    }

    fn save(session: &LaunchSession) {
        if let (Some(storage), Ok(json)) = (storage(), serde_json::to_string(session)) {
            let _ = storage.set_item(SESSION, &json);
        }
    }

    fn stored() -> Option<LaunchSession> {
        let json = storage()?.get_item(SESSION).ok().flatten()?;
        serde_json::from_str(&json).ok()
    }

    /// Whether this tab keeps a launch (a reload after a launch).
    pub fn has_session() -> bool {
        stored().is_some()
    }

    /// Issuer of the launch kept by this tab.
    pub fn stored_issuer() -> Option<String> {
        stored()?.issuer
    }

    /// Forgets the launch of this tab.
    pub fn forget() {
        if let Some(storage) = storage() {
            let _ = storage.remove_item(SESSION);
        }
    }

    /// GET returning the body of a successful response.
    async fn get_text(url: &str, no_store: bool) -> Result<(u16, String), LaunchError> {
        let request = reqwest::Client::new()
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json");
        #[cfg(target_arch = "wasm32")]
        let request = if no_store {
            request.fetch_cache_no_store()
        } else {
            request
        };
        #[cfg(not(target_arch = "wasm32"))]
        let _ = no_store;
        let response = request
            .send()
            .await
            .map_err(|e| LaunchError::Unreachable(e.to_string()))?;
        let status = response.status().as_u16();
        let text = response
            .text()
            .await
            .map_err(|e| LaunchError::Unreachable(e.to_string()))?;
        Ok((status, text))
    }

    /// Launch endpoint of the trusted `issuer`, from its discovery document.
    async fn discover(issuer: &str) -> Result<String, LaunchError> {
        let url = discovery_url(issuer);
        let (status, text) = get_text(&url, false).await?;
        if !(200..300).contains(&status) {
            return Err(LaunchError::Discovery(format!("{url} : HTTP {status}")));
        }
        parse_discovery(issuer, &text)
    }

    /// Asks `endpoint` (absolute, or relative to the app) for the
    /// configuration of `token`.
    async fn exchange(
        origin: &str,
        endpoint: &str,
        token: &str,
    ) -> Result<RemoteConfig, LaunchError> {
        let url = config_request_url(origin, endpoint, token)?;
        // The response holds a JWT: keep it out of the HTTP cache.
        let (status, text) = get_text(&url, true).await?;
        if !(200..300).contains(&status) {
            return Err(LaunchError::from_status(status));
        }
        parse_response(&config_endpoint(origin, endpoint), &text)
    }

    /// The launch of this tab: with a token, a new launch (it replaces the
    /// previous one of the tab) from the trusted `iss` or, without one, from
    /// `launch.configUrl`; otherwise the launch kept by the tab if it has not
    /// expired. Every launch is checked (`LaunchSession::client`) before it
    /// is kept.
    pub async fn resolve(
        settings: &LaunchSettings,
        trusted: &[String],
        params: LaunchParams,
        origin: &str,
    ) -> Result<LaunchSession, LaunchError> {
        let issuer = params
            .issuer
            .as_deref()
            .map(|iss| trusted_issuer(iss, trusted))
            .transpose()?;
        let session = match (params.token, issuer) {
            (Some(token), Some(issuer)) => {
                forget();
                let endpoint = discover(&issuer).await?;
                let remote = exchange(origin, &endpoint, &token).await?;
                LaunchSession {
                    issuer: Some(issuer),
                    remote,
                }
            }
            (Some(token), None) => {
                forget();
                LaunchSession {
                    issuer: None,
                    remote: exchange(origin, settings.config_url(), &token).await?,
                }
            }
            // A link with `iss` and no token is not a launch.
            (None, Some(_)) => return Err(LaunchError::MissingToken),
            (None, None) => stored().ok_or(LaunchError::MissingToken)?,
        };
        if let Err(e) = session.client(origin, trusted) {
            forget();
            return Err(e);
        }
        if session.remote.is_expired(now_ms()) {
            forget();
            return Err(LaunchError::Expired);
        }
        save(&session);
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    fn jwt(claims: &str) -> String {
        format!(
            "{}.{}.sig",
            URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256"}"#),
            URL_SAFE_NO_PAD.encode(claims)
        )
    }

    const EXAMPLE: &str = r#"{
        "dicomweb": {
            "qidoRoot": "https://app-a.com/dicomweb/col_123/qido",
            "wadoRoot": "https://app-a.com/dicomweb/col_123/wado"
        },
        "authorization": {"token": "eyJhbGciOiJIUzI1NiIsIn", "type": "Bearer"}
    }"#;

    #[test]
    fn strip_param_alone_leaves_an_empty_query() {
        assert_eq!(
            strip_param("?launchToken=abc123", LAUNCH_PARAM),
            (Some("abc123".into()), String::new())
        );
    }

    #[test]
    fn strip_param_keeps_the_other_parameters_as_they_were() {
        assert_eq!(
            strip_param(
                "?StudyInstanceUIDs=1.2.3%2C4.5&launchToken=abc&lang=en",
                LAUNCH_PARAM
            ),
            (
                Some("abc".into()),
                "?StudyInstanceUIDs=1.2.3%2C4.5&lang=en".into()
            )
        );
    }

    #[test]
    fn strip_param_without_the_parameter_changes_nothing() {
        assert_eq!(
            strip_param("?lang=en", LAUNCH_PARAM),
            (None, "?lang=en".into())
        );
        assert_eq!(strip_param("", LAUNCH_PARAM), (None, String::new()));
    }

    #[test]
    fn strip_param_decodes_the_value_and_removes_every_copy() {
        assert_eq!(
            strip_param(
                "?launchToken=&launchToken=a%2Bb+c&launchToken=z",
                LAUNCH_PARAM
            ),
            (Some("a+b c".into()), String::new())
        );
    }

    #[test]
    fn parse_remote_reads_the_portal_example() {
        let remote = parse_remote(EXAMPLE).unwrap();
        assert_eq!(
            remote.dicomweb.qido_root,
            "https://app-a.com/dicomweb/col_123/qido"
        );
        assert_eq!(
            remote.authorization_header().unwrap(),
            "Bearer eyJhbGciOiJIUzI1NiIsIn"
        );
        let config = remote.to_dicomweb("https://oxideview.com");
        assert_eq!(config.wado_root, "https://app-a.com/dicomweb/col_123/wado");
        // Without stowRoot, STOW goes to the WADO root.
        assert_eq!(config.stow_root, config.wado_root);
        assert_eq!(config.auth_header, None);
    }

    #[test]
    fn parse_remote_resolves_relative_roots_and_defaults_to_bearer() {
        let remote = parse_remote(
            r#"{"dicomweb": {"qidoRoot": "/dw/q", "wadoRoot": "/dw/w", "stowRoot": "/dw/s"},
                "authorization": {"token": "t0k"}, "name": "Collection 123"}"#,
        )
        .unwrap();
        assert_eq!(remote.authorization_header().unwrap(), "Bearer t0k");
        assert_eq!(remote.name.as_deref(), Some("Collection 123"));
        let config = remote.to_dicomweb("http://localhost:8080");
        assert_eq!(config.qido_root, "http://localhost:8080/dw/q");
        assert_eq!(config.stow_root, "http://localhost:8080/dw/s");
    }

    #[test]
    fn parse_remote_rejects_html_and_missing_fields() {
        let html = parse_remote("<!DOCTYPE html><html></html>").unwrap_err();
        assert!(matches!(html, LaunchError::Invalid(_)));
        assert!(!html.is_denied());
        assert!(parse_remote(r#"{"dicomweb": {"qidoRoot": "/q", "wadoRoot": "/w"}}"#).is_err());
    }

    #[test]
    fn parse_response_names_the_endpoint_that_answered_with_a_page() {
        // The viewer's own origin serves index.html for any unknown path.
        let endpoint = "http://localhost:8081/api/config";
        let error = parse_response(endpoint, "\n <!doctype html><html></html>").unwrap_err();
        assert_eq!(error, LaunchError::NotJson(endpoint.into()));
        assert!(error.to_string().contains(endpoint));
        assert!(error.to_string().contains("launch.configUrl"));
        assert!(!error.is_denied());
        assert_eq!(parse_response(endpoint, EXAMPLE), parse_remote(EXAMPLE));
    }

    #[test]
    fn config_endpoint_drops_the_query() {
        assert_eq!(
            config_endpoint("http://localhost:8081", "/api/config"),
            "http://localhost:8081/api/config"
        );
        assert_eq!(
            config_endpoint("http://v", "https://a.example/api/viewer-config?x=1"),
            "https://a.example/api/viewer-config"
        );
    }

    #[test]
    fn authorization_header_normalizes_the_scheme_and_rejects_bad_tokens() {
        let mut remote = parse_remote(EXAMPLE).unwrap();
        remote.authorization.kind = "bearer".into();
        remote.authorization.token = " abc ".into();
        assert_eq!(remote.authorization_header().unwrap(), "Bearer abc");
        for bad in ["", "a b", "a\nb", "é"] {
            remote.authorization.token = bad.into();
            assert!(remote.authorization_header().is_err(), "{bad:?}");
        }
        let json = EXAMPLE.replace("eyJhbGciOiJIUzI1NiIsIn", "");
        assert!(parse_remote(&json).is_err());
    }

    #[test]
    fn write_needs_the_dicomweb_write_scope() {
        let mut remote = parse_remote(EXAMPLE).unwrap();
        for (claims, scopes, write) in [
            (
                r#"{"scope":"dicomweb.read dicomweb.write"}"#,
                vec!["dicomweb.read", "dicomweb.write"],
                true,
            ),
            (
                r#"{"scope":"  dicomweb.write\tdicomweb.read "}"#,
                vec!["dicomweb.write", "dicomweb.read"],
                true,
            ),
            (r#"{"scope":"dicomweb.read"}"#, vec!["dicomweb.read"], false),
            (
                r#"{"scope":"dicomweb.writer"}"#,
                vec!["dicomweb.writer"],
                false,
            ),
            (r#"{"scope":""}"#, vec![], false),
            (r#"{"sub":"1"}"#, vec![], false),
            // Not an OAuth 2.0 scope string.
            (r#"{"scope":["dicomweb.write"]}"#, vec![], false),
        ] {
            remote.authorization.token = jwt(claims);
            assert_eq!(remote.scopes(), scopes, "{claims}");
            assert_eq!(remote.can_write(), write, "{claims}");
        }
        // An opaque token grants no scope.
        remote.authorization.token = "opaque".into();
        assert!(!remote.can_write());
    }

    #[test]
    fn expiry_comes_from_the_jwt_exp_claim() {
        let mut remote = parse_remote(EXAMPLE).unwrap();
        remote.authorization.token = jwt(r#"{"sub":"42","name":"Dr A","exp":1000}"#);
        assert_eq!(remote.expires_at_ms(), Some(1_000_000.0));
        assert!(!remote.is_expired(999_999.0));
        assert!(remote.is_expired(1_000_000.0));
        assert_eq!(remote.user().as_deref(), Some("Dr A"));
        // An opaque token never expires on the client side.
        remote.authorization.token = "opaque-token".into();
        assert_eq!(remote.expires_at_ms(), None);
        assert!(!remote.is_expired(f64::MAX));
        assert_eq!(remote.user(), None);
    }

    #[test]
    fn person_name_comes_from_the_family_and_given_name_claims() {
        let mut remote = parse_remote(EXAMPLE).unwrap();
        remote.authorization.token = jwt(
            r#"{"sub":"42","name":"Jeanne Dupont","family_name":"Dupont","given_name":"Jeanne"}"#,
        );
        assert_eq!(remote.person_name().as_deref(), Some("Dupont^Jeanne"));
        remote.authorization.token = jwt(r#"{"sub":"42","name":"Jeanne Dupont"}"#);
        assert_eq!(remote.person_name(), None);
    }

    #[test]
    fn the_user_id_is_the_issuer_and_subject_of_the_jwt() {
        let mut remote = parse_remote(EXAMPLE).unwrap();
        remote.authorization.token =
            jwt(r#"{"iss":"https://portal.test","sub":"42","name":"Jeanne Dupont"}"#);
        assert_eq!(remote.user_id().as_deref(), Some("https://portal.test#42"));
        // The display name is never the id.
        remote.authorization.token = jwt(r#"{"sub":"42","name":"Jeanne Dupont"}"#);
        assert_eq!(remote.user_id(), None);
        remote.authorization.token = "opaque-token".into();
        assert_eq!(remote.user_id(), None);
    }

    #[test]
    fn remote_config_survives_the_tab_storage_round_trip() {
        let remote = parse_remote(EXAMPLE).unwrap();
        let json = serde_json::to_string(&remote).unwrap();
        assert_eq!(parse_remote(&json).unwrap(), remote);
    }

    #[test]
    fn config_request_url_carries_the_token_encoded() {
        assert_eq!(
            config_request_url("http://localhost:8080", "/api/config", "abc123").unwrap(),
            "http://localhost:8080/api/config?launchToken=abc123"
        );
        assert_eq!(
            config_request_url("http://x", "https://app-a.com/api/config?v=2", "a+b c").unwrap(),
            "https://app-a.com/api/config?v=2&launchToken=a%2Bb+c"
        );
    }

    #[test]
    fn refusals_are_told_apart_from_failures() {
        for status in [400, 401, 403, 404, 410] {
            assert!(LaunchError::from_status(status).is_denied(), "{status}");
        }
        assert!(!LaunchError::from_status(500).is_denied());
        assert!(!LaunchError::from_status(503).is_denied());
        assert!(LaunchError::MissingToken.is_denied());
        assert!(LaunchError::Expired.is_denied());
    }

    const ISSUER: &str = "https://portal-a.example.org";

    /// Configuration as a portal sends it: roots under the `aud` of a JWT
    /// issued by `ISSUER`.
    fn issued(claims: &str) -> RemoteConfig {
        let mut remote = parse_remote(&EXAMPLE.replace("https://app-a.com", ISSUER)).unwrap();
        remote.authorization.token = jwt(claims);
        remote
    }

    const GOOD_CLAIMS: &str = r#"{"iss":"https://portal-a.example.org","aud":"https://portal-a.example.org/dicomweb","sub":"1"}"#;

    #[test]
    fn strip_param_removes_iss_and_token_together() {
        let (iss, rest) = strip_param(
            "?iss=https%3A%2F%2Fportal-a.example.org&launchToken=abc&x=1",
            ISSUER_PARAM,
        );
        assert_eq!(iss.as_deref(), Some(ISSUER));
        let (token, rest) = strip_param(&rest, LAUNCH_PARAM);
        assert_eq!((token.as_deref(), rest.as_str()), (Some("abc"), "?x=1"));
    }

    #[test]
    fn only_listed_issuers_are_trusted() {
        let trusted = vec![
            ISSUER.to_string(),
            "https://pacs.hopital.example/".to_string(),
        ];
        assert_eq!(trusted_issuer(ISSUER, &trusted).unwrap(), ISSUER);
        assert_eq!(
            trusted_issuer("https://portal-a.example.org/", &trusted).unwrap(),
            ISSUER
        );
        assert_eq!(
            trusted_issuer("https://pacs.hopital.example", &trusted).unwrap(),
            "https://pacs.hopital.example"
        );
        for forged in [
            "https://pirate.example",
            "https://portal-a.example.org.pirate.example",
            "https://portal-a.example.org/sub",
            "http://portal-a.example.org",
            "javascript:alert(1)",
            "",
        ] {
            let error = trusted_issuer(forged, &trusted).unwrap_err();
            assert_eq!(error, LaunchError::UntrustedIssuer(forged.into()));
            assert!(error.is_denied());
        }
        assert!(trusted_issuer(ISSUER, &[]).is_err());
    }

    #[test]
    fn discovery_gives_the_launch_endpoint() {
        assert_eq!(
            discovery_url(ISSUER),
            "https://portal-a.example.org/.well-known/dicomweb-launch"
        );
        assert_eq!(
            discovery_url("https://h.example/portal/"),
            "https://h.example/portal/.well-known/dicomweb-launch"
        );
        let absolute = r#"{"launch_endpoint": "https://api.portal-a.example.org/viewer-config"}"#;
        assert_eq!(
            parse_discovery(ISSUER, absolute).unwrap(),
            "https://api.portal-a.example.org/viewer-config"
        );
        // Relative to the issuer.
        let relative = r#"{"launch_endpoint": "/api/viewer-config", "other": 1}"#;
        assert_eq!(
            parse_discovery(ISSUER, relative).unwrap(),
            "https://portal-a.example.org/api/viewer-config"
        );
        let page = parse_discovery(ISSUER, "<!doctype html>").unwrap_err();
        assert_eq!(page, LaunchError::NotJson(discovery_url(ISSUER)));
        for bad in [
            "{}",
            r#"{"launch_endpoint": ""}"#,
            r#"{"launch_endpoint": "javascript:x"}"#,
        ] {
            assert!(
                matches!(parse_discovery(ISSUER, bad), Err(LaunchError::Discovery(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn issuer_launch_checks_iss_and_scopes_the_jwt_to_aud() {
        let scope = issued(GOOD_CLAIMS)
            .check(Some(ISSUER), "https://viewer.example")
            .unwrap();
        assert_eq!(
            scope,
            vec!["https://portal-a.example.org/dicomweb".to_string()]
        );

        // `aud` may also be an array; one of them must cover every root.
        let array = r#"{"iss":"https://portal-a.example.org/","aud":["x","https://portal-a.example.org/dicomweb/"]}"#;
        assert!(issued(array).check(Some(ISSUER), "https://v").is_ok());

        for (claims, why) in [
            (
                r#"{"iss":"https://portal-b.example.org","aud":"https://portal-a.example.org/dicomweb"}"#,
                "iss",
            ),
            (r#"{"aud":"https://portal-a.example.org/dicomweb"}"#, "iss"),
            (r#"{"iss":"https://portal-a.example.org"}"#, "aud"),
            (
                r#"{"iss":"https://portal-a.example.org","aud":"https://portal-a.example.org/dicomweb/col_9"}"#,
                "qido",
            ),
            (
                r#"{"iss":"https://portal-a.example.org","aud":"https://portal-a.example.org/dicom"}"#,
                "qido",
            ),
        ] {
            let error = issued(claims).check(Some(ISSUER), "https://v").unwrap_err();
            assert!(error.is_denied(), "{claims}");
            assert!(error.to_string().contains(why), "{claims}: {error}");
        }
        // An opaque token cannot be checked.
        let mut opaque = issued(GOOD_CLAIMS);
        opaque.authorization.token = "opaque".into();
        assert!(
            opaque
                .check(Some(ISSUER), "https://v")
                .unwrap_err()
                .is_denied()
        );

        // A STOW root outside `aud` is refused too.
        let mut stow = issued(GOOD_CLAIMS);
        stow.dicomweb.stow_root = Some("https://pacs.example/stow".into());
        assert!(
            stow.check(Some(ISSUER), "https://v")
                .unwrap_err()
                .to_string()
                .contains("stow")
        );
    }

    #[test]
    fn configured_launch_scopes_the_jwt_to_aud_or_to_the_roots() {
        // `launch.configUrl`: no expected issuer, `aud` still binds if present.
        let scope = issued(GOOD_CLAIMS).check(None, "https://v").unwrap();
        assert_eq!(
            scope,
            vec!["https://portal-a.example.org/dicomweb".to_string()]
        );
        let mut remote = issued(r#"{"sub":"1"}"#);
        assert_eq!(
            remote.check(None, "https://v").unwrap(),
            vec![
                "https://portal-a.example.org/dicomweb/col_123/qido".to_string(),
                "https://portal-a.example.org/dicomweb/col_123/wado".to_string(),
            ]
        );
        remote.authorization.token = "opaque".into();
        assert!(remote.check(None, "https://v").is_ok());
        let outside = issued(r#"{"aud":"https://portal-a.example.org/dicomweb/col_9"}"#);
        assert!(outside.check(None, "https://v").is_err());
    }

    #[test]
    fn client_sends_the_jwt_only_within_its_scope() {
        let session = LaunchSession {
            issuer: Some(ISSUER.into()),
            remote: issued(GOOD_CLAIMS),
        };
        let client = session.client("https://v", &[ISSUER.to_string()]).unwrap();
        let config = client.config();
        assert_eq!(
            config.qido_root,
            "https://portal-a.example.org/dicomweb/col_123/qido"
        );
        assert_eq!(
            config.auth_header.as_deref(),
            Some(format!("Bearer {}", jwt(GOOD_CLAIMS)).as_str())
        );
        assert_eq!(
            config.auth_scope,
            vec!["https://portal-a.example.org/dicomweb".to_string()]
        );
        // A session kept by the tab is checked again: an issuer removed from
        // the list no longer opens it.
        assert!(session.client("https://v", &[]).unwrap_err().is_denied());
    }

    #[test]
    fn launch_session_survives_the_tab_storage_round_trip() {
        let session = LaunchSession {
            issuer: Some(ISSUER.into()),
            remote: issued(GOOD_CLAIMS),
        };
        let json = serde_json::to_string(&session).unwrap();
        assert_eq!(
            serde_json::from_str::<LaunchSession>(&json).unwrap(),
            session
        );
    }

    #[test]
    fn study_uid_comes_from_the_jwt_context() {
        let remote = issued(r#"{"iss":"x","context":{"study_uid":" 1.2.3 "}}"#);
        assert_eq!(remote.study_uids().as_deref(), Some("1.2.3"));
        assert_eq!(issued(GOOD_CLAIMS).study_uids(), None);
        assert_eq!(issued(r#"{"context":{"study_uid":""}}"#).study_uids(), None);
        assert_eq!(issued(r#"{"context":{"study_uid":12}}"#).study_uids(), None);
    }

    #[test]
    fn a_study_list_of_the_jwt_wins_over_its_study() {
        let remote =
            issued(r#"{"context":{"study_uids":[" 1.2.3 ","","4.5.6"],"study_uid":"9.9"}}"#);
        assert_eq!(remote.study_uids().as_deref(), Some("1.2.3,4.5.6"));
        // An empty or unreadable list: the single study.
        let remote = issued(r#"{"context":{"study_uids":[],"study_uid":"9.9"}}"#);
        assert_eq!(remote.study_uids().as_deref(), Some("9.9"));
        let remote = issued(r#"{"context":{"study_uids":"1.2.3","study_uid":"9.9"}}"#);
        assert_eq!(remote.study_uids().as_deref(), Some("9.9"));
        assert_eq!(
            issued(r#"{"context":{"study_uids":[1, 2]}}"#).study_uids(),
            None
        );
        // The viewer reads the list back from its address.
        assert_eq!(
            launch_target("/", "", remote_list().as_deref()).as_deref(),
            Some("/viewer?StudyInstanceUIDs=1.2.3%2C4.5.6")
        );
    }

    fn remote_list() -> Option<String> {
        issued(r#"{"context":{"study_uids":["1.2.3","4.5.6"]}}"#).study_uids()
    }

    #[test]
    fn launch_keeps_the_study_list_of_the_link() {
        assert_eq!(
            launch_target("/", "?StudyInstanceUIDs=1.2.3,4.5.6", Some("9.9")).as_deref(),
            Some("/viewer?StudyInstanceUIDs=1.2.3%2C4.5.6")
        );
        // Already on the viewer with its list: it stays.
        assert_eq!(
            launch_target("/viewer", "?StudyInstanceUIDs=1.2.3,4.5.6", None),
            None
        );
    }

    #[test]
    fn launch_on_the_home_page_opens_the_study_of_the_link() {
        assert_eq!(
            launch_target("/", "?StudyInstanceUIDs=1.2.3&lang=en", None).as_deref(),
            Some("/viewer?lang=en&StudyInstanceUIDs=1.2.3")
        );
        // The link names the study the user clicked: it wins over the JWT.
        assert_eq!(
            launch_target("/", "?StudyInstanceUIDs=1.2.3", Some("9.9")).as_deref(),
            Some("/viewer?StudyInstanceUIDs=1.2.3")
        );
    }

    #[test]
    fn launch_without_study_in_the_link_opens_the_study_of_the_jwt() {
        assert_eq!(
            launch_target("/", "", Some("1.2.3")).as_deref(),
            Some("/viewer?StudyInstanceUIDs=1.2.3")
        );
        assert_eq!(
            launch_target("/viewer", "?debug=1", Some("1.2.3")).as_deref(),
            Some("/viewer?debug=1&StudyInstanceUIDs=1.2.3")
        );
        assert_eq!(
            launch_target("/", "", Some("1.2&x=3")).as_deref(),
            Some("/viewer?StudyInstanceUIDs=1.2%26x%3D3")
        );
    }

    #[test]
    fn launch_stays_put_without_study_or_on_a_deep_link() {
        assert_eq!(launch_target("/", "?lang=en", None), None);
        assert_eq!(launch_target("/", "?StudyInstanceUIDs=", None), None);
        assert_eq!(
            launch_target("/viewer", "?StudyInstanceUIDs=1.2.3", Some("9.9")),
            None
        );
        assert_eq!(launch_target("/elsewhere", "", Some("1.2.3")), None);
    }
}
