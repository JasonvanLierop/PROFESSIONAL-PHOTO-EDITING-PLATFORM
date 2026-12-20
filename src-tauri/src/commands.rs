//! The commands the page may call (granted to the main window in `capabilities/main.json`).
//!
//! The page sends the photo's bytes, never a path: it already holds the file the user picked or
//! dropped, so the app needs no file-system access at all and the page cannot make it read
//! anything else. The bytes are the raw request body, or, on Android, whose web view sends no
//! request bodies, a base64 upload sent before (`upload_chunk`, `upload.rs`). Every window has its
//! own [`Session`]. Decoding, rendering and exporting run on Tauri's blocking thread pool, not on
//! the main thread. Pixels and files go back as raw bytes (`tauri::ipc::Response`), not as JSON
//! arrays, on Android too.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pe_develop::preview::Frame;
use serde::Serialize;
use serde_json::Value;
use tauri::http::HeaderMap;
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{State, Webview};

use crate::engine::{supported_settings, PhotoKind, Session, SessionPhoto};
use crate::export::{self, ExportRequest};

/// Header of `open_photo`: "raw" or "image".
const KIND_HEADER: &str = "x-photo-kind";
/// Optional header of `open_photo`: long-side limit of the preview; absent for full resolution.
const MAX_SIZE_HEADER: &str = "x-max-size";
/// Optional header of `open_photo`: "1" keeps the photo for `render_preview` (Develop's photo).
const KEEP_HEADER: &str = "x-keep-for-preview";

/// One engine session per window, by window label.
#[derive(Default)]
pub struct Engines(Mutex<HashMap<String, Arc<Mutex<Session>>>>);

impl Engines {
    fn session(&self, label: &str) -> Arc<Mutex<Session>> {
        lock(&self.0).entry(label.to_string()).or_default().clone()
    }

    /// Frees a closed window's photo.
    pub fn remove(&self, label: &str) {
        lock(&self.0).remove(label);
    }
}

/// A panic while decoding must not disable the engine for good: the next photo replaces the
/// session's state anyway.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `work` on Tauri's blocking thread pool, off the main thread. A panic in the engine
/// (pe-raw already turns decoder panics into errors) fails only this call: the pool catches it.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| format!("the photo engine failed: {e}"))?
}

/// Runs `work` on the session of the calling window, off the main thread.
async fn with_session<T: Send + 'static>(engines: &Engines, webview: &Webview, work: impl FnOnce(&mut Session) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    run_blocking(engines.session(webview.label()), work).await
}

/// Runs `work` on `session` with [`blocking`]; after a panic, `lock` lets the next call use the
/// session again.
async fn run_blocking<T: Send + 'static>(session: Arc<Mutex<Session>>, work: impl FnOnce(&mut Session) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    blocking(move || work(&mut lock(&session))).await
}

/// Whether `open_photo`'s headers ask to keep the photo for `render_preview`.
fn keeps_for_preview(headers: &HeaderMap) -> bool {
    headers.get(KEEP_HEADER).is_some_and(|v| v == "1")
}

/// The photo kind and preview size from `open_photo`'s headers.
fn parse_open_headers(headers: &HeaderMap) -> Result<(PhotoKind, Option<u32>), String> {
    let header = |name| headers.get(name).map(|v| v.to_str().map_err(|_| format!("invalid {name} header")));
    let kind = match header(KIND_HEADER).transpose()? {
        Some("raw") => PhotoKind::Raw,
        Some("image") => PhotoKind::Image,
        _ => return Err(format!("{KIND_HEADER} must be \"raw\" or \"image\"")),
    };
    let max_size = header(MAX_SIZE_HEADER).transpose()?.map(|v| v.parse::<u32>().map_err(|_| format!("invalid {MAX_SIZE_HEADER} header"))).transpose()?;
    Ok((kind, max_size))
}

/// The photo a command was sent: its raw request body, or none where the web view sends no
/// bodies (Android). Then the command takes the photo this window uploaded with `upload_chunk`.
struct SentPhoto(Option<Vec<u8>>);

impl SentPhoto {
    fn of(request: &Request<'_>) -> Self {
        // The body is borrowed from the request; the blocking task needs its own copy.
        Self(match request.body() {
            InvokeBody::Raw(bytes) => Some(bytes.clone()),
            InvokeBody::Json(_) => None,
        })
    }

    fn bytes(self, command: &str, session: &mut Session) -> Result<Vec<u8>, String> {
        match self.0 {
            Some(bytes) => Ok(bytes),
            None => session.upload.take().map_err(|e| format!("{command} expects the photo's bytes as the request body or uploaded with upload_chunk: {e}")),
        }
    }
}

