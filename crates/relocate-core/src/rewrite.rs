//! Rewriting primitives for JSON / JSONL / YAML / TOML / text / SQLite.
//!
//! Every function is pure with respect to the mapping: the same input gives
//! the same output, so the scan (dry run) and the executor share the code and
//! the preview's hit counts are exactly what will be applied.

use crate::paths::PathMapping;
use crate::plan::{FileFormat, KeySpec, RewriteMode, SqlEdit, ValueTransform};
use crate::{Error, Result};
use serde_json::{Map, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;

/// Outcome of rewriting a document.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Outcome {
    pub hits: usize,
    /// Human-readable notes (collisions, unparseable lines, ...).
    pub notes: Vec<String>,
    /// JSONL lines that could not be parsed and were copied verbatim.
    pub unparseable: usize,
}

struct Ctx<'a> {
    map: &'a PathMapping,
    mode: RewriteMode,
    keys: &'a KeySpec,
    out: Outcome,
}

impl Ctx<'_> {
    fn full(&self) -> bool {
        self.mode == RewriteMode::Full
    }

    fn map_string(&mut self, s: &mut String, is_path_key: bool) {
        if is_path_key {
            if let Some(n) = self.map.map_path_or_uri(s) {
                if n != *s {
                    *s = n;
                    self.out.hits += 1;
                }
                return;
            }
        }
        if self.full() {
            let (n, h) = self.map.replace_in_text(s);
            if h > 0 {
                *s = n;
                self.out.hits += h;
            }
        }
    }

    fn new_key(&mut self, k: &str, keyed: bool) -> Option<String> {
        let mapped = if keyed {
            self.map.map_path_or_uri(k).or_else(|| {
                if self.full() {
                    let (n, h) = self.map.replace_in_text(k);
                    (h > 0).then_some(n)
                } else {
                    None
                }
            })
        } else if self.full() {
            let (n, h) = self.map.replace_in_text(k);
            (h > 0).then_some(n)
        } else {
            None
        };
        mapped.map(|m| {
            if self.keys.lowercase_new_keys {
                m.to_lowercase()
            } else {
                m
            }
        })
    }

    fn walk(&mut self, v: &mut Value, key: Option<&str>) {
        let is_path_key = key.is_some_and(|k| self.keys.value_keys.iter().any(|x| x == k));
        match v {
            Value::String(s) => self.map_string(s, is_path_key),
            Value::Array(a) => {
                for x in a.iter_mut() {
                    self.walk(x, key);
                }
            }
            Value::Object(m) => {
                let keyed = key.is_some_and(|k| self.keys.keyed_maps.iter().any(|x| x == k));
                self.walk_object(m, keyed);
            }
            _ => {}
        }
    }

    fn walk_object(&mut self, m: &mut Map<String, Value>, keyed: bool) {
        let entries: Vec<(String, Value)> = std::mem::take(m).into_iter().collect();
        let original: Vec<String> = entries.iter().map(|(k, _)| k.clone()).collect();
        let targets: Vec<Option<String>> =
            original.iter().map(|k| self.new_key(k, keyed)).collect();
        let mut out = Map::new();
        for (i, (k, mut val)) in entries.into_iter().enumerate() {
            let child_key = k.clone();
            self.walk(&mut val, Some(&child_key));
            let mut final_key = k.clone();
            if let Some(t) = &targets[i] {
                if *t != k {
                    // Collision with a key that stays (not itself moved away) or
                    // one already emitted: keep both, leave this one un-renamed.
                    let stays = original.iter().enumerate().any(|(j, o)| {
                        o == t && j != i && targets[j].as_ref().is_none_or(|x| x == o)
                    });
                    if stays || out.contains_key(t) {
                        self.out.notes.push(format!(
                            "key `{t}` already exists; entry `{k}` left under its old key"
                        ));
                    } else {
                        final_key = t.clone();
                        self.out.hits += 1;
                    }
                }
            }
            if out.contains_key(&final_key) {
                // Should not happen; never drop data.
                self.out
                    .notes
                    .push(format!("duplicate key `{final_key}` kept as-is"));
                final_key = k;
            }
            out.insert(final_key, val);
        }
        *m = out;
    }
}

