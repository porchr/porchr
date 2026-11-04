//! porchr 사용자 설정 (`~/.config/porchr/config.toml`). 파일이 없으면 기본값이다. 코어는 이 파일을 만들지 않는다.
//!
//! ```toml
//! [claude]
//! # 비워 두면 Claude settings.json을 따른다 (기본, ADR-0009)
//! # default_permission_mode = "auto"   # acceptEdits | auto | bypassPermissions | manual | dontAsk | plan
//! # 턴이 끝나면 다음 질문을 짐작해 입력창에 흐리게 보인다 (claude --prompt-suggestions). 같은 모델로 만들어 사용량이
//! # 조금 더 든다. 기본 true (사용자 결정 2026-11-04, ui-overhaul.md 17장)
//! # prompt_suggestions = false
//! ```

use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub claude: ClaudeConfig,
    /// porchr-ui의 설정 (플러그인 등). 코어는 읽지 않는다
    #[serde(default)]
    #[allow(dead_code)]
    pub ui: Option<toml::Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaudeConfig {
    pub default_permission_mode: Option<String>,
    pub prompt_suggestions: Option<bool>,
}

impl ClaudeConfig {
    /// 다음 질문 추천을 켜나 (기본 켬)
    pub fn prompt_suggestions(&self) -> bool {
        self.prompt_suggestions.unwrap_or(true)
    }
}

pub fn load(path: &Path) -> Result<Config> {
    match std::fs::read_to_string(path) {
        Ok(s) => toml::from_str(&s).with_context(|| format!("설정 파일을 읽을 수 없다: {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(e).with_context(|| format!("설정 파일을 열 수 없다: {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_default() {
        let c = load(Path::new("/nonexistent/porchr/config.toml")).unwrap();
        assert!(c.claude.default_permission_mode.is_none());
        assert!(c.claude.prompt_suggestions(), "다음 질문 추천은 기본 켬");
        let c: Config = toml::from_str("[claude]\nprompt_suggestions = false\n").unwrap();
        assert!(!c.claude.prompt_suggestions());
    }

    #[test]
    fn parses_permission_mode_and_rejects_typos() {
        let c: Config = toml::from_str("[claude]\ndefault_permission_mode = \"auto\"\n").unwrap();
        assert_eq!(c.claude.default_permission_mode.as_deref(), Some("auto"));
        assert!(toml::from_str::<Config>("[claude]\ndefault_permision_mode = \"auto\"\n").is_err());
    }
}
