use crate::catalog::{ArchiveFormat, LayerEntryKind, LayerFile, validate_safe_link_target};
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::paths::validate_relative;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ExtractionLimits {
    pub max_entries: usize,
    pub max_total_bytes: u64,
    pub max_file_bytes: u64,
    pub max_symlink_bytes: usize,
}

impl Default for ExtractionLimits {
    fn default() -> Self {
        Self {
            max_entries: 250_000,
            max_total_bytes: 8 * 1024 * 1024 * 1024,
            max_file_bytes: 4 * 1024 * 1024 * 1024,
            max_symlink_bytes: 4 * 1024,
        }
    }
}

#[derive(Debug, Clone)]
struct PendingSymlink {
    path: PathBuf,
    target: PathBuf,
}

pub fn extract_verified_shape(
    archive_path: &Path,
    format: ArchiveFormat,
    destination: &Path,
    limits: &ExtractionLimits,
) -> Result<()> {
    fs::create_dir_all(destination)
        .map_err(|error| RnApkError::io("cannot create extraction directory", error))?;
    if destination
        .read_dir()
        .map_err(|error| RnApkError::io("cannot inspect extraction directory", error))?
        .next()
        .is_some()
    {
        return Err(RnApkError::new(
            ErrorId::ArchiveUnsafe,
            ErrorCategory::Toolchain,
            "archive destination must be empty",
        ));
    }
    match format {
        ArchiveFormat::TarGz => {
            let file = File::open(archive_path)
                .map_err(|error| RnApkError::io("cannot open tar.gz archive", error))?;
            let decoder = flate2::read::GzDecoder::new(BufReader::new(file));
            extract_tar(decoder, destination, limits)
        }
        ArchiveFormat::TarXz => {
            let input = File::open(archive_path)
                .map_err(|error| RnApkError::io("cannot open tar.xz archive", error))?;
            let parent = destination.parent().ok_or_else(|| {
                RnApkError::new(
                    ErrorId::ArchiveUnsafe,
                    ErrorCategory::Toolchain,
                    "extraction destination has no parent",
                )
            })?;
            let tar_file = tempfile::NamedTempFile::new_in(parent)
                .map_err(|error| RnApkError::io("cannot create temporary tar file", error))?;
            let limit = limits.max_total_bytes.saturating_mul(2);
            let mut writer =
                LimitedWriter::new(
                    BufWriter::new(tar_file.reopen().map_err(|error| {
                        RnApkError::io("cannot reopen temporary tar file", error)
                    })?),
                    limit,
                );
            lzma_rs::xz_decompress(&mut BufReader::new(input), &mut writer).map_err(|error| {
                RnApkError::new(
                    if writer.exceeded {
                        ErrorId::ArchiveLimitExceeded
                    } else {
                        ErrorId::ArchiveUnsafe
                    },
                    ErrorCategory::Toolchain,
                    "cannot safely decompress xz archive",
                )
                .caused_by(error)
            })?;
            writer
                .flush()
                .map_err(|error| RnApkError::io("cannot flush temporary tar file", error))?;
            let reader = File::open(tar_file.path())
                .map_err(|error| RnApkError::io("cannot read temporary tar file", error))?;
            extract_tar(reader, destination, limits)
        }
        ArchiveFormat::Zip => extract_zip(archive_path, destination, limits),
    }
}

