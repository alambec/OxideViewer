//! Native host bridge (iPad app): what a host that shows the viewer in a WebView offers it,
//! read from `window.oxideviewerHost` at startup. Pure part, tested natively; the browser glue
//! comes in a `browser` module. Without a host, or with a host of another bridge version, the
//! viewer behaves exactly as in a browser.

use std::ops::Range;

use serde::Deserialize;

use crate::components::viewport::Tool;
use crate::i18n::Lang;

/// The only bridge version this viewer speaks.
pub const BRIDGE_VERSION: u32 = 1;

/// Raw bytes of one share chunk: 3 MiB, a whole number of base64 quanta, 4 MiB once encoded.
pub const CHUNK_BYTES: usize = 3 << 20;

/// What the host says about itself (`window.oxideviewerHost` without its `call` function).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostInfo {
    pub version: u32,
    pub platform: String,
    pub app_version: String,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub languages: Vec<String>,
    pub callback_scheme: String,
    #[serde(default)]
    pub restored_after_termination: bool,
}

/// A function of the bridge the viewer may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    SignIn,
    Share,
    Pencil,
    Settings,
}

impl Feature {
    pub fn as_str(self) -> &'static str {
        match self {
            Feature::SignIn => "signIn",
            Feature::Share => "share",
            Feature::Pencil => "pencil",
            Feature::Settings => "settings",
        }
    }
}

impl HostInfo {
    /// Whether the host offers `feature`; features this viewer does not know are ignored.
    pub fn has(&self, feature: Feature) -> bool {
        self.features.iter().any(|f| f == feature.as_str())
    }

    /// OIDC redirect URI of the host: `<callbackScheme>:/oidc-callback`.
    pub fn redirect_uri(&self) -> String {
        format!("{}:/oidc-callback", self.callback_scheme)
    }

    /// OIDC post-logout redirect URI of the host: `<callbackScheme>:/oidc-logout`.
    pub fn post_logout_uri(&self) -> String {
        format!("{}:/oidc-logout", self.callback_scheme)
    }
}

/// Why a host is ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
    Invalid(String),
    Unsupported(u32),
}

/// Reads the host's JSON description; another bridge version is `Unsupported`.
/// The version is read first: a later version may change everything else.
pub fn parse_info(json: &str) -> Result<HostInfo, HostError> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| HostError::Invalid(e.to_string()))?;
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| HostError::Invalid("no version".into()))?;
    if version != u64::from(BRIDGE_VERSION) {
        return Err(HostError::Unsupported(
            u32::try_from(version).unwrap_or(u32::MAX),
        ));
    }
    let info: HostInfo =
        serde_json::from_value(value).map_err(|e| HostError::Invalid(e.to_string()))?;
    if !is_scheme(&info.callback_scheme) {
        return Err(HostError::Invalid(format!(
            "bad callback scheme {:?}",
            info.callback_scheme
        )));
    }
    Ok(info)
}

/// RFC 3986 scheme: `ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )`.
fn is_scheme(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Rejection of a bridge call: `{"code": …, "message": …}`, else `failed` with the raw text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostCallError {
    pub code: String,
    pub message: String,
}

impl HostCallError {
    pub fn parse(text: &str) -> HostCallError {
        #[derive(Deserialize)]
        struct Raw {
            code: String,
            #[serde(default)]
            message: String,
        }
        match serde_json::from_str::<Raw>(text) {
            Ok(Raw { code, message }) => HostCallError { code, message },
            Err(_) => HostCallError {
                code: "failed".into(),
                message: text.to_string(),
            },
        }
    }

    /// The user closed the system sheet.
    pub fn is_cancelled(&self) -> bool {
        self.code == "cancelled"
    }
}

/// Byte ranges of `len` bytes cut into chunks of `chunk` bytes, in order.
/// `chunk` must be a multiple of 3, so that every chunk but the last encodes to base64 alone.
pub fn chunk_ranges(len: usize, chunk: usize) -> Vec<Range<usize>> {
    debug_assert!(
        chunk > 0 && chunk.is_multiple_of(3),
        "chunk of {chunk} bytes"
    );
    (0..len)
        .step_by(chunk)
        .map(|start| start..(start + chunk).min(len))
        .collect()
}

/// Apple Pencil gesture the host saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PencilGesture {
    Tap,
    Squeeze,
}

