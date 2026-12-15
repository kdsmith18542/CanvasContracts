//! Single-file artifact bundles (`*.canvasbundle.tar.zst`).
//!
//! `artifact pack` turns a built bundle directory into one deterministic
//! zstd-compressed tar file: entries sorted by path, mtime/uid/gid zeroed,
//! mode 0644, no directory or link entries. Packing the same directory twice
//! gives the same bytes, so the archive's SHA-256 is a stable content hash
//! for ChronoNode (which addresses artifacts by `sha256:<hex>`).
//!
//! Unpacking treats the archive as untrusted input. Only regular files with
//! relative POSIX paths (no `..`, `.`, empty or absolute components) are
//! accepted; links, devices and duplicate paths are refused; and the entry
//! count and total unpacked size are capped so a small download cannot expand
//! into gigabytes.

use crate::artifact::hash::hash_bytes_prefixed;
use crate::error::{CanvasError, CanvasResult};
use std::io::Read;
use std::path::{Path, PathBuf};

/// File-name suffix of packed bundles.
pub const BUNDLE_EXTENSION: &str = ".canvasbundle.tar.zst";
/// Most entries an unpacked bundle may hold.
pub const MAX_BUNDLE_ENTRIES: usize = 1024;
/// Most bytes all unpacked files may hold together (256 MiB).
pub const MAX_BUNDLE_UNPACKED_BYTES: u64 = 256 * 1024 * 1024;
/// zstd level used for packing; fixed so packing is reproducible.
const ZSTD_LEVEL: i32 = 19;
const MANIFEST_FILE: &str = "canvas.contract.json";

/// True when `path` names a packed bundle (`*.tar.zst`).
pub fn is_bundle_archive(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".tar.zst"))
}

fn validate_entry_path(path: &str) -> CanvasResult<()> {
    if path.is_empty() || path.starts_with('/') || path.contains('\\') || path.contains(':') {
        return Err(CanvasError::Validation(format!(
            "Bundle entry `{path}` must be a relative POSIX path"
        )));
    }
    if path
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(CanvasError::Validation(format!(
            "Bundle entry `{path}` must not contain empty, `.` or `..` components"
        )));
    }
    Ok(())
}

fn collect_files(base: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) -> CanvasResult<()> {
    for entry in std::fs::read_dir(dir).map_err(CanvasError::Io)? {
        let entry = entry.map_err(CanvasError::Io)?;
        let path = entry.path();
        // symlink_metadata: never follow links out of the bundle directory.
        let file_type = std::fs::symlink_metadata(&path)
            .map_err(CanvasError::Io)?
            .file_type();
        if file_type.is_symlink() {
            return Err(CanvasError::Validation(format!(
                "Bundle directory contains a symlink `{}`; bundles hold regular files only",
                path.display()
            )));
        }
        if file_type.is_dir() {
            collect_files(base, &path, files)?;
        } else if file_type.is_file() {
            let relative = path.strip_prefix(base).map_err(|_| {
                CanvasError::Validation(format!("`{}` is outside the bundle", path.display()))
            })?;
            let mut parts = Vec::new();
            for part in relative.components() {
                parts.push(part.as_os_str().to_str().ok_or_else(|| {
                    CanvasError::Validation(format!(
                        "Bundle file `{}` has a non-UTF-8 path",
                        path.display()
                    ))
                })?);
            }
            let name = parts.join("/");
            validate_entry_path(&name)?;
            files.push((name, path));
        } else {
            return Err(CanvasError::Validation(format!(
                "Bundle directory contains `{}`, which is not a regular file",
                path.display()
            )));
        }
    }
    Ok(())
}

