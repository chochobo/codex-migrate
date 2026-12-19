//! Presentation-only translation for core messages shared with the CLI.
//! Keep raw error details in the log; never translate file names or user content.
use crate::settings::LanguagePreference;

pub fn merge_reason(lang: LanguagePreference, message: &str) -> &str {
    use LanguagePreference::{Chinese, Korean};
    let (ko, zh) = match message {
        "thread UUID is not present" => {
            ("대상에 같은 세션 ID가 없습니다.", "目标中没有同一会话 ID。")
        }
        "source and target hashes match" => {
            ("원본과 대상의 내용이 같습니다.", "源和目标的内容相同。")
        }
        "source and target differ only by mapped cwd metadata" => (
            "프로젝트 경로만 다르고 대화 기록은 같습니다.",
            "项目路径不同，但对话记录相同。",
        ),
        "target rollout is a normalized prefix of source"
        | "target rollout is a byte-for-byte prefix of source" => (
            "원본에 더 최신 기록이 있어 원본을 사용합니다.",
            "源会话的记录更新，将使用源记录。",
        ),
        "source rollout is a normalized prefix of target"
        | "source rollout is a byte-for-byte prefix of target" => (
            "대상에 더 최신 기록이 있어 기존 기록을 유지합니다.",
            "目标会话的记录更新，将保留目标记录。",
        ),
        "same UUID has divergent rollout content" => (
            "세션 ID는 같지만 대화 기록이 서로 다릅니다.",
            "会话 ID 相同，但对话记录已分叉。",
        ),
        _ => return message,
    };
    match lang {
        Korean => ko,
        Chinese => zh,
        _ => message,
    }
}

pub fn progress(lang: LanguagePreference, message: &str) -> String {
    if lang != LanguagePreference::Korean {
        return message.to_owned();
    }
    let translated = match message {
        "Scanning source Codex folder" => "원본 Codex 폴더를 확인하는 중",
        "Creating rollback snapshot" => "롤백용 백업을 만드는 중",
        "Synchronizing Codex session index" => "Codex 세션 목록을 동기화하는 중",
        "Registering projects in Codex Desktop" => "Codex 데스크톱에 프로젝트를 등록하는 중",
        "Validating imported threads" => "가져온 세션을 검증하는 중",
        "Import failed; restoring rollback snapshot" => "가져오기에 실패해 이전 상태를 복원하는 중",
        "Import completed" => "가져오기 완료",
        _ => {
            for (prefix, label) in [
                ("Copying all contents from ", "폴더 복사 중"),
                ("Created ", "폴더 생성 완료"),
                ("Skipped symbolic link: ", "심볼릭 링크 제외"),
                ("Refreshing Codex index for ", "Codex 세션 목록 갱신 중"),
                ("Importing ", "가져오는 중"),
            ] {
                if let Some(value) = message.strip_prefix(prefix) {
                    return format!("{label}: {value}");
                }
            }
            if let Some(value) = message
                .strip_prefix("Copied ")
                .and_then(|s| s.strip_suffix(" files"))
            {
                return format!("파일 {value}개 복사 완료");
            }
            if let Some(value) = message
                .strip_prefix("Skipped ")
                .and_then(|s| s.strip_suffix(" symbolic links"))
            {
                return format!("심볼릭 링크 {value}개 제외");
            }
            return message.to_owned();
        }
    };
    translated.to_owned()
}

