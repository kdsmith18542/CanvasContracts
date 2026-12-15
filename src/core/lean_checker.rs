//! Rust client for the per-build Lean CoreIR checker.
//!
//! The Lean executable (`lean/Main.lean`, built as `core_cli` by
//! `cd lean && lake build`) exposes `core_cli check <core.cbor>`: it decodes
//! canonical CoreIR CBOR with `CanvasCore.Cbor` and runs the static core
//! checks in `CanvasCore.Checker`, printing a JSON report:
//! `{"ok": bool, "violations": [{code, handler, detail}], "error": string|null}`.
//!
//! [`run_lean_checker`] writes the canonical bytes to a temporary file, runs
//! the checker and parses the report. Exit code `0` means accepted, `1` means
//! refused (violations or CBOR decode error).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckerViolation {
    pub code: String,
    #[serde(default)]
    pub handler: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckerReport {
    pub ok: bool,
    #[serde(default)]
    pub violations: Vec<CheckerViolation>,
    #[serde(default)]
    pub error: Option<String>,
}

impl CheckerReport {
    /// True when the checker decoded the core form and found no violations.
    pub fn accepted(&self) -> bool {
        self.ok && self.error.is_none() && self.violations.is_empty()
    }

    /// True when a violation with `code` is present (optionally filtered by handler).
    pub fn has_violation(&self, code: &str, handler: Option<&str>) -> bool {
        self.violations.iter().any(|violation| {
            violation.code == code
                && handler.is_none_or(|name| violation.handler.as_deref() == Some(name))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckerRun {
    pub exit_code: Option<i32>,
    pub report: CheckerReport,
}

#[derive(Debug)]
pub enum LeanCheckerError {
    Io(std::io::Error),
    InvalidReport(String),
}

impl std::fmt::Display for LeanCheckerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LeanCheckerError::Io(error) => write!(f, "I/O error: {}", error),
            LeanCheckerError::InvalidReport(message) => {
                write!(f, "invalid checker report: {}", message)
            }
        }
    }
}

impl std::error::Error for LeanCheckerError {}

impl From<std::io::Error> for LeanCheckerError {
    fn from(error: std::io::Error) -> Self {
        LeanCheckerError::Io(error)
    }
}

/// Finds the Lean CoreIR checker executable without running it.
///
/// Search order: `CANVAS_LEAN_CORE_CLI` when it points to a file, then a
/// `core_cli(.exe)` shipped next to the `canvas-contracts` executable (release
/// bundles place the checker there), then `lean/.lake/build/bin/core_cli(.exe)`
/// under the crate manifest directory (development builds after
/// `cd lean && lake build`).
///
/// The current working directory is deliberately never searched: a project
/// checked out from elsewhere could ship its own `lean/.lake/build/bin/core_cli`
/// that accepts anything, and it would run with the user's privileges.
pub fn locate_core_cli() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("CANVAS_LEAN_CORE_CLI") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let exe_name = if cfg!(windows) {
        "core_cli.exe"
    } else {
        "core_cli"
    };
    if let Ok(current_exe) = std::env::current_exe() {
        if let Some(dir) = current_exe.parent() {
            let adjacent = dir.join(exe_name);
            if adjacent.is_file() {
                return Some(adjacent);
            }
        }
    }
    if let Some(root) = option_env!("CARGO_MANIFEST_DIR") {
        let built = Path::new(root).join("lean/.lake/build/bin").join(exe_name);
        if built.is_file() {
            return Some(built);
        }
    }
    None
}

fn temp_cbor_path() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "canvas-core-check-{}-{}.cbor",
        std::process::id(),
        nanos
    ))
}

/// Runs `core_cli check` on canonical CoreIR CBOR bytes and parses its report.
///
/// The exit code must be `0` (accepted) or `1` (refused); anything else is
/// reported as [`LeanCheckerError::InvalidReport`] with stderr included.
pub fn run_lean_checker(cli: &Path, cbor: &[u8]) -> Result<CheckerRun, LeanCheckerError> {
    let path = temp_cbor_path();
    std::fs::write(&path, cbor)?;
    let output = Command::new(cli).arg("check").arg(&path).output();
    let _ = std::fs::remove_file(&path);
    let output = output?;
    let exit_code = output.status.code();
    if !matches!(exit_code, Some(0) | Some(1)) {
        return Err(LeanCheckerError::InvalidReport(format!(
            "core_cli exited with {:?}: {}",
            exit_code,
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let report: CheckerReport = serde_json::from_slice(&output.stdout).map_err(|error| {
        LeanCheckerError::InvalidReport(format!(
            "{}: stdout={:?} stderr={:?}",
            error,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ))
    })?;
    Ok(CheckerRun { exit_code, report })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_helpers_check_codes_and_handlers() {
        let report = CheckerReport {
            ok: false,
            violations: vec![CheckerViolation {
                code: "linear_dropped".to_string(),
                handler: Some("transfer".to_string()),
                detail: "1".to_string(),
            }],
            error: None,
        };
        assert!(!report.accepted());
        assert!(report.has_violation("linear_dropped", Some("transfer")));
        assert!(report.has_violation("linear_dropped", None));
        assert!(!report.has_violation("linear_dropped", Some("mint")));
        assert!(!report.has_violation("overflow", None));
    }
}