/// Packs the bundle directory `bundle_dir` (which must hold
/// `canvas.contract.json`) into the deterministic archive `out` and returns
/// its `sha256:<hex>` content hash.
pub fn pack_artifact_bundle(bundle_dir: &Path, out: &Path) -> CanvasResult<String> {
    if !bundle_dir.join(MANIFEST_FILE).is_file() {
        return Err(CanvasError::Validation(format!(
            "`{}` is not an artifact bundle directory: {MANIFEST_FILE} is missing",
            bundle_dir.display()
        )));
    }
    let bundle_abs = std::fs::canonicalize(bundle_dir).map_err(CanvasError::Io)?;
    let out_parent = out
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let out_parent_abs = std::fs::canonicalize(out_parent).map_err(CanvasError::Io)?;
    if out_parent_abs.starts_with(&bundle_abs) {
        return Err(CanvasError::Validation(
            "The packed bundle must be written outside the bundle directory".to_string(),
        ));
    }

    let mut files = Vec::new();
    collect_files(&bundle_abs, &bundle_abs, &mut files)?;
    files.sort_by(|left, right| left.0.cmp(&right.0));
    if files.len() > MAX_BUNDLE_ENTRIES {
        return Err(CanvasError::Validation(format!(
            "Bundle has {} files; at most {MAX_BUNDLE_ENTRIES} are allowed",
            files.len()
        )));
    }

    let mut encoder =
        zstd::stream::Encoder::new(Vec::new(), ZSTD_LEVEL).map_err(CanvasError::Io)?;
    encoder.include_checksum(true).map_err(CanvasError::Io)?;
    let mut builder = tar::Builder::new(encoder);
    builder.mode(tar::HeaderMode::Deterministic);
    for (name, path) in &files {
        let data = std::fs::read(path).map_err(CanvasError::Io)?;
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        // append_data writes GNU long-name records for paths over 100 bytes.
        builder
            .append_data(&mut header, name, data.as_slice())
            .map_err(CanvasError::Io)?;
    }
    let encoder = builder.into_inner().map_err(CanvasError::Io)?;
    let bytes = encoder.finish().map_err(CanvasError::Io)?;
    std::fs::write(out, &bytes).map_err(CanvasError::Io)?;
    Ok(hash_bytes_prefixed(&bytes))
}

/// Unpacks archive bytes into the empty directory `dest`, refusing anything
/// but regular files at safe relative paths and enforcing the size caps.
pub fn unpack_artifact_bundle_bytes(archive: &[u8], dest: &Path) -> CanvasResult<()> {
    let decoder = zstd::stream::Decoder::new(archive).map_err(CanvasError::Io)?;
    let mut tar = tar::Archive::new(decoder);
    let mut entries_seen = 0usize;
    let mut total_bytes = 0u64;
    for entry in tar.entries().map_err(CanvasError::Io)? {
        let mut entry = entry.map_err(CanvasError::Io)?;
        entries_seen += 1;
        if entries_seen > MAX_BUNDLE_ENTRIES {
            return Err(CanvasError::Validation(format!(
                "Bundle has more than {MAX_BUNDLE_ENTRIES} entries"
            )));
        }
        let name = {
            let raw = entry.path_bytes();
            std::str::from_utf8(&raw)
                .map_err(|_| CanvasError::Validation("Bundle entry has a non-UTF-8 path".into()))?
                .to_string()
        };
        validate_entry_path(&name)?;
        if entry.header().entry_type() != tar::EntryType::Regular {
            return Err(CanvasError::Validation(format!(
                "Bundle entry `{name}` is not a regular file ({:?})",
                entry.header().entry_type()
            )));
        }
        let declared = entry.header().size().map_err(CanvasError::Io)?;
        total_bytes = total_bytes.saturating_add(declared);
        if total_bytes > MAX_BUNDLE_UNPACKED_BYTES {
            return Err(CanvasError::Validation(format!(
                "Bundle unpacks to more than {MAX_BUNDLE_UNPACKED_BYTES} bytes"
            )));
        }
        let mut data = Vec::with_capacity(declared as usize);
        (&mut entry)
            .take(declared)
            .read_to_end(&mut data)
            .map_err(CanvasError::Io)?;
        if data.len() as u64 != declared {
            return Err(CanvasError::Validation(format!(
                "Bundle entry `{name}` is truncated"
            )));
        }
        let target = dest.join(&name);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(CanvasError::Io)?;
        }
        // create_new: a repeated path is refused instead of overwriting.
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|error| {
                CanvasError::Validation(format!("Bundle entry `{name}` cannot be written: {error}"))
            })?;
        std::io::Write::write_all(&mut file, &data).map_err(CanvasError::Io)?;
    }
    if !dest.join(MANIFEST_FILE).is_file() {
        return Err(CanvasError::Validation(format!(
            "Bundle archive has no {MANIFEST_FILE}"
        )));
    }
    Ok(())
}