/// Rewrite a parsed JSON value in place.
pub fn rewrite_value(
    v: &mut Value,
    map: &PathMapping,
    mode: RewriteMode,
    keys: &KeySpec,
) -> Outcome {
    let mut ctx = Ctx {
        map,
        mode,
        keys,
        out: Outcome::default(),
    };
    ctx.walk(v, None);
    ctx.out
}

/// Detected serialisation style of a JSON document.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonStyle {
    pub indent: Option<Vec<u8>>,
    pub trailing_newline: bool,
    pub crlf: bool,
}

pub fn detect_style(raw: &str) -> JsonStyle {
    let crlf = raw.contains("\r\n");
    let trailing_newline = raw.ends_with('\n');
    let body = raw.trim_end();
    let indent = if body.contains('\n') {
        body.lines()
            .skip(1)
            .find(|l| !l.trim().is_empty())
            .map(|l| {
                l.bytes()
                    .take_while(|b| *b == b' ' || *b == b'\t')
                    .collect::<Vec<u8>>()
            })
            .filter(|i| !i.is_empty())
    } else {
        None
    };
    JsonStyle {
        indent,
        trailing_newline,
        crlf,
    }
}

pub fn serialize_styled(v: &Value, style: &JsonStyle) -> Result<String> {
    let mut s = match &style.indent {
        None => serde_json::to_string(v)?,
        Some(ind) => {
            let mut buf = Vec::new();
            let fmt = serde_json::ser::PrettyFormatter::with_indent(ind);
            let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
            serde::Serialize::serialize(v, &mut ser)?;
            String::from_utf8(buf).map_err(|e| Error::Format(e.to_string()))?
        }
    };
    if style.crlf {
        s = s.replace('\n', "\r\n");
    }
    if style.trailing_newline {
        s.push_str(if style.crlf { "\r\n" } else { "\n" });
    }
    Ok(s)
}

/// Rewrite a JSON document. `Ok(None)` when nothing matches (file untouched).
pub fn rewrite_json_text(
    raw: &str,
    map: &PathMapping,
    mode: RewriteMode,
    keys: &KeySpec,
) -> Result<Option<(String, Outcome)>> {
    let raw_nobom = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut v: Value = serde_json::from_str(raw_nobom)?;
    let out = rewrite_value(&mut v, map, mode, keys);
    if out.hits == 0 {
        return Ok(None);
    }
    let style = detect_style(raw_nobom);
    let mut s = serialize_styled(&v, &style)?;
    if raw.len() != raw_nobom.len() {
        s.insert(0, '\u{feff}');
    }
    Ok(Some((s, out)))
}

/// Stream-rewrite JSONL. Lines without hits and unparseable lines are copied
/// verbatim; changed lines are re-serialised compactly with key order kept.
pub fn rewrite_jsonl<R: Read, W: Write>(
    r: R,
    mut w: W,
    map: &PathMapping,
    mode: RewriteMode,
    keys: &KeySpec,
) -> Result<Outcome> {
    let mut rd = BufReader::new(r);
    let mut total = Outcome::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = rd.read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        let (body, term): (&[u8], &[u8]) = if line.ends_with(b"\r\n") {
            (&line[..line.len() - 2], b"\r\n")
        } else if line.ends_with(b"\n") {
            (&line[..line.len() - 1], b"\n")
        } else {
            (&line[..], b"")
        };
        let text = match std::str::from_utf8(body) {
            Ok(t) => t,
            Err(_) => {
                total.unparseable += 1;
                w.write_all(&line)?;
                continue;
            }
        };
        if text.trim().is_empty() {
            w.write_all(&line)?;
            continue;
        }
        match serde_json::from_str::<Value>(text) {
            Ok(mut v) => {
                let o = rewrite_value(&mut v, map, mode, keys);
                if o.hits == 0 {
                    w.write_all(&line)?;
                } else {
                    total.hits += o.hits;
                    total.notes.extend(o.notes);
                    w.write_all(serde_json::to_string(&v)?.as_bytes())?;
                    w.write_all(term)?;
                }
            }
            Err(_) => {
                total.unparseable += 1;
                w.write_all(&line)?;
            }
        }
    }
    if total.unparseable > 0 {
        total.notes.push(format!(
            "{} unparseable line(s) copied unchanged",
            total.unparseable
        ));
    }
    Ok(total)
}

