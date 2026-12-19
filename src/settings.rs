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
    // Use the display language on Windows and macOS. Region and shell locale
    // can legitimately differ from the language selected for applications.
    if let Some(language) = platform_language() {
        return language;
    }
    let environment_locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|locale| {
            let value = locale.trim().to_ascii_lowercase();
            !value.is_empty() && value != "c" && value != "posix" && !value.starts_with("c.")
        });
    let locale = environment_locale.unwrap_or_default();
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

#[cfg(target_os = "macos")]
fn platform_language() -> Option<LanguagePreference> {
    let output = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let languages = String::from_utf8_lossy(&output.stdout);
    first_apple_language(&languages).map(language_for_locale)
}

// defaults prints the property-list array as a parenthesized list.
#[cfg(any(target_os = "macos", test))]
fn first_apple_language(languages: &str) -> Option<&str> {
    let languages = languages.trim().strip_prefix('(')?;
    let first = languages.split([',', ')']).next()?.trim().trim_matches('"');
    (!first.is_empty()).then_some(first)
}

#[cfg(target_os = "windows")]
fn platform_language() -> Option<LanguagePreference> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    // SAFETY: no parameters, pointers or caller-owned state; returns a LANGID.
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    match lang_id & 0x03ff {
        0 => None,
        0x12 => Some(LanguagePreference::Korean),
        0x04 => Some(LanguagePreference::Chinese),
        _ => Some(LanguagePreference::English),
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn platform_language() -> Option<LanguagePreference> {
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
    fn apple_language_list_uses_first_preference() {
        assert_eq!(
            first_apple_language("(\n    \"ko-KR\",\n    \"en-US\"\n)"),
            Some("ko-KR")
        );
        assert_eq!(first_apple_language("(en, ko)"), Some("en"));
        assert_eq!(first_apple_language("()"), None);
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
