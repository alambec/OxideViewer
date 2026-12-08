//! Data source configuration loaded from `config.json` (next to `index.html`).

use oxideviewer_dicomweb::DicomWebConfig;
use serde::Deserialize;

use crate::dose_objectives::{ObjectiveRule, ObjectiveRuleConfig};
use crate::launch::LaunchParams;
use crate::preferences::{Preferences, rejected_list};
use crate::workflows::{self, Workflow, WorkflowConfig};

/// One DICOMweb server. Roots may be relative to the app origin.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataSourceConfig {
    pub name: String,
    pub qido_root: String,
    pub wado_root: String,
    /// STOW-RS root; `wadoRoot` when absent (a read-only server then refuses
    /// the stores, the tools stay shown).
    #[serde(default)]
    pub stow_root: Option<String>,
    #[serde(default)]
    pub auth_token: Option<String>,
}

/// Contents of `/config.json`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    pub data_sources: Vec<DataSourceConfig>,
    /// Written as the institution of the reports.
    #[serde(default)]
    pub institution_name: Option<String>,
    /// Questionnaire answered for each segment, in the format of the PARADIM
    /// OHIF extension (see `oxideviewer_core::questionnaire`).
    #[serde(default)]
    pub characteristic_options_list: Option<serde_json::Value>,
    /// Other named questionnaires the user can choose from when starting a
    /// segmentation (see `crate::workflows`).
    #[serde(default)]
    pub segmentation_workflows: Vec<WorkflowConfig>,
    /// OpenID Connect sign-in; without it the app is open.
    #[serde(default)]
    pub oidc: Option<crate::auth::OidcConfig>,
    /// Launch from a portal with a `launchToken` (see `crate::launch`); when
    /// present, the viewer only opens the collection the token grants.
    #[serde(default)]
    pub launch: Option<LaunchSettings>,
    /// Portals allowed to launch the viewer with `?iss=…&launchToken=…`
    /// (SMART App Launch style, see `crate::launch`): the `iss` of a launch
    /// must be one of them, compared without trailing slash.
    #[serde(default)]
    pub trusted_issuers: Vec<String>,
    /// Frame requests kept in flight towards the DICOMweb server, all series
    /// together; by default 6, or 64 when the browser reports HTTP/2 or
    /// HTTP/3 (see `crate::network`).
    #[serde(default)]
    pub concurrent_frame_requests: Option<usize>,
    /// Shows a button saving the segmentation (SEG) and its
    /// characterizations (SR) as files, under « Exporter vers le PACS »;
    /// hidden by default (`OXIDEVIEWER_ALLOW_DOWNLOAD` in the image).
    #[serde(default)]
    pub allow_download: bool,
    /// `"workstation"` or `"tablet"`: the budgets of caches, textures and volumes
    /// (`memory::MemoryProfile`); by default a tablet under the iPad app or on a touch-first
    /// screen, else a workstation.
    #[serde(default)]
    pub memory_profile: Option<String>,
    /// Root of the UIDs of the objects the viewer writes (SEG, SR, ANN),
    /// e.g. the organization's; OxideViewer's own
    /// (`oxideviewer_core::uid::OXIDEVIEWER_UID_ROOT`) without it, `2.25` for
    /// UUID-derived UIDs. An invalid root is
    /// reported by a banner and the viewer then writes nothing (see
    /// `oxideviewer_core::uid`; `OXIDEVIEWER_UID_PREFIX` in the image).
    #[serde(default)]
    pub uid_prefix: Option<String>,
    /// Dose objectives checked on the DVHs, per structure name (see
    /// `crate::dose_objectives`).
    #[serde(default)]
    pub dose_objectives: Vec<ObjectiveRuleConfig>,
    /// Keeps a draft of the unsaved segmentations and measurements in this
    /// browser (IndexedDB), offered back on the next opening of the study;
    /// `false` writes and reads nothing there (shared workstations), the
    /// alert before closing stays (`OXIDEVIEWER_DRAFTS` in the image).
    #[serde(default = "yes")]
    pub drafts: bool,
    /// The « Examens antérieurs » panel (BF-06): the patient's other
    /// studies, searched by Patient ID, opened beside the current one;
    /// `false` shows no panel and searches nothing, the address may still
    /// name several studies (`OXIDEVIEWER_PRIORS` in the image). In launch
    /// mode, `launch.priors` must say so too.
    #[serde(default = "yes")]
    pub priors: bool,
    /// The site's default preferences (BF-28), in the users' format (see
    /// `crate::preferences`): what a user who never chose gets.
    #[serde(default)]
    pub preferences: Option<serde_json::Value>,
}