/// Reads and unpacks the archive at `bundle` into `dest`.
pub fn unpack_artifact_bundle(bundle: &Path, dest: &Path) -> CanvasResult<()> {
    let bytes = std::fs::read(bundle).map_err(CanvasError::Io)?;
    unpack_artifact_bundle_bytes(&bytes, dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(MANIFEST_FILE), b"{}").unwrap();
        std::fs::create_dir(dir.path().join("wit")).unwrap();
        std::fs::write(dir.path().join("wit/world.wit"), b"package a:b;").unwrap();
        std::fs::write(dir.path().join("contract.wasm"), b"\0asm").unwrap();
        dir
    }

    /// Builds a raw tar.zst with one entry of the given type/path, bypassing
    /// the packer's own checks, to model a hostile download.
    fn hostile_archive(name: &[u8], entry_type: tar::EntryType, data: &[u8]) -> Vec<u8> {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(entry_type);
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        let raw = header.as_old_mut();
        raw.name[..name.len()].copy_from_slice(name);
        header.set_cksum();
        let mut builder = tar::Builder::new(Vec::new());
        builder.append(&header, data).unwrap();
        let tar_bytes = builder.into_inner().unwrap();
        zstd::stream::encode_all(tar_bytes.as_slice(), 3).unwrap()
    }

    #[test]
    fn pack_is_deterministic_and_roundtrips() {
        let dir = bundle_dir();
        let out = tempfile::tempdir().unwrap();
        let first = out.path().join("a.canvasbundle.tar.zst");
        let second = out.path().join("b.canvasbundle.tar.zst");
        let hash_a = pack_artifact_bundle(dir.path(), &first).unwrap();
        let hash_b = pack_artifact_bundle(dir.path(), &second).unwrap();
        assert_eq!(hash_a, hash_b);
        assert_eq!(
            std::fs::read(&first).unwrap(),
            std::fs::read(&second).unwrap()
        );

        let dest = tempfile::tempdir().unwrap();
        unpack_artifact_bundle(&first, dest.path()).unwrap();
        assert_eq!(
            std::fs::read(dest.path().join("wit/world.wit")).unwrap(),
            b"package a:b;"
        );
    }

    #[test]
    fn pack_refuses_output_inside_bundle_and_symlinks() {
        let dir = bundle_dir();
        let error = pack_artifact_bundle(dir.path(), &dir.path().join("x.tar.zst")).unwrap_err();
        assert!(error.to_string().contains("outside"), "{error}");

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/passwd", dir.path().join("leak")).unwrap();
            let out = tempfile::tempdir().unwrap();
            let error =
                pack_artifact_bundle(dir.path(), &out.path().join("x.tar.zst")).unwrap_err();
            assert!(error.to_string().contains("symlink"), "{error}");
        }
    }

    #[test]
    fn unpack_refuses_traversal_links_and_missing_manifest() {
        for (name, entry_type, expected) in [
            (&b"../escape"[..], tar::EntryType::Regular, "components"),
            (&b"/abs"[..], tar::EntryType::Regular, "relative"),
            (&b"link"[..], tar::EntryType::Symlink, "not a regular file"),
            (&b"hard"[..], tar::EntryType::Link, "not a regular file"),
            (
                &b"plain.txt"[..],
                tar::EntryType::Regular,
                "no canvas.contract.json",
            ),
        ] {
            let dest = tempfile::tempdir().unwrap();
            let error =
                unpack_artifact_bundle_bytes(&hostile_archive(name, entry_type, b"x"), dest.path())
                    .unwrap_err();
            assert!(
                error.to_string().contains(expected),
                "{}: {error}",
                String::from_utf8_lossy(name)
            );
        }
    }

    #[test]
    fn unpack_refuses_oversized_declared_entry() {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(MAX_BUNDLE_UNPACKED_BYTES + 1);
        header.set_path("big").unwrap();
        header.set_cksum();
        let mut tar_bytes = header.as_bytes().to_vec();
        tar_bytes.extend(std::iter::repeat_n(0u8, 1024));
        let archive = zstd::stream::encode_all(tar_bytes.as_slice(), 3).unwrap();
        let dest = tempfile::tempdir().unwrap();
        let error = unpack_artifact_bundle_bytes(&archive, dest.path()).unwrap_err();
        assert!(error.to_string().contains("more than"), "{error}");
    }
}
