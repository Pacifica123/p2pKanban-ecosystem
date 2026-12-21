use crate::error::{ErrorCategory, ErrorId, Result, RnApkError};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::marker::PhantomData;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy)]
pub enum ProjectRootKind {}
#[derive(Debug, Clone, Copy)]
pub enum WorkspaceRootKind {}
#[derive(Debug, Clone, Copy)]
pub enum StoreRootKind {}
#[derive(Debug, Clone, Copy)]
pub enum OutputRootKind {}

#[derive(Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TypedRoot<K> {
    path: PathBuf,
    #[serde(skip)]
    kind: PhantomData<K>,
}

impl<K> Clone for TypedRoot<K> {
    fn clone(&self) -> Self {
        Self {
            path: self.path.clone(),
            kind: PhantomData,
        }
    }
}

impl<K> TypedRoot<K> {
    pub fn existing(path: impl AsRef<Path>) -> Result<Self> {
        let input = path.as_ref();
        if !input.is_absolute() {
            return Err(RnApkError::new(
                ErrorId::PathNotAbsolute,
                ErrorCategory::Cli,
                format!("root path must be absolute: {}", input.display()),
            ));
        }
        let path = input.canonicalize().map_err(|error| {
            RnApkError::new(
                ErrorId::PathInvalid,
                ErrorCategory::Cli,
                format!("cannot resolve root path {}", input.display()),
            )
            .caused_by(error)
        })?;
        if !path.is_dir() {
            return Err(RnApkError::new(
                ErrorId::PathInvalid,
                ErrorCategory::Cli,
                format!("root is not a directory: {}", path.display()),
            ));
        }
        Ok(Self {
            path,
            kind: PhantomData,
        })
    }

    pub fn create(path: impl AsRef<Path>) -> Result<Self> {
        let input = path.as_ref();
        if !input.is_absolute() {
            return Err(RnApkError::new(
                ErrorId::PathNotAbsolute,
                ErrorCategory::Cli,
                format!("root path must be absolute: {}", input.display()),
            ));
        }
        std::fs::create_dir_all(input)
            .map_err(|error| RnApkError::io("cannot create root directory", error))?;
        Self::existing(input)
    }

    pub fn as_path(&self) -> &Path {
        &self.path
    }

    pub fn child(&self, relative: impl AsRef<Path>) -> Result<PathBuf> {
        safe_join(&self.path, relative.as_ref())
    }
}

pub type ProjectRoot = TypedRoot<ProjectRootKind>;
pub type WorkspaceRoot = TypedRoot<WorkspaceRootKind>;
pub type StoreRoot = TypedRoot<StoreRootKind>;
pub type OutputRoot = TypedRoot<OutputRootKind>;

pub fn validate_relative(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty() || path.is_absolute() {
        return Err(RnApkError::new(
            ErrorId::PathEscapesRoot,
            ErrorCategory::Cli,
            format!("path must be non-empty and relative: {}", path.display()),
        ));
    }
    for component in path.components() {
        match component {
            Component::Normal(_) => {}
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(RnApkError::new(
                    ErrorId::PathEscapesRoot,
                    ErrorCategory::Cli,
                    format!("path contains a forbidden component: {}", path.display()),
                ));
            }
        }
    }
    Ok(())
}