/// What the user chose in the iPadOS settings for that gesture, as far as the viewer cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PencilAction {
    SwitchEraser,
    SwitchPrevious,
    Other,
}

/// Event the host sends to the page (`oxideviewer-host` CustomEvent, its `detail`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostEvent {
    Pencil {
        gesture: PencilGesture,
        action: PencilAction,
    },
}

/// Reads an event's `detail`; an unknown type is `None`.
pub fn parse_event(json: &str) -> Option<HostEvent> {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(rename = "type")]
        kind: String,
        #[serde(default)]
        gesture: String,
        #[serde(default)]
        action: String,
    }
    let raw: Raw = serde_json::from_str(json).ok()?;
    match raw.kind.as_str() {
        "pencil" => Some(HostEvent::Pencil {
            gesture: match raw.gesture.as_str() {
                "tap" => PencilGesture::Tap,
                "squeeze" => PencilGesture::Squeeze,
                _ => return None,
            },
            action: match raw.action.as_str() {
                "switchEraser" => PencilAction::SwitchEraser,
                "switchPrevious" => PencilAction::SwitchPrevious,
                _ => PencilAction::Other,
            },
        }),
        _ => None,
    }
}

/// First language of the device the viewer knows.
pub fn preferred_lang(languages: &[String]) -> Option<Lang> {
    languages.iter().find_map(|l| Lang::parse(l))
}

/// Tool after an Apple Pencil gesture (double tap, squeeze), as the user set it in iPadOS:
/// « switch to eraser » swaps brush and eraser (segmentation and slide zones share `Tool`),
/// « previous tool » goes back to the one before; anything else changes nothing.
pub fn pencil_tool(current: Tool, previous: Option<Tool>, action: PencilAction) -> Option<Tool> {
    match action {
        PencilAction::SwitchEraser => match current {
            Tool::Brush | Tool::ThresholdBrush => Some(Tool::Eraser),
            Tool::Eraser => Some(Tool::Brush),
            _ => None,
        },
        PencilAction::SwitchPrevious => previous.filter(|p| *p != current),
        PencilAction::Other => None,
    }
}

/// Browser side: reads `window.oxideviewerHost` once, calls it, listens to its events.
pub mod browser {
    use std::cell::OnceCell;

    use js_sys::{Function, JSON, Promise, Reflect};
    use leptos::prelude::{WindowListenerHandle, window, window_event_listener_untyped};
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::JsFuture;

    use super::{HostCallError, HostError, HostEvent, HostInfo, parse_event, parse_info};

    /// Name of the bridge object the host injects.
    const GLOBAL: &str = "oxideviewerHost";
    /// Event the host dispatches on `window`.
    const EVENT: &str = "oxideviewer-host";

    thread_local! {
        static HOST: OnceCell<Option<HostInfo>> = const { OnceCell::new() };
    }

    fn bridge() -> Option<JsValue> {
        let value = Reflect::get(&window(), &JsValue::from_str(GLOBAL)).ok()?;
        (!value.is_undefined() && !value.is_null()).then_some(value)
    }

    fn read() -> Option<HostInfo> {
        let bridge = bridge()?;
        // `JSON.stringify` leaves `call` out.
        let json = JSON::stringify(&bridge).ok()?.as_string()?;
        match parse_info(&json) {
            Ok(info) => Some(info),
            Err(HostError::Unsupported(version)) => {
                leptos::logging::warn!("oxideviewer: host bridge version {version} ignored");
                None
            }
            Err(HostError::Invalid(reason)) => {
                leptos::logging::warn!("oxideviewer: host bridge ignored: {reason}");
                None
            }
        }
    }

