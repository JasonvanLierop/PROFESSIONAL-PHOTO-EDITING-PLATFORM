//! Metadata written into exported files. Port of `src/modules/export/metadata.ts`: EXIF
//! (camera, exposure, dates, copyright, GPS) and an XMP packet (title, caption, keywords,
//! creator, rights). The EXIF block is laid out by the tiff crate: it is a small TIFF file.

use std::io::{Cursor, Seek, Write};

use serde::Deserialize;
use tiff::encoder::{DirectoryEncoder, TiffEncoder, TiffKindStandard};
use tiff::tags::{Tag, Type};

use crate::settings::MetadataMode;
use crate::ExportError;

/// Written into EXIF Software.
pub const EXPORT_SOFTWARE: &str = "Photo Editing Platform";

/// What is known about the photo: the web app's `PhotoMetadata` (catalogue fields), as JSON.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PhotoMetadata {
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub artist: Option<String>,
    pub copyright: Option<String>,
    /// Capture time: wall-clock time stored as UTC milliseconds since 1970 (`src/lib/time.ts`).
    pub capture_date: Option<f64>,
    /// Exposure time in seconds.
    pub shutter: Option<f64>,
    pub aperture: Option<f64>,
    pub iso: Option<f64>,
    pub focal_length: Option<f64>,
    pub gps: Option<Gps>,
    pub title: Option<String>,
    pub caption: Option<String>,
    pub keywords: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct Gps {
    pub latitude: f64,
    pub longitude: f64,
}

/// A value of a TIFF/EXIF tag.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    /// Written as UTF-8 (EXIF ASCII is nominally 7-bit, but readers accept UTF-8).
    Ascii(String),
    Byte(Vec<u8>),
    Short(Vec<u16>),
    Long(Vec<u32>),
    Rational(Vec<(u32, u32)>),
}

impl Value {
    /// Field type and bytes in the encoder's (native) byte order.
    fn encode(&self) -> (Type, Vec<u8>) {
        match self {
            Value::Ascii(s) => (Type::ASCII, [s.as_bytes(), &[0]].concat()),
            Value::Byte(b) => (Type::BYTE, b.clone()),
            Value::Short(v) => (Type::SHORT, v.iter().flat_map(|x| x.to_ne_bytes()).collect()),
            Value::Long(v) => (Type::LONG, v.iter().flat_map(|x| x.to_ne_bytes()).collect()),
            Value::Rational(v) => (Type::RATIONAL, v.iter().flat_map(|(n, d)| [n.to_ne_bytes(), d.to_ne_bytes()].concat()).collect()),
        }
    }
}

pub(crate) type Tags = Vec<(u16, Value)>;

/// IFD0 tags plus the EXIF and GPS sub-IFDs (empty when not written).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Exif {
    pub ifd0: Tags,
    pub exif: Tags,
    pub gps: Tags,
}

/// What the EXIF block describes besides the photo itself.
pub(crate) struct ExifContext {
    pub width: u32,
    pub height: u32,
    /// EXIF ColorSpace is 1 only for sRGB; other spaces are "uncalibrated" plus an ICC profile.
    pub is_srgb: bool,
}

/// Civil UTC date and time of a millisecond timestamp: (year, month, day, hour, minute, second).
pub(crate) fn utc_parts(ms: f64) -> (i64, u32, u32, u32, u32, u32) {
    let secs = (ms / 1000.0).floor() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's days-to-civil algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day, (rem / 3600) as u32, (rem % 3600 / 60) as u32, (rem % 60) as u32)
}

/// "YYYY:MM:DD hh:mm:ss" as EXIF writes dates.
pub(crate) fn exif_date(ms: f64) -> String {
    let (y, mo, d, h, mi, s) = utc_parts(ms);
    format!("{y:04}:{mo:02}:{d:02} {h:02}:{mi:02}:{s:02}")
}

/// Exposure time as a rational: 1/250 for short times, otherwise decimal.
pub(crate) fn exposure_rational(seconds: f64) -> (u32, u32) {
    if seconds < 1.0 {
        let inverse = 1.0 / seconds;
        if (inverse - inverse.round()).abs() < 0.01 * inverse {
            return (1, inverse.round() as u32);
        }
    }
    ((seconds * 10_000.0).round() as u32, 10_000)
}

fn degrees_rational(value: f64) -> Vec<(u32, u32)> {
    let a = value.abs();
    let deg = a.floor();
    let minutes = ((a - deg) * 60.0).floor();
    let seconds = ((a - deg) * 60.0 - minutes) * 60.0;
    vec![(deg as u32, 1), (minutes as u32, 1), ((seconds * 1000.0).round() as u32, 1000)]
}

