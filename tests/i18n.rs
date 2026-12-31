//! i18n 语言解析、文案目录与中英双语输出测试（全部离线）。

use neiro::i18n::{self, Language};
use neiro::platform::Platform;
use neiro::quality::Quality;
use neiro::tui::state::App;
use neiro::tui::ui::render;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;
use unicode_width::UnicodeWidthStr;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_neiro")
}

fn output_str(out: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn isolated_home(dir: &Path) -> std::ffi::OsString {
    std::env::join_paths([dir]).unwrap_or_else(|_| dir.as_os_str().to_os_string())
}

fn render_buf(app: &App, w: u16, h: u16) -> Buffer {
    let backend = TestBackend::new(w, h);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| render(f, app)).unwrap();
    terminal.backend().buffer().clone()
}

fn buf_to_string(buf: &Buffer) -> String {
    let mut lines = Vec::new();
    for y in 0..buf.area.height {
        let mut line = String::new();
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf.cell((x, y)).unwrap().symbol();
            line.push_str(sym);
            let width = UnicodeWidthStr::width(sym).max(1) as u16;
            x += width;
        }
        lines.push(line.trim_end().to_owned());
    }
    lines.join("\n")
}

#[test]
fn help_follows_cli_lang_and_env_lang() {
    let en = Command::new(bin())
        .args(["--lang", "en-US", "--help"])
        .output()
        .unwrap();
    assert!(en.status.success());
    let (stdout, _) = output_str(&en);
    assert!(stdout.contains("Interface language"), "{stdout}");
    assert!(
        stdout.contains("neiro is a pure-Rust Kugou protocol client"),
        "{stdout}"
    );
    assert!(stdout.contains("Download and export audio"), "{stdout}");
    assert!(!stdout.contains("酷狗音乐 / 酷狗概念版"), "{stdout}");

    let download = Command::new(bin())
        .args(["download", "--lang", "en-US", "--help"])
        .output()
        .unwrap();
    assert!(download.status.success());
    let (stdout, _) = output_str(&download);
    assert!(stdout.contains("Output container/format"), "{stdout}");
    assert!(stdout.contains("Client platform identity"), "{stdout}");
    assert!(
        !stdout
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
        "{stdout}"
    );

    let short = Command::new(bin())
        .args(["--lang", "en", "-h"])
        .output()
        .unwrap();
    assert!(short.status.success());
    assert!(
        output_str(&short).0.contains("Kugou Music / Kugou Concept"),
        "{:?}",
        output_str(&short).0
    );

    // `--help` 在解析前即按 NEIRO_LANG 本地化，无需显式 --lang。
    let env_out = Command::new(bin())
        .env("NEIRO_LANG", "en-US")
        .arg("--help")
        .output()
        .unwrap();
    assert!(env_out.status.success());
    assert!(output_str(&env_out).0.contains("Interface language"));

    let zh = Command::new(bin())
        .env("NEIRO_LANG", "en")
        .args(["--lang", "zh", "--help"])
        .output()
        .unwrap();
    assert!(zh.status.success());
    let (stdout, _) = output_str(&zh);
    assert!(stdout.contains("界面语言"), "{stdout}");
    assert!(
        stdout.contains("neiro 是一个纯 Rust 实现的酷狗协议客户端"),
        "{stdout}"
    );
}

#[test]
fn status_and_config_language_are_localized() {
    let tmp = TempDir::new().unwrap();
    let cfg = tmp.path().join("config.toml");
    let sess = tmp.path().join("session.json");
    let home = isolated_home(tmp.path());
    std::fs::write(&cfg, "language = \"zh\"\n").unwrap();

    let en = Command::new(bin())
        .env("HOME", &home)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "--session-file",
            sess.to_str().unwrap(),
            "--lang",
            "en-US",
            "status",
            "--offline",
        ])
        .output()
        .unwrap();
    assert!(en.status.success(), "{:?}", output_str(&en));
    let (stdout, _) = output_str(&en);
    assert!(stdout.contains("Platform     :"), "{stdout}");
    assert!(stdout.contains("Not logged in"), "{stdout}");
    assert!(!stdout.contains("平台身份"), "{stdout}");

    std::fs::write(&cfg, "language = \"en\"\n").unwrap();
    let from_cfg = Command::new(bin())
        .env("HOME", &home)
        .env_remove("NEIRO_LANG")
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "--session-file",
            sess.to_str().unwrap(),
            "status",
            "--offline",
        ])
        .output()
        .unwrap();
    assert!(from_cfg.status.success());
    assert!(output_str(&from_cfg).0.contains("Not logged in"));
}

#[test]
fn invalid_env_language_reports_readable_error() {
    let out = Command::new(bin())
        .env("NEIRO_LANG", "ja")
        .arg("--help")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let (_, stderr) = output_str(&out);
    assert!(stderr.contains("Unsupported language"), "{stderr}");
    assert!(stderr.contains("zh") && stderr.contains("en"), "{stderr}");
}

#[test]
fn error_display_and_domain_labels_switch_language() {
    let err = neiro::Error::InvalidArgument("bad value".into());
    assert!(i18n::with_language(Language::Zh, || err.to_string()).contains("参数错误"));
    assert!(i18n::with_language(Language::En, || err.to_string()).contains("Invalid argument"));
    assert!(err.message(Language::En).starts_with("Invalid argument"));

    assert_eq!(
        i18n::with_language(Language::En, || Quality::Flac.label()),
        "FLAC Lossless"
    );
    assert_eq!(Quality::Flac.label(), "FLAC 无损");
    assert_eq!(
        i18n::with_language(Language::En, || Quality::ViperAtmos.short_label()),
        "Surround"
    );
    assert_eq!(
        i18n::with_language(Language::En, || Platform::Standard.app_name()),
        "Kugou Music app"
    );
    assert_eq!(Platform::Standard.app_name(), "酷狗音乐 App");
}