fn extract_tar(reader: impl Read, destination: &Path, limits: &ExtractionLimits) -> Result<()> {
    let mut archive = tar::Archive::new(reader);
    let entries = archive
        .entries()
        .map_err(|error| unsafe_archive("cannot read tar entries", error))?;
    let mut seen = BTreeSet::new();
    let mut symlinks = Vec::new();
    let mut total = 0_u64;
    let mut count = 0_usize;
    for entry in entries {
        count += 1;
        enforce_count(count, limits)?;
        let mut entry = entry.map_err(|error| unsafe_archive("invalid tar entry", error))?;
        let relative = entry
            .path()
            .map_err(|error| unsafe_archive("invalid tar path", error))?
            .into_owned();
        validate_entry_path(&relative)?;
        if !seen.insert(relative.clone()) {
            return Err(unsafe_message(format!(
                "duplicate archive path {}",
                relative.display()
            )));
        }
        let output = destination.join(&relative);
        let entry_type = entry.header().entry_type();
        if entry_type.is_dir() {
            create_directory(&output)?;
        } else if entry_type.is_file() {
            let size = entry.size();
            enforce_size(size, &mut total, limits)?;
            create_parent(&output)?;
            let mut file = create_regular(&output)?;
            let copied = std::io::copy(&mut entry, &mut file)
                .map_err(|error| unsafe_archive("cannot extract tar file", error))?;
            if copied != size {
                return Err(unsafe_message(format!(
                    "truncated tar entry {}",
                    relative.display()
                )));
            }
            set_sanitized_mode(&output, entry.header().mode().unwrap_or(0o644))?;
        } else if entry_type.is_symlink() {
            let target = entry
                .link_name()
                .map_err(|error| unsafe_archive("invalid tar symlink", error))?
                .ok_or_else(|| unsafe_message("tar symlink has no target"))?
                .into_owned();
            validate_link(&relative, &target, limits)?;
            symlinks.push(PendingSymlink {
                path: relative,
                target,
            });
        } else {
            return Err(unsafe_message(format!(
                "unsupported tar entry type at {}",
                relative.display()
            )));
        }
    }
    create_pending_symlinks(destination, symlinks)
}

fn extract_zip(archive_path: &Path, destination: &Path, limits: &ExtractionLimits) -> Result<()> {
    let file = File::open(archive_path)
        .map_err(|error| RnApkError::io("cannot open zip archive", error))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|error| unsafe_archive("invalid zip archive", error))?;
    enforce_count(archive.len(), limits)?;
    let mut seen = BTreeSet::new();
    let mut symlinks = Vec::new();
    let mut total = 0_u64;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| unsafe_archive("invalid zip entry", error))?;
        let relative = entry
            .enclosed_name()
            .ok_or_else(|| unsafe_message(format!("unsafe zip path {}", entry.name())))?;
        validate_entry_path(&relative)?;
        if !seen.insert(relative.clone()) {
            return Err(unsafe_message(format!(
                "duplicate archive path {}",
                relative.display()
            )));
        }
        let output = destination.join(&relative);
        let mode = entry
            .unix_mode()
            .unwrap_or(if entry.is_dir() { 0o755 } else { 0o644 });
        let file_type = mode & 0o170000;
        if entry.is_dir() || file_type == 0o040000 {
            create_directory(&output)?;
        } else if file_type == 0o120000 {
            if entry.size() > limits.max_symlink_bytes as u64 {
                return Err(limit_message("zip symlink target is too large"));
            }
            let mut bytes = Vec::with_capacity(entry.size() as usize);
            entry
                .read_to_end(&mut bytes)
                .map_err(|error| unsafe_archive("cannot read zip symlink", error))?;
            let target = PathBuf::from(
                String::from_utf8(bytes)
                    .map_err(|_| unsafe_message("zip symlink target is not UTF-8"))?,
            );
            validate_link(&relative, &target, limits)?;
            symlinks.push(PendingSymlink {
                path: relative,
                target,
            });
        } else if file_type == 0 || file_type == 0o100000 {
            enforce_size(entry.size(), &mut total, limits)?;
            create_parent(&output)?;
            let mut file = create_regular(&output)?;
            let copied = std::io::copy(&mut entry, &mut file)
                .map_err(|error| unsafe_archive("cannot extract zip file", error))?;
            if copied != entry.size() {
                return Err(unsafe_message(format!(
                    "truncated zip entry {}",
                    relative.display()
                )));
            }
            set_sanitized_mode(&output, mode)?;
        } else {
            return Err(unsafe_message(format!(
                "unsupported zip entry type at {}",
                relative.display()
            )));
        }
    }
    create_pending_symlinks(destination, symlinks)
}

