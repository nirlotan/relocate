//! Path mapping: normalisation, prefix matching, URI forms and boundary-aware
//! text replacement. All logic is parameterised by [`Os`] so Windows rules are
//! unit-tested on any host.

use crate::env::Os;
use serde::{Deserialize, Serialize};

/// An old → new project path mapping plus the matching rules that apply.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PathMapping {
    /// Canonical old path, native separators, no trailing separator.
    pub old: String,
    /// Canonical new path, native separators, no trailing separator.
    pub new: String,
    pub os: Os,
    /// Compare case-insensitively (always on Windows; on macOS if the volume is).
    pub case_insensitive: bool,
    /// Other spellings of `old` that must also match (realpath, `/private` forms).
    pub old_aliases: Vec<String>,
}

/// Normalise a native path string: strip `\\?\`, unify separators on
/// Windows, drop trailing separators (keeping roots).
pub fn normalize(os: Os, p: &str) -> String {
    let mut s = p.to_string();
    if os == Os::Windows {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            s = format!(r"\\{rest}");
        } else if let Some(rest) = s.strip_prefix(r"\\?\") {
            s = rest.to_string();
        }
        s = s.replace('/', "\\");
    }
    let sep = os.sep();
    while s.len() > 1 && s.ends_with(sep) {
        if os == Os::Windows && s.len() == 3 && s.as_bytes()[1] == b':' {
            break; // `C:\`
        }
        s.pop();
    }
    s
}

fn is_sep(os: Os, c: char) -> bool {
    c == '/' || (os == Os::Windows && c == '\\')
}

/// Characters that may continue a path component; a match that is followed
/// by one of these is not a whole-path match (`/code/app` vs `/code/app2`).
fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '~' | '+' | '@' | '%' | '$' | '#')
}

fn chars_eq(a: char, b: char, ci: bool, win: bool) -> bool {
    if a == b {
        return true;
    }
    if win && (a == '/' || a == '\\') && (b == '/' || b == '\\') {
        return true;
    }
    ci && a.to_lowercase().eq(b.to_lowercase())
}

/// Match `form` at byte offset `start` of `s`; returns the end byte offset.
fn match_at(s: &str, start: usize, form: &str, ci: bool, win: bool) -> Option<usize> {
    let mut it = s[start..].char_indices();
    for fc in form.chars() {
        let (_, sc) = it.next()?;
        if !chars_eq(sc, fc, ci, win) {
            return None;
        }
    }
    Some(match it.next() {
        Some((i, _)) => start + i,
        None => s.len(),
    })
}

/// VS Code-style percent encoding of a URI path (src/vs/base/common/uri.ts
/// `encodeURIComponentFast`): keep `[A-Za-z0-9-._~/]`, encode the rest.
/// With `encode_colon == false` a `:` is kept (Codex / RFC 8089 style).
pub fn encode_uri_path(path: &str, encode_colon: bool) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        let keep = c.is_ascii_alphanumeric()
            || matches!(c, '-' | '.' | '_' | '~' | '/')
            || (c == ':' && !encode_colon);
        if keep {
            out.push(c);
        } else {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

/// Decode `%XX` sequences. Returns `(decoded char, encoded start, encoded end)`
/// triples so callers can map decoded positions back onto the encoded text.
fn decode_with_positions(enc: &str) -> Option<Vec<(char, usize, usize)>> {
    let bytes = enc.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let mut buf = Vec::new();
        // collect one UTF-8 char, possibly from several %XX escapes
        loop {
            let esc = if bytes[i] == b'%' && i + 2 < bytes.len() {
                std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
            } else {
                None
            };
            if let Some(b) = esc {
                buf.push(b);
                i += 3;
            } else {
                let c = enc[i..].chars().next()?;
                let mut tmp = [0u8; 4];
                buf.extend_from_slice(c.encode_utf8(&mut tmp).as_bytes());
                i += c.len_utf8();
            }
            if let Ok(s) = std::str::from_utf8(&buf) {
                let c = s.chars().next()?;
                out.push((c, start, i));
                break;
            }
            if buf.len() >= 4 || i >= bytes.len() {
                return None;
            }
        }
    }
    Some(out)
}

pub fn percent_decode(enc: &str) -> Option<String> {
    Some(
        decode_with_positions(enc)?
            .into_iter()
            .map(|t| t.0)
            .collect(),
    )
}

