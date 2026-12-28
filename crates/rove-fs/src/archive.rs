//! Safe pure-Rust `.tar.gz` packing, extraction, and SHA-256 verification for folder transfers.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};
use tar::{Archive, Builder, EntryType};
use tokio_util::sync::CancellationToken;

use crate::{Conflict, FsError, validate_name};

/// Encodes digest bytes as lowercase hex.
pub fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Extracts a 64-character lowercase hex SHA-256 digest following `marker` (e.g. `"ROVE_SHA256:"`).
pub fn parse_sha256_marker(text: &str, marker: &str) -> Option<String> {
    for line in text.lines().rev() {
        let Some(rest) = line.trim().strip_prefix(marker) else {
            continue;
        };
        let token = rest.split_whitespace().next().unwrap_or_default();
        if token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(token.to_ascii_lowercase());
        }
    }
    None
}

/// Computes the SHA-256 digest of a local file, checking `cancel` between chunks.
pub fn sha256_file(path: &Path, cancel: &CancellationToken) -> Result<String, FsError> {
    let mut file = File::open(path).map_err(|e| FsError::from_io(&e, &path.to_string_lossy()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Err(FsError::Cancelled);
        }
        let n = file
            .read(&mut buf)
            .map_err(|e| FsError::from_io(&e, &path.to_string_lossy()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

struct HashingWriter<W> {
    inner: W,
    hasher: Sha256,
    written: u64,
}

impl<W: Write> HashingWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            written: 0,
        }
    }

    fn finish(mut self) -> io::Result<(u64, String)> {
        self.inner.flush()?;
        Ok((self.written, hex_encode(&self.hasher.finalize())))
    }
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Packs local directory `src_dir` into a `.tar.gz` archive at `out_archive` with top-level entry
/// name `root_name`. Returns `(file_count, archive_bytes, sha256_hex)`.
pub fn pack_dir_to_tar_gz(
    src_dir: &Path,
    root_name: &str,
    out_archive: &Path,
    cancel: &CancellationToken,
) -> Result<(u64, u64, String), FsError> {
    validate_name(root_name)?;
    let out_file = File::create(out_archive)
        .map_err(|e| FsError::from_io(&e, &out_archive.to_string_lossy()))?;
    let hashing = HashingWriter::new(out_file);
    let encoder = GzEncoder::new(hashing, Compression::fast());
    let mut builder = Builder::new(encoder);
    builder.follow_symlinks(false);

    let mut files_packed = 0u64;
    let mut stack = vec![(src_dir.to_path_buf(), PathBuf::from(root_name))];
    let mut root_header = tar::Header::new_gnu();
    root_header.set_entry_type(EntryType::Directory);
    root_header.set_size(0);
    root_header.set_mode(0o755);
    root_header.set_cksum();
    builder
        .append_data(&mut root_header, Path::new(root_name), io::empty())
        .map_err(|e| FsError::from_io(&e, root_name))?;

    while let Some((disk_dir, rel_dir)) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(FsError::Cancelled);
        }
        let entries = fs::read_dir(&disk_dir)
            .map_err(|e| FsError::from_io(&e, &disk_dir.to_string_lossy()))?;
        for entry in entries {
            if cancel.is_cancelled() {
                return Err(FsError::Cancelled);
            }
            let entry = entry.map_err(|e| FsError::from_io(&e, &disk_dir.to_string_lossy()))?;
            let os_name = entry.file_name();
            let Some(name) = os_name.to_str() else {
                continue;
            };
            validate_name(name)?;
            let disk_child = entry.path();
            let rel_child = rel_dir.join(name);
            let meta = fs::symlink_metadata(&disk_child)
                .map_err(|e| FsError::from_io(&e, &disk_child.to_string_lossy()))?;
            if meta.file_type().is_symlink() {
                // Follow symlinks to regular files only; skip symlinked directories to avoid loops.
                let Ok(target_meta) = fs::metadata(&disk_child) else {
                    continue;
                };
                if !target_meta.is_file() {
                    continue;
                }
                let mut f = File::open(&disk_child)
                    .map_err(|e| FsError::from_io(&e, &disk_child.to_string_lossy()))?;
                builder
                    .append_file(&rel_child, &mut f)
                    .map_err(|e| FsError::from_io(&e, &disk_child.to_string_lossy()))?;
                files_packed += 1;
            } else if meta.is_dir() {
                builder
                    .append_dir(&rel_child, &disk_child)
                    .map_err(|e| FsError::from_io(&e, &disk_child.to_string_lossy()))?;
                stack.push((disk_child, rel_child));
            } else if meta.is_file() {
                let mut f = File::open(&disk_child)
                    .map_err(|e| FsError::from_io(&e, &disk_child.to_string_lossy()))?;
                builder
                    .append_file(&rel_child, &mut f)
                    .map_err(|e| FsError::from_io(&e, &disk_child.to_string_lossy()))?;
                files_packed += 1;
            }
        }
    }

    let encoder = builder
        .into_inner()
        .map_err(|e| FsError::from_io(&e, &out_archive.to_string_lossy()))?;
    let hashing = encoder
        .finish()
        .map_err(|e| FsError::from_io(&e, &out_archive.to_string_lossy()))?;
    let (archive_bytes, sha256) = hashing
        .finish()
        .map_err(|e| FsError::from_io(&e, &out_archive.to_string_lossy()))?;
    Ok((files_packed, archive_bytes, sha256))
}

