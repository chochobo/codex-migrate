//! A local, versioned bundle of explicitly selected directories and original rollouts.
use crate::{model::ImportOptions, operations, path_mapper, scanner};
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, Metadata, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};
use walkdir::WalkDir;

const MANIFEST: &str = "codex-project-transfer.json";

#[derive(Serialize, Deserialize, PartialEq, Debug)]
struct Entry {
    relative: String,
    sha256: Option<String>,
    executable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BundleProject {
    pub original: String,
    #[serde(default)]
    alternate_original: Option<String>,
    pub name: String,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u32,
    projects: Vec<BundleProject>,
    entries: Vec<Entry>,
    omissions: Vec<String>,
    session_count: usize,
}

#[derive(Debug)]
pub struct ProjectSuggestions {
    pub folders: Vec<PathBuf>,
    pub unmatched_sessions: usize,
}

#[derive(Serialize)]
pub struct BundleInfo {
    pub folder: PathBuf,
    pub projects: usize,
    pub sessions: usize,
    pub omitted: usize,
}

#[derive(Serialize)]
pub struct RestoreInfo {
    pub folders: BundleInfo,
    pub session_import: Option<operations::ImportSummary>,
    pub session_error: Option<String>,
}

fn plain(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.file_type().is_symlink() && (meta.is_dir() || meta.is_file())
}

fn executable(meta: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

fn checked_path(text: &str) -> Result<PathBuf> {
    let mut path = PathBuf::new();
    for name in text.split('/') {
        ensure!(
            !name.is_empty()
                && name != "."
                && name != ".."
                && !name.ends_with([' ', '.'])
                && !name
                    .chars()
                    .any(|ch| ch.is_control() || "\\:<>\"|?*".contains(ch)),
            "Not a portable file or folder name: {text}"
        );
        #[cfg(windows)]
        {
            let stem = name
                .split('.')
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase();
            ensure!(
                !matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                ) && !(stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.as_bytes()[3].is_ascii_digit()),
                "Windows reserved file name: {name}"
            );
        }
        path.push(name);
    }
    ensure!(
        path.components().all(|c| matches!(c, Component::Normal(_))),
        "Invalid path"
    );
    Ok(path)
}

fn relative_text(path: &Path) -> Result<String> {
    path.components()
        .map(|part| match part {
            Component::Normal(name) => name
                .to_str()
                .ok_or_else(|| anyhow!("Non-Unicode file name")),
            _ => bail!("Expected a relative path"),
        })
        .collect::<Result<Vec<_>>>()
        .map(|parts| parts.join("/"))
}

fn no_links(root: &Path, rel: &Path) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    for part in rel.components() {
        path.push(part);
        let metadata =
            fs::symlink_metadata(&path).with_context(|| format!("Read {}", path.display()))?;
        ensure!(
            plain(&metadata),
            "Link or special file not allowed: {}",
            path.display()
        );
    }
    Ok(path)
}

fn make_file(path: &Path) -> Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .with_context(|| format!("Create {}", path.display()))
}