fn yaml_unquote(v: &str) -> Option<(String, char)> {
    let v = v.trim_end();
    if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
        return Some((v[1..v.len() - 1].replace("''", "'"), '\''));
    }
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        let inner = &v[1..v.len() - 1];
        let mut s = String::new();
        let mut it = inner.chars();
        while let Some(c) = it.next() {
            if c == '\\' {
                match it.next()? {
                    '\\' => s.push('\\'),
                    '"' => s.push('"'),
                    '/' => s.push('/'),
                    't' => s.push('\t'),
                    _ => return None, // unusual escape: leave the line alone
                }
            } else {
                s.push(c);
            }
        }
        return Some((s, '"'));
    }
    if v.starts_with(['\'', '"', '|', '>', '[', '{', '&', '*', '!']) {
        return None;
    }
    let plain = match v.find(" #") {
        Some(i) => &v[..i],
        None => v,
    };
    Some((plain.trim_end().to_string(), ' '))
}

fn yaml_quote(s: &str, style: char) -> String {
    let needs = s.is_empty()
        || s.contains(": ")
        || s.contains(" #")
        || s.ends_with(' ')
        || s.starts_with(|c: char| "'\"|>[]{}&*!%@`#,?-:".contains(c));
    match style {
        '"' => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        '\'' => format!("'{}'", s.replace('\'', "''")),
        _ if needs => format!("'{}'", s.replace('\'', "''")),
        _ => s.to_string(),
    }
}

/// Line-preserving YAML edit of top-level `key: value` scalars.
pub fn rewrite_yaml_text(
    raw: &str,
    map: &PathMapping,
    mode: RewriteMode,
    keys: &KeySpec,
) -> (String, Outcome) {
    let mut out = String::with_capacity(raw.len());
    let mut o = Outcome::default();
    for line in raw.split_inclusive('\n') {
        let (body, term) = match line.strip_suffix("\r\n") {
            Some(b) => (b, "\r\n"),
            None => match line.strip_suffix('\n') {
                Some(b) => (b, "\n"),
                None => (line, ""),
            },
        };
        let mut handled = false;
        if !body.starts_with([' ', '\t', '#', '-']) {
            if let Some(idx) = body.find(':') {
                let key = &body[..idx];
                let after = &body[idx + 1..];
                if keys.value_keys.iter().any(|k| k == key) && after.starts_with(' ') {
                    let val = after.trim_start();
                    if let Some((s, style)) = yaml_unquote(val) {
                        if let Some(n) = map.map_path_or_uri(&s) {
                            let ws = &after[..after.len() - val.len()];
                            let comment = if style == ' ' {
                                val.find(" #").map(|i| &val[i..]).unwrap_or("")
                            } else {
                                ""
                            };
                            out.push_str(key);
                            out.push(':');
                            out.push_str(ws);
                            out.push_str(&yaml_quote(&n, style));
                            out.push_str(comment);
                            out.push_str(term);
                            o.hits += 1;
                            handled = true;
                        }
                    }
                }
            }
        }
        if !handled {
            if mode == RewriteMode::Full {
                let (n, h) = map.replace_in_text(body);
                o.hits += h;
                out.push_str(&n);
                out.push_str(term);
            } else {
                out.push_str(line);
            }
        }
    }
    (out, o)
}

