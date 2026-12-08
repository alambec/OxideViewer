//! Root component: takes the launch token out of the address bar, loads the
//! configuration, opens the portal's collection (launch token) or signs in
//! (OIDC, if configured), provides the DICOMweb client, routes.

use leptos::prelude::*;
use leptos_router::components::{A, Route, Router, Routes};
use leptos_router::hooks::use_navigate;
use leptos_router::{NavigateOptions, path};
use oxideviewer_core::person::dicom_person_name;
use oxideviewer_dicomweb::DicomWebClient;

use crate::auth::browser::{self, SignIn, Start};
use crate::auth::{Discovery, OidcConfig, Session};
use crate::components::about_dialog::AboutButton;
use crate::components::settings_dialog::SettingsButton;
use crate::components::shortcuts_dialog::ShortcutsButton;
use crate::config::{LaunchSettings, load_config};
use crate::i18n::{lang, set_lang, tr};
use crate::launch::{self, LaunchError, LaunchParams, RemoteConfig};
use crate::pages::study_list::StudyListPage;
use crate::pages::viewer::ViewerPage;
use crate::preferences::UserPreferences;

/// Origin of the page, e.g. `http://localhost:8080`.
fn origin() -> String {
    window().location().origin().unwrap_or_default()
}

/// The signed-in user, provided as a context (author of the reports and
/// creator of the segmentations).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CurrentUser {
    /// Name to show and to write as report author.
    pub name: Option<String>,
    /// `Family^Given` (DICOM PN), when the identity provider gives them.
    pub person_name: Option<String>,
    /// Stable id (`iss#sub` of the OIDC ID token or of the portal's JWT):
    /// what the reading drafts are kept under, never the display name.
    pub id: Option<String>,
}

impl CurrentUser {
    pub fn named(name: Option<String>) -> CurrentUser {
        CurrentUser {
            name,
            person_name: None,
            id: None,
        }
    }

    /// Name written in the DICOM objects (content creator of a SEG or an
    /// ANN, observer and verifier of an SR), always a DICOM person name: the
    /// family and given names of the identity provider, else the display
    /// name put in that form (`Jeanne Dupont` → `Dupont^Jeanne`, see
    /// `oxideviewer_core::person`).
    pub fn creator(&self) -> Option<String> {
        self.person_name
            .as_deref()
            .and_then(dicom_person_name)
            .or_else(|| self.name.as_deref().and_then(dicom_person_name))
    }
}

/// Whether the user may write to the PACS (STOW-RS: SEG, SR), provided as a
/// context. A launch grants it with the `dicomweb.write` scope of its JWT;
/// data sources and OIDC always do (the server decides).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WriteAccess(pub bool);

impl WriteAccess {
    /// From the context; writable when none was provided.
    pub fn current() -> bool {
        use_context::<WriteAccess>().is_none_or(|w| w.0)
    }
}

/// What the top bar shows about the session.
#[derive(Clone)]
struct SessionInfo {
    user: Option<String>,
    sign_out: Callback<()>,
}

