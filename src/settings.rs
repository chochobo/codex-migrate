use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LanguagePreference {
    System,
    Chinese,
    Korean,
    English,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub language: LanguagePreference,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            language: LanguagePreference::System,
        }
    }
}

impl AppSettings {
    pub fn load() -> Self {
        settings_path()
            .and_then(|path| fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path =
            settings_path().ok_or_else(|| anyhow::anyhow!("config directory unavailable"))?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        fs::rename(temporary, path)?;
        Ok(())
    }
}

impl LanguagePreference {
    pub fn resolve(self, system: Self) -> Self {
        match (self, system) {
            (Self::System, Self::System) => Self::English,
            (Self::System, system) => system,
            (explicit, _) => explicit,
        }
    }
}

pub fn system_language() -> LanguagePreference {
    let environment_locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|locale| {
            let value = locale.trim().to_ascii_lowercase();
            !value.is_empty() && value != "c" && value != "posix" && !value.starts_with("c.")
        });
    let locale = environment_locale
        .or_else(platform_locale)
        .unwrap_or_default();
    language_for_locale(&locale)
}

fn language_for_locale(locale: &str) -> LanguagePreference {
    let normalized = locale.trim().to_ascii_lowercase();
    let primary = normalized
        .split(['-', '_', '.', '@'])
        .next()
        .unwrap_or_default();
    match primary {
        "ko" => LanguagePreference::Korean,
        "zh" => LanguagePreference::Chinese,
        _ => LanguagePreference::English,
    }
}

fn platform_locale() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("defaults")
            .args(["read", "-g", "AppleLocale"])
            .output()
            .ok()?;
        return Some(String::from_utf8_lossy(&output.stdout).trim().to_owned());
    }
    #[cfg(target_os = "windows")]
    {
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", "(Get-Culture).Name"])
            .output()
            .ok()?;
        return Some(String::from_utf8_lossy(&output.stdout).trim().to_owned());
    }
    #[allow(unreachable_code)]
    None
}

fn settings_path() -> Option<PathBuf> {
    dirs::config_dir().map(|path| path.join("codex-migrate").join("settings.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_matching_is_language_aware() {
        use LanguagePreference::*;
        for locale in ["ko", "ko-KR", "ko_KR.UTF-8", " KO-kr ", "ko_KR@variant"] {
            assert_eq!(language_for_locale(locale), Korean);
        }
        assert_eq!(language_for_locale("zh-Hans-CN"), Chinese);
        assert_eq!(language_for_locale("en_CN"), English);
        assert_eq!(language_for_locale("kok-IN"), English);
        assert_eq!(language_for_locale("C.UTF-8"), English);
    }

    #[test]
    fn explicit_language_overrides_system_and_roundtrips() {
        use LanguagePreference::*;
        assert_eq!(System.resolve(Korean), Korean);
        assert_eq!(English.resolve(Korean), English);
        assert_eq!(Korean.resolve(Chinese), Korean);
        assert_eq!(serde_json::to_string(&Korean).unwrap(), "\"korean\"");
        assert_eq!(
            serde_json::from_str::<LanguagePreference>("\"english\"").unwrap(),
            English
        );
    }
}