/// TOML edit with `toml_edit` (formatting/comments preserved): re-key tables
/// named in `keys.keyed_maps` and rewrite string values of `keys.value_keys`.
pub fn rewrite_toml_text(
    raw: &str,
    map: &PathMapping,
    keys: &KeySpec,
) -> Result<(String, Outcome)> {
    let mut doc: toml_edit::DocumentMut = raw
        .parse()
        .map_err(|e: toml_edit::TomlError| Error::Format(e.to_string()))?;
    let mut o = Outcome::default();
    fn visit(t: &mut dyn toml_edit::TableLike, map: &PathMapping, keys: &KeySpec, o: &mut Outcome) {
        let names: Vec<String> = t.iter().map(|(k, _)| k.to_string()).collect();
        for name in names {
            let keyed = keys.keyed_maps.contains(&name);
            let is_val = keys.value_keys.contains(&name);
            let Some(item) = t.get_mut(&name) else {
                continue;
            };
            if keyed {
                if let Some(sub) = item.as_table_like_mut() {
                    let subkeys: Vec<String> = sub.iter().map(|(k, _)| k.to_string()).collect();
                    for sk in subkeys {
                        if let Some(mut nk) = map.map_path(&sk) {
                            if keys.lowercase_new_keys {
                                nk = nk.to_lowercase();
                            }
                            if nk == sk {
                                continue;
                            }
                            if sub.contains_key(&nk) {
                                o.notes.push(format!(
                                    "key `{nk}` already exists; entry `{sk}` left under its old key"
                                ));
                                continue;
                            }
                            if let Some(it) = sub.remove(&sk) {
                                sub.insert(&nk, it);
                                o.hits += 1;
                            }
                        }
                    }
                }
            }
            if let Some(item) = t.get_mut(&name) {
                if is_val {
                    if let Some(s) = item.as_str() {
                        if let Some(n) = map.map_path(s) {
                            *item = toml_edit::value(n);
                            o.hits += 1;
                        }
                    }
                }
                if let Some(sub) = item.as_table_like_mut() {
                    visit(sub, map, keys, o);
                }
            }
        }
    }
    visit(doc.as_table_mut(), map, keys, &mut o);
    Ok((doc.to_string(), o))
}

/// Compute the rewritten bytes of a whole file. JSONL is streamed into the
/// returned buffer. `Ok(None)` when the file needs no change.
pub fn rewrite_file_bytes(
    path: &Path,
    format: FileFormat,
    mode: RewriteMode,
    keys: &KeySpec,
    map: &PathMapping,
) -> Result<Option<(Vec<u8>, Outcome)>> {
    match format {
        FileFormat::Jsonl => {
            let f = std::fs::File::open(path)?;
            let mut buf = Vec::new();
            let o = rewrite_jsonl(f, &mut buf, map, mode, keys)?;
            Ok((o.hits > 0).then_some((buf, o)))
        }
        _ => {
            let raw = std::fs::read_to_string(path)?;
            let r = match format {
                FileFormat::Json => rewrite_json_text(&raw, map, mode, keys)?,
                FileFormat::Yaml => {
                    let (s, o) = rewrite_yaml_text(&raw, map, mode, keys);
                    (o.hits > 0).then_some((s, o))
                }
                FileFormat::Toml => {
                    let (s, o) = rewrite_toml_text(&raw, map, keys)?;
                    (o.hits > 0).then_some((s, o))
                }
                FileFormat::Text => {
                    let (s, h) = map.replace_in_text(&raw);
                    (h > 0).then_some((
                        s,
                        Outcome {
                            hits: h,
                            ..Default::default()
                        },
                    ))
                }
                FileFormat::Jsonl => unreachable!(),
            };
            Ok(r.map(|(s, o)| (s.into_bytes(), o)))
        }
    }
}

/// Count hits without producing output (dry run). JSONL streams to a sink.
pub fn scan_file(
    path: &Path,
    format: FileFormat,
    mode: RewriteMode,
    keys: &KeySpec,
    map: &PathMapping,
) -> Result<Outcome> {
    if format == FileFormat::Jsonl {
        let f = std::fs::File::open(path)?;
        return rewrite_jsonl(f, std::io::sink(), map, mode, keys);
    }
    Ok(rewrite_file_bytes(path, format, mode, keys, map)?
        .map(|x| x.1)
        .unwrap_or_default())
}

