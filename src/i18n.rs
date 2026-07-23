//! Minimal i18n: English + Simplified Chinese, loaded from the bundled locale JSON.

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    ZhCn,
}

impl Lang {
    pub fn label(&self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::ZhCn => "中文",
        }
    }
}

pub struct I18n {
    pub lang: Lang,
    en: HashMap<String, String>,
    zh: HashMap<String, String>,
}

impl I18n {
    pub fn new(lang: Lang) -> Self {
        let en: HashMap<String, String> =
            serde_json::from_str(include_str!("../resources/i18n/locale_en.json"))
                .expect("locale_en.json is valid");
        let zh: HashMap<String, String> =
            serde_json::from_str(include_str!("../resources/i18n/locale_zh_CN.json"))
                .expect("locale_zh_CN.json is valid");
        Self { lang, en, zh }
    }

    /// Translate a key, falling back to English then to the key itself.
    pub fn t(&self, key: &str) -> String {
        let table = match self.lang {
            Lang::En => &self.en,
            Lang::ZhCn => &self.zh,
        };
        table
            .get(key)
            .or_else(|| self.en.get(key))
            .cloned()
            .unwrap_or_else(|| key.to_string())
    }
}

/// Best-effort detection from the system locale.
pub fn detect_lang() -> Lang {
    let locale = std::env::var("LANG")
        .or_else(|_| std::env::var("LC_ALL"))
        .unwrap_or_default()
        .to_lowercase();
    if locale.starts_with("zh") {
        Lang::ZhCn
    } else {
        Lang::En
    }
}
