//! pe-cli: develops and exports a photo with the Rust pipeline, for testing without a user interface.
//!
//!   pe-cli export <photo> -o out.jpg|FOLDER [develop flags] [export flags]
//!   pe-cli render <photo> -o preview.png [--max-size 2560] [develop flags] [export flags]
//!   pe-cli bench  <photo> [--max-size 2560] [--runs 20]
//!
//! `export` renders at the size the export needs (full size, or twice the target size when
//! downsizing, as the web app does); `render` writes a quick preview of at most --max-size.
//!
//! Develop flags: --settings edit.json, --cpu, and the sliders --temperature --tint --exposure
//! --contrast --highlights --shadows --whites --blacks --vibrance --saturation (web app ranges).
//!
//! Export flags: --format jpeg|webp|png|tiff (default: from the file name) --quality 1..100
//! --bit-depth 8|16 --color-space srgb|display-p3|adobe-rgb --long-edge/--short-edge/--width/
//! --height N or --megapixels N --allow-enlarge --sharpen off|low|standard|high
//! --metadata all|no-location|copyright|none --artist TEXT --copyright TEXT
//! --name TEMPLATE (file name in a folder, e.g. "{name}-web") --export-settings export.json
//! (the web app's ExportSettings) --overwrite (otherwise existing files are left alone).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use pe_develop::auto::AutoAnalysis;
use pe_develop::color::ColorSpace;
use pe_develop::cpu::render_cpu;
use pe_develop::gpu::GpuRenderer;
use pe_develop::masks::AiPlanes;
use pe_develop::params::{build_render_params, RenderContext};
use pe_develop::settings::{unsupported_settings, DevelopSettings};
use pe_develop::LinearImage;
use pe_export::naming::NamingContext;
use pe_export::save::{output_path, write_file};
use pe_export::{export_image, export_size, ExportFormat, ExportSettings, PhotoMetadata, ResizeMode, RgbF32};
use pe_raw::{downscale, open_file, OpenOptions, OpenedPhoto, PhotoInfo};

struct Args {
    command: String,
    input: PathBuf,
    output: Option<PathBuf>,
    settings: DevelopSettings,
    export: ExportSettings,
    /// --format was given (otherwise the format comes from the output file name).
    format_given: bool,
    artist: Option<String>,
    copyright: Option<String>,
    overwrite: bool,
    cpu: bool,
    max_size: u32,
    runs: u32,
}

fn usage() -> String {
    "usage: pe-cli export <photo> -o out.jpg|FOLDER [--format F] [--quality Q] [--bit-depth 8|16] [--color-space S] [--long-edge N ...] [--sharpen L] [--metadata M] [--name T] [--overwrite] [develop flags]\n       pe-cli render <photo> -o out.png [--max-size N] [develop and export flags]\n       pe-cli bench <photo> [--max-size N] [--runs N]\n(see the top of crates/pe-cli/src/main.rs for all flags)".into()
}

/// Parses a kebab-case flag value ("display-p3") as an export setting enum ("displayP3").
fn enum_value<T: serde::de::DeserializeOwned>(flag: &str, value: &str) -> Result<T, String> {
    let mut camel = String::new();
    let mut upper = false;
    for c in value.chars() {
        match c {
            '-' => upper = true,
            c if upper => {
                camel.extend(c.to_uppercase());
                upper = false;
            }
            c => camel.push(c),
        }
    }
    serde_json::from_value(serde_json::Value::String(camel)).map_err(|_| format!("{flag}: unknown value {value}"))
}

fn read_json(path: &str) -> Result<serde_json::Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))
}

fn parse() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let command = it.next().ok_or_else(usage)?;
    if !["export", "render", "bench"].contains(&command.as_str()) {
        return Err(usage());
    }
    let input = PathBuf::from(it.next().ok_or_else(usage)?);
    let max_size = if command == "export" { u32::MAX } else { 2560 };
    let mut a = Args {
        command,
        input,
        output: None,
        settings: DevelopSettings::default(),
        export: ExportSettings::default(),
        format_given: false,
        artist: None,
        copyright: None,
        overwrite: false,
        cpu: false,
        max_size,
        runs: 20,
    };
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--cpu" => a.cpu = true,
            "--overwrite" => a.overwrite = true,
            "--allow-enlarge" => a.export.resize.dont_enlarge = false,
            _ => {
                let value = it.next().ok_or(format!("{flag} needs a value"))?;
                parse_value(&mut a, &flag, &value)?;
            }
        }
    }
    Ok(a)
}

