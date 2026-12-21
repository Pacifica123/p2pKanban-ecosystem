use regex::Regex;
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::paths::validate_relative;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspacePackage {
    pub name: String,
    pub root: PathBuf,
    #[serde(default)]
    pub local_dependencies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceGraph {
    pub schema: String,
    pub workspace_root: PathBuf,
    pub project_package: String,
    pub packages: Vec<WorkspacePackage>,
    pub source_roots: Vec<PathBuf>,
    pub digest: String,
}

#[derive(Debug, Clone, Default)]
pub struct WorkspaceGraphAnalyzer;

impl WorkspaceGraphAnalyzer {
    pub fn analyze(&self, workspace_root: &Path, project_root: &Path) -> Result<WorkspaceGraph> {
        let workspace = workspace_root.canonicalize().map_err(|error| {
            graph_error("cannot resolve JavaScript workspace root").caused_by(error)
        })?;
        let project = project_root.canonicalize().map_err(|error| {
            graph_error("cannot resolve React Native project root").caused_by(error)
        })?;
        if !project.starts_with(&workspace) {
            return Err(graph_error(
                "React Native project is outside its workspace root",
            ));
        }
        let patterns = workspace_patterns(&workspace)?;
        let package_files = discover_package_files(&workspace)?;
        let mut packages = BTreeMap::<String, PackageRecord>::new();
        let mut project_name = None;
        for package_file in package_files {
            let root = package_file
                .parent()
                .ok_or_else(|| graph_error("package.json has no parent directory"))?;
            let canonical_root = root.canonicalize().map_err(|error| {
                graph_error("cannot resolve workspace package root").caused_by(error)
            })?;
            if !canonical_root.starts_with(&workspace) {
                return Err(graph_error("workspace package escapes through a symlink"));
            }
            let relative = canonical_root
                .strip_prefix(&workspace)
                .map_err(|_| graph_error("workspace package cannot be relativized"))?;
            let selected = canonical_root == workspace
                || canonical_root == project
                || patterns.matches(relative);
            if !selected {
                continue;
            }
            let value: Value =
                serde_json::from_slice(&fs::read(&package_file).map_err(|error| {
                    graph_error(format!("cannot read {}", package_file.display())).caused_by(error)
                })?)
                .map_err(|error| {
                    graph_error(format!("{} is not valid JSON", package_file.display()))
                        .caused_by(error)
                })?;
            let name = value.get("name").and_then(Value::as_str).ok_or_else(|| {
                graph_error(format!("{} has no package name", package_file.display()))
            })?;
            if !valid_package_name(name) || packages.contains_key(name) {
                return Err(graph_error(format!(
                    "workspace package name is invalid or duplicated: {name}"
                )));
            }
            let dependencies = dependency_names(&value);
            if canonical_root == project {
                project_name = Some(name.to_string());
            }
            packages.insert(
                name.to_string(),
                PackageRecord {
                    name: name.to_string(),
                    root: relative.to_path_buf(),
                    dependencies,
                },
            );
        }
        let project_name = project_name.ok_or_else(|| {
            graph_error("project root is not a package selected by the workspace graph")
        })?;
        let local_names: BTreeSet<_> = packages.keys().cloned().collect();
        for package in packages.values_mut() {
            package
                .dependencies
                .retain(|dependency| local_names.contains(dependency));
            package.dependencies.sort();
            package.dependencies.dedup();
        }

        let mut reachable = BTreeSet::new();
        let mut queue = VecDeque::from([project_name.clone()]);
        while let Some(name) = queue.pop_front() {
            if !reachable.insert(name.clone()) {
                continue;
            }
            let package = packages
                .get(&name)
                .ok_or_else(|| graph_error("workspace graph lost a reachable package"))?;
            queue.extend(package.dependencies.iter().cloned());
        }
        let mut output: Vec<_> = reachable
            .iter()
            .map(|name| {
                let package = packages.get(name).expect("reachable package must exist");
                WorkspacePackage {
                    name: package.name.clone(),
                    root: package.root.clone(),
                    local_dependencies: package.dependencies.clone(),
                }
            })
            .collect();
        output.sort_by(|left, right| left.name.cmp(&right.name));
        let mut source_roots: Vec<_> = output.iter().map(|package| package.root.clone()).collect();
        source_roots.sort();
        source_roots.dedup();
        for root in &source_roots {
            if root.as_os_str().is_empty() {
                continue;
            }
            validate_relative(root)
                .map_err(|error| graph_error("workspace source root is unsafe").caused_by(error))?;
        }
        let digest_payload = (&project_name, &output, &source_roots);
        let digest = hex::encode(Sha256::digest(
            serde_json::to_vec(&digest_payload).map_err(|error| {
                RnApkError::new(
                    ErrorId::Serialization,
                    ErrorCategory::Internal,
                    "cannot serialize workspace graph",
                )
                .caused_by(error)
            })?,
        ));
        Ok(WorkspaceGraph {
            schema: "rn-apk.workspace-graph/v1".into(),
            workspace_root: workspace,
            project_package: project_name,
            packages: output,
            source_roots,
            digest,
        })
    }
}

#[derive(Debug)]
struct PackageRecord {
    name: String,
    root: PathBuf,
    dependencies: Vec<String>,
}

#[derive(Debug)]
struct WorkspacePattern(Regex);

impl WorkspacePattern {
    fn compile(value: &str) -> Result<Self> {
        let value = value.trim().trim_matches(['\'', '"']).trim_end_matches('/');
        if value.is_empty() || value.starts_with('/') || value.contains("..") {
            return Err(graph_error(format!("unsafe workspace pattern: {value}")));
        }
        let mut source = String::from("^");
        let bytes = value.as_bytes();
        let mut index = 0;
        while index < bytes.len() {
            match bytes[index] {
                b'*' if bytes.get(index + 1) == Some(&b'*') => {
                    source.push_str(".*");
                    index += 2;
                }
                b'*' => {
                    source.push_str("[^/]*");
                    index += 1;
                }
                byte => {
                    source.push_str(&regex::escape(&(byte as char).to_string()));
                    index += 1;
                }
            }
        }
        source.push('$');
        Ok(Self(Regex::new(&source).map_err(|error| {
            graph_error("cannot compile workspace pattern").caused_by(error)
        })?))
    }

    fn is_match(&self, path: &Path) -> bool {
        self.0.is_match(&path.to_string_lossy().replace('\\', "/"))
    }
}

#[derive(Debug, Default)]
struct WorkspacePatterns {
    include: Vec<WorkspacePattern>,
    exclude: Vec<WorkspacePattern>,
}

impl WorkspacePatterns {
    fn matches(&self, path: &Path) -> bool {
        self.include.iter().any(|pattern| pattern.is_match(path))
            && !self.exclude.iter().any(|pattern| pattern.is_match(path))
    }
}

fn workspace_patterns(root: &Path) -> Result<WorkspacePatterns> {
    let mut values = Vec::new();
    let package = root.join("package.json");
    if package.is_file() {
        let value: Value =
            serde_json::from_slice(&fs::read(&package).map_err(|error| {
                graph_error("cannot read workspace package.json").caused_by(error)
            })?)
            .map_err(|error| graph_error("workspace package.json is invalid").caused_by(error))?;
        if let Some(workspaces) = value.get("workspaces") {
            let array = workspaces
                .as_array()
                .or_else(|| workspaces.get("packages").and_then(Value::as_array));
            if let Some(array) = array {
                values.extend(array.iter().filter_map(Value::as_str).map(str::to_string));
            }
        }
    }
    let pnpm = root.join("pnpm-workspace.yaml");
    if pnpm.is_file() {
        let source = fs::read_to_string(&pnpm)
            .map_err(|error| graph_error("cannot read pnpm-workspace.yaml").caused_by(error))?;
        values.extend(source.lines().filter_map(|line| {
            let line = line.trim();
            line.strip_prefix('-').map(str::trim).map(str::to_string)
        }));
    }
    values.sort();
    values.dedup();
    let mut patterns = WorkspacePatterns::default();
    for value in values {
        let trimmed = value.trim().trim_matches(['\'', '"']);
        let (negative, pattern) = trimmed
            .strip_prefix('!')
            .map(|value| (true, value))
            .unwrap_or((false, trimmed));
        let compiled = WorkspacePattern::compile(pattern)?;
        if negative {
            patterns.exclude.push(compiled);
        } else {
            patterns.include.push(compiled);
        }
    }
    Ok(patterns)
}

fn discover_package_files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let walker = walkdir::WalkDir::new(root)
        .follow_links(false)
        .max_depth(12)
        .into_iter()
        .filter_entry(|entry| {
            !matches!(
                entry.file_name().to_str(),
                Some("node_modules" | ".git" | ".gradle" | "build" | "dist")
            )
        });
    for entry in walker {
        let entry = entry
            .map_err(|error| graph_error("cannot walk JavaScript workspace").caused_by(error))?;
        if entry.file_type().is_file() && entry.file_name() == "package.json" {
            files.push(entry.into_path());
        }
    }
    files.sort();
    Ok(files)
}