#[component]
pub fn App() -> impl IntoView {
    // First of all, and before the router reads the location: the launch
    // token must not stay in the address bar or the history.
    let launch_params = StoredValue::new(launch::browser::take_launch_params());
    // Frame decoders load while the user picks a study or the metadata
    // arrives, not behind the frame downloads.
    crate::decode_worker::warm_up();
    let config = LocalResource::new(|| async {
        let loaded = load_config(&crate::base_path::root_url()).await;
        crate::network::set_configured_frame_requests(loaded.0.concurrent_frame_requests);
        loaded
    });
    // Name of the launched collection; replaces the configured data source.
    let collection = RwSignal::new(None::<String>);
    let launch_settings = move |c: &crate::config::AppConfig| {
        launch_params
            .with_value(|p| c.launch_mode(p, launch::browser::has_session()))
            .then(|| c.launch.clone().unwrap_or_default())
    };
    let source_name = move || match config.get() {
        Some((c, _)) if launch_settings(&c).is_some() => collection.get().unwrap_or_default(),
        Some((c, _)) => c.source_name(),
        None => String::new(),
    };
    let session_info = RwSignal::new(None::<SessionInfo>);
    // User preferences (BF-28): above the header, whose settings dialog edits them; the
    // site's arrive with the configuration, the user's once someone is known.
    let preferences = UserPreferences::new();
    provide_context(preferences);
    // The settings dialog, which the shortcuts' popup opens on « Raccourcis ».
    provide_context(crate::components::settings_dialog::SettingsDialogState::new());
    // The shortcuts' popup, and what the viewer's active cell shows for it.
    provide_context(crate::components::shortcuts_dialog::ShortcutsState::new());
    // Applies the remembered language to the document (`<html lang>`).
    set_lang(lang());

    view! {
        <Router base=crate::base_path::current()>
            <header class="topbar">
                <A
                    href=crate::base_path::href("/")
                    attr:class="logo"
                    attr:data-testid="logo"
                    on:click=|ev: web_sys::MouseEvent| {
                        if !crate::pages::viewer::confirm_leaving() {
                            ev.prevent_default();
                        }
                    }
                >
                    {crate::components::icons::logo_mark()}
                    {crate::components::icons::wordmark()}
                </A>
                <span class="source">{source_name}</span>
                // Name, about, settings, sign-out; about and settings alone
                // without a session.
                {move || {
                    session_info
                        .get()
                        .map(|info| {
                            view! {
                                <span class="user" data-testid="current-user">
                                    {info.user.unwrap_or_else(|| tr("Connecté").into())}
                                </span>
                                <AboutButton />
                                <ShortcutsButton />
                                <SettingsButton />
                                <button
                                    class="sign-out"
                                    data-testid="sign-out"
                                    on:click=move |_| info.sign_out.run(())
                                >
                                    {move || tr("Déconnexion")}
                                </button>
                            }
                            .into_any()
                        })
                        .unwrap_or_else(|| view! { <AboutButton /> <ShortcutsButton /> <SettingsButton /> }.into_any())
                }}
            </header>
            <crate::components::disclaimer::ResearchDisclaimer />
            // The iPad app reloaded the page after iPadOS ended its web content process.
            {crate::host::browser::current()
                .filter(|host| host.restored_after_termination)
                .map(|_| view! {
                    <div class="banner" data-testid="host-terminated">
                        {move || tr("iPadOS a fermé l'affichage faute de mémoire : la page a été rechargée et le travail non enregistré est perdu.")}
                    </div>
                })}
            // A plain match, not <Suspense>: resources read by the pages would
            // register with a Suspense and bring its fallback back on every reload.
            {move || match config.get() {
                None => {
                    view! { <p class="list-state">{tr("Chargement de la configuration…")}</p> }
                        .into_any()
                }
                Some((config, warning)) => {
                    crate::memory::browser::apply(config.memory_profile.as_deref());
                    let (mut reports, questionnaire_error) = config.report_settings();
                    // The priors panel searches in launch mode only with `launch.priors`.
                    reports.priors = config.priors_enabled(launch_settings(&config).as_ref());
                    provide_context(reports);
                    let uid_error = config.apply_uid_prefix();
                    let (site_preferences, preferences_error) = config.site_preferences();
                    preferences.set_site(site_preferences);
                    let warnings: Vec<String> = [warning, questionnaire_error, uid_error, preferences_error]
                        .into_iter()
                        .flatten()
                        .collect();
                    let warning = (!warnings.is_empty()).then(|| warnings.join(" · "));
                    let banner = warning
                        .map(|w| view! { <div class="banner" data-testid="config-warning">{w}</div> });
                    // A portal launch brings its own server and credentials,
                    // so it comes before the data sources and OIDC.
                    if let Some(settings) = launch_settings(&config) {
                        return view! {
                            {banner}
                            <Launched
                                settings=settings
                                trusted=config.trusted_issuers.clone()
                                params=launch_params.get_value()
                                session_info=session_info
                                collection=collection
                            />
                        }
                            .into_any();
                    }
                    let Some(source) = config.data_sources.first() else {
                        return view! {
                            {banner}
                            <p class="list-state error">{tr("Aucune source de données")}</p>
                        }
                            .into_any();
                    };
                    let client = DicomWebClient::new(source.to_dicomweb(&origin()));
                    provide_context(client.clone());
                    match config.oidc.clone() {
                        None => {
                            preferences.open_for(None);
                            provide_context(CurrentUser::default());
                            provide_context(WriteAccess(true));
                            view! { {banner} <Pages /> }.into_any()
                        }
                        Some(oidc) => {
                            view! { {banner} <SignedIn oidc=oidc client=client session_info=session_info /> }
                                .into_any()
                        }
                    }
                }
            }}
        </Router>
    }
}