fn parse_value(a: &mut Args, flag: &str, value: &str) -> Result<(), String> {
    let num = || value.parse::<f64>().map_err(|_| format!("{flag}: not a number: {value}"));
    let mut resize = |mode: ResizeMode| -> Result<(), String> {
        a.export.resize.mode = mode;
        a.export.resize.value = num()?;
        Ok(())
    };
    match flag {
        "--long-edge" => return resize(ResizeMode::LongEdge),
        "--short-edge" => return resize(ResizeMode::ShortEdge),
        "--width" => return resize(ResizeMode::Width),
        "--height" => return resize(ResizeMode::Height),
        "--megapixels" => return resize(ResizeMode::Megapixels),
        _ => {}
    }
    let s = &mut a.settings;
    let e = &mut a.export;
    match flag {
        "-o" | "--output" => a.output = Some(PathBuf::from(value)),
        "--settings" => {
            let json = read_json(value)?;
            // Accept a bare settings object or an edit document with a `settings` field.
            let json = json.get("settings").cloned().unwrap_or(json);
            // No AI selection planes here: masks that need one are reported.
            let unsupported = unsupported_settings(&json, &AiPlanes::default());
            if !unsupported.is_empty() {
                eprintln!("warning: not rendered by this port yet: {}", unsupported.join(", "));
            }
            *s = serde_json::from_value(json).map_err(|e| format!("{value}: {e}"))?;
        }
        "--export-settings" => {
            *e = serde_json::from_value(read_json(value)?).map_err(|err| format!("{value}: {err}"))?;
            a.format_given = true;
        }
        "--format" => {
            e.format = enum_value(flag, value)?;
            a.format_given = true;
        }
        "--quality" => e.quality = num()?,
        "--bit-depth" => e.bit_depth = num()? as u8,
        "--color-space" => e.color_space = enum_value(flag, value)?,
        "--sharpen" => e.sharpening = enum_value(flag, value)?,
        "--metadata" => e.metadata = enum_value(flag, value)?,
        "--name" => e.file_name = value.into(),
        "--artist" => a.artist = Some(value.into()),
        "--copyright" => a.copyright = Some(value.into()),
        "--max-size" => a.max_size = num()? as u32,
        "--runs" => a.runs = num()? as u32,
        "--temperature" => s.white_balance.temperature = num()?,
        "--tint" => s.white_balance.tint = num()?,
        "--exposure" => s.light.exposure = num()?,
        "--contrast" => s.light.contrast = num()?,
        "--highlights" => s.light.highlights = num()?,
        "--shadows" => s.light.shadows = num()?,
        "--whites" => s.light.whites = num()?,
        "--blacks" => s.light.blacks = num()?,
        "--vibrance" => s.color.vibrance = num()?,
        "--saturation" => s.color.saturation = num()?,
        _ => return Err(format!("unknown option {flag}\n{}", usage())),
    }
    Ok(())
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e3
}

/// The output format: --format, or the output file's extension (they must agree).
fn resolve_format(a: &Args, output: &Path) -> Result<ExportFormat, String> {
    if output.is_dir() {
        return Ok(a.export.format);
    }
    let from_name = output.extension().and_then(|e| e.to_str()).and_then(ExportFormat::from_extension);
    match (from_name, a.format_given) {
        (Some(f), false) => Ok(f),
        (Some(f), true) if f == a.export.format => Ok(f),
        (Some(f), true) => Err(format!("{} is a {f:?} file name, but the format is {:?}", output.display(), a.export.format)),
        (None, _) => Err(format!("{}: name the file .jpg, .webp, .png or .tif, or give a folder", output.display())),
    }
}