// ---------------------------------------------------------------- SQLite

fn transform_value(
    s: &str,
    t: &ValueTransform,
    map: &PathMapping,
    notes: &mut Vec<String>,
) -> Option<(String, usize)> {
    match t {
        ValueTransform::Path => map.map_path_or_uri(s).filter(|n| n != s).map(|n| (n, 1)),
        ValueTransform::Text => {
            let (n, h) = map.replace_in_text(s);
            (h > 0).then_some((n, h))
        }
        ValueTransform::Json { mode, keys } => match serde_json::from_str::<Value>(s) {
            Ok(mut v) => {
                let o = rewrite_value(&mut v, map, *mode, keys);
                notes.extend(o.notes);
                if o.hits == 0 {
                    return None;
                }
                serde_json::to_string(&v).ok().map(|n| (n, o.hits))
            }
            Err(_) => {
                if *mode == RewriteMode::Full {
                    let (n, h) = map.replace_in_text(s);
                    (h > 0).then_some((n, h))
                } else {
                    None
                }
            }
        },
        ValueTransform::MergeChatIndexFrom { .. } => None,
    }
}

fn open_db(db: &Path, write: bool) -> Result<rusqlite::Connection> {
    use rusqlite::OpenFlags;
    let flags = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
    };
    let c = rusqlite::Connection::open_with_flags(db, flags)?;
    c.busy_timeout(std::time::Duration::from_secs(3))?;
    Ok(c)
}

fn columns(c: &rusqlite::Connection, table: &str) -> Result<Vec<String>> {
    let mut st = c.prepare(&format!(
        "PRAGMA table_info(\"{}\")",
        table.replace('"', "\"\"")
    ))?;
    let cols = st
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(cols)
}

fn q(id: &str) -> String {
    format!("\"{}\"", id.replace('"', "\"\""))
}

fn value_to_string(v: rusqlite::types::ValueRef<'_>) -> Option<(String, bool)> {
    match v {
        rusqlite::types::ValueRef::Text(t) => {
            std::str::from_utf8(t).ok().map(|s| (s.to_string(), false))
        }
        rusqlite::types::ValueRef::Blob(b) => {
            std::str::from_utf8(b).ok().map(|s| (s.to_string(), true))
        }
        _ => None,
    }
}

/// Merge entries of a VS Code chat session index (`{version, entries}`)
/// from `src` into `dst`. Returns merged JSON and number of added entries.
pub fn merge_chat_index(dst: Option<&str>, src: &str) -> Option<(String, usize)> {
    let s: Value = serde_json::from_str(src).ok()?;
    let mut d: Value = match dst {
        Some(x) => serde_json::from_str(x).ok()?,
        None => serde_json::json!({"version": 1, "entries": {}}),
    };
    let se = s.get("entries")?.as_object()?.clone();
    let de = d.get_mut("entries")?.as_object_mut()?;
    let mut added = 0;
    for (k, v) in se {
        if !de.contains_key(&k) {
            de.insert(k, v);
            added += 1;
        }
    }
    (added > 0).then(|| (serde_json::to_string(&d).unwrap_or_default(), added))
}

/// Apply (or, with `write == false`, just count) SQL edits on one database,
/// in a single transaction.
pub fn sqlite_apply(
    db: &Path,
    edits: &[SqlEdit],
    map: &PathMapping,
    write: bool,
) -> Result<Outcome> {
    let c = open_db(db, write)?;
    if write {
        c.execute_batch("BEGIN IMMEDIATE")?;
    }
    match sqlite_edits(&c, db, edits, map, write) {
        Ok(o) => {
            if write {
                c.execute_batch("COMMIT")?;
                // fold WAL back into the main file so file-level backup/restore is coherent
                let _ = c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
            }
            Ok(o)
        }
        Err(e) => {
            if write {
                let _ = c.execute_batch("ROLLBACK");
            }
            Err(e)
        }
    }
}