pub fn inventory_directory(root: &Path) -> Result<Vec<LayerFile>> {
    let mut files = Vec::new();
    for entry in walkdir::WalkDir::new(root).follow_links(false).min_depth(1) {
        let entry = entry.map_err(|error| {
            RnApkError::new(
                ErrorId::ArchiveUnsafe,
                ErrorCategory::Toolchain,
                "cannot inspect extracted bootstrap archive",
            )
            .caused_by(error)
        })?;
        if entry.file_type().is_dir() {
            continue;
        }
        let relative = entry.path().strip_prefix(root).map_err(|_| {
            RnApkError::new(
                ErrorId::InternalInvariant,
                ErrorCategory::Internal,
                "walked bootstrap archive path escaped its root",
            )
        })?;
        validate_entry_path(relative)?;
        let path = relative.to_str().ok_or_else(|| {
            RnApkError::new(
                ErrorId::ArchiveUnsafe,
                ErrorCategory::Toolchain,
                "bootstrap archive contains a non-UTF-8 path",
            )
        })?;
        let metadata = fs::symlink_metadata(entry.path())
            .map_err(|error| RnApkError::io("cannot inspect bootstrap archive entry", error))?;
        if metadata.file_type().is_file() {
            files.push(LayerFile {
                path: path.into(),
                sha256: sha256_file(entry.path())?,
                mode: metadata.permissions().mode() & 0o777,
                size: metadata.len(),
                kind: LayerEntryKind::File,
                link_target: None,
            });
        } else if metadata.file_type().is_symlink() {
            let target = fs::read_link(entry.path())
                .map_err(|error| RnApkError::io("cannot read bootstrap archive symlink", error))?;
            let target = target.to_str().ok_or_else(|| {
                RnApkError::new(
                    ErrorId::ArchiveUnsafe,
                    ErrorCategory::Toolchain,
                    "bootstrap archive contains a non-UTF-8 symlink target",
                )
            })?;
            validate_safe_link_target(Path::new(path), Path::new(target))?;
            files.push(LayerFile {
                path: path.into(),
                sha256: digest_bytes(target.as_bytes()),
                mode: 0o777,
                size: target.len() as u64,
                kind: LayerEntryKind::Symlink,
                link_target: Some(target.into()),
            });
        } else {
            return Err(RnApkError::new(
                ErrorId::ArchiveUnsafe,
                ErrorCategory::Toolchain,
                format!("bootstrap archive contains unsupported entry {path}"),
            ));
        }
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(files)
}

/// Inventories an archive after safe extraction. ZIP permissions come from the
/// authenticated central directory rather than from the mutable extracted tree.
/// This keeps catalog manifests stable even when an indexing workspace is
/// touched between extraction and manifest publication.
pub fn inventory_extracted_archive(
    archive_path: &Path,
    format: ArchiveFormat,
    extracted_root: &Path,
) -> Result<Vec<LayerFile>> {
    let mut files = inventory_directory(extracted_root)?;
    if format != ArchiveFormat::Zip {
        return Ok(files);
    }

    let archive_file = File::open(archive_path)
        .map_err(|error| RnApkError::io("cannot open ZIP archive for inventory", error))?;
    let mut archive = zip::ZipArchive::new(archive_file)
        .map_err(|error| unsafe_archive("invalid ZIP archive inventory", error))?;
    let mut modes = BTreeMap::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|error| unsafe_archive("invalid ZIP inventory entry", error))?;
        let relative = entry
            .enclosed_name()
            .ok_or_else(|| unsafe_message(format!("unsafe zip path {}", entry.name())))?;
        validate_entry_path(&relative)?;
        let archive_mode = entry
            .unix_mode()
            .unwrap_or(if entry.is_dir() { 0o755 } else { 0o644 });
        let file_type = archive_mode & 0o170000;
        if entry.is_dir() || file_type == 0o040000 {
            continue;
        }
        let mode = if file_type == 0o120000 {
            0o777
        } else if file_type == 0 || file_type == 0o100000 {
            if archive_mode & 0o7000 != 0 {
                return Err(unsafe_message(format!(
                    "setuid/setgid/sticky mode is forbidden: {}",
                    relative.display()
                )));
            }
            archive_mode & 0o777
        } else {
            return Err(unsafe_message(format!(
                "unsupported zip entry type at {}",
                relative.display()
            )));
        };
        let key = relative
            .to_str()
            .ok_or_else(|| unsafe_message("bootstrap archive contains a non-UTF-8 path"))?;
        if modes.insert(key.to_string(), mode).is_some() {
            return Err(unsafe_message(format!("duplicate archive path {key}")));
        }
    }
    for file in &mut files {
        file.mode = modes.remove(&file.path).ok_or_else(|| {
            unsafe_message(format!(
                "extracted bootstrap entry {} is absent from ZIP inventory",
                file.path
            ))
        })?;
    }
    if let Some(extra) = modes.keys().next() {
        return Err(unsafe_message(format!(
            "ZIP inventory entry {extra} was not extracted"
        )));
    }
    Ok(files)
}