fn yes() -> bool {
    true
}

/// `launch` section of `config.json`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchSettings {
    /// Endpoint exchanging a launch token for the DICOMweb roots and a JWT,
    /// called as `{configUrl}?launchToken=…`. Defaults to `/api/config`.
    #[serde(default)]
    pub config_url: Option<String>,
    /// Portal to go back to when the access is refused or closed.
    #[serde(default)]
    pub portal_url: Option<String>,
    /// The priors panel searches the patient's other studies in launch mode
    /// too (BF-06; off by default): the portal's token may see more than
    /// the collection it opens.
    #[serde(default)]
    pub priors: bool,
}

impl LaunchSettings {
    pub fn config_url(&self) -> &str {
        self.config_url.as_deref().unwrap_or("/api/config")
    }
}

/// Settings of the reports written by the viewer, provided as a context.
#[derive(Debug, Clone, Default)]
pub struct ReportSettings {
    /// Configured segmentation workflows with a questionnaire.
    pub workflows: Vec<Workflow>,
    pub institution: Option<String>,
    /// The segmentation and its report can be downloaded as files.
    pub allow_download: bool,
    /// Valid rules of `doseObjectives`.
    pub dose_objectives: Vec<ObjectiveRule>,
    /// Reading drafts are kept in the browser (`drafts`).
    pub drafts: bool,
    /// The priors panel is shown and searches (`AppConfig::priors_enabled`).
    pub priors: bool,
}

impl Default for AppConfig {
    /// The dev setup: Orthanc behind the trunk proxy at `/dicom-web`.
    fn default() -> Self {
        AppConfig {
            data_sources: vec![DataSourceConfig {
                name: "Orthanc (dev)".into(),
                qido_root: "/dicom-web".into(),
                wado_root: "/dicom-web".into(),
                stow_root: Some("/dicom-web".into()),
                auth_token: None,
            }],
            institution_name: None,
            characteristic_options_list: None,
            segmentation_workflows: Vec::new(),
            oidc: None,
            launch: None,
            trusted_issuers: Vec::new(),
            concurrent_frame_requests: None,
            allow_download: false,
            memory_profile: None,
            uid_prefix: None,
            dose_objectives: Vec::new(),
            drafts: true,
            priors: true,
            preferences: None,
        }
    }
}

impl AppConfig {
    /// Report settings, and why questionnaires or dose objectives were
    /// ignored if some are invalid.
    pub fn report_settings(&self) -> (ReportSettings, Option<String>) {
        let (workflows, mut errors) = workflows::configured(
            self.characteristic_options_list.as_ref(),
            &self.segmentation_workflows,
        );
        let (dose_objectives, objective_errors) =
            crate::dose_objectives::configured(&self.dose_objectives);
        errors.extend(objective_errors);
        let settings = ReportSettings {
            workflows,
            institution: self.institution_name.clone(),
            allow_download: self.allow_download,
            dose_objectives,
            drafts: self.drafts,
            priors: self.priors,
        };
        (settings, (!errors.is_empty()).then(|| errors.join(" · ")))
    }

    /// Whether the priors panel is shown and searches (BF-06): `priors`, and
    /// in launch mode (`launch`: the settings of the launch, `None` outside
    /// it) only with `launch.priors` as well.
    pub fn priors_enabled(&self, launch: Option<&LaunchSettings>) -> bool {
        self.priors && launch.is_none_or(|l| l.priors)
    }

    /// The site's default preferences, and why some (or all) were ignored.
    pub fn site_preferences(&self) -> (Preferences, Option<String>) {
        let Some(value) = &self.preferences else {
            return (Preferences::default(), None);
        };
        match Preferences::from_value(value) {
            Err(why) => (
                Preferences::default(),
                Some(crate::i18n::trf(
                    "Préférences du site ignorées : {why}",
                    &[("why", crate::i18n::tr(why).to_owned())],
                )),
            ),
            Ok((prefs, rejected)) if rejected.is_empty() => (prefs, None),
            Ok((prefs, rejected)) => {
                let message = if rejected.len() == 1 {
                    crate::i18n::trf(
                        "Préférences du site : 1 réglage ignoré ({list})",
                        &[("list", rejected_list(&rejected))],
                    )
                } else {
                    crate::i18n::trf(
                        "Préférences du site : {n} réglages ignorés ({list})",
                        &[
                            ("n", rejected.len().to_string()),
                            ("list", rejected_list(&rejected)),
                        ],
                    )
                };
                (prefs, Some(message))
            }
        }
    }