#[component]
fn Pages() -> impl IntoView {
    view! {
        <main>
            <Routes fallback=|| view! { <p class="list-state">{tr("Page introuvable")}</p> }>
                <Route path=path!("/") view=StudyListPage />
                <Route path=path!("/viewer") view=ViewerPage />
            </Routes>
        </main>
    }
}

/// Opens the collection a portal launched the viewer on: exchanges the
/// launch token for the DICOMweb roots and a JWT (or reuses this tab's launch
/// after a reload), then shows the pages with a client sending that JWT.
#[component]
fn Launched(
    settings: LaunchSettings,
    trusted: Vec<String>,
    params: LaunchParams,
    session_info: RwSignal<Option<SessionInfo>>,
    collection: RwSignal<Option<String>>,
) -> impl IntoView {
    // Back to the portal: the trusted issuer of the launch, else the
    // configured portal. An untrusted `iss` is never linked to.
    let issuer = params
        .issuer
        .as_deref()
        .and_then(|iss| launch::trusted_issuer(iss, &trusted).ok())
        .or_else(|| {
            (params.issuer.is_none() && params.token.is_none())
                .then(launch::browser::stored_issuer)
                .flatten()
        });
    let portal = issuer.or_else(|| settings.portal_url.clone());
    let params = StoredValue::new(params);
    let trusted = StoredValue::new(trusted);
    let launch = {
        let settings = settings.clone();
        LocalResource::new(move || {
            let settings = settings.clone();
            // Retrying reuses the token: only failures that did not consume it
            // (network, server error) offer a retry.
            let params = params.get_value();
            let trusted = trusted.get_value();
            async move { launch::browser::resolve(&settings, &trusted, params, &origin()).await }
        })
    };
    move || match launch.get() {
        None => view! {
            <div class="boot" data-testid="launching">
                <div class="spinner" aria-hidden="true"></div>
                <p>{tr("Ouverture de la collection…")}</p>
            </div>
        }
        .into_any(),
        Some(Err(e)) if e.is_denied() => {
            view! { <AccessDenied error=e portal=portal.clone() /> }.into_any()
        }
        Some(Err(e)) => {
            view! { <LaunchFailed error=e retry=Callback::new(move |()| launch.refetch()) /> }
                .into_any()
        }
        Some(Ok(session)) => match trusted.with_value(|t| session.client(&origin(), t)) {
            Err(e) => {
                view! { <LaunchFailed error=e retry=Callback::new(move |()| launch.refetch()) /> }
                    .into_any()
            }
            Ok(client) => {
                let remote = session.remote;
                // A new launch opens the study named by the link or the JWT;
                // a reload of the tab stays where the user went.
                if params.with_value(|p| p.token.is_some()) {
                    let location = window().location();
                    let target = launch::launch_target(
                        &crate::base_path::strip(
                            &crate::base_path::current(),
                            &location.pathname().unwrap_or_default(),
                        ),
                        &location.search().unwrap_or_default(),
                        remote.study_uids().as_deref(),
                    );
                    if let Some(target) = target {
                        use_navigate()(
                            &target,
                            NavigateOptions {
                                replace: true,
                                ..NavigateOptions::default()
                            },
                        );
                    }
                }
                let portal = session.issuer.or_else(|| settings.portal_url.clone());
                provide_context(client);
                if let Some(preferences) = use_context::<UserPreferences>() {
                    preferences.open_for(remote.user_id().as_deref());
                }
                provide_context(CurrentUser {
                    name: remote.user(),
                    person_name: remote.person_name(),
                    id: remote.user_id(),
                });
                provide_context(WriteAccess(remote.can_write()));
                collection.set(Some(
                    remote
                        .name
                        .clone()
                        .unwrap_or_else(|| tr("Collection").into()),
                ));
                let sign_out = {
                    let portal = portal.clone();
                    Callback::new(move |()| {
                        launch::browser::forget();
                        let home = crate::base_path::href("/");
                        let _ = window()
                            .location()
                            .assign(portal.as_deref().unwrap_or(&home));
                    })
                };
                session_info.set(Some(SessionInfo {
                    user: remote.user(),
                    sign_out,
                }));
                let expired = RwSignal::new(false);
                schedule_expiry(&remote, expired);
                let portal = portal.clone();
                view! {
                    {move || {
                        expired.get().then(|| {
                            let link = portal.clone().map(|url| {
                                view! {
                                    <a href=url data-testid="back-to-portal">
                                        {move || tr("Retour au portail")}
                                    </a>
                                }
                            });
                            view! {
                                <div class="banner" data-testid="launch-expired">
                                    {move || tr("Accès expiré. Relancez la visionneuse depuis le portail.")}
                                    " "
                                    {link}
                                </div>
                            }
                        })
                    }}
                    <Pages />
                }
                .into_any()
            }
        },
    }
}