pub fn verify_inventory(root: &Path, expected: &[LayerFile]) -> Result<()> {
    let expected: BTreeMap<&str, &LayerFile> = expected
        .iter()
        .map(|entry| (entry.path.as_str(), entry))
        .collect();
    let mut seen = BTreeSet::new();
    for entry in walkdir::WalkDir::new(root).follow_links(false).min_depth(1) {
        let entry = entry.map_err(|error| {
            RnApkError::new(
                ErrorId::ObjectCorrupt,
                ErrorCategory::Toolchain,
                "cannot inspect extracted object",
            )
            .caused_by(error)
        })?;
        let relative = entry.path().strip_prefix(root).map_err(|_| {
            RnApkError::new(
                ErrorId::InternalInvariant,
                ErrorCategory::Internal,
                "walked object path escaped its root",
            )
        })?;
        if entry.file_type().is_dir() {
            continue;
        }
        let key = relative.to_string_lossy();
        let spec = expected.get(key.as_ref()).ok_or_else(|| {
            RnApkError::new(
                ErrorId::ObjectCorrupt,
                ErrorCategory::Toolchain,
                format!("archive contains undeclared file {key}"),
            )
        })?;
        seen.insert(spec.path.as_str());
        let metadata = fs::symlink_metadata(entry.path())
            .map_err(|error| RnApkError::io("cannot inspect extracted entry", error))?;
        match spec.kind {
            LayerEntryKind::File => {
                if !metadata.file_type().is_file() || metadata.len() != spec.size {
                    return Err(RnApkError::new(
                        ErrorId::ObjectCorrupt,
                        ErrorCategory::Toolchain,
                        format!("file shape mismatch for {}", spec.path),
                    ));
                }
                if sha256_file(entry.path())? != spec.sha256.to_ascii_lowercase() {
                    return Err(RnApkError::new(
                        ErrorId::DigestMismatch,
                        ErrorCategory::Toolchain,
                        format!("file digest mismatch for {}", spec.path),
                    ));
                }
                let actual_mode = metadata.permissions().mode() & 0o777;
                if actual_mode != spec.mode {
                    return Err(RnApkError::new(
                        ErrorId::ObjectCorrupt,
                        ErrorCategory::Toolchain,
                        format!(
                            "file mode mismatch for {}: expected {:04o}, got {:04o}",
                            spec.path, spec.mode, actual_mode
                        ),
                    ));
                }
            }
            LayerEntryKind::Symlink => {
                if !metadata.file_type().is_symlink() {
                    return Err(RnApkError::new(
                        ErrorId::ObjectCorrupt,
                        ErrorCategory::Toolchain,
                        format!("expected symlink at {}", spec.path),
                    ));
                }
                let target = fs::read_link(entry.path())
                    .map_err(|error| RnApkError::io("cannot read extracted symlink", error))?;
                if spec.link_target.as_deref() != Some(target.to_string_lossy().as_ref())
                    || digest_bytes(target.to_string_lossy().as_bytes()) != spec.sha256
                {
                    return Err(RnApkError::new(
                        ErrorId::ObjectCorrupt,
                        ErrorCategory::Toolchain,
                        format!("symlink target mismatch for {}", spec.path),
                    ));
                }
            }
        }
    }
    if seen.len() != expected.len() {
        let missing: Vec<_> = expected
            .keys()
            .filter(|path| !seen.contains(*path))
            .copied()
            .collect();
        return Err(RnApkError::new(
            ErrorId::ObjectCorrupt,
            ErrorCategory::Toolchain,
            format!(
                "archive is missing declared entries: {}",
                missing.join(", ")
            ),
        ));
    }
    Ok(())
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path)
        .map_err(|error| RnApkError::io(format!("cannot hash {}", path.display()), error))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| RnApkError::io(format!("cannot hash {}", path.display()), error))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn digest_bytes(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn validate_entry_path(path: &Path) -> Result<()> {
    validate_relative(path).map_err(|error| {
        RnApkError::new(
            ErrorId::ArchiveUnsafe,
            ErrorCategory::Toolchain,
            format!("unsafe archive path {}", path.display()),
        )
        .caused_by(error)
    })
}

fn validate_link(link: &Path, target: &Path, limits: &ExtractionLimits) -> Result<()> {
    if target.as_os_str().as_encoded_bytes().len() > limits.max_symlink_bytes {
        return Err(limit_message("symlink target is too large"));
    }
    validate_safe_link_target(link, target).map_err(|error| {
        RnApkError::new(
            ErrorId::ArchiveUnsafe,
            ErrorCategory::Toolchain,
            format!("unsafe symlink {} -> {}", link.display(), target.display()),
        )
        .caused_by(error)
    })
}

fn create_pending_symlinks(root: &Path, links: Vec<PendingSymlink>) -> Result<()> {
    for link in links {
        let output = root.join(&link.path);
        create_parent(&output)?;
        if output.symlink_metadata().is_ok() {
            return Err(unsafe_message(format!(
                "symlink path already exists: {}",
                link.path.display()
            )));
        }
        let resolved = lexical_link_destination(&link.path, &link.target)?;
        if !root.join(&resolved).starts_with(root) {
            return Err(unsafe_message(
                "symlink destination escapes extraction root",
            ));
        }
        symlink(&link.target, &output)
            .map_err(|error| unsafe_archive("cannot create safe archive symlink", error))?;
    }
    Ok(())
}

fn lexical_link_destination(link: &Path, target: &Path) -> Result<PathBuf> {
    let mut parts: Vec<PathBuf> = link
        .parent()
        .into_iter()
        .flat_map(|path| path.components())
        .filter_map(|component| match component {
            Component::Normal(value) => Some(PathBuf::from(value)),
            _ => None,
        })
        .collect();
    for component in target.components() {
        match component {
            Component::Normal(value) => parts.push(PathBuf::from(value)),
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return Err(unsafe_message("symlink target escapes extraction root"));
                }
            }
            _ => return Err(unsafe_message("symlink target is not relative")),
        }
    }
    Ok(parts.into_iter().collect())
}