    /// Makes `uidPrefix` (OxideViewer's root without it) the root of the
    /// UIDs generated from now on; why it is refused, if it is (nothing is
    /// written until then).
    pub fn apply_uid_prefix(&self) -> Option<String> {
        oxideviewer_core::uid::set_configured_uid_root(self.uid_prefix.as_deref())
            .err()
            .map(|e| {
                crate::i18n::trf(
                    "uidPrefix de config.json refusé, {e}. Aucune segmentation ni aucun rapport ne peut être enregistré.",
                    &[("e", e.to_string())],
                )
            })
    }

    pub fn parse(json: &str) -> Result<AppConfig, String> {
        let config: AppConfig =
            serde_json::from_str(json).map_err(|e| format!("config.json invalide : {e}"))?;
        // A portal launch brings its own DICOMweb roots.
        if config.data_sources.is_empty()
            && config.launch.is_none()
            && config.trusted_issuers.is_empty()
        {
            return Err("config.json ne déclare aucune source de données".into());
        }
        Ok(config)
    }

    /// Whether the viewer opens a portal's collection rather than the data
    /// sources: launch parameters in the address bar, a `launch` section, or
    /// trusted issuers with no data source or with a launch kept by the tab
    /// (`has_session`, a reload).
    pub fn launch_mode(&self, params: &LaunchParams, has_session: bool) -> bool {
        params.token.is_some()
            || params.issuer.is_some()
            || self.launch.is_some()
            || (!self.trusted_issuers.is_empty() && (self.data_sources.is_empty() || has_session))
    }

    /// Name of the data source shown in the top bar.
    pub fn source_name(&self) -> String {
        self.data_sources
            .first()
            .map(|s| s.name.clone())
            .unwrap_or_default()
    }
}

/// Absolute URL of a service root, without trailing slash. reqwest on wasm
/// only accepts absolute URLs, so relative roots are joined to the app origin.
pub fn resolve_root(origin: &str, root: &str) -> String {
    let root = root.trim_end_matches('/');
    if root.contains("://") {
        root.to_owned()
    } else {
        format!(
            "{}/{}",
            origin.trim_end_matches('/'),
            root.trim_start_matches('/')
        )
    }
}

impl DataSourceConfig {
    pub fn to_dicomweb(&self, origin: &str) -> DicomWebConfig {
        DicomWebConfig {
            qido_root: resolve_root(origin, &self.qido_root),
            wado_root: resolve_root(origin, &self.wado_root),
            stow_root: resolve_root(origin, self.stow_root.as_deref().unwrap_or(&self.wado_root)),
            auth_header: self.auth_token.as_ref().map(|t| format!("Bearer {t}")),
            auth_scope: Vec::new(),
        }
    }
}