#[test]
fn tui_renders_english_without_chinese_chrome() {
    let cfg = neiro::config::AppConfig::default();
    let text = i18n::with_language(Language::En, || {
        let app = App::new(&cfg);
        buf_to_string(&render_buf(&app, 120, 34))
    });
    assert!(text.contains("Search") || text.contains("Queue"), "{text}");
    assert!(
        !text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
        "英文 TUI 不应出现中文文案：\n{text}"
    );
    let zh_text = i18n::with_language(Language::Zh, || {
        let app = App::new(&cfg);
        buf_to_string(&render_buf(&app, 120, 34))
    });
    assert!(
        zh_text.contains("搜索") || zh_text.contains("队列"),
        "{zh_text}"
    );

    // 帮助弹窗与导出弹窗包含最多文案，验证英文布局无中文残留。
    i18n::with_language(Language::En, || {
        let mut app = App::new(&cfg);
        app.modal = Some(neiro::tui::state::Modal::Help);
        let help = buf_to_string(&render_buf(&app, 120, 34));
        assert!(help.contains("Keyboard Shortcuts"), "{help}");
        assert!(
            !help.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "英文帮助弹窗残留中文：\n{help}"
        );

        app.modal = Some(neiro::tui::state::Modal::ExportConfig {
            draft: neiro::tui::state::ExportSettings::from_config(&cfg),
            cursor: 0,
            edit_dir: false,
            dir_buf: String::new(),
            dir_cursor: 0,
            targets: Vec::new(),
        });
        let export = buf_to_string(&render_buf(&app, 85, 24));
        assert!(export.contains("Export"), "{export}");
        assert!(
            !export
                .chars()
                .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "英文导出弹窗残留中文：\n{export}"
        );
    });
}

#[test]
fn clap_catalog_keys_match_command_tree() {
    use clap::Command;
    use std::collections::{BTreeMap, BTreeSet};

    fn walk(
        cmd: &Command,
        name: &str,
        commands: &mut BTreeSet<String>,
        args: &mut BTreeSet<String>,
    ) {
        commands.insert(name.to_owned());
        for arg in cmd.get_arguments() {
            args.insert(format!("{name}::{}", arg.get_id().as_str()));
        }
        for sub in cmd.get_subcommands() {
            walk(sub, sub.get_name(), commands, args);
        }
    }

    let mut commands = BTreeSet::new();
    let mut args = BTreeSet::new();
    walk(
        &neiro::cli::localized_command(Language::Zh),
        "neiro",
        &mut commands,
        &mut args,
    );

    let zh: BTreeMap<String, String> =
        toml::from_str(include_str!("../src/i18n/locales/zh/cli.toml")).unwrap();
    for key in zh.keys() {
        let parts: Vec<&str> = key.split('.').collect();
        match parts.as_slice() {
            ["cli", "cmd", sub, "arg", id] => assert!(
                args.contains(&format!("{sub}::{id}")),
                "陈旧的 clap 参数文案键：{key}"
            ),
            ["cli", "cmd", sub] => {
                assert!(commands.contains(*sub), "陈旧的 clap 子命令文案键：{key}")
            }
            ["cli", "arg", id] => assert!(
                args.iter().any(|a| a.ends_with(&format!("::{id}"))),
                "陈旧的 clap 全局参数文案键：{key}"
            ),
            _ => {}
        }
    }
}

#[test]
fn every_clap_argument_is_localized_in_both_languages() {
    use clap::Command;

    fn collect(
        cmd: &Command,
        path: String,
        out: &mut Vec<(String, Option<String>, Option<String>)>,
    ) {
        out.push((
            path.clone(),
            cmd.get_about().map(|s| s.to_string()),
            cmd.get_long_about().map(|s| s.to_string()),
        ));
        for arg in cmd.get_arguments() {
            out.push((
                format!("{path}::{}", arg.get_id().as_str()),
                arg.get_help().map(|s| s.to_string()),
                arg.get_long_help().map(|s| s.to_string()),
            ));
        }
        for sub in cmd.get_subcommands() {
            collect(sub, format!("{path}::{}", sub.get_name()), out);
        }
    }

    let zh = neiro::cli::localized_command(Language::Zh);
    let en = neiro::cli::localized_command(Language::En);
    let mut zh_items = Vec::new();
    let mut en_items = Vec::new();
    collect(&zh, "neiro".into(), &mut zh_items);
    collect(&en, "neiro".into(), &mut en_items);
    assert_eq!(zh_items.len(), en_items.len());
    for ((zpath, _, _), (epath, eabout, elong)) in zh_items.iter().zip(en_items.iter()) {
        assert_eq!(zpath, epath);
        assert!(
            eabout.is_some() || elong.is_some() || epath.ends_with("::neiro"),
            "英文帮助缺失：{epath}"
        );
        for text in [eabout, elong].into_iter().flatten() {
            assert!(
                !text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "英文帮助中残留中文：{epath} -> {text}"
            );
        }
    }
}