/// Receives the base64 chunk `data` of a photo of `total` bytes, starting at byte `offset`, for
/// the next `open_photo` or `export_photo` (where requests carry no body: Android). Chunks come
/// in order; one at offset 0 starts a new photo (`Upload::receive`).
#[tauri::command]
pub async fn upload_chunk(offset: u64, total: u64, data: String, webview: Webview, engines: State<'_, Engines>) -> Result<(), String> {
    with_session(&engines, &webview, move |session| session.upload.receive(offset, total, &data)).await
}

/// Opens a photo from its bytes (`SentPhoto`) for this window: for `preview_pixels`, and with the
/// header `x-keep-for-preview: 1` for `render_preview` too.
#[tauri::command]
pub async fn open_photo(request: Request<'_>, webview: Webview, engines: State<'_, Engines>) -> Result<SessionPhoto, String> {
    let (kind, max_size) = parse_open_headers(request.headers())?;
    let keep = keeps_for_preview(request.headers());
    let sent = SentPhoto::of(&request);
    with_session(&engines, &webview, move |session| {
        let bytes = sent.bytes("open_photo", session)?;
        session.open(&bytes, kind, max_size, keep)
    })
    .await
}

/// The last opened photo as linear Rec.2020 RGB u16 (see `Session::preview_pixels`).
#[tauri::command]
pub async fn preview_pixels(webview: Webview, engines: State<'_, Engines>) -> Result<Response, String> {
    with_session(&engines, &webview, |session| session.preview_pixels().map(Response::new)).await
}

/// Develops the photo kept for the preview (`photo`: its id from `open_photo`) with `settings`
/// (the page's `DevelopSettings` JSON), downscaled by the whole factor `downscale`. Returns the
/// frame as raw bytes (`encode_frame`), or, rendering nothing, the settings Rust cannot do yet as
/// a JSON list: the page then renders the preview itself, so no setting is dropped.
#[tauri::command]
pub async fn render_preview(photo: u64, settings: Value, downscale: u32, webview: Webview, engines: State<'_, Engines>) -> Result<Response, String> {
    let settings = match supported_settings(settings) {
        Ok(settings) => settings,
        Err(unsupported) => return Ok(Response::new(serde_json::to_string(&unsupported).map_err(|e| e.to_string())?)),
    };
    with_session(&engines, &webview, move |session| session.render(photo, &settings, downscale).map(|frame| Response::new(encode_frame(&frame)))).await
}

/// Size of the header `encode_frame` puts before the pixels.
const FRAME_HEADER_BYTES: usize = 12;

/// A frame for the page: width and height (u32) and the render time in ms (f32), little-endian,
/// then the RGBA8 rows.
fn encode_frame(frame: &Frame) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(FRAME_HEADER_BYTES + frame.rgba.len());
    bytes.extend_from_slice(&frame.width.to_le_bytes());
    bytes.extend_from_slice(&frame.height.to_le_bytes());
    bytes.extend_from_slice(&(frame.total_ms as f32).to_le_bytes());
    bytes.extend_from_slice(&frame.rgba);
    bytes
}

/// Checks an export's settings (the page's `DevelopSettings`, `ExportSettings` and the photo's
/// `PhotoMetadata`) and keeps them for this window's next `export_photo`. Returns the settings
/// the Rust export cannot do yet; then nothing is kept and the page exports in the browser.
#[tauri::command]
pub async fn prepare_export(develop: Value, export: Value, metadata: Value, webview: Webview, engines: State<'_, Engines>) -> Result<Vec<String>, String> {
    let request = ExportRequest::parse(develop, export, metadata);
    with_session(&engines, &webview, move |session| {
        let (pending, unsupported) = match request {
            Ok(request) => (Some(request), Vec::new()),
            Err(unsupported) => (None, unsupported),
        };
        session.pending_export = pending;
        Ok(unsupported)
    })
    .await
}

