//! The boot screen of index.html (the logo, moving), shown while the wasm is fetched and
//! compiled; taken away once the app is mounted.

use std::time::Duration;

use leptos::prelude::{document, set_timeout};

const SPLASH: &str = "boot-splash";

/// Fades the boot screen out, then removes it.
pub fn dismiss_splash() {
    let Some(splash) = document().get_element_by_id(SPLASH) else {
        return;
    };
    let _ = splash.class_list().add_1("boot-done");
    set_timeout(move || splash.remove(), Duration::from_millis(300));
}