fn create_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| unsafe_archive("cannot create archive parent directory", error))?;
    }
    Ok(())
}

fn create_directory(path: &Path) -> Result<()> {
    fs::create_dir_all(path)
        .map_err(|error| unsafe_archive("cannot create archive directory", error))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .map_err(|error| unsafe_archive("cannot set archive directory mode", error))
}

fn create_regular(path: &Path) -> Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| unsafe_archive("cannot create archive output file", error))
}

fn set_sanitized_mode(path: &Path, archive_mode: u32) -> Result<()> {
    if archive_mode & 0o7000 != 0 {
        return Err(unsafe_message(format!(
            "setuid/setgid/sticky mode is forbidden: {}",
            path.display()
        )));
    }
    let mode = archive_mode & 0o777;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|error| unsafe_archive("cannot set extracted file mode", error))
}

fn enforce_count(count: usize, limits: &ExtractionLimits) -> Result<()> {
    if count > limits.max_entries {
        Err(limit_message("archive contains too many entries"))
    } else {
        Ok(())
    }
}

fn enforce_size(size: u64, total: &mut u64, limits: &ExtractionLimits) -> Result<()> {
    if size > limits.max_file_bytes {
        return Err(limit_message("archive entry exceeds per-file limit"));
    }
    *total = total
        .checked_add(size)
        .ok_or_else(|| limit_message("archive size overflow"))?;
    if *total > limits.max_total_bytes {
        return Err(limit_message("archive exceeds total extraction limit"));
    }
    Ok(())
}

