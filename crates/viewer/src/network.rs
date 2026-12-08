//! How many frame requests are kept in flight towards one DICOMweb server,
//! all series together (`data` shares them out by priority).
//!
//! The browser opens at most 6 HTTP/1.1 connections per server, so more
//! requests would only wait in its queue, where they can no longer be
//! reordered. HTTP/2 and HTTP/3 multiplex them on one connection: with a
//! distant server, each frame costs at least a round trip, and more requests
//! in flight load the images proportionally faster. A server accepts a bounded
//! number of streams per connection (100 for the OpenShift router), which
//! metadata and thumbnails share with the frames.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

/// Frame requests in flight over HTTP/1.1, or when the protocol is unknown
/// over plain HTTP.
pub const HTTP1_FRAME_REQUESTS: usize = 6;
/// Frame requests in flight over HTTPS when the browser does not tell the
/// protocol (a cross-origin server without `Timing-Allow-Origin`, such as the
/// IDC proxy): browsers speak HTTP/2 over TLS to nearly every server, and an
/// HTTP/1.1 one only queues the extra requests. Fewer than over a known
/// HTTP/2: public servers of this kind are often rate-limited (the IDC proxy
/// serves more tiles per second at 16 than at 64).
pub const UNKNOWN_TLS_FRAME_REQUESTS: usize = 16;
/// Frame requests in flight over HTTP/2 or HTTP/3.
pub const MULTIPLEXED_FRAME_REQUESTS: usize = 64;
/// Bound of `concurrentFrameRequests` in `config.json`: under the 100 streams
/// per connection of common servers, with room for the other requests.
pub const MAX_FRAME_REQUESTS: usize = 96;
const _: () = assert!(MAX_FRAME_REQUESTS < 100);

/// Requests in flight towards a server: the configured count, else one suited to
/// the protocol the browser reports (`nextHopProtocol`, empty when unknown),
/// or for an unknown protocol to whether the server is reached over TLS.
pub fn frame_request_limit(configured: Option<usize>, protocol: Option<&str>, tls: bool) -> usize {
    if let Some(n) = configured {
        return n.clamp(1, MAX_FRAME_REQUESTS);
    }
    match protocol {
        Some(p) if p.starts_with("h2") || p.starts_with("h3") => MULTIPLEXED_FRAME_REQUESTS,
        None if tls => UNKNOWN_TLS_FRAME_REQUESTS,
        _ => HTTP1_FRAME_REQUESTS,
    }
}

thread_local! {
    static CONFIGURED: Cell<Option<usize>> = const { Cell::new(None) };
    /// Protocol seen for each DICOMweb root, once known.
    static PROTOCOLS: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

/// `concurrentFrameRequests` of `config.json`, which overrides the detection.
pub fn set_configured_frame_requests(n: Option<usize>) {
    CONFIGURED.set(n);
}

/// Frame requests in flight towards the server of `root`.
pub fn frame_requests(root: &str) -> usize {
    let protocol = PROTOCOLS.with_borrow(|p| p.get(root).cloned());
    frame_request_limit(
        CONFIGURED.get(),
        protocol.as_deref(),
        root.starts_with("https:"),
    )
}

/// Records the protocol of the last response received from under `root`, as
/// the Resource Timing API reports it. A cross-origin server must send
/// `Timing-Allow-Origin` for the browser to tell; otherwise nothing is known.
pub fn detect_protocol(root: &str) {
    if PROTOCOLS.with_borrow(|p| p.contains_key(root)) {
        return;
    }
    let Some(performance) = web_sys::window().and_then(|w| w.performance()) else {
        return;
    };
    let protocol = performance
        .get_entries_by_type("resource")
        .iter()
        .rev()
        .filter_map(|e| {
            let e: web_sys::PerformanceResourceTiming = wasm_bindgen::JsCast::dyn_into(e).ok()?;
            e.name().starts_with(root).then(|| e.next_hop_protocol())
        })
        .find(|p| !p.is_empty());
    if let Some(protocol) = protocol {
        let n = frame_request_limit(
            CONFIGURED.get(),
            Some(&protocol),
            root.starts_with("https:"),
        );
        leptos::logging::log!("{root} : {protocol}, {n} requêtes de frames simultanées");
        PROTOCOLS.with_borrow_mut(|p| p.insert(root.to_owned(), protocol));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiplexed_protocols_get_more_requests() {
        assert_eq!(
            frame_request_limit(None, Some("h2"), true),
            MULTIPLEXED_FRAME_REQUESTS
        );
        assert_eq!(
            frame_request_limit(None, Some("h3"), true),
            MULTIPLEXED_FRAME_REQUESTS
        );
        assert_eq!(
            frame_request_limit(None, Some("http/1.1"), true),
            HTTP1_FRAME_REQUESTS
        );
        assert_eq!(frame_request_limit(None, None, false), HTTP1_FRAME_REQUESTS);
    }

    #[test]
    fn unknown_protocol_over_tls_is_probably_multiplexed() {
        assert_eq!(
            frame_request_limit(None, None, true),
            UNKNOWN_TLS_FRAME_REQUESTS
        );
    }

    #[test]
    fn configured_count_wins_within_bounds() {
        assert_eq!(frame_request_limit(Some(12), Some("http/1.1"), false), 12);
        assert_eq!(frame_request_limit(Some(2), Some("h2"), true), 2);
        assert_eq!(frame_request_limit(Some(0), None, true), 1);
        assert_eq!(
            frame_request_limit(Some(1000), None, true),
            MAX_FRAME_REQUESTS
        );
    }
}