/// Shows the "access expired" banner when the JWT expires.
fn schedule_expiry(remote: &RemoteConfig, expired: RwSignal<bool>) {
    let Some(at) = remote.expires_at_ms() else {
        return;
    };
    let delay = (at - launch::browser::now_ms()).clamp(0.0, f64::from(i32::MAX));
    set_timeout(
        move || {
            expired.try_set(true);
        },
        std::time::Duration::from_millis(delay as u64),
    );
}

/// Full-page refusal: the launch token was refused, has expired or is missing.
#[component]
fn AccessDenied(error: LaunchError, portal: Option<String>) -> impl IntoView {
    view! {
        <div class="boot" data-testid="access-denied">
            <div class="boot-card">
                <div class="boot-icon denied" aria-hidden="true">"!"</div>
                <h1>{move || tr("Accès refusé ou expiré")}</h1>
                <p>
                    {move || tr("Le lien d'ouverture n'est plus valide. Relancez la visionneuse depuis le portail.")}
                </p>
                <p class="detail" data-testid="access-denied-detail">{error.to_string()}</p>
                {portal.map(|url| view! {
                    <a class="boot-action" href=url data-testid="back-to-portal">
                        {move || tr("Retour au portail")}
                    </a>
                })}
            </div>
        </div>
    }
}

/// Full-page failure that retrying may fix (network, server error).
#[component]
fn LaunchFailed(error: LaunchError, retry: Callback<()>) -> impl IntoView {
    view! {
        <div class="boot" data-testid="launch-error">
            <div class="boot-card">
                <div class="boot-icon" aria-hidden="true">"!"</div>
                <h1>{move || tr("Impossible d'ouvrir la collection")}</h1>
                <p class="detail">{error.to_string()}</p>
                <button class="boot-action" data-testid="launch-retry" on:click=move |_| retry.run(())>
                    {move || tr("Réessayer")}
                </button>
            </div>
        </div>
    }
}