pub fn safe_join(root: &Path, relative: &Path) -> Result<PathBuf> {
    validate_relative(relative)?;
    let canonical_root = root.canonicalize().map_err(|error| {
        RnApkError::new(
            ErrorId::PathInvalid,
            ErrorCategory::Cli,
            format!("cannot resolve path root {}", root.display()),
        )
        .caused_by(error)
    })?;
    if !canonical_root.is_dir() {
        return Err(RnApkError::new(
            ErrorId::PathInvalid,
            ErrorCategory::Cli,
            format!("path root is not a directory: {}", root.display()),
        ));
    }
    let components: Vec<_> = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(value) => Some(value.to_os_string()),
            _ => None,
        })
        .collect();
    let mut resolved = canonical_root.clone();
    for (index, component) in components.iter().enumerate() {
        let candidate = resolved.join(component);
        match std::fs::symlink_metadata(&candidate) {
            Ok(_) => {
                resolved = candidate.canonicalize().map_err(|error| {
                    RnApkError::new(
                        ErrorId::PathInvalid,
                        ErrorCategory::Cli,
                        format!("cannot resolve path component {}", candidate.display()),
                    )
                    .caused_by(error)
                })?;
                if !resolved.starts_with(&canonical_root) {
                    return Err(RnApkError::new(
                        ErrorId::PathEscapesRoot,
                        ErrorCategory::Cli,
                        format!("resolved path escapes its root: {}", relative.display()),
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                resolved.push(component);
                for remaining in &components[index + 1..] {
                    resolved.push(remaining);
                }
                break;
            }
            Err(error) => {
                return Err(RnApkError::new(
                    ErrorId::PathInvalid,
                    ErrorCategory::Cli,
                    format!("cannot inspect path component {}", candidate.display()),
                )
                .caused_by(error));
            }
        }
    }
    Ok(resolved)
}

#[derive(Debug, Clone)]
pub struct ExecutablePath(PathBuf);

impl ExecutablePath {
    pub fn new(path: impl AsRef<Path>) -> Result<Self> {
        let input = path.as_ref();
        if !input.is_absolute() {
            return Err(RnApkError::new(
                ErrorId::ExecutableInvalid,
                ErrorCategory::Toolchain,
                format!("executable path must be absolute: {}", input.display()),
            ));
        }
        let path = input.canonicalize().map_err(|error| {
            RnApkError::new(
                ErrorId::ExecutableInvalid,
                ErrorCategory::Toolchain,
                format!("executable does not exist: {}", input.display()),
            )
            .caused_by(error)
        })?;
        let metadata = std::fs::metadata(&path).map_err(|error| {
            RnApkError::new(
                ErrorId::ExecutableInvalid,
                ErrorCategory::Toolchain,
                format!("executable does not exist: {}", path.display()),
            )
            .caused_by(error)
        })?;
        if !metadata.is_file() {
            return Err(RnApkError::new(
                ErrorId::ExecutableInvalid,
                ErrorCategory::Toolchain,
                format!("executable is not a regular file: {}", path.display()),
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return Err(RnApkError::new(
                    ErrorId::ExecutableInvalid,
                    ErrorCategory::Toolchain,
                    format!("file has no executable mode bits: {}", path.display()),
                ));
            }
        }
        Ok(Self(path))
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

pub fn sanitize_artifact_name(value: &str) -> String {
    let mut output = String::with_capacity(value.len().min(80));
    for character in value.chars().take(80) {
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
            output.push(character.to_ascii_lowercase());
        } else if !output.ends_with('-') {
            output.push('-');
        }
    }
    let output = output.trim_matches(['-', '.', '_']).to_string();
    if output.is_empty() || matches!(output.as_str(), "." | "..") {
        "app".to_string()
    } else {
        output
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XdgPaths {
    pub cache: PathBuf,
    pub config: PathBuf,
    pub data: PathBuf,
}

impl XdgPaths {
    pub fn discover() -> Result<Self> {
        Self::from_getter(|name| std::env::var_os(name))
    }

    pub fn from_getter(mut get: impl FnMut(&str) -> Option<std::ffi::OsString>) -> Result<Self> {
        let nonempty = |value: std::ffi::OsString| (!value.is_empty()).then_some(value);
        let home = get("HOME").and_then(nonempty).map(PathBuf::from);
        let resolve = |explicit: Option<std::ffi::OsString>, fallback: &str| {
            explicit
                .and_then(nonempty)
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|root| root.join(fallback)))
        };
        let cache = resolve(get("XDG_CACHE_HOME"), ".cache");
        let config = resolve(get("XDG_CONFIG_HOME"), ".config");
        let data = resolve(get("XDG_DATA_HOME"), ".local/share");
        let missing = || {
            RnApkError::new(
                ErrorId::XdgPathUnavailable,
                ErrorCategory::Host,
                "HOME or all XDG root variables must be set",
            )
        };
        let cache = cache.ok_or_else(missing)?;
        let config = config.ok_or_else(missing)?;
        let data = data.ok_or_else(missing)?;
        if [&cache, &config, &data]
            .iter()
            .any(|path| !path.is_absolute())
        {
            return Err(RnApkError::new(
                ErrorId::XdgPathUnavailable,
                ErrorCategory::Host,
                "HOME and XDG roots must be absolute paths",
            ));
        }
        Ok(Self {
            cache: cache.join("rn-apk/v1"),
            config: config.join("rn-apk"),
            data: data.join("rn-apk"),
        })
    }
}

pub fn os_string_is_secret_name(name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_uppercase();
    [
        "PASSWORD",
        "TOKEN",
        "SECRET",
        "KEYSTORE_PASS",
        "PRIVATE_KEY",
    ]
    .iter()
    .any(|needle| name.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::os::unix::fs::symlink;

    #[test]
    fn safe_join_rejects_traversal() {
        let root = tempfile::tempdir().unwrap();
        let error = safe_join(root.path(), Path::new("../secret")).unwrap_err();
        assert_eq!(error.id, ErrorId::PathEscapesRoot);
        assert!(safe_join(root.path(), Path::new("android/app")).is_ok());
    }

    #[test]
    fn safe_join_rejects_escape_through_existing_parent_symlink() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        symlink(outside.path(), root.path().join("link")).unwrap();
        assert_eq!(
            safe_join(root.path(), Path::new("link/not-created-yet"))
                .unwrap_err()
                .id,
            ErrorId::PathEscapesRoot
        );
    }

    #[test]
    fn xdg_precedence_is_deterministic() {
        let values = BTreeMap::from([
            ("HOME", "/home/test"),
            ("XDG_CACHE_HOME", "/cache"),
            ("XDG_DATA_HOME", "/data"),
        ]);
        let paths = XdgPaths::from_getter(|key| values.get(key).map(Into::into)).unwrap();
        assert_eq!(paths.cache, Path::new("/cache/rn-apk/v1"));
        assert_eq!(paths.config, Path::new("/home/test/.config/rn-apk"));
        assert_eq!(paths.data, Path::new("/data/rn-apk"));
    }

    #[test]
    fn relative_xdg_roots_are_rejected() {
        let error = XdgPaths::from_getter(|key| {
            (key == "HOME").then(|| std::ffi::OsString::from("relative-home"))
        })
        .unwrap_err();
        assert_eq!(error.id, ErrorId::XdgPathUnavailable);
    }

    #[test]
    fn artifact_name_cannot_become_a_path() {
        assert_eq!(sanitize_artifact_name("../My App/../../x"), "my-app-x");
        assert_eq!(sanitize_artifact_name("..."), "app");
    }
}
