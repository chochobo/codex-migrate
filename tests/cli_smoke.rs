use assert_cmd::Command;
use codex_migrate::path_mapper::normalize;
use rusqlite::Connection;
use serde_json::json;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

#[test]
fn exports_scans_and_dry_runs_directory_backup() {
    let source = TempDir::new().unwrap();
    create_codex_home(source.path(), "11111111-2222-3333-4444-555555555555");
    fs::write(source.path().join("auth.json"), "{}").unwrap();
    fs::create_dir_all(source.path().join("skills/example")).unwrap();
    fs::write(source.path().join("skills/example/SKILL.md"), "secret").unwrap();
    fs::create_dir_all(source.path().join("logs")).unwrap();
    fs::write(source.path().join("logs/codex.log"), "log entry").unwrap();
    fs::write(
        source.path().join("session_index.jsonl"),
        "{\"id\":\"11111111-2222-3333-4444-555555555555\",\"thread_name\":\"Test thread\"}\n",
    )
    .unwrap();

    let destination = TempDir::new().unwrap();
    Command::cargo_bin("codex-migrate")
        .unwrap()
        .args([
            "export",
            source.path().to_str().unwrap(),
            "--output-parent",
            destination.path().to_str().unwrap(),
        ])
        .assert()
        .success();

    let backup = destination.path().join("Codex_backup");
    assert!(backup.join("sessions").is_dir());
    assert!(backup.join("session_index.jsonl").is_file());
    assert!(!backup.join("auth.json").exists());
    assert_eq!(
        fs::read_to_string(backup.join("skills/example/SKILL.md")).unwrap(),
        "secret"
    );
    assert_eq!(
        fs::read_to_string(backup.join("logs/codex.log")).unwrap(),
        "log entry"
    );
    assert!(backup.join("state_5.sqlite").is_file());

    Command::cargo_bin("codex-migrate")
        .unwrap()
        .args(["scan", destination.path().to_str().unwrap()])
        .assert()
        .success()
        .stdout(predicates::str::contains("\"thread_count\": 1"))
        .stdout(predicates::str::contains("\"Test thread\""));

    let target = TempDir::new().unwrap();
    create_empty_state_db(target.path());
    let mapped_root = target.path().join("projects");
    let mapping = format!("/old/project={}", mapped_root.display());
    let output = Command::cargo_bin("codex-migrate")
        .unwrap()
        .args([
            "import",
            backup.to_str().unwrap(),
            "--codex-home",
            target.path().to_str().unwrap(),
            "--dry-run",
            "--map",
            &mapping,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["threads"][0]["action"], "import");
    assert_eq!(
        normalize(plan["threads"][0]["mapped_cwd"].as_str().unwrap()),
        normalize(mapped_root.join("demo").to_string_lossy().as_ref())
    );
}

#[cfg(unix)]
#[test]
fn export_skips_symbolic_links_without_copying_targets() {
    use std::os::unix::fs::symlink;

    let source = TempDir::new().unwrap();
    create_codex_home(source.path(), "11111111-2222-3333-4444-555555555555");
    fs::write(source.path().join("regular.txt"), "regular").unwrap();
    let external = TempDir::new().unwrap();
    fs::write(external.path().join("outside.txt"), "outside").unwrap();
    symlink(
        external.path().join("outside.txt"),
        source.path().join("linked-outside.txt"),
    )
    .unwrap();

    let destination = TempDir::new().unwrap();
    let mut progress = Vec::new();
    let summary =
        codex_migrate::operations::export_directory(source.path(), destination.path(), |message| {
            progress.push(message)
        })
        .unwrap();

    let backup = destination.path().join("Codex_backup");
    assert_eq!(summary.skipped_symlink_count, 1);
    assert_eq!(
        fs::read_to_string(backup.join("regular.txt")).unwrap(),
        "regular"
    );
    assert!(!backup.join("linked-outside.txt").exists());
    assert!(progress
        .iter()
        .any(|line| line.contains("Skipped symbolic link: linked-outside.txt")));

    let cli_destination = TempDir::new().unwrap();
    Command::cargo_bin("codex-migrate")
        .unwrap()
        .args([
            "export",
            source.path().to_str().unwrap(),
            "--output-parent",
            cli_destination.path().to_str().unwrap(),
        ])
        .assert()
        .success()
        .stdout(predicates::str::contains("skipped 1 symbolic link(s)"));
}

#[test]
fn scan_without_sqlite_uses_rollout_title_and_groups_by_project() {
    let source = TempDir::new().unwrap();
    create_rollout(
        source.path(),
        "11111111-1111-1111-1111-111111111111",
        "/old/project/demo",
        "First session",
        false,
    );
    create_rollout(
        source.path(),
        "22222222-2222-2222-2222-222222222222",
        "/old/project/demo",
        "Second session",
        true,
    );

    let catalog = codex_migrate::operations::scan_source(source.path()).unwrap();
    assert_eq!(catalog.thread_count, 2);
    assert_eq!(catalog.projects.len(), 1);
    assert_eq!(catalog.projects[0].sessions.len(), 2);
    assert!(catalog.projects[0]
        .sessions
        .iter()
        .any(|session| session.thread.title == "First session"));
    assert!(catalog.projects[0]
        .sessions
        .iter()
        .any(|session| session.thread.archived));
}

#[test]
fn doctor_detects_stale_database_path() {
    let home = TempDir::new().unwrap();
    create_codex_home(home.path(), "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
    let db = Connection::open(home.path().join("state_5.sqlite")).unwrap();
    db.execute(
        "UPDATE threads SET rollout_path='/missing/rollout.jsonl'",
        [],
    )
    .unwrap();

    Command::cargo_bin("codex-migrate")
        .unwrap()
        .args(["doctor", "--codex-home", home.path().to_str().unwrap()])
        .assert()
        .failure();
}

#[test]
fn imports_selected_thread_with_sqlite_fallback_and_rolls_back() {
    let source = TempDir::new().unwrap();
    let selected_id = "99999999-2222-3333-4444-555555555555";
    let excluded_id = "88888888-2222-3333-4444-555555555555";
    create_codex_home(source.path(), selected_id);
    create_rollout(
        source.path(),
        excluded_id,
        "/old/project/demo",
        "Excluded session",
        false,
    );

    let target = TempDir::new().unwrap();
    create_empty_state_db(target.path());
    let mapped_root = target.path().join("projects");
    let mapping = format!("/old/project={}", mapped_root.display());
    let output = Command::cargo_bin("codex-migrate")
        .unwrap()
        .env("PATH", "")
        .args([
            "import",
            source.path().to_str().unwrap(),
            "--codex-home",
            target.path().to_str().unwrap(),
            "--thread",
            selected_id,
            "--map",
            &mapping,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let transaction_id = stdout
        .lines()
        .find_map(|line| line.strip_prefix("import completed; transaction id: "))
        .unwrap();

    let db = Connection::open(target.path().join("state_5.sqlite")).unwrap();
    let (cwd, rollout): (String, String) = db
        .query_row(
            "SELECT cwd, rollout_path FROM threads WHERE id=?1",
            [selected_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        normalize(&cwd),
        normalize(mapped_root.join("demo").to_string_lossy().as_ref())
    );
    assert!(Path::new(&rollout).is_file());
    let excluded_count: i64 = db
        .query_row(
            "SELECT count(*) FROM threads WHERE id=?1",
            [excluded_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(excluded_count, 0);
    drop(db);

    let repeated = Command::cargo_bin("codex-migrate")
        .unwrap()
        .env("PATH", "")
        .args([
            "import",
            source.path().to_str().unwrap(),
            "--codex-home",
            target.path().to_str().unwrap(),
            "--thread",
            selected_id,
            "--dry-run",
            "--map",
            &mapping,
        ])
        .output()
        .unwrap();
    assert!(repeated.status.success());
    assert!(String::from_utf8_lossy(&repeated.stdout).contains("\"action\": \"skip_identical\""));

    Command::cargo_bin("codex-migrate")
        .unwrap()
        .env("PATH", "")
        .args([
            "rollback",
            transaction_id,
            "--codex-home",
            target.path().to_str().unwrap(),
        ])
        .assert()
        .success();
    let db = Connection::open(target.path().join("state_5.sqlite")).unwrap();
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM threads WHERE id=?1",
            [selected_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn history_only_uses_one_stable_project_directory() {
    let source = TempDir::new().unwrap();
    create_rollout(
        source.path(),
        "33333333-3333-3333-3333-333333333333",
        "C:/missing/project",
        "History one",
        false,
    );
    create_rollout(
        source.path(),
        "44444444-4444-4444-4444-444444444444",
        "C:/missing/project",
        "History two",
        false,
    );
    let target = TempDir::new().unwrap();
    create_empty_state_db(target.path());

    let output = Command::cargo_bin("codex-migrate")
        .unwrap()
        .args([
            "import",
            source.path().to_str().unwrap(),
            "--codex-home",
            target.path().to_str().unwrap(),
            "--dry-run",
            "--history-only",
            "C:/missing/project",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let threads = plan["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 2);
    assert_eq!(threads[0]["mapped_cwd"], threads[1]["mapped_cwd"]);
    assert!(threads[0]["mapped_cwd"]
        .as_str()
        .unwrap()
        .contains("migration_history"));
}

#[test]
fn repeated_import_repairs_visibility_and_registers_project() {
    let source = TempDir::new().unwrap();
    let id = "55555555-5555-5555-5555-555555555555";
    create_codex_home(source.path(), id);
    let target = TempDir::new().unwrap();
    create_empty_state_db(target.path());
    let mapped_root = target.path().join("projects");
    let mapped_project = mapped_root.join("demo");
    let mapping = format!("/old/project={}", mapped_root.display());

    for attempt in 0..2 {
        Command::cargo_bin("codex-migrate")
            .unwrap()
            .env("PATH", "")
            .args([
                "import",
                source.path().to_str().unwrap(),
                "--codex-home",
                target.path().to_str().unwrap(),
                "--thread",
                id,
                "--map",
                &mapping,
            ])
            .assert()
            .success();
        let db = Connection::open(target.path().join("state_5.sqlite")).unwrap();
        let (preview, thread_source, cwd): (String, String, String) = db
            .query_row(
                "SELECT preview, thread_source, cwd FROM threads WHERE id=?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(preview, "hello");
        assert_eq!(thread_source, "user");
        assert_eq!(
            normalize(&cwd),
            normalize(mapped_project.to_string_lossy().as_ref())
        );
        drop(db);
        let state: serde_json::Value = serde_json::from_slice(
            &fs::read(target.path().join(".codex-global-state.json")).unwrap(),
        )
        .unwrap();
        let current_projects = state["electron-saved-workspace-roots"].as_array().unwrap();
        assert!(current_projects.iter().any(|value| value
            .as_str()
            .is_some_and(
                |path| normalize(path) == normalize(mapped_project.to_string_lossy().as_ref())
            )));
        let current_order = state["project-order"].as_array().unwrap();
        assert!(current_order.iter().any(|value| value
            .as_str()
            .is_some_and(
                |path| normalize(path) == normalize(mapped_project.to_string_lossy().as_ref())
            )));
        let session_index = fs::read_to_string(target.path().join("session_index.jsonl")).unwrap();
        let imported_index_entry = session_index
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .find(|entry| entry["id"] == id)
            .unwrap();
        assert_eq!(imported_index_entry["thread_name"], "Test thread");
        assert!(imported_index_entry["updated_at"]
            .as_str()
            .is_some_and(|value| value.starts_with("20")));
        let rollout = fs::read_to_string(
            target
                .path()
                .join("sessions/2026/06/19")
                .join(format!("rollout-2026-06-19T12-00-00-{id}.jsonl")),
        )
        .unwrap();
        let rollout_cwd = rollout
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find_map(|value| value["payload"]["cwd"].as_str().map(str::to_owned))
            .unwrap();
        assert_eq!(
            normalize(&rollout_cwd),
            normalize(mapped_project.to_string_lossy().as_ref())
        );
        assert!(!rollout.contains("\"cwd\":\"/old/project/demo\""));
        let projects = state["electron-persisted-atom-state"]["electron-saved-workspace-roots"]
            .as_array()
            .unwrap();
        assert!(projects.iter().any(|value| value.as_str().is_some_and(
            |path| normalize(path) == normalize(mapped_project.to_string_lossy().as_ref())
        )));
        if attempt == 0 {
            let db = Connection::open(target.path().join("state_5.sqlite")).unwrap();
            db.execute(
                "UPDATE threads SET preview='', thread_source=NULL WHERE id=?1",
                [id],
            )
            .unwrap();
        }
    }
}

fn create_codex_home(home: &Path, id: &str) {
    create_empty_state_db(home);
    let rollout = create_rollout(home, id, "/old/project/demo", "Test thread", false);
    let db = Connection::open(home.join("state_5.sqlite")).unwrap();
    db.execute(
        "INSERT INTO threads (
            id, rollout_path, created_at, updated_at, source, model_provider,
            cwd, title, sandbox_policy, approval_mode, cli_version,
            first_user_message, archived
         ) VALUES (?1, ?2, 1781841600, 1781841602, 'vscode', 'openai',
                   '/old/project/demo', 'Test thread', '{}', 'on-request',
                   '0.142.0', 'hello', 0)",
        rusqlite::params![id, rollout.to_string_lossy()],
    )
    .unwrap();
}

fn create_rollout(
    home: &Path,
    id: &str,
    cwd: &str,
    title: &str,
    archived: bool,
) -> std::path::PathBuf {
    let rollout = if archived {
        home.join("archived_sessions")
            .join(format!("rollout-2026-06-19T12-00-00-{id}.jsonl"))
    } else {
        home.join("sessions")
            .join("2026")
            .join("06")
            .join("19")
            .join(format!("rollout-2026-06-19T12-00-00-{id}.jsonl"))
    };
    fs::create_dir_all(rollout.parent().unwrap()).unwrap();
    let lines = [
        json!({
            "timestamp": "2026-06-19T04:00:00Z",
            "type": "session_meta",
            "payload": {
                "id": id,
                "timestamp": "2026-06-19T04:00:00Z",
                "cwd": cwd,
                "source": "vscode",
                "model_provider": "openai",
                "cli_version": "0.142.0"
            }
        }),
        json!({
            "timestamp": "2026-06-19T04:00:01Z",
            "type": "event_msg",
            "payload": {"type": "user_message", "message": "hello"}
        }),
        json!({
            "timestamp": "2026-06-19T04:00:02Z",
            "type": "event_msg",
            "payload": {
                "type": "thread_name_updated",
                "thread_id": id,
                "thread_name": title
            }
        }),
    ];
    let content = lines
        .iter()
        .map(serde_json::Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(&rollout, content).unwrap();
    rollout
}

fn create_empty_state_db(home: &Path) {
    fs::create_dir_all(home).unwrap();
    let db = Connection::open(home.join("state_5.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS _sqlx_migrations (
            version INTEGER PRIMARY KEY,
            description TEXT NOT NULL,
            installed_on TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
            success INTEGER NOT NULL,
            checksum BLOB NOT NULL DEFAULT X'',
            execution_time INTEGER NOT NULL DEFAULT 0
         );
         INSERT OR IGNORE INTO _sqlx_migrations(version, description, success)
         VALUES (1, 'threads', 1);
         CREATE TABLE IF NOT EXISTS threads (
            id TEXT PRIMARY KEY,
            rollout_path TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            source TEXT NOT NULL,
            model_provider TEXT NOT NULL,
            cwd TEXT NOT NULL,
            title TEXT NOT NULL,
            sandbox_policy TEXT NOT NULL,
            approval_mode TEXT NOT NULL,
            tokens_used INTEGER NOT NULL DEFAULT 0,
            has_user_event INTEGER NOT NULL DEFAULT 0,
            archived INTEGER NOT NULL DEFAULT 0,
            archived_at INTEGER,
            cli_version TEXT NOT NULL DEFAULT '',
            first_user_message TEXT NOT NULL DEFAULT '',
            memory_mode TEXT NOT NULL DEFAULT 'enabled',
            model TEXT,
            reasoning_effort TEXT,
            created_at_ms INTEGER,
            updated_at_ms INTEGER
            ,thread_source TEXT
            ,preview TEXT NOT NULL DEFAULT ''
            ,recency_at INTEGER NOT NULL DEFAULT 0
            ,recency_at_ms INTEGER NOT NULL DEFAULT 0
         );",
    )
    .unwrap();
}

#[test]
fn portable_transfer_restores_project_then_registers_session_without_touching_existing_work() {
    let fixture = TempDir::new().unwrap();
    let codex = fixture.path().join("source");
    let target = fixture.path().join("target");
    let project = fixture.path().join("프로젝트");
    let path = project.join("작업");
    let destination = fixture.path().join("restore");
    fs::create_dir_all(&path).unwrap();
    fs::create_dir_all(&destination).unwrap();
    fs::write(path.join("결과.bin"), [0, 1, 255]).unwrap();
    fs::create_dir(project.join("empty")).unwrap();
    fs::write(project.join(".env"), b"synthetic").unwrap();
    fs::create_dir_all(&codex).unwrap();
    fs::write(codex.join("auth.json"), b"synthetic").unwrap();
    let source_id = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
    let target_id = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
    let old_file = create_rollout(&codex, source_id, path.to_str().unwrap(), "original", false);
    let original = fs::read(&old_file).unwrap();
    create_codex_home(&target, target_id);
    let pack = Command::cargo_bin("codex-migrate")
        .unwrap()
        .arg("pack")
        .arg(&codex)
        .arg("--project")
        .arg(&project)
        .arg("--output-parent")
        .arg(fixture.path())
        .assert()
        .success();
    let packed: serde_json::Value = serde_json::from_slice(&pack.get_output().stdout).unwrap();
    let bundle = std::path::PathBuf::from(packed["folder"].as_str().unwrap());
    assert_eq!(packed["sessions"], 1);
    assert_eq!(packed["omitted"], 1);
    assert!(!bundle.join("Projects/프로젝트/.env").exists());
    assert!(!bundle.join("Sessions/auth.json").exists());
    let moved = Command::cargo_bin("codex-migrate")
        .unwrap()
        .arg("restore")
        .arg(&bundle)
        .arg("--output-parent")
        .arg(&destination)
        .arg("--codex-home")
        .arg(&target)
        .assert()
        .success();
    let moved: serde_json::Value = serde_json::from_slice(&moved.get_output().stdout).unwrap();
    let folder = std::path::PathBuf::from(moved["folders"]["folder"].as_str().unwrap());
    let cwd = folder.join("Projects/프로젝트/작업");
    let kept_original = folder
        .join("Sessions")
        .join(old_file.strip_prefix(&codex).unwrap());
    assert_eq!(moved["session_import"]["imported"], 1);
    assert_eq!(fs::read(cwd.join("결과.bin")).unwrap(), [0, 1, 255]);
    assert!(folder.join("Projects/프로젝트/empty").is_dir());
    assert_eq!(fs::read(&kept_original).unwrap(), original);
    let db = Connection::open(target.join("state_5.sqlite")).unwrap();
    let mapped: String = db
        .query_row("SELECT cwd FROM threads WHERE id=?1", [source_id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(
        Path::new(&mapped).canonicalize().unwrap(),
        cwd.canonicalize().unwrap()
    );
    let count: usize = db
        .query_row("SELECT count(*) FROM threads", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 2);
    Command::cargo_bin("codex-migrate")
        .unwrap()
        .arg("restore")
        .arg(&bundle)
        .arg("--output-parent")
        .arg(&destination)
        .arg("--codex-home")
        .arg(&target)
        .assert()
        .failure()
        .stderr(predicates::str::contains("no sessions were changed"));
    let count: usize = db
        .query_row("SELECT count(*) FROM threads", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 2);
    drop(db);
    Command::cargo_bin("codex-migrate")
        .unwrap()
        .arg("rollback")
        .arg(moved["session_import"]["transaction_id"].as_str().unwrap())
        .arg("--codex-home")
        .arg(&target)
        .assert()
        .failure()
        .stderr(predicates::str::contains("Manual rollback is disabled"));
    let before = fs::read_dir(&destination).unwrap().count();
    fs::write(bundle.join("Projects/프로젝트/작업/결과.bin"), [3]).unwrap();
    Command::cargo_bin("codex-migrate")
        .unwrap()
        .arg("restore")
        .arg(&bundle)
        .arg("--output-parent")
        .arg(&destination)
        .arg("--files-only")
        .assert()
        .failure()
        .stderr(predicates::str::contains("Checksum mismatch"));
    assert_eq!(fs::read_dir(&destination).unwrap().count(), before);
}

#[test]
fn pack_finds_projects_in_local_sessions_and_handles_bad_rollouts_and_duplicate_names() {
    let fixture = TempDir::new().unwrap();
    let codex = fixture.path().join("codex-source");
    let alpha = fixture.path().join("team-a").join("서비스");
    let beta = fixture.path().join("team-b").join("서비스");
    let deep = alpha.join("src").join("actual");
    fs::create_dir_all(&deep).unwrap();
    fs::create_dir_all(&beta).unwrap();
    fs::write(alpha.join("Cargo.toml"), b"[workspace]\n").unwrap();
    fs::write(alpha.join("README.md"), b"root, not just the session cwd").unwrap();
    fs::write(beta.join("output.bin"), [7, 8, 9]).unwrap();
    let valid_a = create_rollout(
        &codex,
        "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
        deep.to_str().unwrap(),
        "Deep folder",
        false,
    );
    let valid_b = create_rollout(
        &codex,
        "11111111-2222-3333-4444-555555555555",
        beta.to_str().unwrap(),
        "Archived folder",
        true,
    );
    create_rollout(
        &codex,
        "bbbbbbbb-bbbb-cccc-dddd-eeeeeeeeeeee",
        fixture.path().join("no-longer-exists").to_str().unwrap(),
        "Missing folder",
        false,
    );
    fs::write(
        valid_a.parent().unwrap().join("broken-rollout.jsonl"),
        b"invalid\n",
    )
    .unwrap();
    let damaged = create_rollout(
        &codex,
        "cccccccc-2222-3333-4444-555555555555",
        deep.to_str().unwrap(),
        "Truncated tail",
        false,
    );
    use std::io::Write as _;
    fs::OpenOptions::new()
        .append(true)
        .open(&damaged)
        .unwrap()
        .write_all(b"{truncated")
        .unwrap();

    let suggestions = codex_migrate::portable::suggest_projects(&codex).unwrap();
    assert_eq!(suggestions.folders, vec![alpha.clone(), beta.clone()]);
    assert_eq!(suggestions.unmatched_sessions, 2);
    let save_to = fixture.path().join("new").join("destination");
    let command = Command::cargo_bin("codex-migrate")
        .unwrap()
        .arg("pack")
        .arg(&codex)
        .arg("--output-parent")
        .arg(&save_to)
        .assert()
        .success();
    let packed: serde_json::Value = serde_json::from_slice(&command.get_output().stdout).unwrap();
    assert_eq!(packed["projects"], 2);
    assert_eq!(packed["sessions"], 2);
    assert_eq!(packed["omitted"], 2);
    let bundle = Path::new(packed["folder"].as_str().unwrap());
    assert!(bundle.join("Projects/서비스/README.md").is_file());
    assert_eq!(
        fs::read(bundle.join("Projects/서비스 (2)/output.bin")).unwrap(),
        [7, 8, 9]
    );
    let kept = |path: &Path| {
        bundle
            .join("Sessions")
            .join(path.strip_prefix(&codex).unwrap())
    };
    assert_eq!(
        fs::read(kept(&valid_a)).unwrap(),
        fs::read(&valid_a).unwrap()
    );
    assert_eq!(
        fs::read(kept(&valid_b)).unwrap(),
        fs::read(&valid_b).unwrap()
    );
    assert!(!kept(&damaged).exists());

    let restore_to = fixture.path().join("new-restore").join("destination");
    Command::cargo_bin("codex-migrate")
        .unwrap()
        .arg("restore")
        .arg(bundle)
        .arg("--files-only")
        .arg("--output-parent")
        .arg(&restore_to)
        .assert()
        .success();
    assert_eq!(fs::read_dir(&restore_to).unwrap().count(), 1);

    let invalid = alpha.join("nested").join("must-not-be-created");
    Command::cargo_bin("codex-migrate")
        .unwrap()
        .arg("pack")
        .arg(&codex)
        .arg("--output-parent")
        .arg(&invalid)
        .assert()
        .failure();
    assert!(!alpha.join("nested").exists());
}

#[test]
fn project_selection_restores_only_matching_files_and_sessions() {
    let fixture = TempDir::new().unwrap();
    let codex = fixture.path().join("source");
    let target = fixture.path().join("target");
    let a = fixture.path().join("left").join("보고서");
    let b = fixture.path().join("right").join("보고서");
    let output_parent = fixture.path().join("restore");
    for (path, marker) in [(&a, "left"), (&b, "right")] {
        fs::create_dir_all(path.join("work")).unwrap();
        fs::write(path.join("work/result.txt"), marker).unwrap();
    }
    let a_id = "aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa";
    let b_id = "bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb";
    let existing_id = "cccccccc-3333-4333-8333-cccccccccccc";
    let a_rollout = create_rollout(&codex, a_id, a.join("work").to_str().unwrap(), "left", true);
    let b_rollout = create_rollout(
        &codex,
        b_id,
        b.join("work").to_str().unwrap(),
        "right",
        false,
    );
    create_codex_home(&target, existing_id);
    let packed = codex_migrate::portable::export(&codex, &[a, b], fixture.path()).unwrap();
    let bundle = packed.folder;
    assert_eq!(packed.sessions, 2);
    let listing = Command::cargo_bin("codex-migrate")
        .unwrap()
        .arg("list-projects")
        .arg(&bundle)
        .assert()
        .success();
    let listing: serde_json::Value = serde_json::from_slice(&listing.get_output().stdout).unwrap();
    assert_eq!(listing[0]["name"], "보고서");
    assert_eq!(listing[1]["name"], "보고서 (2)");
    let invalid = std::collections::BTreeSet::new();
    assert!(codex_migrate::portable::restore_selected(
        &bundle,
        &output_parent,
        None,
        false,
        Some(&invalid)
    )
    .is_err());
    assert!(!output_parent.exists());
    Command::cargo_bin("codex-migrate")
        .unwrap()
        .arg("restore")
        .arg(&bundle)
        .arg("--output-parent")
        .arg(&output_parent)
        .args(["--files-only", "--project", "없는 프로젝트"])
        .assert()
        .failure();
    assert!(!output_parent.exists());
    let result = Command::cargo_bin("codex-migrate")
        .unwrap()
        .arg("restore")
        .arg(&bundle)
        .arg("--output-parent")
        .arg(&output_parent)
        .arg("--codex-home")
        .arg(&target)
        .args(["--project", "보고서"])
        .assert()
        .success();
    let info: serde_json::Value = serde_json::from_slice(&result.get_output().stdout).unwrap();
    let folder = Path::new(info["folders"]["folder"].as_str().unwrap());
    assert_eq!(info["folders"]["projects"], 1);
    assert_eq!(info["folders"]["sessions"], 1);
    assert_eq!(info["session_import"]["imported"], 1);
    assert_eq!(
        fs::read(folder.join("Projects/보고서/work/result.txt")).unwrap(),
        b"left"
    );
    assert!(!folder.join("Projects/보고서 (2)").exists());
    assert!(folder
        .join("Sessions")
        .join(a_rollout.strip_prefix(&codex).unwrap())
        .exists());
    assert!(!folder
        .join("Sessions")
        .join(b_rollout.strip_prefix(&codex).unwrap())
        .exists());
    assert_eq!(
        codex_migrate::portable::list_projects(folder)
            .unwrap()
            .len(),
        1
    );
    let db = Connection::open(target.join("state_5.sqlite")).unwrap();
    for (id, want) in [(a_id, true), (b_id, false), (existing_id, true)] {
        let got: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1)",
                [id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(got, want, "{id}");
    }
    assert_eq!(
        codex_migrate::portable::list_projects(&bundle)
            .unwrap()
            .len(),
        2
    );
}