/// `file://` URI for a native path, as VS Code writes it
/// (`file:///c%3A/Users/x`, `file:///Users/x%20y`, `file://server/share`).
pub fn to_file_uri(os: Os, path: &str) -> String {
    if os == Os::Windows {
        let p = path.replace('\\', "/");
        if let Some(unc) = p.strip_prefix("//") {
            let (auth, rest) = unc.split_once('/').unwrap_or((unc, ""));
            return format!(
                "file://{}/{}",
                auth.to_lowercase(),
                encode_uri_path(rest, true)
            );
        }
        let mut p = p;
        if p.len() >= 2 && p.as_bytes()[1] == b':' {
            p = format!("{}{}", p[..1].to_lowercase(), &p[1..]);
        }
        format!("file:///{}", encode_uri_path(&p, true))
    } else {
        format!("file://{}", encode_uri_path(path, true))
    }
}

/// Native path of a `file://` URI, or `None` for other schemes / malformed input.
pub fn from_file_uri(os: Os, uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let (auth, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let path = percent_decode(path)?;
    if os == Os::Windows {
        if !auth.is_empty() {
            return Some(format!(r"\\{}{}", auth, path.replace('/', "\\")));
        }
        let p = path.strip_prefix('/').unwrap_or(&path);
        let p = if p.len() >= 2 && p.as_bytes()[1] == b':' {
            format!("{}{}", p[..1].to_lowercase(), &p[1..])
        } else {
            p.to_string()
        };
        Some(normalize(os, &p))
    } else {
        if !auth.is_empty() && auth != "localhost" {
            return None;
        }
        Some(path)
    }
}

impl PathMapping {
    pub fn new(os: Os, old: &str, new: &str, case_insensitive: bool) -> PathMapping {
        PathMapping {
            old: normalize(os, old),
            new: normalize(os, new),
            os,
            case_insensitive: case_insensitive || os == Os::Windows,
            old_aliases: Vec::new(),
        }
    }

    pub fn with_alias(mut self, alias: &str) -> Self {
        let a = normalize(self.os, alias);
        if a != self.old && !self.old_aliases.contains(&a) {
            self.old_aliases.push(a);
        }
        self
    }

    fn win(&self) -> bool {
        self.os == Os::Windows
    }

    fn olds(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.old).chain(self.old_aliases.iter())
    }

    /// The inverse mapping (used for verification and undo checks).
    pub fn reversed(&self) -> PathMapping {
        PathMapping {
            old: self.new.clone(),
            new: self.old.clone(),
            os: self.os,
            case_insensitive: self.case_insensitive,
            old_aliases: Vec::new(),
        }
    }

    /// Byte length of the matched old prefix if `stored` equals `old` or is under it.
    fn prefix_len(&self, stored: &str) -> Option<usize> {
        for old in self.olds() {
            if let Some(end) = match_at(stored, 0, old, self.case_insensitive, self.win()) {
                let rest = &stored[end..];
                match rest.chars().next() {
                    None => return Some(end),
                    Some(c) if is_sep(self.os, c) => return Some(end),
                    _ => {}
                }
            }
        }
        None
    }

    /// True when `stored` is the old path or lies under it.
    pub fn matches(&self, stored: &str) -> bool {
        self.map_path(stored).is_some()
    }

    /// Map a stored native path (any accepted spelling) to its new location,
    /// keeping the stored separator style. `None` when it is not affected.
    pub fn map_path(&self, stored: &str) -> Option<String> {
        let (prefix, body) = if self.win() {
            if let Some(b) = stored.strip_prefix(r"\\?\") {
                (r"\\?\", b)
            } else {
                ("", stored)
            }
        } else {
            ("", stored)
        };
        let end = self.prefix_len(body)?;
        let rest = &body[end..];
        let forward = self.win() && body[..end].contains('/') && !body[..end].contains('\\');
        let mut new = self.new.clone();
        if forward {
            new = new.replace('\\', "/");
        }
        Some(format!("{prefix}{new}{rest}"))
    }

    /// Map a `file://` URI, keeping the stored encoding style and the encoded
    /// remainder verbatim. `None` when not affected or not a local file URI.
    pub fn map_uri(&self, uri: &str) -> Option<String> {
        let rest = uri.strip_prefix("file://")?;
        if self.win() && !rest.starts_with('/') {
            // UNC authority form: decode fully and rebuild VS Code style.
            let native = from_file_uri(self.os, uri)?;
            let mapped = self.map_path(&native)?;
            return Some(to_file_uri(self.os, &mapped));
        }
        if !rest.starts_with('/') {
            return None;
        }
        let dec = decode_with_positions(rest)?;
        let decoded: String = dec.iter().map(|t| t.0).collect();
        // On Windows the URI path is `/c:/Users/..`; compare without the leading slash.
        let (skip, cmp) = if self.win() {
            (1usize, decoded.get(1..)?.to_string())
        } else {
            (0usize, decoded.clone())
        };
        let end_dec = self.prefix_len(&cmp)?; // byte offset in cmp
        let nchars = cmp[..end_dec].chars().count() + skip;
        let enc_end = if nchars == 0 { 0 } else { dec[nchars - 1].2 };
        let encoded_rest = &rest[enc_end..];
        let encode_colon = rest[..enc_end].contains("%3A") || rest[..enc_end].contains("%3a");
        let mut newp = self.new.clone();
        if self.win() {
            newp = newp.replace('\\', "/");
            let lower_drive = decoded
                .get(1..2)
                .map(|c| c.chars().all(|c| c.is_ascii_lowercase()))
                .unwrap_or(false);
            if lower_drive && newp.len() >= 2 && newp.as_bytes()[1] == b':' {
                newp = format!("{}{}", newp[..1].to_lowercase(), &newp[1..]);
            }
            newp = format!("/{newp}");
        }
        Some(format!(
            "file://{}{}",
            encode_uri_path(&newp, encode_colon),
            encoded_rest
        ))
    }

    /// Map a string that is either a path or a `file://` URI.
    pub fn map_path_or_uri(&self, s: &str) -> Option<String> {
        if s.starts_with("file://") {
            self.map_uri(s)
        } else {
            self.map_path(s)
        }
    }

    /// All textual forms of the old path to look for in free text, each with
    /// its replacement. Longest first so URI forms win over raw forms.
    pub fn text_forms(&self) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = Vec::new();
        let mut push = |a: String, b: String| {
            if !v.iter().any(|(x, _)| *x == a) {
                v.push((a, b));
            }
        };
        for old in self.olds() {
            for colon in [true, false] {
                let ou = to_file_uri(self.os, old);
                let nu = to_file_uri(self.os, &self.new);
                if colon {
                    push(ou, nu);
                } else if self.win() {
                    push(ou.replace("%3A", ":"), nu.replace("%3A", ":"));
                }
            }
            push(old.clone(), self.new.clone());
            if self.win() {
                push(old.replace('\\', "/"), self.new.replace('\\', "/"));
                push(old.replace('\\', r"\\"), self.new.replace('\\', r"\\"));
            }
        }
        v.sort_by_key(|(a, _)| std::cmp::Reverse(a.len()));
        v
    }

    /// Full-mode replacement: replace every boundary-delimited occurrence of
    /// any form of the old path. Returns the new text and the hit count.
    /// Separator styles are matched exactly here (each style is its own form)
    /// so the replacement keeps the style found in the text.
    pub fn replace_in_text(&self, s: &str) -> (String, usize) {
        let forms = self.text_forms();
        // quick reject
        let first_chars: Vec<char> = forms.iter().filter_map(|(f, _)| f.chars().next()).collect();
        let mut out = String::with_capacity(s.len());
        let mut hits = 0;
        let mut i = 0;
        let mut prev: Option<char> = None;
        while i < s.len() {
            let c = s[i..].chars().next().unwrap();
            let candidate = first_chars
                .iter()
                .any(|f| chars_eq(c, *f, self.case_insensitive, false));
            let prev_ok = match prev {
                None => true,
                Some(p) => !is_name_char(p) && !is_sep(self.os, p),
            };
            if candidate && prev_ok {
                let mut done = false;
                for (form, repl) in &forms {
                    if let Some(end) = match_at(s, i, form, self.case_insensitive, false) {
                        let mut nx = s[end..].chars();
                        let boundary = match nx.next() {
                            None => true,
                            // sentence punctuation: "lives in /x/app." / "/x/app..."
                            Some('.') => match nx.next() {
                                None => true,
                                Some(n2) => n2 == '.' || n2.is_whitespace() || !is_name_char(n2),
                            },
                            Some(n) => is_sep(self.os, n) || !is_name_char(n),
                        };
                        if boundary {
                            out.push_str(repl);
                            hits += 1;
                            prev = s[..end].chars().next_back();
                            i = end;
                            done = true;
                            break;
                        }
                    }
                }
                if done {
                    continue;
                }
            }
            out.push(c);
            prev = Some(c);
            i += c.len_utf8();
        }
        (out, hits)
    }
}