fn unsafe_archive(summary: impl Into<String>, error: impl std::fmt::Display) -> RnApkError {
    unsafe_message(summary).caused_by(error)
}

fn unsafe_message(summary: impl Into<String>) -> RnApkError {
    RnApkError::new(ErrorId::ArchiveUnsafe, ErrorCategory::Toolchain, summary)
}

fn limit_message(summary: impl Into<String>) -> RnApkError {
    RnApkError::new(
        ErrorId::ArchiveLimitExceeded,
        ErrorCategory::Toolchain,
        summary,
    )
}

struct LimitedWriter<W> {
    inner: W,
    remaining: u64,
    exceeded: bool,
}

impl<W> LimitedWriter<W> {
    fn new(inner: W, limit: u64) -> Self {
        Self {
            inner,
            remaining: limit,
            exceeded: false,
        }
    }
}

impl<W: Write> Write for LimitedWriter<W> {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        if buffer.len() as u64 > self.remaining {
            self.exceeded = true;
            return Err(std::io::Error::other("decompression limit exceeded"));
        }
        let written = self.inner.write(buffer)?;
        self.remaining -= written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    fn tar_with(path: &str, body: &[u8]) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().unwrap();
        let encoder = GzEncoder::new(file.reopen().unwrap(), Compression::fast());
        let mut builder = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(body.len() as u64);
        header.set_cksum();
        builder.append_data(&mut header, path, body).unwrap();
        builder.into_inner().unwrap().finish().unwrap();
        file
    }

    #[test]
    fn extracts_allowlisted_regular_file() {
        let archive = tar_with("bin/tool", b"tool");
        let output = tempfile::tempdir().unwrap();
        extract_verified_shape(
            archive.path(),
            ArchiveFormat::TarGz,
            output.path(),
            &ExtractionLimits::default(),
        )
        .unwrap();
        verify_inventory(
            output.path(),
            &[LayerFile {
                path: "bin/tool".into(),
                sha256: digest_bytes(b"tool"),
                mode: 0o755,
                size: 4,
                kind: LayerEntryKind::File,
                link_target: None,
            }],
        )
        .unwrap();
    }

    #[test]
    fn rejects_parent_traversal() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let encoder = GzEncoder::new(file.reopen().unwrap(), Compression::fast());
        let mut builder = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(1);
        header.set_cksum();
        let mut raw = [0_u8; 100];
        raw[..9].copy_from_slice(b"../escape");
        header.as_mut_bytes()[..100].copy_from_slice(&raw);
        header.set_cksum();
        builder.append(&header, &b"x"[..]).unwrap();
        builder.into_inner().unwrap().finish().unwrap();
        let output = tempfile::tempdir().unwrap();
        let error = extract_verified_shape(
            file.path(),
            ArchiveFormat::TarGz,
            output.path(),
            &ExtractionLimits::default(),
        )
        .unwrap_err();
        assert_eq!(error.id, ErrorId::ArchiveUnsafe);
    }

    #[test]
    fn zip_inventory_uses_central_directory_mode() {
        let archive = tempfile::NamedTempFile::new().unwrap();
        {
            let mut writer = zip::ZipWriter::new(archive.reopen().unwrap());
            let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
            writer.start_file("bin/tool", options).unwrap();
            writer.write_all(b"tool").unwrap();
            writer.finish().unwrap();
        }
        let output = tempfile::tempdir().unwrap();
        extract_verified_shape(
            archive.path(),
            ArchiveFormat::Zip,
            output.path(),
            &ExtractionLimits::default(),
        )
        .unwrap();
        fs::set_permissions(
            output.path().join("bin/tool"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let inventory =
            inventory_extracted_archive(archive.path(), ArchiveFormat::Zip, output.path()).unwrap();
        assert_eq!(inventory.len(), 1);
        assert_eq!(inventory[0].mode, 0o755);
    }
}
