//! Version shown in the settings dialog (`OXIDEVIEWER_VERSION` at compile
//! time): the `OXIDEVIEWER_VERSION` environment variable when set (Docker
//! builds, where `.git` is not copied), else the git tag of the commit built,
//! else its short id; empty when none is known.

use std::path::{Path, PathBuf};
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Reruns this script when `path`, under the git directory `root`, changes.
/// A missing path is replaced by its closest existing parent below `root`, or
/// skipped: cargo reruns a build script watching a missing path at every
/// build, recompiling this crate each time (three times per `trunk build`,
/// one per wasm binary, in a shallow CI clone, which has no `packed-refs`).
/// A branch ref only held in `packed-refs` is thus watched through its
/// directory, where git writes it at the next commit.
fn watch(root: &Path, path: &Path) {
    let mut path = path;
    while !path.exists() {
        match path.parent() {
            Some(parent) if parent != root && parent.starts_with(root) => path = parent,
            _ => return,
        }
    }
    println!("cargo:rerun-if-changed={}", path.display());
}

/// Main-thread stack of the app's wasm module, in bytes (rustc's default for wasm32 is
/// 1 MiB). In a debug build the `Viewport` and `ViewerWorkspace` components keep their many
/// closures on the shadow stack (≈ 580 and 420 KiB in one frame each, BF-04 task 5): nested,
/// they passed 1 MiB, and a wasm shadow stack has no guard page — the overflow wrote over the
/// heap and crashed the page. The decode and PDF workers keep the default.
const MAIN_STACK_BYTES: u32 = 4 << 20;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        println!("cargo:rustc-link-arg-bin=oxideviewer-viewer=-zstack-size={MAIN_STACK_BYTES}");
    }
    println!("cargo:rerun-if-env-changed=OXIDEVIEWER_VERSION");
    // Rebuilt when the commit or the tags change. HEAD belongs to the
    // worktree, the refs and `packed-refs` to the common git directory.
    if let Some(dir) = git(&["rev-parse", "--absolute-git-dir"]).map(PathBuf::from) {
        let common = git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.clone());
        watch(&dir, &dir.join("HEAD"));
        watch(&common, &common.join("packed-refs"));
        watch(&common, &common.join("refs/tags"));
        if let Some(head) = git(&["symbolic-ref", "-q", "HEAD"]) {
            watch(&common, &common.join(head));
        }
    }
    let version = std::env::var("OXIDEVIEWER_VERSION")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .or_else(|| git(&["describe", "--tags", "--exact-match", "HEAD"]))
        .or_else(|| git(&["rev-parse", "--short=10", "HEAD"]))
        .unwrap_or_default();
    println!("cargo:rustc-env=OXIDEVIEWER_VERSION={version}");
}