/// Validates and normalizes an archive-relative path, rejecting absolute paths, `..`, invalid
/// components, or paths that escape the extraction root.
fn sanitize_archive_rel(path: &Path) -> Result<Option<PathBuf>, FsError> {
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                let text = part
                    .to_str()
                    .ok_or_else(|| FsError::InvalidPath("non-utf8 archive path".into()))?;
                validate_name(text)?;
                clean.push(text);
            }
            Component::RootDir | Component::Prefix(_) | Component::ParentDir => {
                return Err(FsError::InvalidPath(format!(
                    "unsafe archive entry path: {}",
                    path.display()
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        Ok(None)
    } else {
        Ok(Some(clean))
    }
}

/// Ensures a relative symlink target stays within the archive root when resolved from `entry_rel`.
fn symlink_stays_inside(entry_rel: &Path, target: &Path) -> bool {
    if target.is_absolute() {
        return false;
    }
    let mut depth: isize = entry_rel
        .parent()
        .map(|p| p.components().count() as isize)
        .unwrap_or(0);
    for component in target.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(_) => depth += 1,
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}

/// Safely extracts a `.tar.gz` archive into `staging_dir` with strict tar-slip, special-file, and
/// symlink-escape defenses. Returns `(files_extracted, unpacked_bytes)`.
pub fn extract_tar_gz_safe(
    archive_path: &Path,
    staging_dir: &Path,
    cancel: &CancellationToken,
) -> Result<(u64, u64), FsError> {
    fs::create_dir_all(staging_dir)
        .map_err(|e| FsError::from_io(&e, &staging_dir.to_string_lossy()))?;
    let file = File::open(archive_path)
        .map_err(|e| FsError::from_io(&e, &archive_path.to_string_lossy()))?;
    let decoder = GzDecoder::new(file);
    let mut archive = Archive::new(decoder);

    let mut files = 0u64;
    let mut bytes = 0u64;
    let mut buf = [0u8; 64 * 1024];

    let entries = archive
        .entries()
        .map_err(|e| FsError::from_io(&e, &archive_path.to_string_lossy()))?;
    for entry in entries {
        if cancel.is_cancelled() {
            return Err(FsError::Cancelled);
        }
        let mut entry =
            entry.map_err(|e| FsError::from_io(&e, &archive_path.to_string_lossy()))?;
        let entry_type = entry.header().entry_type();
        // Skip PAX/GNU extended metadata headers transparently handled by `tar`.
        if matches!(
            entry_type,
            EntryType::XHeader
                | EntryType::XGlobalHeader
                | EntryType::GNULongName
                | EntryType::GNULongLink
        ) {
            continue;
        }
        if matches!(
            entry_type,
            EntryType::Block | EntryType::Char | EntryType::Fifo
        ) {
            return Err(FsError::InvalidPath(
                "refusing to extract special device or FIFO entry from archive".into(),
            ));
        }

        let raw_path = entry
            .path()
            .map_err(|e| FsError::from_io(&e, &archive_path.to_string_lossy()))?;
        let Some(rel) = sanitize_archive_rel(&raw_path)? else {
            continue;
        };
        let target = staging_dir.join(&rel);

        match entry_type {
            EntryType::Directory => {
                fs::create_dir_all(&target)
                    .map_err(|e| FsError::from_io(&e, &target.to_string_lossy()))?;
            }
            EntryType::Regular | EntryType::Continuous => {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| FsError::from_io(&e, &parent.to_string_lossy()))?;
                }
                let mut out = File::create(&target)
                    .map_err(|e| FsError::from_io(&e, &target.to_string_lossy()))?;
                loop {
                    if cancel.is_cancelled() {
                        return Err(FsError::Cancelled);
                    }
                    let n = entry
                        .read(&mut buf)
                        .map_err(|e| FsError::from_io(&e, &target.to_string_lossy()))?;
                    if n == 0 {
                        break;
                    }
                    out.write_all(&buf[..n])
                        .map_err(|e| FsError::from_io(&e, &target.to_string_lossy()))?;
                    bytes += n as u64;
                }
                #[cfg(unix)]
                if let Ok(mode) = entry.header().mode() {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&target, fs::Permissions::from_mode(mode & 0o777));
                }
                files += 1;
            }
            EntryType::Symlink => {
                let Some(link_target) = entry
                    .link_name()
                    .map_err(|e| FsError::from_io(&e, &target.to_string_lossy()))?
                else {
                    continue;
                };
                if !symlink_stays_inside(&rel, &link_target) {
                    return Err(FsError::InvalidPath(format!(
                        "refusing to extract escaping symlink: {} -> {}",
                        rel.display(),
                        link_target.display()
                    )));
                }
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| FsError::from_io(&e, &parent.to_string_lossy()))?;
                }
                #[cfg(unix)]
                {
                    let _ = fs::remove_file(&target);
                    std::os::unix::fs::symlink(&link_target, &target)
                        .map_err(|e| FsError::from_io(&e, &target.to_string_lossy()))?;
                }
            }
            EntryType::Link => {
                return Err(FsError::InvalidPath(format!(
                    "refusing to extract hard link entry: {}",
                    rel.display()
                )));
            }
            _ => {}
        }
    }

    Ok((files, bytes))
}