fn copy_file(source: &Path, target: &Path, restore_exec: bool) -> Result<String> {
    let before = fs::symlink_metadata(source)?;
    ensure!(
        before.is_file() && plain(&before),
        "Not a regular file: {}",
        source.display()
    );
    let mut input = File::open(source)?;
    let mut output = make_file(target)?;
    let mut hash = Sha256::new();
    let mut bytes = 0u64;
    let mut buf = [0; 64 * 1024];
    loop {
        let size = input.read(&mut buf)?;
        if size == 0 {
            break;
        }
        output.write_all(&buf[..size])?;
        hash.update(&buf[..size]);
        bytes += size as u64;
    }
    let after = fs::symlink_metadata(source)?;
    ensure!(
        bytes == before.len()
            && before.len() == after.len()
            && before.modified()? == after.modified()?,
        "File changed during copy: {}",
        source.display()
    );
    #[cfg(unix)]
    if restore_exec {
        use std::os::unix::fs::PermissionsExt;
        output.set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    let _ = restore_exec;
    Ok(hex::encode(hash.finalize()))
}

fn sensitive_name(path: &Path) -> bool {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    matches!(
        name.as_str(),
        ".codex"
            | ".ssh"
            | ".gnupg"
            | ".aws"
            | ".azure"
            | ".kube"
            | ".git-credentials"
            | ".netrc"
            | ".env"
            | ".npmrc"
            | ".pypirc"
    ) || (name.starts_with(".env.")
        && !matches!(
            name.as_str(),
            ".env.example" | ".env.sample" | ".env.template"
        ))
        || name.ends_with(".key")
        || name.ends_with(".p12")
        || name.ends_with(".pfx")
}

fn project_path_key(original: &str, root: &str) -> bool {
    let windows = root.starts_with("//") || root.as_bytes().get(1) == Some(&b':');
    path_mapper::prefix_matches(original, root, windows)
}

fn publish(dir: tempfile::TempDir) -> PathBuf {
    dir.keep()
}

fn display_path(path: &Path) -> Result<String> {
    let text = path.to_str().context("Path is not Unicode")?;
    #[cfg(windows)]
    let text = text
        .strip_prefix(r"\\?\UNC\")
        .map(|s| format!("//{s}"))
        .unwrap_or_else(|| text.strip_prefix(r"\\?\").unwrap_or(text).to_owned());
    Ok(text.to_string())
}

fn safe_project(folder: &Path, source: &Path, home: Option<&Path>) -> bool {
    let system_trees = [
        "/System",
        "/Library",
        "/usr",
        "/etc",
        "/opt",
        "/proc",
        "/sys",
        "/dev",
        "/private/etc",
        "/private/var/db",
        "/Applications",
    ];
    let broad = [
        "/",
        "/Users",
        "/home",
        "/Volumes",
        "/tmp",
        "/var",
        "/private",
        "/private/var",
        "/workspace",
    ];
    let portable = display_path(folder)
        .map(|p| path_mapper::normalize(&p))
        .unwrap_or_default();
    !portable.is_empty()
        && !broad.contains(&portable.as_str())
        && !system_trees
            .iter()
            .any(|root| project_path_key(&portable, root))
        && !portable.split('/').any(special_project_component)
        && folder.is_dir()
        && folder.parent().is_some()
        && Some(folder) != home
        && !source.starts_with(folder)
        && !folder.starts_with(source)
}

fn special_project_component(component: &str) -> bool {
    let name = component.to_ascii_lowercase();
    matches!(
        name.as_str(),
        ".codex"
            | ".ssh"
            | ".aws"
            | ".azure"
            | ".kube"
            | ".gnupg"
            | "windows"
            | "programdata"
            | "program files"
            | "program files (x86)"
    )
}

fn broad_auto_project(folder: &Path, home: Option<&Path>) -> bool {
    let shallow = folder.components().count() <= 2;
    let name = |path: &Path| {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase()
    };
    shallow
        || (folder.parent() == home
            && matches!(
                name(folder).as_str(),
                "desktop"
                    | "documents"
                    | "downloads"
                    | "pictures"
                    | "movies"
                    | "music"
                    | "library"
                    | "projects"
                    | "dev"
                    | "source"
                    | "repos"
            ))
}

fn project_for_cwd(cwd: &str, source: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let path = PathBuf::from(cwd);
    if !path.is_absolute() || !path.is_dir() {
        return None;
    }
    let actual = path.canonicalize().ok()?;
    if !safe_project(&actual, source, home) || broad_auto_project(&actual, home) {
        return None;
    }
    // Prefer the nearest repository boundary; never ascend to a home or system folder.
    for candidate in path.ancestors() {
        let resolved = candidate.canonicalize().ok()?;
        if !safe_project(&resolved, source, home) || broad_auto_project(&resolved, home) {
            break;
        }
        if candidate.join(".git").exists()
            || [
                "Cargo.toml",
                "package.json",
                "pyproject.toml",
                "go.mod",
                "pom.xml",
                "Gemfile",
                "composer.json",
                "Package.swift",
                "build.gradle",
                "CMakeLists.txt",
            ]
            .into_iter()
            .any(|marker| candidate.join(marker).is_file())
        {
            return Some(candidate.to_path_buf());
        }
    }
    Some(path)
}

pub fn suggest_projects(codex: &Path) -> Result<ProjectSuggestions> {
    let source = operations::resolve_codex_root(codex)?.canonicalize()?;
    let home = dirs::home_dir().and_then(|p| p.canonicalize().ok());
    let (rollouts, omitted) = scanner::transfer_inventory(&source)?;
    let mut unmatched_sessions = omitted.len();
    let mut cache = BTreeMap::new();
    let mut unique = BTreeMap::new();
    for rollout in rollouts {
        if let Some(project) = cache
            .entry(rollout.cwd.clone())
            .or_insert_with(|| project_for_cwd(&rollout.cwd, &source, home.as_deref()))
        {
            let resolved = project.canonicalize()?;
            unique.entry(resolved).or_insert_with(|| project.clone());
        } else {
            unmatched_sessions += 1;
        }
    }
    let mut folders = Vec::new();
    let mut kept = Vec::<PathBuf>::new();
    for (actual, display) in unique {
        if !kept.iter().any(|root| actual.starts_with(root)) {
            folders.push(display);
            kept.push(actual);
        }
    }
    Ok(ProjectSuggestions {
        folders,
        unmatched_sessions,
    })
}

fn prospective_dir(path: &Path) -> Result<PathBuf> {
    // Resolve the closest existing ancestor without creating anything yet.
    let mut ancestor = std::path::absolute(path)?;
    ensure!(
        !ancestor
            .components()
            .any(|c| matches!(c, Component::ParentDir)),
        "Invalid destination folder"
    );
    let mut missing = Vec::new();
    while !ancestor
        .try_exists()
        .with_context(|| format!("Check folder {}", ancestor.display()))?
    {
        let name = ancestor
            .file_name()
            .ok_or_else(|| anyhow!("Invalid destination folder"))?;
        missing.push(name.to_owned());
        ensure!(ancestor.pop(), "Invalid destination folder");
    }
    ensure!(
        ancestor.is_dir(),
        "Destination is not a folder: {}",
        ancestor.display()
    );
    let mut resolved = ancestor.canonicalize()?;
    for component in missing.into_iter().rev() {
        resolved.push(component);
    }
    Ok(resolved)
}

pub fn export(codex: &Path, folders: &[PathBuf], parent: &Path) -> Result<BundleInfo> {
    let source = operations::resolve_codex_root(codex)?.canonicalize()?;
    let suggested;
    let folders = if folders.is_empty() {
        suggested = suggest_projects(&source)?.folders;
        suggested.as_slice()
    } else {
        folders
    };
    ensure!(
        !folders.is_empty(),
        "No project folders found; choose at least one folder"
    );
    let parent = prospective_dir(parent)?;
    ensure!(
        !parent.starts_with(&source),
        "Choose a destination outside the Codex folder"
    );
    let mut roots = Vec::new();
    let mut names = BTreeSet::new();
    let home = dirs::home_dir().and_then(|p| p.canonicalize().ok());
    for folder in folders {
        let selected = path_mapper::normalize(&display_path(&std::path::absolute(folder)?)?);
        let folder = folder.canonicalize()?;
        ensure!(
            safe_project(&folder, &source, home.as_deref()) && !parent.starts_with(&folder),
            "Choose a specific project folder and put the bundle outside it: {}",
            folder.display()
        );
        ensure!(
            !roots.iter().any(
                |(p, _, _, _): &(PathBuf, String, String, Option<String>)| folder.starts_with(p)
                    || p.starts_with(&folder)
            ),
            "Project folders overlap: {}",
            folder.display()
        );
        let name = folder
            .file_name()
            .and_then(|s| s.to_str())
            .context("Project name is not Unicode")?;
        checked_path(name)?;
        let mut unique = name.to_owned();
        let mut suffix = 2;
        while !names.insert(unique.to_lowercase()) {
            unique = format!("{name} ({suffix})");
            suffix += 1;
        }
        let original = path_mapper::normalize(&display_path(&folder)?);
        let alternate = (selected != original).then_some(selected);
        roots.push((folder, original, unique, alternate));
    }
    fs::create_dir_all(&parent)
        .with_context(|| format!("Create destination {}", parent.display()))?;
    let parent = parent.canonicalize()?;
    ensure!(
        !parent.starts_with(&source)
            && !roots.iter().any(|(root, _, _, _)| parent.starts_with(root)),
        "Choose a destination outside the Codex and project folders"
    );
    let stage = tempfile::Builder::new()
        .prefix("Codex-Transfer-")
        .tempdir_in(parent)?;
    let mut manifest = Manifest {
        version: 1,
        projects: vec![],
        entries: vec![],
        omissions: vec![],
        session_count: 0,
    };
    let mut packed_paths = BTreeSet::new();
    for (folder, original, name, alternate) in &roots {
        manifest.projects.push(BundleProject {
            name: name.clone(),
            original: original.clone(),
            alternate_original: alternate.clone(),
        });
        let mut walk = WalkDir::new(folder).follow_links(false).into_iter();
        while let Some(entry) = walk.next() {
            let entry = entry?;
            let tail = entry.path().strip_prefix(folder)?;
            let mut rel = PathBuf::from("Projects").join(name);
            rel.push(tail);
            let rel = relative_text(&rel)?;
            let metadata = fs::symlink_metadata(entry.path())?;
            if !plain(&metadata)
                || (!tail.as_os_str().is_empty() && sensitive_name(entry.path()))
                || (metadata.is_file() && entry.file_name() == ".git")
            {
                manifest.omissions.push(rel);
                if metadata.is_dir() {
                    walk.skip_current_dir();
                }
                continue;
            }
            let target = stage.path().join(checked_path(&rel)?);
            ensure!(
                packed_paths.insert(rel.to_lowercase()),
                "Duplicate bundle path: {rel}"
            );
            let exec = executable(&metadata);
            let sha256 = if metadata.is_dir() {
                fs::create_dir_all(&target)?;
                None
            } else {
                Some(copy_file(entry.path(), &target, false)?)
            };
            manifest.entries.push(Entry {
                relative: rel,
                sha256,
                executable: exec && metadata.is_file(),
            });
        }
    }
    let (rollouts, unclassified) = scanner::transfer_inventory(&source)?;
    let omitted_rollout = |path: &Path| {
        format!(
            "Sessions/{}",
            path.strip_prefix(&source)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/")
        )
    };
    manifest
        .omissions
        .extend(unclassified.iter().map(|p| omitted_rollout(p)));
    let mut ids = BTreeSet::new();
    for rollout in rollouts {
        let cwd = path_mapper::normalize(&rollout.cwd);
        if !roots.iter().any(|(_, root, _, alternate)| {
            project_path_key(&cwd, root)
                || alternate
                    .as_ref()
                    .is_some_and(|alias| project_path_key(&cwd, alias))
        }) {
            continue;
        }
        let thread = match scanner::scan_transfer_rollout(&source, &rollout) {
            Ok(thread) if uuid::Uuid::parse_str(&thread.record.id).is_ok() => thread,
            _ => {
                manifest.omissions.push(omitted_rollout(&rollout.path));
                continue;
            }
        };
        if !ids.insert(thread.record.id) {
            manifest.omissions.push(omitted_rollout(&rollout.path));
            continue;
        }
        let relative = format!("Sessions/{}", thread.record.archive_path);
        let dest = stage.path().join(checked_path(&relative)?);
        make_file(&dest)?.write_all(&thread.content)?;
        manifest.entries.push(Entry {
            relative,
            sha256: Some(thread.record.sha256),
            executable: false,
        });
        manifest.session_count += 1;
    }
    let info = BundleInfo {
        folder: stage.path().to_owned(),
        projects: manifest.projects.len(),
        sessions: manifest.session_count,
        omitted: manifest.omissions.len(),
    };
    make_file(&stage.path().join(MANIFEST))?.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
    publish(stage);
    Ok(info)
}

fn read_manifest(bundle: &Path) -> Result<Manifest> {
    let raw = no_links(bundle, &checked_path(MANIFEST)?)?;
    let meta = fs::symlink_metadata(&raw)?;
    ensure!(meta.is_file(), "Missing bundle manifest");
    let manifest: Manifest = serde_json::from_reader(File::open(raw)?)?;
    ensure!(
        manifest.version == 1 && !manifest.projects.is_empty(),
        "Unsupported bundle"
    );
    let mut projects = BTreeMap::new();
    for project in &manifest.projects {
        ensure!(
            checked_path(&project.name)?.components().count() == 1,
            "Invalid project name"
        );
        ensure!(
            projects
                .insert(project.name.to_lowercase(), project)
                .is_none(),
            "Duplicate project name"
        );
    }
    Ok(manifest)
}

pub fn list_projects(bundle: &Path) -> Result<Vec<BundleProject>> {
    Ok(read_manifest(&bundle.canonicalize()?)?.projects)
}

pub fn restore(
    bundle: &Path,
    parent: &Path,
    codex: Option<&Path>,
    import_sessions: bool,
) -> Result<RestoreInfo> {
    restore_selected(bundle, parent, codex, import_sessions, None)
}

/// An explicit empty selection is an error, not a request to restore all.
pub fn restore_selected(
    bundle: &Path,
    parent: &Path,
    codex: Option<&Path>,
    import_sessions: bool,
    selected: Option<&BTreeSet<String>>,
) -> Result<RestoreInfo> {
    let bundle = bundle.canonicalize()?;
    let parent = prospective_dir(parent)?;
    ensure!(!parent.starts_with(&bundle), "Restore outside the bundle");
    let manifest = read_manifest(&bundle)?;
    let projects: BTreeMap<_, _> = manifest
        .projects
        .iter()
        .map(|project| (project.name.as_str(), project))
        .collect();
    if let Some(names) = selected {
        ensure!(!names.is_empty(), "Select at least one project to restore");
        for name in names {
            ensure!(
                projects.contains_key(name.as_str()),
                "Unknown project in bundle: {name}"
            );
        }
    }
    let includes = |name: &str| selected.is_none_or(|names| names.contains(name));
    let partial = selected.is_some_and(|names| names.len() < projects.len());
    let mut restored = Manifest {
        version: manifest.version,
        projects: manifest
            .projects
            .iter()
            .filter(|p| includes(&p.name))
            .cloned()
            .collect(),
        entries: vec![],
        omissions: manifest
            .omissions
            .iter()
            .filter(|item| {
                !partial
                    || item
                        .strip_prefix("Projects/")
                        .and_then(|rest| rest.split('/').next())
                        .is_some_and(&includes)
            })
            .cloned()
            .collect(),
        session_count: 0,
    };
    fs::create_dir_all(&parent)
        .with_context(|| format!("Create destination {}", parent.display()))?;
    let parent = parent.canonicalize()?;
    ensure!(!parent.starts_with(&bundle), "Restore outside the bundle");
    let stage = tempfile::Builder::new()
        .prefix("Codex-Restored-")
        .tempdir_in(parent)?;
    let mut paths = BTreeSet::new();
    let mut encountered_sessions = 0;
    for entry in manifest.entries {
        let rel = checked_path(&entry.relative)?;
        ensure!(
            paths.insert(entry.relative.to_lowercase()),
            "Duplicate bundle path: {}",
            entry.relative
        );
        let components = entry.relative.split('/').collect::<Vec<_>>();
        match components.as_slice() {
            ["Projects", name, ..] if projects.contains_key(*name) => {
                if !includes(name) {
                    continue;
                }
            }
            ["Sessions", "sessions" | "archived_sessions", tail @ ..]
                if !tail.is_empty()
                    && entry.sha256.is_some()
                    && rel.extension().is_some_and(|ext| ext == "jsonl") =>
            {
                encountered_sessions += 1;
                if partial {
                    let source = no_links(&bundle, &rel)?;
                    ensure!(source.is_file(), "Missing session file: {}", entry.relative);
                    let cwd = scanner::read_transfer_cwd(&source)?
                        .map(|p| path_mapper::normalize(&p))
                        .filter(|p| !p.is_empty());
                    let owners: Vec<_> = manifest
                        .projects
                        .iter()
                        .filter(|p| {
                            cwd.as_ref().is_some_and(|cwd| {
                                project_path_key(cwd, &p.original)
                                    || p.alternate_original
                                        .as_ref()
                                        .is_some_and(|alias| project_path_key(cwd, alias))
                            })
                        })
                        .collect();
                    match owners.as_slice() {
                        [p] if !includes(&p.name) => continue,
                        [_] => {}
                        _ => {
                            // Never copy a session whose project cannot be proved.
                            restored.omissions.push(entry.relative);
                            continue;
                        }
                    }
                }
                restored.session_count += 1;
            }
            _ => bail!("Unexpected bundle entry: {}", entry.relative),
        }
        let source = no_links(&bundle, &rel)?;
        let target = stage.path().join(&rel);
        if let Some(expected) = &entry.sha256 {
            let actual = copy_file(
                &source,
                &target,
                components[0] == "Projects" && entry.executable,
            )?;
            ensure!(&actual == expected, "Checksum mismatch: {}", entry.relative);
        } else {
            ensure!(source.is_dir(), "Missing directory: {}", entry.relative);
            fs::create_dir_all(&target)?;
        }
        restored.entries.push(entry);
    }
    ensure!(
        encountered_sessions == manifest.session_count,
        "Incorrect number of original session files"
    );
    let mut options = ImportOptions::default();
    for project in &restored.projects {
        let folder = stage.path().join("Projects").join(&project.name);
        ensure!(
            folder.is_dir(),
            "Missing project directory: {}",
            project.name
        );
        let mapped = display_path(&folder)?;
        ensure!(
            options
                .mappings
                .insert(project.original.clone(), mapped.clone())
                .is_none(),
            "Duplicate original project path"
        );
        if let Some(alias) = &project.alternate_original {
            ensure!(
                options.mappings.insert(alias.clone(), mapped).is_none(),
                "Duplicate original project alias"
            );
        }
    }
    make_file(&stage.path().join(MANIFEST))?.write_all(&serde_json::to_vec_pretty(&restored)?)?;
    let root = publish(stage);
    let (session_import, session_error) = if import_sessions && restored.session_count > 0 {
        match operations::import_portable_sessions(&root.join("Sessions"), codex, &options) {
            Ok(summary) => (Some(summary), None),
            Err(error) => (None, Some(format!("{error:#}"))),
        }
    } else {
        (None, None)
    };
    Ok(RestoreInfo {
        folders: BundleInfo {
            folder: root,
            projects: restored.projects.len(),
            sessions: restored.session_count,
            omitted: restored.omissions.len(),
        },
        session_import,
        session_error,
    })
}