fn dependency_names(package: &Value) -> Vec<String> {
    let mut names = BTreeSet::new();
    for field in [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ] {
        if let Some(values) = package.get(field).and_then(Value::as_object) {
            names.extend(values.keys().cloned());
        }
    }
    names.into_iter().collect()
}

fn valid_package_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 214
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'@' | b'/' | b'.' | b'-' | b'_')
        })
}

fn graph_error(summary: impl Into<String>) -> RnApkError {
    RnApkError::new(
        ErrorId::WorkspaceGraphInvalid,
        ErrorCategory::Project,
        summary,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, source: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }

    #[test]
    fn monorepo_graph_contains_only_reachable_local_packages() {
        let root = tempfile::tempdir().unwrap();
        write(
            &root.path().join("package.json"),
            r#"{"name":"root","private":true,"workspaces":["apps/*","packages/*","!packages/ignored"]}"#,
        );
        write(
            &root.path().join("apps/mobile/package.json"),
            r#"{"name":"mobile","dependencies":{"@fixture/shared":"workspace:*"}}"#,
        );
        write(
            &root.path().join("packages/shared/package.json"),
            r#"{"name":"@fixture/shared"}"#,
        );
        write(
            &root.path().join("packages/unreachable/package.json"),
            r#"{"name":"unreachable"}"#,
        );
        write(
            &root.path().join("packages/ignored/package.json"),
            r#"{"name":"ignored"}"#,
        );

        let graph = WorkspaceGraphAnalyzer
            .analyze(root.path(), &root.path().join("apps/mobile"))
            .unwrap();
        let names: Vec<_> = graph
            .packages
            .iter()
            .map(|package| package.name.as_str())
            .collect();
        assert_eq!(names, ["@fixture/shared", "mobile"]);
        assert_eq!(
            graph.source_roots,
            [
                PathBuf::from("apps/mobile"),
                PathBuf::from("packages/shared")
            ]
        );
        assert_eq!(graph.digest.len(), 64);
    }

    #[test]
    fn unsafe_workspace_pattern_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        write(
            &root.path().join("package.json"),
            r#"{"name":"root","workspaces":["../outside/*"]}"#,
        );
        assert_eq!(
            WorkspaceGraphAnalyzer
                .analyze(root.path(), root.path())
                .unwrap_err()
                .id,
            ErrorId::WorkspaceGraphInvalid
        );
    }
}
