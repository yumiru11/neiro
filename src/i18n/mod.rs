//! 国际化（i18n）：当前支持简体中文（`zh`）与英文（`en`），文案按领域拆分维护。
//!
//! 设计约定：
//! - `zh` 为默认语言，保证既有中文输出、测试断言与快照不回归；
//! - 语言优先级：`--lang` > `NEIRO_LANG` > 配置文件 `language` > 默认 `zh`；
//! - 所有面向用户的文案通过 [`tr`] / [`tr_fmt`] 或 [`t!`] / [`tf!`] 宏从文案目录读取，
//!   禁止在展示路径继续硬编码中文；协议字段、参数名、JSON 键与内容数据（歌名/歌词）不翻译；
//! - 模板参数使用 `{name}` 命名占位符，双语键集合与占位符集合由单元测试强制对齐。

use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// 支持的语言。默认简体中文；`FromStr` 同时接受带地区后缀的写法（如 `zh_CN`、`en-US`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// 简体中文（默认）
    #[default]
    Zh,
    /// English
    En,
}

impl Language {
    /// 全部支持语言，按展示顺序排列。
    pub const ALL: [Language; 2] = [Language::Zh, Language::En];

    /// 稳定的语言标识，用于配置、环境变量与目录名。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::En => "en",
        }
    }

    /// 语言自身的展示名（不随当前语言变化）。
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Zh => "简体中文",
            Self::En => "English",
        }
    }
}

impl<'de> Deserialize<'de> for Language {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = <String as Deserialize>::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

impl std::fmt::Display for Language {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for Language {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let v = s.trim().to_ascii_lowercase();
        let primary = v.split(['-', '_', '.']).next().unwrap_or("");
        match primary {
            "zh" | "chinese" | "cmn" => Ok(Self::Zh),
            "en" | "english" => Ok(Self::En),
            // 语言本身非法时无法确定目标语言，因此该诊断固定使用英文（同时给出中英语言名）。
            _ => Err(crate::i18n::tr_fmt_lang(
                Language::En,
                "err.language_invalid",
                &[("value", s)],
            )),
        }
    }
}

const ZH_FILES: &[&str] = &[
    include_str!("locales/zh/core.toml"),
    include_str!("locales/zh/cli.toml"),
    include_str!("locales/zh/domain.toml"),
    include_str!("locales/zh/tui.toml"),
];

const EN_FILES: &[&str] = &[
    include_str!("locales/en/core.toml"),
    include_str!("locales/en/cli.toml"),
    include_str!("locales/en/domain.toml"),
    include_str!("locales/en/tui.toml"),
];

static ZH_CATALOG: OnceLock<BTreeMap<&'static str, &'static str>> = OnceLock::new();
static EN_CATALOG: OnceLock<BTreeMap<&'static str, &'static str>> = OnceLock::new();
static LANGUAGE: OnceLock<Language> = OnceLock::new();

thread_local! {
    /// 线程内语言覆盖，供测试与库调用方临时切换语言（不影响其他线程）。
    static SCOPED_LANGUAGE: RefCell<Option<Language>> = const { RefCell::new(None) };
}

/// 文案总量固定且进程内只解析一次；将键与值提升为 `&'static str`，
/// 使 `Quality::label` 等返回 `&'static str` 的既有公开 API 也能直接本地化。
fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn parse_catalog(files: &[&str]) -> BTreeMap<&'static str, &'static str> {
    let mut out = BTreeMap::new();
    for file in files {
        let map: BTreeMap<String, String> =
            toml::from_str(file).unwrap_or_else(|e| panic!("内置 i18n 文案解析失败：{e}"));
        for (key, value) in map {
            if out.insert(leak(key.clone()), leak(value)).is_some() {
                panic!("内置 i18n 文案存在重复键：{key}");
            }
        }
    }
    out
}

fn catalog(lang: Language) -> &'static BTreeMap<&'static str, &'static str> {
    match lang {
        Language::Zh => ZH_CATALOG.get_or_init(|| parse_catalog(ZH_FILES)),
        Language::En => EN_CATALOG.get_or_init(|| parse_catalog(EN_FILES)),
    }
}

/// 查询指定语言的文案键是否存在。
pub fn has_key(lang: Language, key: &str) -> bool {
    catalog(lang).contains_key(key)
}

/// 当前线程生效的语言：优先线程内临时覆盖，其次进程启动阶段确定的语言，默认 [`Language::Zh`]。
pub fn language() -> Language {
    SCOPED_LANGUAGE
        .with(|cell| cell.borrow().or_else(|| LANGUAGE.get().copied()))
        .unwrap_or_default()
}

/// 在程序启动时设置进程语言（重复设置相同值视为成功）。
pub fn set_language(lang: Language) -> Result<(), Language> {
    match LANGUAGE.set(lang) {
        Ok(()) => Ok(()),
        Err(_) if language() == lang => Ok(()),
        Err(actual) => Err(actual),
    }
}

/// 临时在当前线程使用 `lang` 执行闭包，闭包结束后恢复原语言。
pub fn with_language<R>(lang: Language, f: impl FnOnce() -> R) -> R {
    let _guard = LanguageScope::enter(lang);
    f()
}

struct LanguageScope {
    previous: Option<Language>,
}

impl LanguageScope {
    fn enter(lang: Language) -> Self {
        let previous = SCOPED_LANGUAGE.with(|cell| cell.replace(Some(lang)));
        Self { previous }
    }
}

impl Drop for LanguageScope {
    fn drop(&mut self) {
        SCOPED_LANGUAGE.with(|cell| cell.replace(self.previous));
    }
}

