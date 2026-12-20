//! Filters: a small typed tree that compiles to a parameterised SQL condition.
//!
//! Smart collections store a [`Filter`] as JSON; the library's filter bar, search box and
//! sources ("Recently added", a folder, an album) are filters too. Compiling joins fixed SQL
//! fragments chosen by the tree's *shape* (each field maps to a fixed column); every value in
//! the tree is a bound parameter, so no filter can change what the query does.
//!
//! The SQL refers to `p` (photos), `f` (files) and `e` (edits, left-joined); see query.rs.

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::model::{ColorLabel, FileKind, PickFlag};
use crate::{Error, Result};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Filter {
    /// Every filter matches; an empty list matches every photo.
    All { filters: Vec<Filter> },
    /// At least one filter matches; an empty list matches none.
    Any { filters: Vec<Filter> },
    Not { filter: Box<Filter> },
    /// Case-insensitive text comparison. `keyword` matches any of the photo's keywords and AI
    /// labels; a missing value counts as "".
    Text { field: TextField, op: TextOp, value: String },
    /// A photo without the value matches `neq` only.
    Number { field: NumberField, op: NumberOp, value: f64 },
    /// `None`: not flagged.
    Flag { value: Option<PickFlag> },
    /// `None`: no label.
    ColorLabel { value: Option<ColorLabel> },
    Kind { value: FileKind },
    Favorite { value: bool },
    /// The edit differs from the import defaults.
    Edited { value: bool },
    /// The original was not found when last checked.
    Missing { value: bool },
    /// Members of an album, or what a smart collection matches.
    Album { id: String },
    /// Photos in this folder or any folder below it.
    Folder { path: String },
    /// Full-text search: every word must start a word in the file name, title, caption,
    /// keywords, AI labels, camera, lens, folder or copy name (any case, accents ignored).
    Search { text: String },
    Ids { ids: Vec<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TextField {
    FileName,
    Camera,
    Lens,
    Folder,
    Keyword,
    Title,
    Caption,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TextOp {
    Eq,
    Neq,
    Contains,
    NotContains,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NumberField {
    Rating,
    Iso,
    Aperture,
    /// Exposure time in seconds.
    Shutter,
    FocalLength,
    /// Capture time in the capture-date encoding; the import time for photos without one.
    CaptureDate,
    /// Milliseconds since the epoch.
    ImportedAt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NumberOp {
    Eq,
    Neq,
    Gte,
    Lte,
}

impl Filter {
    /// A filter that matches every photo.
    pub fn everything() -> Filter {
        Filter::All { filters: Vec::new() }
    }
}

/// Deepest filter tree accepted (stops stack exhaustion on hostile input).
const MAX_DEPTH: usize = 64;
/// Most words in one full-text search.
const MAX_SEARCH_TERMS: usize = 32;
/// Exposure times typed as fractions ("1/3") and stored as rounded decimals differ in the last
/// digits: relative tolerance for comparing them (`SHUTTER_TOLERANCE` in query.ts).
const SHUTTER_TOLERANCE: f64 = 1e-6;

/// A SQL condition and its parameters, in order.
#[derive(Debug, Default)]
pub(crate) struct Condition {
    pub sql: String,
    pub params: Vec<SqlValue>,
}

/// Compiles `filter`; `conn` resolves the smart collections it refers to.
pub(crate) fn compile(filter: &Filter, conn: &Connection) -> Result<Condition> {
    let mut compiler = Compiler { conn, out: Condition::default(), expanding: Vec::new() };
    compiler.filter(filter, 0)?;
    Ok(compiler.out)
}

struct Compiler<'a> {
    conn: &'a Connection,
    out: Condition,
    /// Smart collections being expanded, to refuse one that contains itself.
    expanding: Vec<String>,
}

impl Compiler<'_> {
    fn sql(&mut self, fragment: &str) {
        self.out.sql.push_str(fragment);
    }

    fn param(&mut self, value: impl Into<SqlValue>) {
        self.out.sql.push('?');
        self.out.params.push(value.into());
    }

    fn filter(&mut self, filter: &Filter, depth: usize) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(Error::InvalidInput(format!("filter is nested deeper than {MAX_DEPTH} levels")));
        }
        match filter {
            Filter::All { filters } => self.group(filters, " AND ", "1", depth)?,
            Filter::Any { filters } => self.group(filters, " OR ", "0", depth)?,
            Filter::Not { filter } => {
                self.sql("NOT (");
                self.filter(filter, depth + 1)?;
                self.sql(")");
            }
            Filter::Text { field, op, value } => self.text(*field, *op, value),
            Filter::Number { field, op, value } => self.number(*field, *op, *value)?,
            Filter::Flag { value } => {
                self.sql("p.flag IS ");
                self.param(value.map(|v| v.as_str().to_string()));
            }
            Filter::ColorLabel { value } => {
                self.sql("p.color_label IS ");
                self.param(value.map(|v| v.as_str().to_string()));
            }
            Filter::Kind { value } => {
                self.sql("f.kind = ");
                self.param(value.as_str().to_string());
            }
            Filter::Favorite { value } => {
                self.sql("p.favorite = ");
                self.param(*value);
            }
            Filter::Edited { value } => {
                self.sql("coalesce(e.edited, 0) = ");
                self.param(*value);
            }
            Filter::Missing { value } => {
                self.sql("f.missing = ");
                self.param(*value);
            }
            Filter::Album { id } => self.album(id, depth)?,
            Filter::Folder { path } => self.folder(path),
            Filter::Search { text } => self.search(text),
            Filter::Ids { ids } => {
                self.sql("p.id IN (SELECT value FROM json_each(");
                self.param(serde_json::to_string(ids).map_err(|e| Error::InvalidInput(e.to_string()))?);
                self.sql("))");
            }
        }
        Ok(())
    }

    fn group(&mut self, filters: &[Filter], joiner: &str, empty: &str, depth: usize) -> Result<()> {
        if filters.is_empty() {
            self.sql(empty);
            return Ok(());
        }
        self.sql("(");
        for (index, filter) in filters.iter().enumerate() {
            if index > 0 {
                self.sql(joiner);
            }
            self.filter(filter, depth + 1)?;
        }
        self.sql(")");
        Ok(())
    }

    fn text(&mut self, field: TextField, op: TextOp, value: &str) {
        let negated = matches!(op, TextOp::Neq | TextOp::NotContains);
        let contains = matches!(op, TextOp::Contains | TextOp::NotContains);
        if negated {
            self.sql("NOT (");
        }
        let column = match field {
            TextField::Keyword => {
                self.sql("EXISTS (SELECT 1 FROM photo_keywords pk JOIN keywords k ON k.id = pk.keyword_id WHERE pk.photo_pk = p.pk AND ");
                "k.name"
            }
            TextField::FileName => "p.file_name",
            TextField::Camera => "p.camera",
            TextField::Lens => "p.lens",
            TextField::Folder => "p.folder",
            TextField::Title => "p.title",
            TextField::Caption => "p.caption",
        };
        self.sql(if contains { "instr(pe_lower(coalesce(" } else { "(pe_lower(coalesce(" });
        self.sql(column);
        self.sql(if contains { ", '')), " } else { ", '')) = " });
        self.param(value.to_lowercase());
        self.sql(if contains { ") > 0" } else { ")" });
        if field == TextField::Keyword {
            self.sql(")");
        }
        if negated {
            self.sql(")");
        }
    }

    fn number(&mut self, field: NumberField, op: NumberOp, value: f64) -> Result<()> {
        if !value.is_finite() {
            return Err(Error::InvalidInput(format!("filter value {value} is not a number")));
        }
        let column = match field {
            NumberField::Rating => "p.rating",
            NumberField::Iso => "p.iso",
            NumberField::Aperture => "p.aperture",
            NumberField::Shutter => "p.shutter",
            NumberField::FocalLength => "p.focal_length",
            NumberField::CaptureDate => "p.capture_time",
            NumberField::ImportedAt => "p.imported_at",
        };
        let slack = if field == NumberField::Shutter { value.abs() * SHUTTER_TOLERANCE } else { 0.0 };
        // A missing value (NULL) compares as false, so `neq` is NOT of a two-valued `eq`.
        if op == NumberOp::Neq {
            self.sql("NOT ");
        }
        self.sql("coalesce(");
        match op {
            NumberOp::Eq | NumberOp::Neq if slack > 0.0 => {
                self.sql("abs(");
                self.sql(column);
                self.sql(" - ");
                self.param(value);
                self.sql(") <= ");
                self.param(slack);
            }
            NumberOp::Eq | NumberOp::Neq => {
                self.sql(column);
                self.sql(" = ");
                self.param(value);
            }
            NumberOp::Gte => {
                self.sql(column);
                self.sql(" >= ");
                self.param(value - slack);
            }
            NumberOp::Lte => {
                self.sql(column);
                self.sql(" <= ");
                self.param(value + slack);
            }
        }
        self.sql(", 0)");
        Ok(())
    }

    fn album(&mut self, id: &str, depth: usize) -> Result<()> {
        let saved: Option<Option<String>> = self.conn.query_row("SELECT filter FROM albums WHERE id = ?", [id], |row| row.get(0)).optional()?;
        match saved {
            // A deleted album matches nothing (a smart collection may still refer to it).
            None => self.sql("0"),
            Some(None) => {
                self.sql("p.pk IN (SELECT photo_pk FROM album_photos WHERE album_id = ");
                self.param(id.to_string());
                self.sql(")");
            }
            Some(Some(json)) => {
                if self.expanding.iter().any(|open| open == id) {
                    return Err(Error::InvalidInput("a smart collection refers to itself".into()));
                }
                let filter: Filter = serde_json::from_str(&json).map_err(|e| Error::Corrupt(format!("smart collection {id}: {e}")))?;
                self.expanding.push(id.to_string());
                self.sql("(");
                self.filter(&filter, depth + 1)?;
                self.sql(")");
                self.expanding.pop();
            }
        }
        Ok(())
    }

    fn folder(&mut self, path: &str) {
        let path = path.trim_end_matches('/');
        if path.is_empty() {
            self.sql("1");
            return;
        }
        // "a/b" or anything starting with "a/b/": the range ["a/b/", "a/b0") in byte order,
        // which the folder index can serve ('0' follows '/').
        self.sql("(p.folder = ");
        self.param(path.to_string());
        self.sql(" OR (p.folder >= ");
        self.param(format!("{path}/"));
        self.sql(" AND p.folder < ");
        self.param(format!("{path}0"));
        self.sql("))");
    }

    fn search(&mut self, text: &str) {
        match fts_query(text) {
            None => self.sql("1"),
            Some(query) => {
                self.sql("p.pk IN (SELECT rowid FROM photos_fts WHERE photos_fts MATCH ");
                self.param(query);
                self.sql(")");
            }
        }
    }
}

/// An FTS5 query for what the user typed: each word quoted (so FTS syntax in it is plain text)
/// as a prefix, all words required. `None` when there is nothing to search for.
fn fts_query(text: &str) -> Option<String> {
    let terms: Vec<String> = text
        .split_whitespace()
        // A word without letters or digits holds no token: FTS5 would reject `""*`.
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .take(MAX_SEARCH_TERMS)
        .map(|word| format!("\"{}\"*", word.replace('"', "\"\"")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialises_as_tagged_json() {
        let filter = Filter::All {
            filters: vec![
                Filter::Number { field: NumberField::Rating, op: NumberOp::Gte, value: 3.0 },
                Filter::Not { filter: Box::new(Filter::Flag { value: Some(PickFlag::Reject) }) },
                Filter::Text { field: TextField::FileName, op: TextOp::NotContains, value: "x".into() },
            ],
        };
        let json = serde_json::to_string(&filter).unwrap();
        assert_eq!(
            json,
            r#"{"type":"all","filters":[{"type":"number","field":"rating","op":"gte","value":3.0},{"type":"not","filter":{"type":"flag","value":"reject"}},{"type":"text","field":"fileName","op":"notContains","value":"x"}]}"#
        );
        assert_eq!(serde_json::from_str::<Filter>(&json).unwrap(), filter);
    }

    #[test]
    fn values_never_reach_the_sql_text() {
        let conn = Connection::open_in_memory().unwrap();
        let hostile = "'); DROP TABLE photos; --";
        let filter = Filter::Any {
            filters: vec![
                Filter::Text { field: TextField::Lens, op: TextOp::Eq, value: hostile.into() },
                Filter::Folder { path: hostile.into() },
                Filter::Search { text: hostile.into() },
                Filter::Ids { ids: vec![hostile.into()] },
            ],
        };
        let condition = compile(&filter, &conn).unwrap();
        assert!(!condition.sql.contains("DROP"), "{}", condition.sql);
        assert_eq!(condition.params.len(), 6);
    }

    #[test]
    fn search_text_is_quoted_for_fts() {
        assert_eq!(fts_query("  beach  sun "), Some(r#""beach"* "sun"*"#.into()));
        assert_eq!(fts_query(r#"say "hi" NEAR(a b) col:x"#), Some(r#""say"* """hi"""* "NEAR(a"* "b)"* "col:x"*"#.into()));
        assert_eq!(fts_query("- * \" ^"), None);
        assert_eq!(fts_query(""), None);
    }

    #[test]
    fn refuses_bad_numbers_and_deep_trees() {
        let conn = Connection::open_in_memory().unwrap();
        let nan = Filter::Number { field: NumberField::Iso, op: NumberOp::Eq, value: f64::NAN };
        assert!(matches!(compile(&nan, &conn), Err(Error::InvalidInput(_))));
        let mut deep = Filter::everything();
        for _ in 0..100 {
            deep = Filter::Not { filter: Box::new(deep) };
        }
        assert!(matches!(compile(&deep, &conn), Err(Error::InvalidInput(_))));
    }
}