    /// Reads the host once, before the app mounts; marks `<html data-host="…">` under a host.
    pub fn install() {
        let info = HOST.with(|host| host.get_or_init(read).clone());
        if let (Some(info), Some(root)) =
            (info, window().document().and_then(|d| d.document_element()))
        {
            let _ = root.set_attribute("data-host", &info.platform);
        }
    }

    /// The host read by `install`, if any (and of this bridge version).
    pub fn current() -> Option<HostInfo> {
        HOST.with(|host| host.get_or_init(read).clone())
    }

    /// Calls a bridge method; a rejection becomes a `HostCallError`.
    pub async fn call(
        method: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, HostCallError> {
        let failed = |message: &str| HostCallError {
            code: "failed".into(),
            message: message.into(),
        };
        if current().is_none() {
            return Err(failed("no host"));
        }
        let bridge = bridge().ok_or_else(|| failed("no host"))?;
        let function: Function = Reflect::get(&bridge, &JsValue::from_str("call"))
            .ok()
            .and_then(|f| f.dyn_into().ok())
            .ok_or_else(|| failed("host without call"))?;
        let args = JSON::parse(&args.to_string()).map_err(|_| failed("bad arguments"))?;
        let promise: Promise = function
            .call2(&bridge, &JsValue::from_str(method), &args)
            .map_err(|e| HostCallError::parse(&message_of(&e)))?
            .dyn_into()
            .map_err(|_| failed("host call did not return a promise"))?;
        match JsFuture::from(promise).await {
            Ok(value) => Ok(to_json(&value)),
            Err(e) => Err(HostCallError::parse(&message_of(&e))),
        }
    }

    fn to_json(value: &JsValue) -> serde_json::Value {
        if value.is_undefined() {
            return serde_json::Value::Null;
        }
        JSON::stringify(value)
            .ok()
            .and_then(|s| s.as_string())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(serde_json::Value::Null)
    }

    /// The host rejects with an `Error` whose message is `{"code","message"}`.
    fn message_of(error: &JsValue) -> String {
        if let Some(error) = error.dyn_ref::<js_sys::Error>() {
            return String::from(error.message());
        }
        error
            .as_string()
            .or_else(|| JSON::stringify(error).ok().and_then(|s| s.as_string()))
            .unwrap_or_default()
    }

    /// Listens to the host's events; the listener goes with the returned handle (`remove()`).
    pub fn on_event(f: impl Fn(HostEvent) + 'static) -> WindowListenerHandle {
        window_event_listener_untyped(EVENT, move |event| {
            let Ok(detail) = Reflect::get(&event, &JsValue::from_str("detail")) else {
                return;
            };
            if let Some(event) = JSON::stringify(&detail)
                .ok()
                .and_then(|s| s.as_string())
                .and_then(|s| parse_event(&s))
            {
                f(event);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULT_FAKE_HOST: &str = r#"{"version":1,"platform":"ipados","appVersion":"test",
        "features":["signIn","share","pencil","settings"],"languages":["fr-FR"],
        "callbackScheme":"com.oxideviewer.app","restoredAfterTermination":false}"#;

    fn host() -> HostInfo {
        parse_info(DEFAULT_FAKE_HOST).unwrap()
    }

    #[test]
    fn parses_the_default_fake_host() {
        assert_eq!(
            host(),
            HostInfo {
                version: 1,
                platform: "ipados".into(),
                app_version: "test".into(),
                features: vec![
                    "signIn".into(),
                    "share".into(),
                    "pencil".into(),
                    "settings".into()
                ],
                languages: vec!["fr-FR".into()],
                callback_scheme: "com.oxideviewer.app".into(),
                restored_after_termination: false,
            }
        );
        let h = host();
        for feature in [
            Feature::SignIn,
            Feature::Share,
            Feature::Pencil,
            Feature::Settings,
        ] {
            assert!(h.has(feature), "{feature:?}");
        }
    }

    #[test]
    fn rejects_another_bridge_version() {
        let json = DEFAULT_FAKE_HOST.replace(r#""version":1"#, r#""version":2"#);
        assert_eq!(parse_info(&json), Err(HostError::Unsupported(2)));
    }

    #[test]
    fn rejects_a_bad_callback_scheme() {
        for scheme in ["a b", "", "1abc"] {
            let json = DEFAULT_FAKE_HOST.replace("com.oxideviewer.app", scheme);
            assert!(
                matches!(parse_info(&json), Err(HostError::Invalid(_))),
                "{scheme:?}"
            );
        }
    }

    #[test]
    fn rejects_malformed_json() {
        assert!(matches!(parse_info("{"), Err(HostError::Invalid(_))));
        assert!(matches!(
            parse_info(r#"{"version":1}"#),
            Err(HostError::Invalid(_))
        ));
    }

    #[test]
    fn missing_optional_fields_default() {
        let h = parse_info(
            r#"{"version":1,"platform":"ipados","appVersion":"1.0 (42)","callbackScheme":"com.oxideviewer.app"}"#,
        )
        .unwrap();
        assert!(h.features.is_empty());
        assert!(h.languages.is_empty());
        assert!(!h.restored_after_termination);
        assert!(!h.has(Feature::SignIn));
    }

    #[test]
    fn redirect_uris_use_the_scheme() {
        let h = host();
        assert_eq!(h.redirect_uri(), "com.oxideviewer.app:/oidc-callback");
        assert_eq!(h.post_logout_uri(), "com.oxideviewer.app:/oidc-logout");
    }

    #[test]
    fn feature_names_are_those_of_the_bridge() {
        assert_eq!(Feature::SignIn.as_str(), "signIn");
        assert_eq!(Feature::Share.as_str(), "share");
        assert_eq!(Feature::Pencil.as_str(), "pencil");
        assert_eq!(Feature::Settings.as_str(), "settings");
    }

    #[test]
    fn call_errors_parse_json_or_fall_back() {
        let e = HostCallError::parse(r#"{"code":"cancelled","message":"Annulé"}"#);
        assert_eq!(e.code, "cancelled");
        assert_eq!(e.message, "Annulé");
        assert!(e.is_cancelled());
        let e = HostCallError::parse(r#"{"code":"busy"}"#);
        assert_eq!((e.code.as_str(), e.message.as_str()), ("busy", ""));
        assert!(!e.is_cancelled());
        let e = HostCallError::parse("WebKit exploded");
        assert_eq!(e.code, "failed");
        assert_eq!(e.message, "WebKit exploded");
        let e = HostCallError::parse(r#"["not", "an", "object"]"#);
        assert_eq!(e.code, "failed");
    }

    #[test]
    fn chunks_cover_the_bytes_once() {
        assert!(chunk_ranges(0, CHUNK_BYTES).is_empty());
        assert_eq!(chunk_ranges(CHUNK_BYTES, CHUNK_BYTES), vec![0..CHUNK_BYTES]);
        assert_eq!(
            chunk_ranges(CHUNK_BYTES + 1, CHUNK_BYTES),
            vec![0..CHUNK_BYTES, CHUNK_BYTES..CHUNK_BYTES + 1]
        );
        let len = 100 << 20;
        let ranges = chunk_ranges(len, CHUNK_BYTES);
        assert_eq!(ranges.len(), 34);
        assert_eq!(ranges[0].start, 0);
        assert_eq!(ranges.last().unwrap().end, len);
        for pair in ranges.windows(2) {
            assert_eq!(pair[0].end, pair[1].start);
        }
    }

    #[test]
    fn chunks_are_whole_base64_quanta() {
        assert!(CHUNK_BYTES.is_multiple_of(3));
        assert_eq!(CHUNK_BYTES / 3 * 4, 4 << 20);
        let ranges = chunk_ranges(10 * CHUNK_BYTES + 7, CHUNK_BYTES);
        for r in &ranges[..ranges.len() - 1] {
            assert!(r.len().is_multiple_of(3));
        }
    }

    #[test]
    fn pencil_events_parse() {
        let event = |action: &str| {
            parse_event(&format!(
                r#"{{"type":"pencil","gesture":"tap","action":"{action}"}}"#
            ))
        };
        assert_eq!(
            event("switchEraser"),
            Some(HostEvent::Pencil {
                gesture: PencilGesture::Tap,
                action: PencilAction::SwitchEraser
            })
        );
        assert_eq!(
            event("switchPrevious"),
            Some(HostEvent::Pencil {
                gesture: PencilGesture::Tap,
                action: PencilAction::SwitchPrevious
            })
        );
        assert_eq!(
            event("showColorPalette"),
            Some(HostEvent::Pencil {
                gesture: PencilGesture::Tap,
                action: PencilAction::Other
            })
        );
        assert_eq!(
            parse_event(r#"{"type":"pencil","gesture":"squeeze","action":"ignore"}"#),
            Some(HostEvent::Pencil {
                gesture: PencilGesture::Squeeze,
                action: PencilAction::Other
            })
        );
        assert_eq!(parse_event(r#"{"type":"future","x":1}"#), None);
        assert_eq!(
            parse_event(r#"{"type":"pencil","gesture":"wave","action":"switchEraser"}"#),
            None
        );
        assert_eq!(parse_event("not json"), None);
    }

    #[test]
    fn preferred_lang_takes_the_first_known() {
        let langs = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            preferred_lang(&langs(&["es-ES", "de-CH", "fr"])),
            Some(Lang::De)
        );
        assert_eq!(preferred_lang(&langs(&["it-IT", "de-CH"])), Some(Lang::It));
        assert_eq!(preferred_lang(&langs(&["fr-FR", "en-FR"])), Some(Lang::Fr));
        assert_eq!(preferred_lang(&[]), None);
        assert_eq!(preferred_lang(&langs(&["ja-JP"])), None);
    }

    #[test]
    fn unknown_features_are_kept_but_not_offered() {
        let json = DEFAULT_FAKE_HOST.replace(
            r#"["signIn","share","pencil","settings"]"#,
            r#"["settings","future"]"#,
        );
        let h = parse_info(&json).unwrap();
        assert_eq!(h.features, vec!["settings".to_string(), "future".into()]);
        assert!(h.has(Feature::Settings));
        assert!(!h.has(Feature::SignIn));
    }

    #[test]
    fn pencil_switches_brush_and_eraser() {
        let eraser = |t| pencil_tool(t, None, PencilAction::SwitchEraser);
        assert_eq!(eraser(Tool::Brush), Some(Tool::Eraser));
        assert_eq!(eraser(Tool::Eraser), Some(Tool::Brush));
        assert_eq!(eraser(Tool::ThresholdBrush), Some(Tool::Eraser));
        assert_eq!(eraser(Tool::WindowLevel), None);
        // A slide's zones: brush and eraser swap, the contour has no eraser.
        assert_eq!(eraser(Tool::Contour), None);
    }

    #[test]
    fn pencil_goes_back_to_the_previous_tool() {
        let back = |t, p| pencil_tool(t, p, PencilAction::SwitchPrevious);
        assert_eq!(back(Tool::Eraser, Some(Tool::Brush)), Some(Tool::Brush));
        assert_eq!(back(Tool::Length, Some(Tool::Pan)), Some(Tool::Pan));
        assert_eq!(back(Tool::Brush, None), None);
        assert_eq!(back(Tool::Brush, Some(Tool::Brush)), None);
    }

    #[test]
    fn pencil_ignores_other_actions() {
        assert_eq!(
            pencil_tool(Tool::Brush, Some(Tool::Pan), PencilAction::Other),
            None
        );
    }
}
