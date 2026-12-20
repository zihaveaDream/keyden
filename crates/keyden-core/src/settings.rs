//! 应用设置（settings.json），对应原版 UserDefaults 中的用户偏好项

use serde::{Deserialize, Serialize};

use crate::paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

impl Default for ThemeMode {
    fn default() -> Self {
        ThemeMode::System
    }
}

impl ThemeMode {
    pub fn parse(s: &str) -> Self {
        match s {
            "light" => ThemeMode::Light,
            "dark" => ThemeMode::Dark,
            _ => ThemeMode::System,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Language {
    System,
    En,
    #[serde(rename = "zh-CN")]
    ZhCn,
}

impl Default for Language {
    fn default() -> Self {
        Language::System
    }
}

impl Language {
    pub fn parse(s: &str) -> Self {
        match s {
            "en" => Language::En,
            "zh-CN" => Language::ZhCn,
            _ => Language::System,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Language::System => "system",
            Language::En => "en",
            Language::ZhCn => "zh-CN",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default)]
    pub theme: ThemeMode,
    #[serde(default)]
    pub language: Language,
    /// 默认热键（兼容旧版 accelerator 字符串格式）
    #[serde(default = "default_hotkey")]
    pub hotkey_accel: String,
    #[serde(default = "default_true")]
    pub hotkey_enabled: bool,
    /// 保管库保存后自动推送 Gist（默认开，对齐原版 @AppStorage 默认值）
    #[serde(default = "default_true")]
    pub auto_sync: bool,
    /// 网络代理（http://host:port）；空 = 自动（读环境变量）
    #[serde(default)]
    pub proxy: String,
    /// 界面字体缩放（0.85 ~ 1.30，1.0 = 100%）
    #[serde(default = "default_font_scale")]
    pub font_scale: f64,
    /// 列表排序：manual（手动拖拽）| name（按名称字母序）
    #[serde(default = "default_sort_mode")]
    pub sort_mode: String,
    /// 用户上次手动调整的窗口尺寸（逻辑像素；0 = 未自定义，按字号等比）
    #[serde(default)]
    pub window_width: f64,
    #[serde(default)]
    pub window_height: f64,
}

fn default_font_scale() -> f64 {
    1.0
}

fn default_sort_mode() -> String {
    "manual".to_string()
}

fn default_hotkey() -> String {
    "Ctrl+Shift+K".to_string()
}

fn default_true() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: ThemeMode::System,
            language: Language::System,
            hotkey_accel: default_hotkey(),
            hotkey_enabled: true,
            auto_sync: true,
            proxy: String::new(),
            font_scale: default_font_scale(),
            sort_mode: default_sort_mode(),
            window_width: 0.0,
            window_height: 0.0,
        }
    }
}

impl Settings {
    pub fn load() -> Settings {
        let path = paths::settings_file();
        let Ok(content) = std::fs::read_to_string(path) else {
            return Settings::default();
        };
        serde_json::from_str(&content).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), std::io::Error> {
        paths::ensure_app_dir()?;
        let path = paths::settings_file();
        let tmp = path.with_extension("tmp");
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, &path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_roundtrip() {
        let s = Settings::default();
        assert_eq!(s.hotkey_accel, "Ctrl+Shift+K");
        assert!(s.hotkey_enabled);
        assert!(s.auto_sync);
        assert_eq!(s.theme, ThemeMode::System);

        let json = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.theme, ThemeMode::System);
        assert_eq!(back.language, Language::System);
    }

    #[test]
    fn partial_json_fills_defaults() {
        // 旧版本设置文件只有部分字段
        let json = r#"{"theme": "dark"}"#;
        let s: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(s.theme, ThemeMode::Dark);
        assert_eq!(s.hotkey_accel, "Ctrl+Shift+K");
        assert!(s.auto_sync);
    }
}
