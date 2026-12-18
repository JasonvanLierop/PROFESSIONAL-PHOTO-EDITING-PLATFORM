//! pe-cli: develops a photo with the Rust pipeline, for testing without a user interface.
//!
//!   pe-cli render <photo> -o out.png [--settings edit.json] [--exposure 1.0 ...] [--cpu] [--max-size 2560]
//!   pe-cli bench  <photo> [--max-size 2560] [--runs 20]
//!
//! Slider flags: --temperature --tint --exposure --contrast --highlights --shadows --whites
//! --blacks --vibrance --saturation (same ranges as the web app).

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use pe_develop::color::ColorSpace;
use pe_develop::cpu::render_cpu;
use pe_develop::gpu::GpuRenderer;
use pe_develop::masks::AiPlanes;
use pe_develop::params::{build_render_params, RenderContext};
use pe_develop::settings::{unsupported_settings, DevelopSettings};
use pe_raw::{downscale, open_file, OpenOptions};

struct Args {
    command: String,
    input: PathBuf,
    output: Option<PathBuf>,
    settings: DevelopSettings,
    cpu: bool,
    max_size: u32,
    runs: u32,
}

fn usage() -> String {
    "usage: pe-cli render <photo> -o out.png [--settings edit.json] [--cpu] [--max-size N] [--exposure EV ...]\n       pe-cli bench <photo> [--max-size N] [--runs N]".into()
}

fn parse() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let command = it.next().ok_or_else(usage)?;
    if command != "render" && command != "bench" {
        return Err(usage());
    }
    let input = PathBuf::from(it.next().ok_or_else(usage)?);
    let mut a = Args { command, input, output: None, settings: DevelopSettings::default(), cpu: false, max_size: 2560, runs: 20 };
    while let Some(flag) = it.next() {
        if flag == "--cpu" {
            a.cpu = true;
            continue;
        }
        let value = it.next().ok_or(format!("{flag} needs a value"))?;
        let num = || value.parse::<f64>().map_err(|_| format!("{flag}: not a number: {value}"));
        let s = &mut a.settings;
        match flag.as_str() {
            "-o" | "--output" => a.output = Some(PathBuf::from(&value)),
            "--settings" => {
                let text = std::fs::read_to_string(&value).map_err(|e| format!("{value}: {e}"))?;
                let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{value}: {e}"))?;
                // Accept a bare settings object or an edit document with a `settings` field.
                let json = json.get("settings").cloned().unwrap_or(json);
                // No AI selection planes here: masks that need one are reported.
                let unsupported = unsupported_settings(&json, &AiPlanes::default());
                if !unsupported.is_empty() {
                    eprintln!("warning: not rendered by this port yet: {}", unsupported.join(", "));
                }
                *s = serde_json::from_value(json).map_err(|e| format!("{value}: {e}"))?;
            }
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
    }
    Ok(a)
}

fn run(a: Args) -> Result<(), String> {
    let t = Instant::now();
    let photo = open_file(&a.input, OpenOptions::default()).map_err(|e| e.to_string())?;
    let decode_ms = t.elapsed().as_secs_f64() * 1e3;
    let t = Instant::now();
    let image = downscale(&photo.image, a.max_size);
    let scale_ms = t.elapsed().as_secs_f64() * 1e3;
    println!(
        "{}: {} × {} ({}{}), decoded in {decode_ms:.0} ms; preview {} × {} in {scale_ms:.0} ms",
        a.input.display(),
        photo.image.width,
        photo.image.height,
        if photo.is_raw { "RAW, LibRaw " } else { "image" },
        if photo.is_raw { pe_raw::libraw_version() } else { String::new() },
        image.width,
        image.height
    );
    let ctx = RenderContext {
        full_width: photo.image.width,
        full_height: photo.image.height,
        ..RenderContext::new(photo.is_raw, image.width, image.height)
    };

    if a.command == "bench" {
        return bench(&image, &a, &ctx);
    }

    let t = Instant::now();
    let params = build_render_params(&a.settings, &ctx);
    let params_ms = t.elapsed().as_secs_f64() * 1e3;
    let rgba = if a.cpu {
        let t = Instant::now();
        let out = render_cpu(&image, &params, ColorSpace::Srgb);
        println!("CPU render {:.1} ms (+ params {params_ms:.1} ms)", t.elapsed().as_secs_f64() * 1e3);
        out.output.chunks_exact(3).flat_map(|p| [to8(p[0]), to8(p[1]), to8(p[2]), 255]).collect()
    } else {
        let mut gpu = GpuRenderer::new().map_err(|e| e.to_string())?;
        gpu.set_source(&image).map_err(|e| e.to_string())?;
        let out = gpu.render(&params, ColorSpace::Srgb, false).map_err(|e| e.to_string())?;
        println!("GPU {}: render {:.1} ms + read-back {:.1} ms (+ params {params_ms:.1} ms)", gpu.adapter_name(), out.timings.compute_ms, out.timings.readback_ms);
        out.rgba8
    };
    let output = a.output.ok_or("render needs -o out.png")?;
    let (width, height) = params.output_size();
    image::save_buffer(&output, &rgba, width, height, image::ColorType::Rgba8).map_err(|e| e.to_string())?;
    println!("wrote {}", output.display());
    Ok(())
}

fn to8(v: f32) -> u8 {
    (v * 255.0).round() as u8
}

/// Simulates dragging the exposure slider: one render per step, as the app does.
fn bench(image: &pe_develop::LinearImage, a: &Args, ctx: &RenderContext) -> Result<(), String> {
    let mut settings = a.settings.clone();
    let steps: Vec<f64> = (0..a.runs).map(|i| -1.0 + 2.0 * i as f64 / a.runs.max(2) as f64).collect();

    let t = Instant::now();
    let p = build_render_params(&settings, ctx);
    let params_ms = t.elapsed().as_secs_f64() * 1e3;
    let t = Instant::now();
    render_cpu(image, &p, ColorSpace::Srgb);
    let cpu_ms = t.elapsed().as_secs_f64() * 1e3;
    println!("params (tone LUT) {params_ms:.2} ms; CPU render {cpu_ms:.1} ms ({} threads)", std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1));

    match GpuRenderer::new() {
        Err(e) => println!("GPU: not available ({e})"),
        Ok(mut gpu) => {
            let t = Instant::now();
            gpu.set_source(image).map_err(|e| e.to_string())?;
            println!("GPU {}: upload {:.1} ms", gpu.adapter_name(), t.elapsed().as_secs_f64() * 1e3);
            let mut totals = Vec::new();
            for ev in &steps {
                settings.light.exposure = *ev;
                let t = Instant::now();
                let p = build_render_params(&settings, ctx);
                let out = gpu.render(&p, ColorSpace::Srgb, false).map_err(|e| e.to_string())?;
                totals.push((t.elapsed().as_secs_f64() * 1e3, out.timings));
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