/// Downloads `config.json` from the app's root URL (`origin` here, with its
/// base path, see `base_path`). On failure, returns the default
/// configuration with a message to show the user.
pub async fn load_config(origin: &str) -> (AppConfig, Option<String>) {
    let url = format!("{}/config.json", origin.trim_end_matches('/'));
    let fetched = async {
        let response = reqwest::get(&url).await.map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("HTTP {}", response.status().as_u16()));
        }
        let text = response.text().await.map_err(|e| e.to_string())?;
        AppConfig::parse(&text)
    }
    .await;
    match fetched {
        Ok(config) => (config, None),
        Err(e) => (
            AppConfig::default(),
            Some(format!("Configuration par défaut utilisée ({url} : {e})")),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_camel_case_config() {
        let c = AppConfig::parse(
            r#"{"dataSources": [
                {"name": "A", "qidoRoot": "/q", "wadoRoot": "/w", "stowRoot": "/s"},
                {"name": "B", "qidoRoot": "https://b/dw", "wadoRoot": "https://b/dw",
                 "stowRoot": "https://b/dw", "authToken": "tok"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(c.data_sources.len(), 2);
        assert_eq!(c.data_sources[0].wado_root, "/w");
        assert_eq!(c.data_sources[0].auth_token, None);
        assert_eq!(c.data_sources[1].auth_token.as_deref(), Some("tok"));
    }

    #[test]
    fn site_preferences_from_config() {
        crate::i18n::set_lang(crate::i18n::Lang::Fr);
        let c = AppConfig::parse(
            r#"{"dataSources": [{"name": "A", "qidoRoot": "/q", "wadoRoot": "/w"}],
                "preferences": {"sync": {"slices": true},
                                "windows": {"PT": {"center": 2, "width": 5}}}}"#,
        )
        .unwrap();
        let (prefs, warning) = c.site_preferences();
        assert_eq!(prefs.sync.slices, Some(true));
        assert!(prefs.windows.is_empty());
        assert_eq!(
            warning.as_deref(),
            Some("Préférences du site : 1 réglage ignoré (windows.PT : modalité sans fenêtre)")
        );
        let c = AppConfig::parse(
            r#"{"dataSources": [{"name": "A", "qidoRoot": "/q", "wadoRoot": "/w"}],
                "preferences": {"version": 3}}"#,
        )
        .unwrap();
        let (prefs, warning) = c.site_preferences();
        assert!(prefs.is_empty());
        assert_eq!(
            warning.as_deref(),
            Some(
                "Préférences du site ignorées : Préférences d'une version plus récente d'OxideViewer."
            )
        );
        crate::i18n::set_lang(crate::i18n::Lang::En);
    }

    #[test]
    fn no_section_no_warning() {
        let c = AppConfig::parse(
            r#"{"dataSources": [{"name": "A", "qidoRoot": "/q", "wadoRoot": "/w"}]}"#,
        )
        .unwrap();
        assert_eq!(c.site_preferences(), (Preferences::default(), None));
    }

    #[test]
    fn parse_rejects_empty_sources() {
        assert!(AppConfig::parse(r#"{"dataSources": []}"#).is_err());
    }

    #[test]
    fn resolve_root_variants() {
        assert_eq!(
            resolve_root("http://localhost:8080", "/dicom-web/"),
            "http://localhost:8080/dicom-web"
        );
        assert_eq!(
            resolve_root("http://localhost:8080/", "dicom-web"),
            "http://localhost:8080/dicom-web"
        );
        assert_eq!(
            resolve_root("http://x", "https://pacs/dicom-web/"),
            "https://pacs/dicom-web"
        );
    }

    #[test]
    fn to_dicomweb_resolves_roots_and_bearer() {
        let source = DataSourceConfig {
            name: "A".into(),
            qido_root: "/q".into(),
            wado_root: "/w/".into(),
            stow_root: Some("http://s/dw".into()),
            auth_token: Some("tok".into()),
        };
        let c = source.to_dicomweb("http://app");
        assert_eq!(c.qido_root, "http://app/q");
        assert_eq!(c.wado_root, "http://app/w");
        assert_eq!(c.stow_root, "http://s/dw");
        assert_eq!(c.auth_header.as_deref(), Some("Bearer tok"));
    }

    #[test]
    fn stow_root_defaults_to_wado_root() {
        let c = AppConfig::parse(
            r#"{"dataSources": [{"name": "A", "qidoRoot": "/q", "wadoRoot": "https://w/dw"}]}"#,
        )
        .unwrap();
        assert_eq!(c.data_sources[0].stow_root, None);
        let dicomweb = c.data_sources[0].to_dicomweb("http://app");
        assert_eq!(dicomweb.stow_root, "https://w/dw");
    }

    #[test]
    fn config_falls_back_to_default() {
        assert!(AppConfig::parse("not json").is_err());
        let d = AppConfig::default();
        assert_eq!(d.data_sources.len(), 1);
        assert_eq!(d.data_sources[0].qido_root, "/dicom-web");
    }

    #[test]
    fn questionnaire_is_optional_and_validated() {
        let plain = AppConfig::default();
        assert!(plain.report_settings().0.workflows.is_empty());
        let c = AppConfig::parse(
            r#"{"dataSources": [{"name": "A", "qidoRoot": "/q", "wadoRoot": "/w", "stowRoot": "/s"}],
                "institutionName": "CHU",
                "characteristicOptionsList": [{
                    "ConceptNameCodeSequence": {"value": "121071", "schemeDesignator": "DCM", "meaning": "Finding"},
                    "isSegmentationLabel": true,
                    "choices": [{"value": "1", "schemeDesignator": "L", "meaning": "Nodule"}]
                }],
                "segmentationWorkflows": [{"name": "Foie", "characteristicOptionsList": [{
                    "ConceptNameCodeSequence": {"value": "121071", "schemeDesignator": "DCM", "meaning": "Finding"},
                    "isSegmentationLabel": true,
                    "choices": [{"value": "2", "schemeDesignator": "L", "meaning": "Lésion"}]
                }]}]}"#,
        )
        .unwrap();
        let (settings, error) = c.report_settings();
        assert_eq!(error, None);
        assert_eq!(settings.institution.as_deref(), Some("CHU"));
        let names: Vec<_> = settings.workflows.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, ["Questionnaire", "Foie"]);
        assert_eq!(
            settings.workflows[0]
                .questionnaire
                .as_ref()
                .unwrap()
                .questions
                .len(),
            1
        );
        let bad = AppConfig {
            characteristic_options_list: Some(serde_json::json!([])),
            ..AppConfig::default()
        };
        assert!(
            bad.report_settings()
                .1
                .unwrap()
                .contains("isSegmentationLabel")
        );
    }

    #[test]
    fn launch_section_allows_no_data_source() {
        assert!(AppConfig::default().launch.is_none());
        let c = AppConfig::parse(
            r#"{"dataSources": [], "launch": {"portalUrl": "https://app-a.com"}}"#,
        )
        .unwrap();
        let launch = c.launch.clone().unwrap();
        assert_eq!(launch.config_url(), "/api/config");
        assert_eq!(launch.portal_url.as_deref(), Some("https://app-a.com"));
        assert_eq!(c.source_name(), "");
        let c = AppConfig::parse(
            r#"{"dataSources": [], "launch": {"configUrl": "https://app-a.com/api/config"}}"#,
        )
        .unwrap();
        assert_eq!(
            c.launch.unwrap().config_url(),
            "https://app-a.com/api/config"
        );
    }

    #[test]
    fn trusted_issuers_allow_no_data_source() {
        assert!(AppConfig::default().trusted_issuers.is_empty());
        let c = AppConfig::parse(
            r#"{"dataSources": [], "trustedIssuers": ["https://portal-a.example.org"]}"#,
        )
        .unwrap();
        assert_eq!(c.trusted_issuers, vec!["https://portal-a.example.org"]);
        assert!(AppConfig::parse(r#"{"dataSources": [], "trustedIssuers": []}"#).is_err());
    }

    #[test]
    fn launch_mode_follows_the_address_bar_and_the_configuration() {
        let sources = AppConfig::default();
        let none = LaunchParams::default();
        let token = LaunchParams {
            token: Some("t".into()),
            issuer: None,
        };
        let issuer = LaunchParams {
            token: None,
            issuer: Some("https://i".into()),
        };
        assert!(!sources.launch_mode(&none, false));
        assert!(sources.launch_mode(&token, false));
        // An `iss` alone still goes to the launch, which refuses it.
        assert!(sources.launch_mode(&issuer, false));
        let launch = AppConfig {
            launch: Some(LaunchSettings::default()),
            ..AppConfig::default()
        };
        assert!(launch.launch_mode(&none, false));
        // With issuers and data sources, a plain visit opens the data sources,
        // a reload of a launched tab its collection.
        let issuers = AppConfig {
            trusted_issuers: vec!["https://i".into()],
            ..AppConfig::default()
        };
        assert!(!issuers.launch_mode(&none, false));
        assert!(issuers.launch_mode(&none, true));
        let only_issuers = AppConfig {
            data_sources: Vec::new(),
            ..issuers
        };
        assert!(only_issuers.launch_mode(&none, false));
    }

    #[test]
    fn oidc_section_is_optional() {
        assert_eq!(AppConfig::default().oidc, None);
        let c = AppConfig::parse(
            r#"{"dataSources": [{"name": "A", "qidoRoot": "/q", "wadoRoot": "/w", "stowRoot": "/s"}],
                "oidc": {"authority": "https://idp/realms/r", "clientId": "viewer"}}"#,
        )
        .unwrap();
        let oidc = c.oidc.unwrap();
        assert_eq!(
            (oidc.client_id.as_str(), oidc.scope()),
            ("viewer", "openid profile")
        );
    }

    #[test]
    fn download_is_hidden_unless_allowed() {
        assert!(!AppConfig::default().allow_download);
        let c =
            AppConfig::parse(r#"{"dataSources": [], "trustedIssuers": ["https://p"]}"#).unwrap();
        assert!(!c.report_settings().0.allow_download);
        let c = AppConfig::parse(
            r#"{"dataSources": [], "trustedIssuers": ["https://p"], "allowDownload": true}"#,
        )
        .unwrap();
        assert!(c.report_settings().0.allow_download);
    }

    #[test]
    fn drafts_are_kept_unless_turned_off() {
        assert!(AppConfig::default().drafts);
        let c =
            AppConfig::parse(r#"{"dataSources": [], "trustedIssuers": ["https://p"]}"#).unwrap();
        assert!(c.report_settings().0.drafts);
        let c = AppConfig::parse(
            r#"{"dataSources": [], "trustedIssuers": ["https://p"], "drafts": false}"#,
        )
        .unwrap();
        assert!(!c.report_settings().0.drafts);
    }

    #[test]
    fn priors_are_offered_unless_turned_off_and_only_when_a_launch_allows() {
        let source = r#""dataSources": [{"name": "A", "qidoRoot": "/q", "wadoRoot": "/w"}]"#;
        let on = AppConfig::parse(&format!("{{{source}}}")).unwrap();
        assert!(AppConfig::default().priors);
        assert!(on.priors && on.report_settings().0.priors);
        assert!(on.priors_enabled(None));
        let off = AppConfig::parse(&format!(r#"{{{source}, "priors": false}}"#)).unwrap();
        assert!(!off.report_settings().0.priors);
        assert!(!off.priors_enabled(None));
        // In launch mode, only with `launch.priors` (off by default).
        let launch = AppConfig::parse(r#"{"dataSources": [], "launch": {}}"#).unwrap();
        let settings = launch.launch.clone().unwrap();
        assert!(!settings.priors);
        assert!(!launch.priors_enabled(Some(&settings)));
        assert!(!launch.priors_enabled(Some(&LaunchSettings::default())));
        let allowed =
            AppConfig::parse(r#"{"dataSources": [], "launch": {"priors": true}}"#).unwrap();
        assert!(allowed.priors_enabled(allowed.launch.as_ref()));
        // `priors: false` wins over the launch's.
        let both =
            AppConfig::parse(r#"{"dataSources": [], "priors": false, "launch": {"priors": true}}"#)
                .unwrap();
        assert!(!both.priors_enabled(both.launch.as_ref()));
    }

    #[test]
    fn dose_objectives_are_read_and_bad_ones_reported() {
        crate::i18n::set_lang(crate::i18n::Lang::Fr);
        let c = AppConfig::parse(
            r#"{"dataSources": [], "trustedIssuers": ["https://p"], "doseObjectives": [
                {"structure": "GTV", "objectives": ["D95%>=50Gy"]},
                {"structure": ["Corps", "Body"], "objectives": ["Dmax<60Gy"]},
                {"structure": "Moelle", "objectives": ["Dmax 45"]}
            ]}"#,
        )
        .unwrap();
        let (settings, warning) = c.report_settings();
        assert_eq!(settings.dose_objectives.len(), 2);
        assert!(settings.dose_objectives[1].applies_to("body"));
        assert!(warning.unwrap().contains("« Dmax 45 » (Moelle)"));
        assert!(AppConfig::default().report_settings().1.is_none());
    }

    #[test]
    fn uid_prefix_is_optional() {
        assert_eq!(AppConfig::default().uid_prefix, None);
        let c = AppConfig::parse(
            r#"{"dataSources": [], "trustedIssuers": ["https://p"], "uidPrefix": "1.2.826.0.1.3680043.10.543"}"#,
        )
        .unwrap();
        assert_eq!(c.uid_prefix.as_deref(), Some("1.2.826.0.1.3680043.10.543"));
    }

    #[test]
    fn concurrent_frame_requests_is_optional() {
        assert_eq!(AppConfig::default().concurrent_frame_requests, None);
        let c = AppConfig::parse(
            r#"{"dataSources": [], "trustedIssuers": ["https://portal"], "concurrentFrameRequests": 24}"#,
        )
        .unwrap();
        assert_eq!(c.concurrent_frame_requests, Some(24));
    }
}