pub fn error_summary(lang: LanguagePreference, message: &str) -> String {
    if lang != LanguagePreference::Korean {
        return message.to_owned();
    }
    let summary = match message {
        "Choose at least one project folder" => "프로젝트 폴더를 하나 이상 선택하세요.",
        "Codex is still running. Close the Codex desktop app and all Codex CLI sessions, then retry" => "Codex가 실행 중입니다. Codex 앱과 명령줄에서 실행 중인 Codex를 모두 종료하고 다시 시도하세요.",
        "Select at least one project to restore" => "복원할 프로젝트를 하나 이상 선택하세요.",
        "Restore outside the bundle" => "이관 폴더 바깥에 있는 위치를 선택해 복원하세요.",
        "Missing bundle manifest" => "이관 목록 파일이 없습니다. 이관 폴더 자체를 선택했는지 확인하세요.",
        "Unsupported bundle" => "지원하지 않는 형식의 이관 폴더입니다.",
        "Path is not Unicode" => "이 경로 이름을 읽을 수 없습니다.",
        "Project name is not Unicode" => "프로젝트 폴더 이름을 읽을 수 없습니다.",
        "Invalid path" | "Invalid project name" | "Expected a relative path" => "이관 폴더에 올바르지 않은 경로가 있습니다.",
        "Duplicate project name" | "Duplicate original project path" | "Duplicate original project alias" => "이관 목록에 중복된 프로젝트 폴더 또는 경로가 있습니다.",
        "Unsupported session ID" | "Invalid or duplicate source session identifier" => "원본에 지원하지 않는 형식이거나 중복된 세션 ID가 있습니다.",
        "Duplicate source session ID" => "원본에 같은 ID를 가진 세션이 두 개 이상 있습니다.",
        "Incorrect number of original session files" => "이관 목록에 적힌 세션 수와 실제 파일 수가 다릅니다.",
        "Session already exists at the destination; no sessions were changed" => "대상에 동일한 세션이 있어 등록을 중단했습니다. 기존 세션은 변경하지 않았습니다.",
        "state database was not found" => "Codex 상태 데이터베이스를 찾을 수 없습니다.",
        "config directory unavailable" => "설정 폴더를 찾을 수 없습니다.",
        _ => {
            for (prefix, label) in [
                ("Choose a specific project folder and put the bundle outside it: ", "개별 프로젝트 폴더를 선택하고 이관 폴더를 그 바깥에 저장하세요"),
                ("Project folders overlap: ", "선택한 프로젝트 폴더가 서로 포함되어 있습니다"),
                ("Two projects have the same folder name: ", "폴더 이름이 같은 프로젝트가 두 개 있습니다"),
                ("Checksum mismatch: ", "파일 무결성 검사에 실패했습니다"),
                ("Missing directory: ", "폴더가 없습니다"),
                ("Missing project directory: ", "프로젝트 폴더가 없습니다"),
                ("Duplicate bundle path: ", "이관 목록에 중복된 경로가 있습니다"),
                ("Unexpected bundle entry: ", "이관 목록에 예상치 못한 항목이 있습니다"),
                ("Link or special file not allowed: ", "이관 폴더의 링크나 특수 파일은 복원할 수 없습니다"),
            ] {
                if let Some(value) = message.strip_prefix(prefix) {
                    return format!("{label}: {value}");
                }
            }
            if let Some(path) = message.strip_suffix(" is not a Codex folder and contains no Codex_backup/Codex/.codex child") {
                return format!("Codex 데이터 폴더를 찾을 수 없습니다. 원본 경로를 확인하세요: {path}");
            }
            if message.contains("os error 2)") || message.contains("os error 3)") {
                return "필요한 파일이나 폴더를 찾을 수 없습니다. 원본과 저장 위치를 확인하세요. 자세한 원인은 로그에 있습니다.".to_owned();
            }
            if message.contains("os error 13)") || (cfg!(windows) && message.contains("os error 5)")) {
                return "파일 또는 폴더에 접근할 권한이 없습니다. 자세한 원인은 로그에 있습니다.".to_owned();
            }
            return "작업을 마치지 못했습니다. 정확한 원인과 경로는 상세 로그에서 확인하세요.".to_owned();
        }
    };
    summary.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use LanguagePreference::{English, Korean};
    #[test]
    fn translates_wrapper_but_preserves_user_title_and_path() {
        let path = r"C:\工作\Path";
        assert_eq!(
            progress(Korean, &format!("Created {path}")),
            format!("폴더 생성 완료: {path}")
        );
        assert_eq!(
            progress(Korean, "Importing Import completed"),
            "가져오는 중: Import completed"
        );
        assert_eq!(
            error_summary(Korean, &format!("Checksum mismatch: {path}")),
            format!("파일 무결성 검사에 실패했습니다: {path}")
        );
        assert_eq!(
            error_summary(English, "Unsupported bundle"),
            "Unsupported bundle"
        );
        assert_eq!(
            merge_reason(Korean, "thread UUID is not present"),
            "대상에 같은 세션 ID가 없습니다."
        );
    }
}