fn sqlite_edits(
    conn: &rusqlite::Connection,
    db: &Path,
    edits: &[SqlEdit],
    map: &PathMapping,
    write: bool,
) -> Result<Outcome> {
    let mut o = Outcome::default();
    for e in edits {
        let cols = columns(conn, &e.table).unwrap_or_default();
        if !cols.contains(&e.column) {
            o.notes.push(format!(
                "{}: table `{}` column `{}` not found; skipped",
                db.display(),
                e.table,
                e.column
            ));
            continue;
        }
        let filter = match (&e.filter_column, e.filter_values.is_empty()) {
            (Some(fc), false) => {
                let ph: Vec<String> = e.filter_values.iter().map(|_| "?".to_string()).collect();
                format!(" WHERE {} IN ({})", q(fc), ph.join(","))
            }
            _ => String::new(),
        };
        if let ValueTransform::MergeChatIndexFrom { source_db } = &e.transform {
            let key = e.filter_values.first().cloned().unwrap_or_default();
            let kc = e.filter_column.clone().unwrap_or_else(|| "key".into());
            let src = open_db(source_db, false)?;
            let sv: Option<String> = src
                .query_row(
                    &format!(
                        "SELECT {} FROM {} WHERE {}=?",
                        q(&e.column),
                        q(&e.table),
                        q(&kc)
                    ),
                    [&key],
                    |r| Ok(value_to_string(r.get_ref(0)?).map(|x| x.0)),
                )
                .unwrap_or(None);
            let Some(sv) = sv else { continue };
            // source entries may reference the old path; map them first
            let sv = transform_value(
                &sv,
                &ValueTransform::Json {
                    mode: RewriteMode::Full,
                    keys: KeySpec::default(),
                },
                map,
                &mut o.notes,
            )
            .map(|x| x.0)
            .unwrap_or(sv);
            let dv: Option<String> = conn
                .query_row(
                    &format!(
                        "SELECT {} FROM {} WHERE {}=?",
                        q(&e.column),
                        q(&e.table),
                        q(&kc)
                    ),
                    [&key],
                    |r| Ok(value_to_string(r.get_ref(0)?).map(|x| x.0)),
                )
                .unwrap_or(None);
            if let Some((merged, n)) = merge_chat_index(dv.as_deref(), &sv) {
                o.hits += n;
                if write {
                    conn.execute(
                        &format!(
                            "INSERT OR REPLACE INTO {} ({}, {}) VALUES (?, ?)",
                            q(&e.table),
                            q(&kc),
                            q(&e.column)
                        ),
                        rusqlite::params![key, merged],
                    )?;
                }
            }
            continue;
        }
        let sql = format!(
            "SELECT rowid, {} FROM {}{}",
            q(&e.column),
            q(&e.table),
            filter
        );
        let mut st = conn.prepare(&sql)?;
        let params = rusqlite::params_from_iter(e.filter_values.iter());
        let mut rows = st.query(params)?;
        let mut updates: Vec<(i64, String, bool)> = Vec::new();
        while let Some(r) = rows.next()? {
            let rowid: i64 = r.get(0)?;
            if let Some((s, is_blob)) = value_to_string(r.get_ref(1)?) {
                if let Some((n, h)) = transform_value(&s, &e.transform, map, &mut o.notes) {
                    o.hits += h;
                    updates.push((rowid, n, is_blob));
                }
            }
        }
        drop(rows);
        drop(st);
        if write {
            let up = format!(
                "UPDATE {} SET {}=? WHERE rowid=?",
                q(&e.table),
                q(&e.column)
            );
            for (rowid, n, is_blob) in updates {
                if is_blob {
                    conn.execute(&up, rusqlite::params![n.into_bytes(), rowid])?;
                } else {
                    conn.execute(&up, rusqlite::params![n, rowid])?;
                }
            }
        }
    }
    Ok(o)
}

