//! A local, versioned bundle of explicitly selected directories and original rollouts.
use crate::{discovery, model::ImportOptions, operations, path_mapper, scanner};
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

#[derive(Serialize, Deserialize)]
struct Project {
    original: String,
    #[serde(default)]
    alternate_original: Option<String>,
    name: String,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u32,
    projects: Vec<Project>,
    entries: Vec<Entry>,
    omissions: Vec<String>,
    session_count: usize,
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

pub fn export(codex: &Path, folders: &[PathBuf], parent: &Path) -> Result<BundleInfo> {
    ensure!(!folders.is_empty(), "Choose at least one project folder");
    let source = operations::resolve_codex_root(codex)?;
    discovery::ensure_codex_stopped(&source)?;
    let source = source.canonicalize()?;
    let parent = parent.canonicalize()?;
    let mut roots = Vec::new();
    let mut names = BTreeSet::new();
    let home = dirs::home_dir().and_then(|p| p.canonicalize().ok());
    for folder in folders {
        let selected = path_mapper::normalize(&display_path(&std::path::absolute(folder)?)?);
        let folder = folder.canonicalize()?;
        ensure!(
            folder.is_dir()
                && folder.parent().is_some()
                && Some(&folder) != home.as_ref()
                && !source.starts_with(&folder)
                && !folder.starts_with(&source)
                && !parent.starts_with(&folder),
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
        ensure!(
            names.insert(name.to_lowercase()),
            "Two projects have the same folder name: {name}"
        );
        let original = path_mapper::normalize(&display_path(&folder)?);
        let alternate = (selected != original).then_some(selected);
        roots.push((folder.clone(), original, name.to_owned(), alternate));
    }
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
    for (folder, original, name, alternate) in &roots {
        manifest.projects.push(Project {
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
    let state = discovery::find_state_db(&source)?;
    let mut ids = BTreeSet::new();
    for thread in scanner::scan_codex_home(&source, state.as_deref())? {
        let cwd = path_mapper::normalize(&thread.record.cwd);
        if !roots.iter().any(|(_, root, _, alternate)| {
            project_path_key(&cwd, root)
                || alternate
                    .as_ref()
                    .is_some_and(|alias| project_path_key(&cwd, alias))
        }) {
            continue;
        }
        ensure!(
            uuid::Uuid::parse_str(&thread.record.id).is_ok(),
            "Unsupported session ID"
        );
        ensure!(ids.insert(thread.record.id), "Duplicate source session ID");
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

pub fn restore(
    bundle: &Path,
    parent: &Path,
    codex: Option<&Path>,
    import_sessions: bool,
) -> Result<RestoreInfo> {
    let bundle = bundle.canonicalize()?;
    let parent = parent.canonicalize()?;
    ensure!(!parent.starts_with(&bundle), "Restore outside the bundle");
    let raw = no_links(&bundle, &checked_path(MANIFEST)?)?;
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
    let stage = tempfile::Builder::new()
        .prefix("Codex-Restored-")
        .tempdir_in(parent)?;
    let mut paths = BTreeSet::new();
    let mut count = 0;
    for entry in &manifest.entries {
        let rel = checked_path(&entry.relative)?;
        ensure!(
            paths.insert(entry.relative.to_lowercase()),
            "Duplicate bundle path: {}",
            entry.relative
        );
        let components = entry.relative.split('/').collect::<Vec<_>>();
        match components.as_slice() {
            ["Projects", name, ..]
                if projects
                    .get(&name.to_lowercase())
                    .is_some_and(|p| p.name == *name) => {}
            ["Sessions", "sessions" | "archived_sessions", tail @ ..]
                if !tail.is_empty()
                    && entry.sha256.is_some()
                    && rel.extension().is_some_and(|ext| ext == "jsonl") =>
            {
                count += 1;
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
    }
    ensure!(
        count == manifest.session_count,
        "Incorrect number of original session files"
    );
    let mut options = ImportOptions::default();
    for project in &manifest.projects {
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
    make_file(&stage.path().join(MANIFEST))?.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
    let root = publish(stage);
    let (session_import, session_error) = if import_sessions && count > 0 {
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
            projects: manifest.projects.len(),
            sessions: manifest.session_count,
            omitted: manifest.omissions.len(),
        },
        session_import,
        session_error,
    })
}