fn run(mut a: Args) -> Result<(), String> {
    let output = match a.command.as_str() {
        "bench" => None,
        _ => Some(a.output.clone().ok_or_else(|| format!("{} needs -o", a.command))?),
    };
    if let Some(output) = &output {
        a.export.format = resolve_format(&a, output)?;
    }
    let t = Instant::now();
    let OpenedPhoto { image: full, is_raw, info, .. } = open_file(&a.input, OpenOptions::default()).map_err(|e| e.to_string())?;
    let decode_ms = ms(t);
    let (full_w, full_h) = (full.width, full.height);
    let path = output.map(|o| output_path(&o, a.export.format, &a.export.file_name, &naming_context(&a.input, &info)));
    // Fail before rendering; write_file checks again when it creates the file.
    if let Some(path) = path.as_ref().filter(|p| !a.overwrite && p.exists()) {
        return Err(format!("{} exists; add --overwrite to replace it", path.display()));
    }

    // Export size first, from the full-size output (after the crop): a downsized export
    // renders at twice the target (as the web app does).
    let mut source_side = a.max_size;
    let mut size = None;
    if a.command == "export" {
        let (out_w, out_h) = build_render_params(&a.settings, &RenderContext::new(is_raw, full_w, full_h)).output_size();
        let target = export_size(out_w, out_h, &a.export).map_err(|e| e.to_string())?;
        let render_scale = (target.0 as f64 / out_w as f64 * 2.0).min(1.0);
        if render_scale < 1.0 {
            source_side = (full_w.max(full_h) as f64 * render_scale).ceil() as u32;
        }
        size = Some(target);
    }
    // Auto white balance and auto CA measure the photo as Develop sees it (see auto.rs).
    let mut auto = AutoAnalysis::default();
    auto.measure_for(&a.settings, &full);
    let t = Instant::now();
    let image = if full_w.max(full_h) > source_side { downscale(&full, source_side) } else { full };
    println!(
        "{}: {full_w} × {full_h} ({}{}), decoded in {decode_ms:.0} ms; rendering {} × {} (scaled in {:.0} ms)",
        a.input.display(),
        if is_raw { "RAW, LibRaw " } else { "image" },
        if is_raw { pe_raw::libraw_version() } else { String::new() },
        image.width,
        image.height,
        ms(t)
    );
    let ctx = RenderContext { full_width: full_w, full_height: full_h, auto, ..RenderContext::new(is_raw, image.width, image.height) };
    let Some(path) = path else {
        return bench(&image, &a, &ctx);
    };

    let encoded = render(&image, &a, &ctx)?;
    drop(image);
    let size = match size {
        Some(size) => size,
        None => export_size(encoded.width, encoded.height, &a.export).map_err(|e| e.to_string())?,
    };
    let t = Instant::now();
    let exported = export_image(encoded, size, &a.export, &metadata(&a, &info)).map_err(|e| e.to_string())?;
    let export_ms = ms(t);
    let t = Instant::now();
    write_file(&path, &exported.bytes, a.overwrite, &[&a.input]).map_err(|e| e.to_string())?;
    println!(
        "export {} × {} {:?} {}-bit: resize + colour + encode {export_ms:.0} ms, write {:.0} ms, {:.1} MB → {}",
        exported.width,
        exported.height,
        a.export.format,
        a.export.effective_bit_depth(),
        ms(t),
        exported.bytes.len() as f64 / 1e6,
        path.display()
    );
    Ok(())
}

