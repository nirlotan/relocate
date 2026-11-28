//! Plan types: what an adapter wants changed, serialisable for preview,
//! journaling and the UI.

use crate::paths::PathMapping;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Move the folder and fix the stores.
    #[default]
    Move,
    /// The folder was already moved by hand: only fix the stores.
    RepairOnly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    /// Also replace paths inside transcripts / free text (Full rewrite).
    pub deep_rewrite: bool,
    pub mode: Mode,
    /// Adapter ids to include; `None` = all.
    pub include: Option<BTreeSet<String>>,
    /// Proceed even if tools whose block is overridable are running.
    #[serde(default)]
    pub ignore_running: bool,
    /// Force the cross-volume copy strategy (tests).
    #[serde(default)]
    pub force_copy: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            deep_rewrite: true,
            mode: Mode::Move,
            include: None,
            ignore_running: false,
            force_copy: false,
        }
    }
}

impl Options {
    pub fn includes(&self, id: &str) -> bool {
        self.include.as_ref().is_none_or(|s| s.contains(id))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileFormat {
    Json,
    Jsonl,
    Yaml,
    Toml,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RewriteMode {
    Structured,
    Full,
}

/// Which parts of a structured document carry paths. Keys are matched by
/// name anywhere in the tree.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeySpec {
    /// Keys whose string value (or array of strings) is a path or `file://` URI.
    #[serde(default)]
    pub value_keys: Vec<String>,
    /// Keys whose object value is a map keyed by path / URI (re-keyed).
    #[serde(default)]
    pub keyed_maps: Vec<String>,
    /// Lowercase re-keyed map keys (Codex on Windows lowercases trust keys).
    #[serde(default)]
    pub lowercase_new_keys: bool,
}

impl KeySpec {
    pub fn values(keys: &[&str]) -> KeySpec {
        KeySpec {
            value_keys: keys.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }
    pub fn with_maps(mut self, keys: &[&str]) -> KeySpec {
        self.keyed_maps = keys.iter().map(|s| s.to_string()).collect();
        self
    }
}

/// How a SQLite column value is transformed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ValueTransform {
    /// The whole value is a path or `file://` URI.
    Path,
    /// Value is JSON text; rewrite per key spec (structured) or all strings (full).
    Json { mode: RewriteMode, keys: KeySpec },
    /// Free text; boundary-delimited replacement of every form.
    Text,
    /// Merge VS Code `chat.ChatSessionStore.index` entries from another DB's
    /// value of the same key into this value (destination already existed).
    MergeChatIndexFrom { source_db: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlEdit {
    pub table: String,
    pub column: String,
    pub transform: ValueTransform,
    /// Restrict to rows whose `filter_column` is one of `filter_values`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_column: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filter_values: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ChangeKind {
    /// Rename a file or dir in a tool's store.
    RenamePath { from: PathBuf, to: PathBuf },
    RewriteFile {
        path: PathBuf,
        format: FileFormat,
        mode: RewriteMode,
        keys: KeySpec,
        hits: usize,
    },
    SqliteUpdate {
        db: PathBuf,
        statements: Vec<SqlEdit>,
        hits: usize,
        /// After commit, overwrite this stale copy (e.g. `state.vscdb.backup`)
        /// with a copy of the updated DB.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refresh_copy: Option<PathBuf>,
    },
    /// Move the contents of `from` into the existing `to`. With `only`, just
    /// those sub-entries are merged and the rest of `from` stays in place.
    MergeDir {
        from: PathBuf,
        to: PathBuf,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        only: Vec<String>,
    },
    /// Placeholder resolved after the folder move (VS Code workspace id).
    LateBound { adapter: String, token: String },
}

impl ChangeKind {
    /// Execution phase: rewrites first (in place), then renames/merges.
    pub fn phase(&self) -> u8 {
        match self {
            ChangeKind::RewriteFile { .. } | ChangeKind::SqliteUpdate { .. } => 0,
            ChangeKind::MergeDir { .. } => 1,
            ChangeKind::RenamePath { .. } => 2,
            ChangeKind::LateBound { .. } => 3,
        }
    }

    pub fn hits(&self) -> usize {
        match self {
            ChangeKind::RewriteFile { hits, .. } | ChangeKind::SqliteUpdate { hits, .. } => *hits,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub adapter: String,
    pub kind: ChangeKind,
    /// Human readable one-liner ("Rename project dir A → B").
    pub summary: String,
    /// Computed after the folder move; preview shows "computed after move".
    #[serde(default)]
    pub late_bound: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Warning {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    pub message: String,
}

impl Warning {
    pub fn new(adapter: &str, message: impl Into<String>) -> Warning {
        Warning {
            adapter: Some(adapter.to_string()),
            message: message.into(),
        }
    }
    pub fn general(message: impl Into<String>) -> Warning {
        Warning {
            adapter: None,
            message: message.into(),
        }
    }
}

/// A preflight error that prevents execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Blocker {
    pub message: String,
    /// `true` if `Options::ignore_running` may override it.
    #[serde(default)]
    pub overridable: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Detection {
    pub installed: bool,
    pub data_dir: Option<PathBuf>,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Result of one adapter's scan.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterPlan {
    pub sessions_found: usize,
    pub changes: Vec<Change>,
    pub warnings: Vec<Warning>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterReport {
    pub id: String,
    pub display_name: String,
    pub detection: Detection,
    pub included: bool,
    pub sessions_found: usize,
    pub change_count: usize,
    pub hits: usize,
    pub warnings: Vec<Warning>,
    /// Scan failed for this adapter (its error); nothing will be changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub id: String,
    pub created_at: String,
    pub mapping: PathMapping,
    pub options: Options,
    pub adapters: Vec<AdapterReport>,
    pub changes: Vec<Change>,
    pub warnings: Vec<Warning>,
    pub blockers: Vec<Blocker>,
}

impl Plan {
    pub fn is_blocked(&self) -> bool {
        self.blockers
            .iter()
            .any(|b| !(b.overridable && self.options.ignore_running))
    }

    /// Stable fingerprint of the changes, used to detect that the stores
    /// changed between preview and execution.
    pub fn fingerprint(&self) -> String {
        let v: Vec<(String, String)> = self
            .changes
            .iter()
            .map(|c| {
                (
                    c.adapter.clone(),
                    serde_json::to_string(&c.kind).unwrap_or_default(),
                )
            })
            .collect();
        let s = serde_json::to_string(&v).unwrap_or_default();
        crate::journal::sha256_hex(s.as_bytes())
    }
}
