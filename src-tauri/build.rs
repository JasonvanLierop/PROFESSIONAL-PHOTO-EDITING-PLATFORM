fn main() {
    // Declaring the app's commands makes Tauri generate an `allow-<command>` permission for each
    // and enforce them: a command runs only for windows whose capability grants it
    // (capabilities/main.json). Without this list every command would be open to every window.
    let commands = &["open_photo", "preview_pixels", "render_preview", "prepare_export", "export_photo", "upload_chunk", "engine_info"];
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(commands))).expect("failed to run tauri-build");
}
