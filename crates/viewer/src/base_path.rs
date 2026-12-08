//! Path under which the app is served: empty at the root of its origin,
//! `/OxideViewer` for a GitHub project page. Built with
//! `trunk build --public-url /OxideViewer/`, which `hooks/base-path.sh`
//! writes into `<meta name="oxideviewer-base">`; routes, internal links,
//! `config.json` and the decode worker files are under it.

/// `<meta>` holding trunk's public URL.
const BASE_META: &str = "meta[name=oxideviewer-base]";

/// Base path from trunk's public URL: no trailing slash, a leading one
/// unless empty. `""`, `"/"` and `"./"` (relative) give `""`; a full URL
/// gives its path.
pub fn normalize(public_url: &str) -> String {
    let path = match public_url.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("", |i| &rest[i..]),
        None => public_url,
    };
    let path = path.trim().trim_start_matches('.').trim_matches('/');
    if path.is_empty() {
        String::new()
    } else {
        format!("/{path}")
    }
}

/// Address of an app path (starting with `/`) under `base`. The root ends
/// with a slash (`/OxideViewer/`), as static hosts redirect to it.
pub fn join(base: &str, path: &str) -> String {
    if base.is_empty() || !path.starts_with('/') {
        path.to_owned()
    } else {
        format!("{base}{path}")
    }
}

/// App path of a location path: `pathname` without `base` (`/` at least).
/// Unchanged when it is not under `base`.
pub fn strip(base: &str, pathname: &str) -> String {
    match pathname.strip_prefix(base) {
        Some(rest) if !base.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            if rest.is_empty() {
                "/".into()
            } else {
                rest.to_owned()
            }
        }
        _ => pathname.to_owned(),
    }
}

/// Base path of the running app, read once from `index.html`.
pub fn current() -> String {
    thread_local! {
        static BASE: String = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.query_selector(BASE_META).ok().flatten())
            .and_then(|meta| meta.get_attribute("content"))
            .map(|url| normalize(&url))
            .unwrap_or_default();
    }
    BASE.with(String::clone)
}

/// Address of an app path in the running app (`/viewer` → `/OxideViewer/viewer`).
pub fn href(path: &str) -> String {
    join(&current(), path)
}

/// Absolute URL of the app's root directory, with a trailing slash
/// (`https://user.github.io/OxideViewer/`).
pub fn root_url() -> String {
    let origin = web_sys::window()
        .and_then(|w| w.location().origin().ok())
        .unwrap_or_default();
    format!("{origin}{}/", current())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_public_urls() {
        assert_eq!(normalize(""), "");
        assert_eq!(normalize("/"), "");
        assert_eq!(normalize("./"), "");
        assert_eq!(normalize("/OxideViewer/"), "/OxideViewer");
        assert_eq!(normalize("/OxideViewer"), "/OxideViewer");
        assert_eq!(normalize("/a/b/"), "/a/b");
        assert_eq!(
            normalize("https://user.github.io/OxideViewer/"),
            "/OxideViewer"
        );
        assert_eq!(normalize("https://viewer.example"), "");
    }

    #[test]
    fn join_paths() {
        assert_eq!(join("", "/"), "/");
        assert_eq!(join("", "/viewer?x=1"), "/viewer?x=1");
        assert_eq!(join("/OxideViewer", "/"), "/OxideViewer/");
        assert_eq!(
            join("/OxideViewer", "/viewer?x=1"),
            "/OxideViewer/viewer?x=1"
        );
        assert_eq!(join("/OxideViewer", "https://portal"), "https://portal");
    }

    #[test]
    fn strip_paths() {
        assert_eq!(strip("", "/viewer"), "/viewer");
        assert_eq!(strip("/OxideViewer", "/OxideViewer/viewer"), "/viewer");
        assert_eq!(strip("/OxideViewer", "/OxideViewer/"), "/");
        assert_eq!(strip("/OxideViewer", "/OxideViewer"), "/");
        assert_eq!(
            strip("/OxideViewer", "/OxideViewerX/viewer"),
            "/OxideViewerX/viewer"
        );
        assert_eq!(strip("/OxideViewer", "/viewer"), "/viewer");
    }
}