/// Moves `extracted_dir` into `dst_path`, or merges it when `conflict == Conflict::Overwrite` and
/// `dst_path` already exists as a directory.
pub fn install_extracted_dir(
    extracted_dir: &Path,
    dst_path: &Path,
    conflict: Conflict,
    cancel: &CancellationToken,
) -> Result<(), FsError> {
    if !dst_path.exists() {
        return fs::rename(extracted_dir, dst_path)
            .map_err(|e| FsError::from_io(&e, &dst_path.to_string_lossy()));
    }
    if conflict != Conflict::Overwrite || !dst_path.is_dir() {
        return Err(FsError::AlreadyExists(dst_path.to_string_lossy().into_owned()));
    }
    merge_dir_recursive(extracted_dir, dst_path, cancel)
}

fn merge_dir_recursive(src: &Path, dst: &Path, cancel: &CancellationToken) -> Result<(), FsError> {
    fs::create_dir_all(dst).map_err(|e| FsError::from_io(&e, &dst.to_string_lossy()))?;
    for entry in fs::read_dir(src).map_err(|e| FsError::from_io(&e, &src.to_string_lossy()))? {
        if cancel.is_cancelled() {
            return Err(FsError::Cancelled);
        }
        let entry = entry.map_err(|e| FsError::from_io(&e, &src.to_string_lossy()))?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&from)
            .map_err(|e| FsError::from_io(&e, &from.to_string_lossy()))?;
        if meta.is_dir() {
            if to.exists() {
                if !to.is_dir() {
                    return Err(FsError::AlreadyExists(to.to_string_lossy().into_owned()));
                }
                merge_dir_recursive(&from, &to, cancel)?;
            } else {
                fs::rename(&from, &to).map_err(|e| FsError::from_io(&e, &to.to_string_lossy()))?;
            }
        } else {
            if to.is_dir() {
                return Err(FsError::AlreadyExists(to.to_string_lossy().into_owned()));
            }
            let _ = fs::remove_file(&to);
            fs::rename(&from, &to).map_err(|e| FsError::from_io(&e, &to.to_string_lossy()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_pack_sha256_and_safe_extract() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("my folder");
        fs::create_dir_all(src.join("子目录")).unwrap();
        fs::write(src.join("a.txt"), b"hello world").unwrap();
        fs::write(src.join("子目录/space file.bin"), &[7u8; 4096]).unwrap();

        let archive = dir.path().join("bundle.tar.gz");
        let cancel = CancellationToken::new();
        let (files, size, digest) =
            pack_dir_to_tar_gz(&src, "my folder", &archive, &cancel).unwrap();
        assert_eq!(files, 2);
        assert!(size > 0);
        assert_eq!(digest, sha256_file(&archive, &cancel).unwrap());

        let staging = dir.path().join("stage");
        let (extracted, unpacked) = extract_tar_gz_safe(&archive, &staging, &cancel).unwrap();
        assert_eq!(extracted, 2);
        assert_eq!(unpacked, 11 + 4096);
        assert_eq!(
            fs::read(staging.join("my folder/a.txt")).unwrap(),
            b"hello world"
        );
        assert_eq!(
            fs::read(staging.join("my folder/子目录/space file.bin")).unwrap(),
            vec![7u8; 4096]
        );
    }

    #[test]
    fn rejects_tar_slip_and_escaping_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();

        // Build a crafted archive containing a `../escape.txt` entry directly via raw header.
        let evil_tar = dir.path().join("evil.tar.gz");
        {
            let file = File::create(&evil_tar).unwrap();
            let enc = GzEncoder::new(file, Compression::fast());
            let mut builder = Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(EntryType::Regular);
            header.set_size(4);
            header.set_mode(0o644);
            // Write raw `../escape.txt` directly into header path bytes to simulate a hostile server.
            let raw = header.as_old_mut();
            let bytes = b"../escape.txt";
            raw.name[..bytes.len()].copy_from_slice(bytes);
            header.set_cksum();
            builder.append(&header, &b"evil"[..]).unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let stage = dir.path().join("stage1");
        assert!(extract_tar_gz_safe(&evil_tar, &stage, &cancel).is_err());
        assert!(!dir.path().join("escape.txt").exists());

        // Escaping symlink
        let link_tar = dir.path().join("link.tar.gz");
        {
            let file = File::create(&link_tar).unwrap();
            let enc = GzEncoder::new(file, Compression::fast());
            let mut builder = Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(EntryType::Symlink);
            header.set_size(0);
            builder
                .append_link(&mut header, "root/bad", "../../etc/passwd")
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let stage2 = dir.path().join("stage2");
        assert!(extract_tar_gz_safe(&link_tar, &stage2, &cancel).is_err());
    }

    #[test]
    fn parses_sha256_marker_from_stderr() {
        let digest = "a".repeat(64);
        let stderr = format!("some tar warning\nROVE_SHA256:{digest}\n");
        assert_eq!(parse_sha256_marker(&stderr, "ROVE_SHA256:"), Some(digest));
        assert_eq!(parse_sha256_marker("ROVE_SHA256:not-a-hash", "ROVE_SHA256:"), None);
    }
}