/// Develops the image; returns the encoded working-space RGB the export starts from.
fn render(image: &LinearImage, a: &Args, ctx: &RenderContext) -> Result<RgbF32, String> {
    let t = Instant::now();
    let params = build_render_params(&a.settings, ctx);
    let params_ms = ms(t);
    // The output has the crop's size, not the source's.
    let (width, height) = params.output_size();
    if !a.cpu {
        // The GPU path is preferred; a GPU that is missing or too small falls back to the CPU.
        let gpu = GpuRenderer::new().map_err(|e| e.to_string()).and_then(|mut gpu| {
            gpu.set_source(image).map_err(|e| e.to_string())?;
            let out = gpu.render(&params, ColorSpace::Srgb, true).map_err(|e| e.to_string())?;
            println!("GPU {}: render {:.1} ms + read-back {:.1} ms (+ params {params_ms:.1} ms)", gpu.adapter_name(), out.timings.compute_ms, out.timings.readback_ms);
            Ok(out.encoded)
        });
        match gpu {
            Ok(data) => return Ok(RgbF32 { width, height, data }),
            Err(e) => eprintln!("GPU render failed ({e}); rendering on the CPU"),
        }
    }
    let t = Instant::now();
    let out = render_cpu(image, &params, ColorSpace::Srgb);
    println!("CPU render {:.1} ms (+ params {params_ms:.1} ms)", ms(t));
    Ok(RgbF32 { width, height, data: out.encoded })
}

fn metadata(a: &Args, info: &PhotoInfo) -> PhotoMetadata {
    let known = |v: f32| (v > 0.0).then_some(v as f64);
    PhotoMetadata {
        make: Some(info.make.clone()),
        model: Some(info.model.clone()),
        artist: a.artist.clone(),
        copyright: a.copyright.clone(),
        shutter: known(info.shutter),
        aperture: known(info.aperture),
        iso: known(info.iso),
        focal_length: known(info.focal_length),
        ..PhotoMetadata::default()
    }
}

fn naming_context(input: &Path, info: &PhotoInfo) -> NamingContext {
    let name = |p: Option<&std::ffi::OsStr>| p.map(|n| n.to_string_lossy().into_owned());
    NamingContext {
        file_name: name(input.file_name()).unwrap_or_default(),
        sequence: 1,
        camera: Some(info.model.clone()).filter(|m| !m.is_empty()),
        folder: name(input.parent().and_then(Path::file_name)),
        ..NamingContext::default()
    }
}

/// Simulates dragging the exposure slider: one render per step, as the app does.
fn bench(image: &LinearImage, a: &Args, ctx: &RenderContext) -> Result<(), String> {
    let mut settings = a.settings.clone();
    let steps: Vec<f64> = (0..a.runs).map(|i| -1.0 + 2.0 * i as f64 / a.runs.max(2) as f64).collect();

    let t = Instant::now();
    let p = build_render_params(&settings, ctx);
    let params_ms = ms(t);
    let t = Instant::now();
    render_cpu(image, &p, ColorSpace::Srgb);
    let cpu_ms = ms(t);
    println!("params (tone LUT) {params_ms:.2} ms; CPU render {cpu_ms:.1} ms ({} threads)", std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1));

    match GpuRenderer::new() {
        Err(e) => println!("GPU: not available ({e})"),
        Ok(mut gpu) => {
            let t = Instant::now();
            gpu.set_source(image).map_err(|e| e.to_string())?;
            println!("GPU {}: upload {:.1} ms", gpu.adapter_name(), ms(t));
            let mut totals = Vec::new();
            for ev in &steps {
                settings.light.exposure = *ev;
                let t = Instant::now();
                let p = build_render_params(&settings, ctx);
                let out = gpu.render(&p, ColorSpace::Srgb, false).map_err(|e| e.to_string())?;
                totals.push((ms(t), out.timings));
            }
            // The first render includes shader compilation and buffer allocation.
            let first = totals[0].0;
            let rest: Vec<_> = totals.iter().skip(1).collect();
            let n = rest.len().max(1) as f64;
            let avg = rest.iter().map(|t| t.0).sum::<f64>() / n;
            let compute = rest.iter().map(|t| t.1.compute_ms).sum::<f64>() / n;
            let read = rest.iter().map(|t| t.1.readback_ms).sum::<f64>() / n;
            let worst = rest.iter().map(|t| t.0).fold(0.0, f64::max);
            println!("GPU slider step: first {first:.1} ms, then average {avg:.1} ms (compute {compute:.1}, read-back {read:.1}), worst {worst:.1} ms over {} steps", rest.len());
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match parse().and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