/// Trimmed text without control characters (tab and newline are kept), if any is left.
fn clean_text(value: &Option<String>) -> Option<String> {
    let cleaned: String = value.as_deref()?.trim().chars().filter(|&c| c == '\t' || c == '\n' || !c.is_control()).collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

fn positive(v: Option<f64>) -> Option<f64> {
    v.filter(|v| v.is_finite() && *v > 0.0)
}

/// The EXIF tags for a photo, or None when nothing is written.
pub(crate) fn exif_tags(m: &PhotoMetadata, ctx: &ExifContext, mode: MetadataMode) -> Option<Exif> {
    if mode == MetadataMode::None {
        return None;
    }
    let mut out = Exif::default();
    let text = |tags: &mut Tags, tag: u16, value: &Option<String>| {
        if let Some(v) = clean_text(value) {
            tags.push((tag, Value::Ascii(v)));
        }
    };
    text(&mut out.ifd0, 0x013b, &m.artist);
    text(&mut out.ifd0, 0x8298, &m.copyright);
    if mode == MetadataMode::Copyright {
        return (!out.ifd0.is_empty()).then_some(out);
    }

    let date = m.capture_date.filter(|t| t.is_finite() && *t != 0.0).map(exif_date);
    text(&mut out.ifd0, 0x010f, &m.make);
    text(&mut out.ifd0, 0x0110, &m.model);
    // Pixels are written upright, so the orientation is always "normal".
    out.ifd0.push((0x0112, Value::Short(vec![1])));
    out.ifd0.push((0x0131, Value::Ascii(EXPORT_SOFTWARE.into())));
    text(&mut out.ifd0, 0x0132, &date);

    if let Some(s) = positive(m.shutter) {
        out.exif.push((0x829a, Value::Rational(vec![exposure_rational(s)])));
    }
    if let Some(a) = positive(m.aperture) {
        out.exif.push((0x829d, Value::Rational(vec![((a * 10.0).round() as u32, 10)])));
    }
    if let Some(iso) = positive(m.iso) {
        out.exif.push((0x8827, Value::Short(vec![iso.min(65535.0) as u16])));
    }
    text(&mut out.exif, 0x9003, &date);
    if let Some(f) = positive(m.focal_length) {
        out.exif.push((0x920a, Value::Rational(vec![((f * 10.0).round() as u32, 10)])));
    }
    out.exif.push((0xa001, Value::Short(vec![if ctx.is_srgb { 1 } else { 0xffff }])));
    out.exif.push((0xa002, Value::Long(vec![ctx.width])));
    out.exif.push((0xa003, Value::Long(vec![ctx.height])));
    text(&mut out.exif, 0xa434, &m.lens);

    if let Some(gps) = m.gps.filter(|g| mode == MetadataMode::All && g.latitude.abs() <= 90.0 && g.longitude.abs() <= 180.0) {
        out.gps = vec![
            (0x0000, Value::Byte(vec![2, 3, 0, 0])),
            (0x0001, Value::Ascii(if gps.latitude >= 0.0 { "N" } else { "S" }.into())),
            (0x0002, Value::Rational(degrees_rational(gps.latitude))),
            (0x0003, Value::Ascii(if gps.longitude >= 0.0 { "E" } else { "W" }.into())),
            (0x0004, Value::Rational(degrees_rational(gps.longitude))),
        ];
    }
    Some(out)
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Control characters other than tab, newline and carriage return are not allowed in XML 1.0.
            c if c < ' ' && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

/// XMP packet with descriptive metadata, or None when there is nothing to write.
pub fn xmp_packet(m: &PhotoMetadata, mode: MetadataMode) -> Option<String> {
    if mode == MetadataMode::None {
        return None;
    }
    let trimmed = |v: &Option<String>| v.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(escape_xml);
    let mut parts = Vec::new();
    let alt = |parts: &mut Vec<String>, name: &str, value: &Option<String>| {
        if let Some(v) = trimmed(value) {
            parts.push(format!(r#"<dc:{name}><rdf:Alt><rdf:li xml:lang="x-default">{v}</rdf:li></rdf:Alt></dc:{name}>"#));
        }
    };
    if let Some(artist) = trimmed(&m.artist) {
        parts.push(format!("<dc:creator><rdf:Seq><rdf:li>{artist}</rdf:li></rdf:Seq></dc:creator>"));
    }
    alt(&mut parts, "rights", &m.copyright);
    if mode != MetadataMode::Copyright {
        alt(&mut parts, "title", &m.title);
        alt(&mut parts, "description", &m.caption);
        let keywords: Vec<String> = m.keywords.iter().map(|k| k.trim()).filter(|k| !k.is_empty()).map(|k| format!("<rdf:li>{}</rdf:li>", escape_xml(k))).collect();
        if !keywords.is_empty() {
            parts.push(format!("<dc:subject><rdf:Bag>{}</rdf:Bag></dc:subject>", keywords.concat()));
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\
         <x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
         <rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\">{}</rdf:Description>\
         </rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>",
        parts.concat()
    ))
}

pub(crate) fn tiff_error(e: tiff::TiffError) -> ExportError {
    ExportError::Encode(format!("TIFF/EXIF: {e}"))
}

/// Adds `tags` to a directory being written.
pub(crate) fn write_tags<W: Write + Seek>(dir: &mut DirectoryEncoder<'_, W, TiffKindStandard>, tags: &Tags) -> Result<(), ExportError> {
    let mut entries = tiff::Directory::empty();
    for (tag, value) in tags {
        let (ty, bytes) = value.encode();
        entries.extend([(Tag::Unknown(*tag), dir.write_entry_bytes(ty, &bytes).map_err(tiff_error)?)]);
    }
    dir.extend_from(&entries);
    Ok(())
}

/// Writes the EXIF and GPS sub-IFDs and returns the pointer tags IFD0 needs for them.
pub(crate) fn write_sub_ifds<W: Write + Seek>(encoder: &mut TiffEncoder<W>, exif: &Exif) -> Result<Tags, ExportError> {
    let mut pointers = Tags::new();
    for (pointer_tag, tags) in [(0x8769, &exif.exif), (0x8825, &exif.gps)] {
        if tags.is_empty() {
            continue;
        }
        let mut dir = encoder.extra_directory().map_err(tiff_error)?;
        write_tags(&mut dir, tags)?;
        let offset = dir.finish_with_offsets().map_err(tiff_error)?.offset;
        pointers.push((pointer_tag, Value::Long(vec![offset])));
    }
    Ok(pointers)
}

/// The EXIF block as JPEG (after "Exif\0\0"), PNG eXIf and WebP EXIF chunks carry it.
pub(crate) fn exif_block(exif: &Exif) -> Result<Vec<u8>, ExportError> {
    let mut out = Cursor::new(Vec::new());
    let mut encoder = TiffEncoder::new(&mut out).map_err(tiff_error)?;
    let pointers = write_sub_ifds(&mut encoder, exif)?;
    let mut ifd0 = encoder.image_directory().map_err(tiff_error)?;
    write_tags(&mut ifd0, &exif.ifd0)?;
    write_tags(&mut ifd0, &pointers)?;
    ifd0.finish().map_err(tiff_error)?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_formatted_in_utc() {
        assert_eq!(exif_date(0.0), "1970:01:01 00:00:00");
        // 2024-02-29 13:45:07 UTC
        assert_eq!(exif_date(1_709_214_307_000.0), "2024:02:29 13:45:07");
        assert_eq!(exif_date(-1000.0), "1969:12:31 23:59:59");
    }

    #[test]
    fn exposure_times_are_written_as_fractions_when_they_are() {
        assert_eq!(exposure_rational(1.0 / 250.0), (1, 250));
        assert_eq!(exposure_rational(0.3), (3000, 10_000));
        assert_eq!(exposure_rational(2.5), (25_000, 10_000));
    }

    #[test]
    fn xmp_escapes_text_and_respects_the_mode() {
        let m = PhotoMetadata { title: Some("A <b> & 'c'".into()), artist: Some(" Me ".into()), keywords: vec!["x".into(), " ".into()], ..Default::default() };
        let all = xmp_packet(&m, MetadataMode::All).unwrap();
        assert!(all.contains("A &lt;b&gt; &amp; &apos;c&apos;") && all.contains("<rdf:li>Me</rdf:li>") && all.contains("<rdf:Bag><rdf:li>x</rdf:li></rdf:Bag>"));
        let copyright = xmp_packet(&m, MetadataMode::Copyright).unwrap();
        assert!(!copyright.contains("dc:title"));
        assert_eq!(xmp_packet(&m, MetadataMode::None), None);
        assert_eq!(xmp_packet(&PhotoMetadata::default(), MetadataMode::All), None);
    }

    #[test]
    fn copyright_mode_writes_only_creator_and_rights() {
        let ctx = ExifContext { width: 10, height: 10, is_srgb: true };
        let m = PhotoMetadata { make: Some("Canon".into()), gps: Some(Gps { latitude: 1.0, longitude: 2.0 }), ..Default::default() };
        assert_eq!(exif_tags(&m, &ctx, MetadataMode::Copyright), None);
        let with_rights = PhotoMetadata { copyright: Some("© Me".into()), ..m.clone() };
        let exif = exif_tags(&with_rights, &ctx, MetadataMode::Copyright).unwrap();
        assert_eq!(exif.ifd0, vec![(0x8298, Value::Ascii("© Me".into()))]);
        assert!(exif.exif.is_empty() && exif.gps.is_empty());
        assert!(exif_tags(&m, &ctx, MetadataMode::NoLocation).unwrap().gps.is_empty());
        assert_eq!(exif_tags(&m, &ctx, MetadataMode::All).unwrap().gps.len(), 5);
    }
}