/// Claude Code project directory name for an absolute path
/// (`sanitizePath`: every char outside `[a-zA-Z0-9]` → `-`, per UTF-16 code
/// unit; names longer than 200 get a hash suffix).
pub fn claude_encode(path: &str) -> String {
    let mut s = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else {
            for _ in 0..c.len_utf16() {
                s.push('-');
            }
        }
    }
    if s.len() <= CLAUDE_MAX_SANITIZED {
        s
    } else {
        format!(
            "{}-{}",
            &s[..CLAUDE_MAX_SANITIZED],
            claude_simple_hash(path)
        )
    }
}

pub const CLAUDE_MAX_SANITIZED: usize = 200;

/// djb2 over UTF-16 code units, `Math.abs(h).toString(36)`. Claude Code's
/// shipped binary uses `Bun.hash` instead; its lookup falls back to a prefix
/// match on the first 200 chars, so the suffix need not be identical.
pub fn claude_simple_hash(s: &str) -> String {
    let mut h: i32 = 5381;
    for u in s.encode_utf16() {
        h = (h << 5).wrapping_add(h).wrapping_add(u as i32);
    }
    let mut n = (h as i64).unsigned_abs();
    if n == 0 {
        return "0".into();
    }
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    while n > 0 {
        out.push(digits[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap()
}

/// Does a Claude project dir `name` belong to path `p`?
pub fn claude_dir_matches(name: &str, p: &str) -> bool {
    let enc = claude_encode(p);
    if enc == name {
        return true;
    }
    if enc.len() > CLAUDE_MAX_SANITIZED {
        let prefix = &enc[..CLAUDE_MAX_SANITIZED + 1]; // includes the '-'
        return name.starts_with(prefix);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mac(old: &str, new: &str) -> PathMapping {
        PathMapping::new(Os::Mac, old, new, false)
    }
    fn win(old: &str, new: &str) -> PathMapping {
        PathMapping::new(Os::Windows, old, new, true)
    }

    #[test]
    fn prefix_requires_boundary() {
        let m = mac("/code/app", "/code/web");
        assert_eq!(m.map_path("/code/app").as_deref(), Some("/code/web"));
        assert_eq!(
            m.map_path("/code/app/src/x.rs").as_deref(),
            Some("/code/web/src/x.rs")
        );
        assert_eq!(m.map_path("/code/app2"), None);
        assert_eq!(m.map_path("/code/ap"), None);
        assert_eq!(m.map_path("/other/code/app"), None);
    }

    #[test]
    fn mac_case_sensitivity_follows_probe() {
        assert_eq!(mac("/code/App", "/x").map_path("/code/app"), None);
        let ci = PathMapping::new(Os::Mac, "/code/App", "/x", true);
        assert_eq!(ci.map_path("/code/app/a").as_deref(), Some("/x/a"));
    }

    #[test]
    fn normalize_trailing_and_windows_forms() {
        assert_eq!(normalize(Os::Mac, "/a/b/"), "/a/b");
        assert_eq!(normalize(Os::Mac, "/"), "/");
        assert_eq!(normalize(Os::Windows, r"C:\a\b\"), r"C:\a\b");
        assert_eq!(normalize(Os::Windows, r"C:\"), r"C:\");
        assert_eq!(normalize(Os::Windows, r"\\?\C:\a"), r"C:\a");
        assert_eq!(normalize(Os::Windows, "C:/a/b"), r"C:\a\b");
        assert_eq!(
            normalize(Os::Windows, r"\\?\UNC\srv\share\x"),
            r"\\srv\share\x"
        );
    }

    #[test]
    fn windows_matching_variants() {
        let m = win(r"C:\Users\x\proj", r"D:\work\proj2");
        assert_eq!(
            m.map_path(r"C:\Users\x\proj").as_deref(),
            Some(r"D:\work\proj2")
        );
        assert_eq!(
            m.map_path(r"c:\users\X\PROJ\src").as_deref(),
            Some(r"D:\work\proj2\src")
        );
        assert_eq!(
            m.map_path("C:/Users/x/proj/src").as_deref(),
            Some("D:/work/proj2/src")
        );
        assert_eq!(
            m.map_path(r"\\?\C:\Users\x\proj\a").as_deref(),
            Some(r"\\?\D:\work\proj2\a")
        );
        assert_eq!(m.map_path(r"C:\Users\x\project"), None);
    }

    #[test]
    fn uri_forms() {
        assert_eq!(
            to_file_uri(Os::Mac, "/Users/x/My Dir"),
            "file:///Users/x/My%20Dir"
        );
        assert_eq!(
            to_file_uri(Os::Windows, r"C:\Users\x"),
            "file:///c%3A/Users/x"
        );
        assert_eq!(
            to_file_uri(Os::Windows, r"\\Srv\share\a"),
            "file://srv/share/a"
        );
        assert_eq!(
            from_file_uri(Os::Windows, "file:///c%3A/Users/x").as_deref(),
            Some(r"c:\Users\x")
        );
        assert_eq!(
            from_file_uri(Os::Mac, "file:///a/b%20c").as_deref(),
            Some("/a/b c")
        );
        assert_eq!(from_file_uri(Os::Mac, "vscode-remote://ssh/a"), None);
        assert_eq!(to_file_uri(Os::Mac, "/a/ü"), "file:///a/%C3%BC");
        assert_eq!(
            from_file_uri(Os::Mac, "file:///a/%C3%BC").as_deref(),
            Some("/a/ü")
        );
    }

    #[test]
    fn map_uri_keeps_style_and_rest() {
        let m = mac("/code/my app", "/code/new place");
        assert_eq!(
            m.map_uri("file:///code/my%20app/src/a%20b.rs").as_deref(),
            Some("file:///code/new%20place/src/a%20b.rs")
        );
        assert_eq!(m.map_uri("file:///code/my%20app2"), None);
        let w = win(r"C:\Users\x\proj", r"D:\p");
        assert_eq!(
            w.map_uri("file:///c%3A/Users/x/proj/a.ts").as_deref(),
            Some("file:///d%3A/p/a.ts")
        );
        assert_eq!(
            w.map_uri("file:///C:/Users/x/proj").as_deref(),
            Some("file:///D:/p")
        );
    }

    #[test]
    fn text_replacement_boundaries() {
        let m = mac("/code/app", "/code/web");
        let (t, n) = m.replace_in_text("cd /code/app && ls /code/app2; cat /code/app/x");
        assert_eq!(t, "cd /code/web && ls /code/app2; cat /code/web/x");
        assert_eq!(n, 2);
        let (t, n) = m.replace_in_text("<cwd>/code/app</cwd> \"/code/app\"");
        assert_eq!(t, "<cwd>/code/web</cwd> \"/code/web\"");
        assert_eq!(n, 2);
        let (t, n) = m.replace_in_text("lives in /code/app. Also /code/app.old");
        assert_eq!(t, "lives in /code/web. Also /code/app.old");
        assert_eq!(n, 1);
        // not inside a longer path
        let (t, n) = m.replace_in_text("/x/code/app and a/code/app");
        assert_eq!(n, 0, "{t}");
        // uri form inside text
        let (t, n) = m.replace_in_text("open file:///code/app/a.rs now");
        assert_eq!(t, "open file:///code/web/a.rs now");
        assert_eq!(n, 1);
    }

    #[test]
    fn text_replacement_windows_escaped() {
        let m = win(r"C:\Users\x\proj", r"C:\Users\x\new");
        let (t, n) = m.replace_in_text(r#"{"p":"C:\\Users\\x\\proj\\a"} and C:/Users/x/proj"#);
        assert_eq!(t, r#"{"p":"C:\\Users\\x\\new\\a"} and C:/Users/x/new"#);
        assert_eq!(n, 2);
        let (t, n) = m.replace_in_text("file:///c%3A/Users/x/proj/z");
        assert_eq!(t, "file:///c%3A/Users/x/new/z");
        assert_eq!(n, 1);
    }

    #[test]
    fn aliases_match() {
        let m = mac("/var/folders/t/app", "/var/folders/t/web")
            .with_alias("/private/var/folders/t/app");
        assert_eq!(
            m.map_path("/private/var/folders/t/app/x").as_deref(),
            Some("/var/folders/t/web/x")
        );
    }

    #[test]
    fn claude_encoding() {
        assert_eq!(
            claude_encode("/Users/n/code/papers/paper_phase_2"),
            "-Users-n-code-papers-paper-phase-2"
        );
        assert_eq!(claude_encode(r"C:\Users\x\proj"), "C--Users-x-proj");
        assert_eq!(claude_encode("/a/ü"), "-a--");
        assert_eq!(claude_encode("/a/😀"), "-a---");
        let long = format!("/{}", "a".repeat(250));
        let e = claude_encode(&long);
        assert!(e.starts_with(&format!("-{}", "a".repeat(199))));
        assert_eq!(&e[200..201], "-");
        assert!(claude_dir_matches(&format!("{}-zzz", &e[..200]), &long));
        assert!(claude_dir_matches("-Users-n-a", "/Users/n/a"));
        assert!(!claude_dir_matches("-Users-n-ab", "/Users/n/a"));
    }
}
