//! File naming templates. Port of the export part of `src/lib/naming.ts`.
//!
//! Tokens: `{name}` original file name without extension, `{ext}` original extension,
//! `{seq}` / `{seq:4}` running number (optionally zero-padded), `{date}` capture date as
//! YYYYMMDD or `{date:YYYY-MM-DD}` (YYYY, MM, DD, hh, mm, ss), `{camera}`, `{folder}`, `{title}`.

use crate::metadata::utc_parts;

/// Widest `{seq:N}` padding.
pub const MAX_SEQUENCE_WIDTH: usize = 10;
/// Longest generated name in UTF-8 bytes (file systems allow 255, leaving room for an extension).
pub const MAX_NAME_BYTES: usize = 200;

#[derive(Clone, Debug, Default)]
pub struct NamingContext {
    /// Original file name, with extension.
    pub file_name: String,
    pub sequence: u32,
    /// Capture time in UTC milliseconds (wall clock), see [`crate::PhotoMetadata::capture_date`].
    pub capture_date: Option<f64>,
    pub camera: Option<String>,
    pub folder: Option<String>,
    pub title: Option<String>,
}

fn split_extension(file_name: &str) -> (&str, String) {
    match file_name.rfind('.') {
        Some(dot) if dot > 0 => (&file_name[..dot], file_name[dot + 1..].to_lowercase()),
        _ => (file_name, String::new()),
    }
}

fn format_date(ms: f64, pattern: &str) -> String {
    let (y, mo, d, h, mi, s) = utc_parts(ms);
    pattern
        .replace("YYYY", &y.to_string())
        .replace("MM", &format!("{mo:02}"))
        .replace("DD", &format!("{d:02}"))
        .replace("hh", &format!("{h:02}"))
        .replace("mm", &format!("{mi:02}"))
        .replace("ss", &format!("{s:02}"))
}

/// Replaces the template tokens; unknown tokens stay as written.
pub fn expand_tokens(template: &str, ctx: &NamingContext) -> String {
    let (base, ext) = split_extension(&ctx.file_name);
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            rest = &rest[open..];
            break;
        };
        let inner = &after[..close];
        let (token, arg) = match inner.split_once(':') {
            Some((t, a)) => (t, Some(a)),
            None => (inner, None),
        };
        let valid = !token.is_empty() && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && arg.is_none_or(|a| !a.is_empty());
        let value = match (valid, token) {
            (true, "name") => Some(base.to_string()),
            (true, "ext") => Some(ext.clone()),
            (true, "seq") => {
                let width = arg.and_then(|a| a.parse::<usize>().ok()).filter(|&w| w > 0).unwrap_or(1).min(MAX_SEQUENCE_WIDTH);
                Some(format!("{:0width$}", ctx.sequence))
            }
            (true, "date") => Some(match ctx.capture_date {
                Some(t) if t.is_finite() && t != 0.0 => format_date(t, arg.unwrap_or("YYYYMMDD")),
                _ => "nodate".into(),
            }),
            (true, "camera") => Some(ctx.camera.clone().unwrap_or_else(|| "camera".into())),
            (true, "folder") => Some(ctx.folder.as_deref().map(|f| f.rsplit('/').next().unwrap_or("").to_string()).unwrap_or_default()),
            (true, "title") => Some(ctx.title.clone().unwrap_or_else(|| base.to_string())),
            _ => None,
        };
        match value {
            Some(v) => {
                out.push_str(&v);
                rest = &after[close + 1..];
            }
            // Not a token: keep the brace and look for one further on.
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Cuts `text` to at most `max_bytes` of UTF-8, never inside a character.
fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Replaces characters that are invalid in file names on Windows, macOS or Linux (including
/// path separators, so a name can never leave its folder) and limits the length.
pub fn sanitize_file_name(name: &str) -> String {
    let replaced: String = name.chars().map(|c| if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 0x20 { '_' } else { c }).collect();
    let collapsed = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = truncate_utf8(&collapsed, MAX_NAME_BYTES).trim().trim_start_matches('.');
    if cleaned.is_empty() {
        "untitled".into()
    } else {
        cleaned.into()
    }
}

/// Expands a naming template into a safe file name (without extension).
pub fn apply_naming_template(template: &str, ctx: &NamingContext) -> String {
    sanitize_file_name(&expand_tokens(template, ctx))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> NamingContext {
        NamingContext {
            file_name: "IMG_0042.CR3".into(),
            sequence: 7,
            capture_date: Some(1_709_214_307_000.0), // 2024-02-29 13:45:07
            camera: Some("EOS R5".into()),
            folder: Some("2024/Trip".into()),
            title: None,
        }
    }

    #[test]
    fn expands_every_token() {
        let c = ctx();
        assert_eq!(expand_tokens("{name}-{ext}-{seq}-{seq:4}", &c), "IMG_0042-cr3-7-0007");
        assert_eq!(expand_tokens("{date}_{date:YYYY-MM-DD hh.mm.ss}", &c), "20240229_2024-02-29 13.45.07");
        assert_eq!(expand_tokens("{camera}/{folder}/{title}", &c), "EOS R5/Trip/IMG_0042");
        assert_eq!(expand_tokens("{unknown} {seq:99} {", &c), "{unknown} 0000000007 {");
        assert_eq!(expand_tokens("{a{name}}", &c), "{aIMG_0042}");
        assert_eq!(expand_tokens("{date}", &NamingContext::default()), "nodate");
    }

    #[test]
    fn names_cannot_escape_their_folder() {
        assert_eq!(apply_naming_template("../../etc/{name}", &ctx()), "_.._etc_IMG_0042");
        assert_eq!(sanitize_file_name("..hidden"), "hidden");
        assert_eq!(sanitize_file_name("a\\b:c*d?\u{1}"), "a_b_c_d__");
        assert_eq!(sanitize_file_name("  "), "untitled");
        assert_eq!(sanitize_file_name(&"é".repeat(150)).len(), MAX_NAME_BYTES);
    }
}