/// Copy a database consistently (SQLite backup API) over `dest`.
pub fn sqlite_copy(src: &Path, dest: &Path) -> Result<()> {
    let s = open_db(src, false)?;
    let mut d = rusqlite::Connection::open(dest)?;
    let b = rusqlite::backup::Backup::new(&s, &mut d)?;
    b.run_to_completion(256, std::time::Duration::from_millis(0), None)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::Os;

    fn m() -> PathMapping {
        PathMapping::new(Os::Mac, "/code/app", "/code/web", false)
    }

    #[test]
    fn structured_only_known_keys() {
        let raw = r#"{"cwd":"/code/app","other":"/code/app","n":1.50,"z":"x"}"#;
        let (s, o) = rewrite_json_text(
            raw,
            &m(),
            RewriteMode::Structured,
            &KeySpec::values(&["cwd"]),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            s,
            r#"{"cwd":"/code/web","other":"/code/app","n":1.50,"z":"x"}"#
        );
        assert_eq!(o.hits, 1);
    }

    #[test]
    fn full_rewrites_all_strings_and_keeps_order() {
        let raw = "{\n  \"b\": \"see /code/app/x and /code/app2\",\n  \"a\": [\"/code/app\"]\n}\n";
        let (s, o) = rewrite_json_text(raw, &m(), RewriteMode::Full, &KeySpec::default())
            .unwrap()
            .unwrap();
        assert_eq!(
            s,
            "{\n  \"b\": \"see /code/web/x and /code/app2\",\n  \"a\": [\n    \"/code/web\"\n  ]\n}\n"
        );
        assert_eq!(o.hits, 2);
    }

    #[test]
    fn tab_indent_roundtrip() {
        let raw = "{\n\t\"a\": {\n\t\t\"/code/app\": 1\n\t}\n}";
        let (s, _) = rewrite_json_text(
            raw,
            &m(),
            RewriteMode::Structured,
            &KeySpec::default().with_maps(&["a"]),
        )
        .unwrap()
        .unwrap();
        assert_eq!(s, "{\n\t\"a\": {\n\t\t\"/code/web\": 1\n\t}\n}");
    }

    #[test]
    fn no_hits_means_untouched() {
        let raw = r#"{"cwd":"/code/app2"}"#;
        assert!(
            rewrite_json_text(raw, &m(), RewriteMode::Full, &KeySpec::values(&["cwd"]))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn rekey_collision_keeps_both() {
        let raw =
            r#"{"projects":{"/code/app":{"a":1},"/code/web":{"b":2},"/code/app/sub":{"c":3}}}"#;
        let (s, o) = rewrite_json_text(
            raw,
            &m(),
            RewriteMode::Structured,
            &KeySpec::default().with_maps(&["projects"]),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            s,
            r#"{"projects":{"/code/app":{"a":1},"/code/web":{"b":2},"/code/web/sub":{"c":3}}}"#
        );
        assert_eq!(o.hits, 1);
        assert_eq!(o.notes.len(), 1);
    }

    #[test]
    fn jsonl_verbatim_and_unparseable() {
        let input = "{\"cwd\":\"/code/app\",\"k\":2}\r\nnot json /code/app\n{\"cwd\":\"/x\"}\n{\"cwd\":\"/code/app/a\"}";
        let mut out = Vec::new();
        let o = rewrite_jsonl(
            input.as_bytes(),
            &mut out,
            &m(),
            RewriteMode::Structured,
            &KeySpec::values(&["cwd"]),
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\"cwd\":\"/code/web\",\"k\":2}\r\nnot json /code/app\n{\"cwd\":\"/x\"}\n{\"cwd\":\"/code/web/a\"}"
        );
        assert_eq!(o.hits, 2);
        assert_eq!(o.unparseable, 1);
    }

    #[test]
    fn windows_escaped_backslashes_in_json() {
        let w = PathMapping::new(Os::Windows, r"C:\Users\x\app", r"C:\Users\x\web", true);
        let raw = r#"{"cwd":"C:\\Users\\x\\app\\src","t":"cd C:\\Users\\x\\app2"}"#;
        let (s, o) = rewrite_json_text(raw, &w, RewriteMode::Full, &KeySpec::values(&["cwd"]))
            .unwrap()
            .unwrap();
        assert_eq!(
            s,
            r#"{"cwd":"C:\\Users\\x\\web\\src","t":"cd C:\\Users\\x\\app2"}"#
        );
        assert_eq!(o.hits, 1);
    }

    #[test]
    fn yaml_line_preserving() {
        let raw = "id: abc\ncwd: /code/app\ngit_root: '/code/app'\nname: /code/app here\nsummary: |\n  /code/app\n";
        let (s, o) = rewrite_yaml_text(
            raw,
            &m(),
            RewriteMode::Structured,
            &KeySpec::values(&["cwd", "git_root"]),
        );
        assert_eq!(
            s,
            "id: abc\ncwd: /code/web\ngit_root: '/code/web'\nname: /code/app here\nsummary: |\n  /code/app\n"
        );
        assert_eq!(o.hits, 2);
        let mm = PathMapping::new(Os::Mac, "/code/app", "/code/a: b", false);
        let (s, _) = rewrite_yaml_text(
            "cwd: /code/app\n",
            &mm,
            RewriteMode::Structured,
            &KeySpec::values(&["cwd"]),
        );
        assert_eq!(s, "cwd: '/code/a: b'\n");
    }

    #[test]
    fn toml_rekey_preserves_comments() {
        let raw = "# top\nmodel = \"x\"\n\n[projects.\"/code/app\"]\ntrust_level = \"trusted\" # keep\n\n[projects.\"/other\"]\ntrust_level = \"untrusted\"\n";
        let (s, o) =
            rewrite_toml_text(raw, &m(), &KeySpec::default().with_maps(&["projects"])).unwrap();
        assert_eq!(o.hits, 1);
        assert!(s.contains("# top"));
        assert!(s.contains("[projects.\"/code/web\"]"), "{s}");
        assert!(s.contains("trust_level = \"trusted\" # keep"), "{s}");
        assert!(
            s.find("/code/web").unwrap() < s.find("/other").unwrap(),
            "{s}"
        );
    }

    #[test]
    fn sqlite_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("s.db");
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute_batch(
            "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
             INSERT INTO ItemTable VALUES ('a', '{\"folderUri\":\"file:///code/app\"}');
             INSERT INTO ItemTable VALUES ('b', '{\"folderUri\":\"file:///code/app\"}');",
        )
        .unwrap();
        drop(c);
        let e = SqlEdit {
            table: "ItemTable".into(),
            column: "value".into(),
            transform: ValueTransform::Json {
                mode: RewriteMode::Structured,
                keys: KeySpec::values(&["folderUri"]),
            },
            filter_column: Some("key".into()),
            filter_values: vec!["a".into()],
        };
        let o = sqlite_apply(&db, std::slice::from_ref(&e), &m(), false).unwrap();
        assert_eq!(o.hits, 1);
        sqlite_apply(&db, &[e], &m(), true).unwrap();
        let c = rusqlite::Connection::open(&db).unwrap();
        let a: String = c
            .query_row("select value from ItemTable where key='a'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let b: String = c
            .query_row("select value from ItemTable where key='b'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(a, r#"{"folderUri":"file:///code/web"}"#);
        assert_eq!(b, r#"{"folderUri":"file:///code/app"}"#);
    }

    #[test]
    fn chat_index_merge() {
        let (s, n) = merge_chat_index(
            Some(r#"{"version":1,"entries":{"a":{"sessionId":"a"}}}"#),
            r#"{"version":1,"entries":{"a":{"sessionId":"a"},"b":{"sessionId":"b"}}}"#,
        )
        .unwrap();
        assert_eq!(n, 1);
        assert_eq!(
            s,
            r#"{"version":1,"entries":{"a":{"sessionId":"a"},"b":{"sessionId":"b"}}}"#
        );
    }
}