/// 读取 `NEIRO_LANG`；未设置或为空白时返回 `Ok(None)`，非法值返回可读错误。
pub fn language_from_env() -> Result<Option<Language>, String> {
    match std::env::var("NEIRO_LANG") {
        Ok(raw) if !raw.trim().is_empty() => raw.trim().parse().map(Some),
        _ => Ok(None),
    }
}

/// 按优先级解析语言：命令行 > 环境变量 > 配置文件 > 默认中文。
pub fn resolve_language(
    cli: Option<Language>,
    config: Option<Language>,
) -> Result<Language, String> {
    if let Some(lang) = cli {
        return Ok(lang);
    }
    if let Some(lang) = language_from_env()? {
        return Ok(lang);
    }
    Ok(config.unwrap_or_default())
}

/// 按指定语言读取静态文案；缺失键回退为键名（测试环境会 panic 以尽早暴露遗漏）。
pub fn tr_lang_static(lang: Language, key: &str) -> &'static str {
    match catalog(lang).get(key) {
        Some(text) => text,
        None => {
            debug_assert!(false, "缺少 i18n 文案键：{key}（{lang}）");
            leak(key.to_owned())
        }
    }
}

/// 按当前语言读取静态文案。
pub fn tr_static(key: &str) -> &'static str {
    tr_lang_static(language(), key)
}

/// 按指定语言读取文案；缺失键回退为键名（测试环境会 panic 以尽早暴露遗漏）。
pub fn tr_lang(lang: Language, key: &str) -> String {
    tr_lang_static(lang, key).to_owned()
}

/// 按当前语言读取文案。
pub fn tr(key: &str) -> String {
    tr_lang_static(language(), key).to_owned()
}

/// 按指定语言渲染带命名占位符 `{name}` 的文案；单次扫描替换，值中的 `{...}` 不会二次展开。
pub fn tr_fmt_lang(lang: Language, key: &str, args: &[(&str, &str)]) -> String {
    render(tr_lang_static(lang, key), args)
}

/// 按当前语言渲染带命名占位符的文案。
pub fn tr_fmt(key: &str, args: &[(&str, &str)]) -> String {
    tr_fmt_lang(language(), key, args)
}

pub(crate) fn render(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push('{');
            rest = after;
            continue;
        };
        let name = &after[..end];
        if let Some((_, value)) = args.iter().find(|(k, _)| *k == name) {
            out.push_str(value);
        } else {
            out.push('{');
            out.push_str(name);
            out.push('}');
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// 读取当前语言的文案；用于静态键。
#[macro_export]
macro_rules! t {
    ($key:literal) => {
        $crate::i18n::tr($key)
    };
}

/// 读取指定语言的文案；用于带语言参数的公开 API。
#[macro_export]
macro_rules! t_lang {
    ($lang:expr, $key:literal) => {
        $crate::i18n::tr_lang($lang, $key)
    };
}

/// 读取当前语言的静态文案（`&'static str`）；用于既有返回静态字符串的展示 API。
#[macro_export]
macro_rules! t_static {
    ($key:literal) => {
        $crate::i18n::tr_static($key)
    };
}

/// 读取指定语言的静态文案（`&'static str`）。
#[macro_export]
macro_rules! t_lang_static {
    ($lang:expr, $key:literal) => {
        $crate::i18n::tr_lang_static($lang, $key)
    };
}

/// 按当前语言渲染带命名占位符的文案，例如 `tf!("cli.out.hint", "name" => title)`。
#[macro_export]
macro_rules! tf {
    ($key:literal $(, $name:literal => $value:expr)* $(,)?) => {
        $crate::i18n::tr_fmt($key, &[ $(($name, &$value.to_string())),* ])
    };
}

/// 按指定语言渲染带命名占位符的文案。
#[macro_export]
macro_rules! tf_lang {
    ($lang:expr, $key:literal $(, $name:literal => $value:expr)* $(,)?) => {
        $crate::i18n::tr_fmt_lang($lang, $key, &[ $(($name, &$value.to_string())),* ])
    };
}

/// 提取模板中的 `{name}` 占位符集合（测试用，供目录一致性校验）。
#[cfg(test)]
pub(crate) fn placeholders(template: &str) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else { break };
        *out.entry(after[..end].to_owned()).or_insert(0) += 1;
        rest = &after[end + 1..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogs_are_aligned_and_placeholders_match() {
        let zh = catalog(Language::Zh);
        let en = catalog(Language::En);
        assert!(!zh.is_empty(), "中文文案目录不能为空");
        assert_eq!(
            zh.keys().collect::<Vec<_>>(),
            en.keys().collect::<Vec<_>>(),
            "中英文文案键集合必须完全一致"
        );
        for key in zh.keys() {
            assert!(!zh[key].trim().is_empty(), "中文文案为空：{key}");
            assert!(!en[key].trim().is_empty(), "英文文案为空：{key}");
            assert_eq!(
                placeholders(zh[key]),
                placeholders(en[key]),
                "占位符不一致：{key}"
            );
        }
    }

    #[test]
    fn language_parsing_accepts_locale_tags() {
        assert_eq!("zh".parse::<Language>().unwrap(), Language::Zh);
        assert_eq!("ZH_CN.UTF-8".parse::<Language>().unwrap(), Language::Zh);
        assert_eq!("en-US".parse::<Language>().unwrap(), Language::En);
        assert!("ja".parse::<Language>().is_err());
    }

    #[test]
    fn scoped_language_restores_previous_value() {
        let before = language();
        with_language(Language::En, || assert_eq!(language(), Language::En));
        assert_eq!(language(), before);
    }

    #[test]
    fn render_replaces_named_placeholders_once() {
        let out = render("a={x} b={y}", &[("x", "{y}"), ("y", "2")]);
        assert_eq!(out, "a={y} b=2");
    }
}
