//! The installable app: one window showing the static export of the web interface (`../out`),
//! served by Tauri from inside the app, fully on the device. The page may call only the photo
//! engine's commands (`commands.rs`, granted in `capabilities/main.json`).
//!
//! Content Security Policy: Tauri sends the policy from `tauri.conf.json` with every HTML page,
//! but with nothing else. A Web Worker, however, runs under the policy its own script is served
//! with, so without help every worker would run unrestricted. `worker_policy` gives every other
//! response the page's policy, plus `'unsafe-eval'` for LibRaw's worker alone (its WebAssembly
//! bindings are generated with `new Function`); the web build does the same in `next.config.ts`.
//! The page's `connect-src` allows `ipc:` and `http://ipc.localhost` (the latter on Windows and
//! Android): Tauri's IPC fetches from there, and would otherwise fall back to slower messages.

mod commands;
mod engine;
mod export;
mod upload;

use std::collections::HashMap;

use tauri::http::HeaderValue;
use tauri::utils::config::{Csp, CspDirectiveSources};
use tauri::{Manager, WindowEvent};

use commands::Engines;

/// LibRaw's worker script (copied to `public/vendor` by `scripts/copy-vendor.mjs`).
const LIBRAW_WORKER: &str = "/vendor/libraw/worker.js";

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(Engines::default())
        .invoke_handler(tauri::generate_handler![
            commands::open_photo,
            commands::preview_pixels,
            commands::render_preview,
            commands::prepare_export,
            commands::export_photo,
            commands::upload_chunk,
            commands::engine_info
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::Destroyed = event {
                window.state::<Engines>().remove(window.label());
            }
        })
        .setup(|app| {
            // The window is declared in tauri.conf.json with `"create": false` and built here, so
            // that its responses pass through `worker_policy`.
            let config = app.config();
            let window = config.app.windows.first().expect("tauri.conf.json declares the main window");
            let page_policy = config.app.security.csp.clone().expect("tauri.conf.json sets a Content Security Policy");
            let default_policy = worker_policy(&page_policy, "/");
            let libraw_policy = worker_policy(&page_policy, LIBRAW_WORKER);

            tauri::WebviewWindowBuilder::from_config(app.handle(), window)?
                .on_web_resource_request(move |request, response| {
                    // HTML pages already carry the page's policy (with Tauri's script hashes).
                    if response.headers().contains_key("content-security-policy") {
                        return;
                    }
                    let policy = if request.uri().path() == LIBRAW_WORKER { &libraw_policy } else { &default_policy };
                    let value = HeaderValue::from_str(policy).expect("a policy is a valid header value");
                    response.headers_mut().insert("content-security-policy", value);
                })
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running the app");
}

/// The policy for a non-HTML response at `path`: the page's policy, with eval allowed only for
/// LibRaw's worker.
fn worker_policy(page_policy: &Csp, path: &str) -> String {
    let mut directives: HashMap<String, CspDirectiveSources> = page_policy.clone().into();
    if path == LIBRAW_WORKER {
        directives.entry("script-src".into()).or_default().push("'unsafe-eval'");
    }
    Csp::DirectiveMap(directives).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script_src(policy: &str) -> &str {
        policy.split("; ").find(|d| d.starts_with("script-src")).expect("policy has script-src")
    }

    fn page_policy() -> Csp {
        Csp::Policy("default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'self' blob: data:".into())
    }

    #[test]
    fn only_libraws_worker_may_eval() {
        assert_eq!(script_src(&worker_policy(&page_policy(), LIBRAW_WORKER)), "script-src 'self' 'wasm-unsafe-eval' 'unsafe-eval'");
        for path in ["/", "/vendor/mediapipe/vision_wasm_internal.js", "/vendor/libraw/libraw.js", "/VENDOR/LIBRAW/WORKER.JS"] {
            assert_eq!(script_src(&worker_policy(&page_policy(), path)), "script-src 'self' 'wasm-unsafe-eval'", "{path}");
        }
    }

    #[test]
    fn keeps_the_other_directives() {
        let policy = worker_policy(&page_policy(), LIBRAW_WORKER);
        assert!(policy.contains("default-src 'self'"));
        assert!(policy.contains("connect-src 'self' blob: data:"));
    }

    #[test]
    fn uses_the_configured_policy() {
        let config: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let csp: Csp = serde_json::from_value(config["app"]["security"]["csp"].clone()).unwrap();
        let policy = worker_policy(&csp, "/");
        // Nothing outside the app: no host in any directive but Tauri's IPC endpoint.
        assert!(!policy.replace("http://ipc.localhost", "").contains("http"), "{policy}");
        assert_eq!(script_src(&policy), "script-src 'self' 'wasm-unsafe-eval'");
    }
}