/// Exports a photo (`SentPhoto`) with the settings `prepare_export` kept, with `open_photo`'s
/// headers (`x-max-size`: the long side to decode at). Returns the encoded file. The window's
/// open photo is not touched.
#[tauri::command]
pub async fn export_photo(request: Request<'_>, webview: Webview, engines: State<'_, Engines>) -> Result<Response, String> {
    let (kind, max_size) = parse_open_headers(request.headers())?;
    let sent = SentPhoto::of(&request);
    let (settings, bytes) = with_session(&engines, &webview, move |session| {
        let settings = session.pending_export.take().ok_or("export_photo needs prepare_export first")?;
        Ok((settings, sent.bytes("export_photo", session)?))
    })
    .await?;
    // Seconds of work that do not need the session: it stays free for the window's preview.
    blocking(move || export::export_photo(&bytes, kind, max_size, &settings)).await.map(Response::new)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineInfo {
    renderer: String,
    gpu_problem: Option<String>,
    libraw_version: String,
}

/// Which renderer develops this window's photo (after `open_photo`), for diagnostics.
#[tauri::command]
pub async fn engine_info(webview: Webview, engines: State<'_, Engines>) -> Result<EngineInfo, String> {
    with_session(&engines, &webview, |session| {
        let (renderer, gpu_problem) = session.renderer();
        Ok(EngineInfo { renderer, gpu_problem, libraw_version: pe_raw::libraw_version() })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs.iter().map(|(k, v)| (k.parse().unwrap(), v.parse().unwrap())).collect()
    }

    #[test]
    fn reads_the_kind_and_size_headers() {
        assert_eq!(parse_open_headers(&headers(&[(KIND_HEADER, "raw"), (MAX_SIZE_HEADER, "2560")])), Ok((PhotoKind::Raw, Some(2560))));
        assert_eq!(parse_open_headers(&headers(&[(KIND_HEADER, "image")])), Ok((PhotoKind::Image, None)));
    }

    #[test]
    fn keeps_a_photo_for_the_preview_only_when_asked() {
        assert!(keeps_for_preview(&headers(&[(KIND_HEADER, "raw"), (KEEP_HEADER, "1")])));
        assert!(!keeps_for_preview(&headers(&[(KIND_HEADER, "raw")])));
        assert!(!keeps_for_preview(&headers(&[(KEEP_HEADER, "yes")])));
    }

    #[test]
    fn frames_carry_their_size_and_render_time_before_the_pixels() {
        let frame = Frame { width: 2, height: 1, rgba: vec![1, 2, 3, 255, 4, 5, 6, 255], total_ms: 12.5, compute_ms: 10.0, readback_ms: 1.0 };
        let bytes = encode_frame(&frame);
        assert_eq!(bytes.len(), FRAME_HEADER_BYTES + 8);
        assert_eq!(&bytes[..8], &[2, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(f32::from_le_bytes(bytes[8..12].try_into().unwrap()), 12.5);
        assert_eq!(&bytes[12..], &frame.rgba[..]);
    }

    #[test]
    fn rejects_missing_or_malformed_headers() {
        for bad in [vec![], vec![(KIND_HEADER, "pdf")], vec![(KIND_HEADER, "raw"), (MAX_SIZE_HEADER, "-1")], vec![(KIND_HEADER, "raw"), (MAX_SIZE_HEADER, "1e9")]] {
            assert!(parse_open_headers(&headers(&bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_panic_in_the_engine_is_an_error_and_the_session_survives() {
        let session = Arc::new(Mutex::new(Session::default()));
        let crashed = tauri::async_runtime::block_on(run_blocking(session.clone(), |_| -> Result<(), String> { panic!("decoder bug") }));
        let error = crashed.unwrap_err();
        assert!(error.starts_with("the photo engine failed") && error.contains("decoder bug"), "{error}");
        let next = tauri::async_runtime::block_on(run_blocking(session, |session| session.preview_pixels()));
        assert_eq!(next.unwrap_err(), "no photo is open");
    }

    #[test]
    fn a_command_without_a_body_takes_the_uploaded_photo() {
        let mut session = Session::default();
        assert_eq!(SentPhoto(Some(b"body".to_vec())).bytes("open_photo", &mut session).unwrap(), b"body");
        let error = SentPhoto(None).bytes("open_photo", &mut session).unwrap_err();
        assert_eq!(error, "open_photo expects the photo's bytes as the request body or uploaded with upload_chunk: no photo was uploaded");
        session.upload.receive(0, 3, "YWJj").unwrap();
        assert_eq!(SentPhoto(None).bytes("export_photo", &mut session).unwrap(), b"abc");
        assert!(SentPhoto(None).bytes("export_photo", &mut session).is_err(), "an upload serves one command");
    }

    #[test]
    fn sessions_are_per_window() {
        let engines = Engines::default();
        assert!(Arc::ptr_eq(&engines.session("main"), &engines.session("main")));
        assert!(!Arc::ptr_eq(&engines.session("main"), &engines.session("other")));
        let before = engines.session("main");
        engines.remove("main");
        assert!(!Arc::ptr_eq(&before, &engines.session("main")));
    }
}