/// Signs in with OpenID Connect, then shows the pages with the access token
/// on every DICOMweb request (refreshed before it expires).
#[component]
fn SignedIn(
    oidc: OidcConfig,
    client: DicomWebClient,
    session_info: RwSignal<Option<SessionInfo>>,
) -> impl IntoView {
    let login = {
        let oidc = oidc.clone();
        LocalResource::new(move || {
            let oidc = oidc.clone();
            async move {
                let discovery = browser::discover(&oidc).await?;
                let outcome = browser::sign_in(&oidc, &discovery).await?;
                Ok::<_, String>((discovery, outcome))
            }
        })
    };
    let expired = RwSignal::new(false);
    move || match login.get() {
        None => view! { <p class="list-state" data-testid="signing-in">{tr("Connexion…")}</p> }
            .into_any(),
        Some(Err(e)) => {
            let oidc = oidc.clone();
            view! {
                <div class="auth-error" data-testid="auth-error">
                    <p>{tr("Connexion impossible : ")} {e}</p>
                    <button on:click=move |_| {
                        let oidc = oidc.clone();
                        leptos::task::spawn_local(async move {
                            if let Ok(discovery) = browser::discover(&oidc).await
                                && browser::start(&oidc, &discovery) == Start::Host
                            {
                                // Under a native host, signing in again asks the host.
                                login.refetch();
                            }
                        });
                    }>{move || tr("Réessayer")}</button>
                </div>
            }
            .into_any()
        }
        Some(Ok((_, SignIn::Redirecting))) => {
            view! { <p class="list-state">{tr("Redirection vers le fournisseur d'identité…")}</p> }
                .into_any()
        }
        Some(Ok((discovery, SignIn::Ready { session, return_to }))) => {
            if let Some(path) = return_to {
                // Replace the redirect URI (with the code) by the page asked
                // for, never off-origin (safe_return_path, also applied at the
                // source in auth.rs).
                use_navigate()(
                    &crate::auth::safe_return_path(&path),
                    NavigateOptions {
                        replace: true,
                        ..NavigateOptions::default()
                    },
                );
            }
            client.set_auth_header(Some(session.authorization_header()));
            if let Some(preferences) = use_context::<UserPreferences>() {
                preferences.open_for(session.user_id.as_deref());
            }
            provide_context(CurrentUser {
                name: session.user.clone(),
                person_name: session.person_name.clone(),
                id: session.user_id.clone(),
            });
            provide_context(WriteAccess(true));
            let current = StoredValue::new(session.clone());
            let sign_out = {
                let (oidc, discovery) = (oidc.clone(), discovery.clone());
                Callback::new(move |()| browser::sign_out(&oidc, &discovery, &current.get_value()))
            };
            session_info.set(Some(SessionInfo {
                user: session.user.clone(),
                sign_out,
            }));
            schedule_refresh(
                oidc.clone(),
                discovery.clone(),
                client.clone(),
                current,
                expired,
            );
            let (oidc, discovery) = (oidc.clone(), discovery.clone());
            let client = client.clone();
            view! {
                {move || {
                    expired.get().then(|| {
                        let (oidc, discovery, client) = (oidc.clone(), discovery.clone(), client.clone());
                        view! {
                            <div class="banner" data-testid="session-expired">
                                {move || tr("Session expirée. ")}
                                <button on:click=move |_| {
                                    if browser::start(&oidc, &discovery) == Start::Host {
                                        // Under a native host, a new session in place: the pages
                                        // and their unsaved work stay.
                                        let (oidc, discovery, client) =
                                            (oidc.clone(), discovery.clone(), client.clone());
                                        leptos::task::spawn_local(async move {
                                            match browser::sign_in_through_host(&oidc, &discovery).await {
                                                Ok(session) => {
                                                    client.set_auth_header(Some(session.authorization_header()));
                                                    current.try_set_value(session);
                                                    expired.try_set(false);
                                                    schedule_refresh(oidc, discovery, client, current, expired);
                                                }
                                                Err(e) => leptos::logging::warn!("reconnexion impossible : {e}"),
                                            }
                                        });
                                    }
                                }>
                                    {move || tr("Se reconnecter")}
                                </button>
                            </div>
                        }
                    })
                }}
                <Pages />
            }
            .into_any()
        }
    }
}

/// Refreshes the access token a minute before it expires, again and again;
/// on failure, shows the "session expired" banner.
fn schedule_refresh(
    oidc: OidcConfig,
    discovery: Discovery,
    client: DicomWebClient,
    current: StoredValue<Session>,
    expired: RwSignal<bool>,
) {
    let delay = browser::refresh_delay_ms(&current.get_value());
    set_timeout(
        move || {
            leptos::task::spawn_local(async move {
                let Some(session) = current.try_get_value() else {
                    return;
                };
                match browser::refresh(&oidc, &discovery, &session).await {
                    Ok(fresh) => {
                        client.set_auth_header(Some(fresh.authorization_header()));
                        current.try_set_value(fresh);
                        schedule_refresh(oidc, discovery, client, current, expired);
                    }
                    Err(e) => {
                        leptos::logging::warn!("rafraîchissement du jeton impossible : {e}");
                        expired.try_set(true);
                    }
                }
            });
        },
        std::time::Duration::from_millis(delay as u64),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creator_prefers_family_and_given_names() {
        let user = CurrentUser {
            name: Some("Jeanne Dupont".into()),
            person_name: Some("Dupont^Jeanne".into()),
            id: None,
        };
        assert_eq!(user.creator().as_deref(), Some("Dupont^Jeanne"));
        let user = CurrentUser::named(Some("jdupont".into()));
        assert_eq!(user.creator().as_deref(), Some("jdupont"));
        // A display name only is put in DICOM form.
        let user = CurrentUser::named(Some("Jeanne DUPONT".into()));
        assert_eq!(user.creator().as_deref(), Some("DUPONT^Jeanne"));
        let user = CurrentUser::named(Some("Dupont, Jeanne".into()));
        assert_eq!(user.creator().as_deref(), Some("Dupont^Jeanne"));
        assert_eq!(CurrentUser::named(Some(" ".into())).creator(), None);
        assert_eq!(CurrentUser::default().creator(), None);
    }
}
