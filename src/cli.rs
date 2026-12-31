//! 命令行参数定义与 CLI 子命令实现。

use crate::api::{KugouClient, QrEvent};
use crate::config::{AppConfig, ChannelMode, NerdFontMode, OutputFormat, default_session_path};
use crate::downloader::{DownloadEvent, JobOverrides, download_one, summary_from_results};
use crate::error::{Error, Result};
use crate::i18n::{self, Language, has_key, resolve_language, tr_lang, tr_lang_static};
use crate::model::QualityAccess;
use crate::platform::Platform;
use crate::qr::{render_qr_ansi, render_qr_plain, save_qr_png};
use crate::quality::QualitySelection;
use crate::session::SessionStore;
use crate::{t, tf};
use clap::{Args, Command as ClapCommand, CommandFactory, FromArgMatches, Parser, Subcommand};
use futures_util::StreamExt;
use std::ffi::OsString;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Parser)]
#[command(name = "neiro", version)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,

    #[command(subcommand)]
    pub command: Option<Command>,
}

/// 按指定语言构建 clap 命令树，覆盖派生属性中的默认中文帮助文案。
pub fn localized_command(lang: Language) -> ClapCommand {
    localize_command(Cli::command(), lang)
}

fn localize_command(cmd: ClapCommand, lang: Language) -> ClapCommand {
    let mut cmd = cmd;
    if cmd.get_name() == "neiro" {
        if has_key(lang, "cli.about") {
            cmd = cmd
                .about(tr_lang_static(lang, "cli.about"))
                .long_about(None::<&'static str>);
        }
        if has_key(lang, "cli.long_about") {
            cmd = cmd.long_about(tr_lang_static(lang, "cli.long_about"));
        }
        if has_key(lang, "cli.after_help") {
            cmd = cmd.after_help(tr_lang_static(lang, "cli.after_help"));
        }
    }
    let cmd_name = cmd.get_name().to_owned();
    cmd = cmd.mut_args(|arg| {
        let id = arg.get_id().as_str().to_owned();
        let scoped = format!("cli.cmd.{cmd_name}.arg.{id}");
        let shared = format!("cli.arg.{id}");
        if has_key(lang, &scoped) {
            arg.help(tr_lang(lang, &scoped))
                .long_help(None::<&'static str>)
        } else if has_key(lang, &shared) {
            arg.help(tr_lang(lang, &shared))
                .long_help(None::<&'static str>)
        } else {
            arg
        }
    });
    cmd = cmd.mut_subcommands(|sub| {
        let key = format!("cli.cmd.{}", sub.get_name());
        if has_key(lang, &key) {
            sub.about(tr_lang(lang, &key))
                .long_about(None::<&'static str>)
        } else {
            sub
        }
    });
    cmd.mut_subcommands(|sub| localize_command(sub, lang))
}

fn read_config_language(path: Option<&std::path::Path>) -> Option<Language> {
    let path = path
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::config::default_config_path);
    let text = std::fs::read_to_string(path).ok()?;
    let value: toml::Value = toml::from_str(&text).ok()?;
    value.get("language")?.as_str()?.parse().ok()
}

/// 在 clap 解析前从原始 argv 预扫描语言与 `--config` 路径，使 `--help` 也按目标语言输出。
pub fn init_language() -> std::result::Result<Language, String> {
    let args: Vec<OsString> = std::env::args_os().collect();
    let mut cli_lang = None;
    let mut config_path: Option<std::path::PathBuf> = None;
    let mut iter = args
        .iter()
        .skip(1)
        .map(|s| s.to_string_lossy().into_owned());
    let mut after_separator = false;
    while let Some(arg) = iter.next() {
        if after_separator {
            break;
        }
        if arg == "--" {
            after_separator = true;
        } else if let Some(val) = arg
            .strip_prefix("--lang=")
            .or_else(|| arg.strip_prefix("--language="))
        {
            cli_lang = Some(val.parse().map_err(|e: String| e)?);
        } else if arg == "--lang" || arg == "--language" {
            if let Some(val) = iter.next() {
                cli_lang = Some(val.parse().map_err(|e: String| e)?);
            }
        } else if let Some(val) = arg.strip_prefix("--config=") {
            config_path = Some(std::path::PathBuf::from(val));
        } else if arg == "--config"
            && let Some(val) = iter.next()
        {
            config_path = Some(std::path::PathBuf::from(val));
        }
    }
    let lang = resolve_language(cli_lang, read_config_language(config_path.as_deref()))?;
    let _ = i18n::set_language(lang);
    Ok(lang)
}

/// 按已确定的语言解析命令行参数。
pub fn parse_localized(lang: Language) -> Cli {
    let matches = localized_command(lang).get_matches();
    Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit())
}

#[derive(Debug, Args, Clone, Default)]
pub struct GlobalArgs {
    /// 界面语言：zh（简体中文）或 en（English）；也可用 NEIRO_LANG 环境变量。
    #[arg(long = "lang", alias = "language", global = true)]
    pub language: Option<Language>,

    /// 客户端平台身份：standard（酷狗音乐）或 lite（酷狗概念版）。两者 token 不通用。
    #[arg(long, value_enum, hide_possible_values = true, global = true)]
    pub platform: Option<Platform>,

    /// 配置文件路径（TOML，默认 ~/.config/neiro/config.toml）
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,

    /// 会话文件路径（默认 ~/.neiro/session.json 或环境变量 NEIRO_SESSION_FILE）
    #[arg(long, global = true)]
    pub session_file: Option<PathBuf>,

    /// HTTP/SOCKS5 代理地址（例如 http://127.0.0.1:7890；空白串表示强制直连并禁用环境代理）
    #[arg(long, global = true)]
    pub proxy: Option<String>,

    /// 覆盖上游服务基础 URL（SERVICE=URL，可多次；用于自建反代或离线测试）
    #[arg(long = "endpoint", value_name = "SERVICE=URL", global = true)]
    pub endpoints: Vec<String>,

    /// Nerd Font 图标开关（on 使用私用区图标；off 使用普通 Unicode/ASCII 回退）
    #[arg(long, value_name = "on|off", global = true)]
    pub nerd_font: Option<String>,
}

#[derive(Debug, Args, Clone, Default)]
pub struct DownloadFlags {
    /// 目标音质：best（按 best_chain 自动选择）或 128/320/flac/high/super/viper_atmos/viper_tape/viper_clear
    #[arg(short = 'q', long, value_name = "QUALITY")]
    pub quality: Option<String>,

    /// 输出容器/格式：mp3（默认，MP3 源直出不转码）、flac（仅接受无损源）、source（保持源容器）
    #[arg(short = 'f', long, value_enum, hide_possible_values = true)]
    pub format: Option<OutputFormat>,

    /// 转码 MP3 时的比特率（仅源非 MP3 或需下混时发生转码）
    #[arg(long, value_name = "128k|192k|256k|320k")]
    pub bitrate: Option<String>,

    /// 声道处理：source 保留原声道数；stereo（或别名 2）将多声道（如 5.1 全景声 FLAC）下混为立体声
    #[arg(long, value_name = "source|stereo")]
    pub channels: Option<String>,

    /// 禁用指定音质的跨档回退，并要求实测时长与已知曲目时长可比对
    #[arg(long, conflicts_with = "fallback")]
    pub strict: bool,

    /// 允许指定音质取链失败后回退尝试更低音质档位（默认指定音质只试该音质）
    #[arg(long)]
    pub fallback: bool,

    /// 覆盖已存在的同名目标文件（默认不覆盖，自动追加 hash 后缀）
    #[arg(long)]
    pub overwrite: bool,

    /// 禁止覆盖，优先于配置文件中的 overwrite=true
    #[arg(long, conflicts_with = "overwrite")]
    pub no_overwrite: bool,

    /// 下载输出目录
    #[arg(short = 'o', long)]
    pub output_dir: Option<PathBuf>,

    /// 文件名模板，占位符 {artist} {album} {title} {track} {quality} {hash}，可用 / 分层目录
    #[arg(long)]
    pub template: Option<String>,

    /// 不内嵌歌词到音频标签
    #[arg(long)]
    pub no_lyrics: bool,

    /// 不写同名外挂 .lrc 文件
    #[arg(long)]
    pub no_lrc: bool,

    /// 额外写出同名 .krc 文件（酷狗逐字歌词二进制格式）
    #[arg(long)]
    pub krc: bool,

    /// 不内嵌封面
    #[arg(long)]
    pub no_cover: bool,

    /// 额外保存封面图片文件（jpg/png）
    #[arg(long)]
    pub save_cover: bool,

    /// 并发下载任务数（1..=8，默认取配置或 2）
    #[arg(long)]
    pub concurrency: Option<usize>,

    /// 优先使用登录后的 Auth 播放链（/tracker/v5/url，常为 OGG）而非 /v5/url 直连
    #[arg(long)]
    pub prefer_auth_chain: bool,
}

impl DownloadFlags {
    pub fn apply_to(&self, cfg: &mut AppConfig) -> Result<()> {
        if let Some(q) = &self.quality {
            // 提前校验字符串合法，避免拼写错误静默变成默认行为
            let sel: QualitySelection = q.parse()?;
            cfg.quality = sel.to_string();
        }
        if let Some(f) = self.format {
            cfg.format = f;
        }
        if let Some(b) = &self.bitrate {
            cfg.bitrate = b.clone();
        }
        if let Some(ch) = &self.channels {
            cfg.channels = ch.parse::<ChannelMode>().map_err(Error::InvalidArgument)?;
        }
        if self.strict {
            cfg.strict = true;
            cfg.fallback = false;
        }
        if self.fallback {
            cfg.strict = false;
            cfg.fallback = true;
        }
        if self.overwrite {
            cfg.overwrite = true;
        } else if self.no_overwrite {
            cfg.overwrite = false;
        }
        if let Some(d) = &self.output_dir {
            cfg.output_dir = d.clone();
        }
        if let Some(t) = &self.template {
            cfg.filename_template = t.clone();
        }
        if self.no_lyrics {
            cfg.embed_lyrics = false;
        }
        if self.no_lrc {
            cfg.write_lrc = false;
        }
        if self.krc {
            cfg.write_krc = true;
        }
        if self.no_cover {
            cfg.embed_cover = false;
        }
        if self.save_cover {
            cfg.save_cover = true;
        }
        if let Some(c) = self.concurrency {
            if !(1..=8).contains(&c) {
                return Err(Error::InvalidArgument(t!("config.concurrency_invalid")));
            }
            cfg.concurrency = c;
        }
        if self.prefer_auth_chain {
            cfg.prefer_auth_chain = true;
        }
        cfg.validate()?;
        Ok(())
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// 启动交互式 TUI（Nerd Font、搜索、音质预览、歌词/封面预览、任务队列与下载）
    Tui {
        /// 启动后自动执行的初始搜索关键词
        #[arg(value_name = "KEYWORD", num_args = 0..)]
        query: Vec<String>,
        #[command(flatten)]
        flags: DownloadFlags,
    },

    /// 扫码登录（在终端显示二维码，仅保存对应平台的 token，权限 0600）
    Login {
        /// 扫码等待超时秒数（默认 180，须大于 0）
        #[arg(long, default_value_t = 180)]
        timeout: u64,
        /// 可选：额外把二维码保存为 PNG 图片路径
        #[arg(long)]
        qr_png: Option<PathBuf>,
        /// 强制重新登录（即使当前平台已有 token）
        #[arg(long)]
        force: bool,
    },

    /// 查看当前平台登录状态与会员类型（--offline 只查本地会话）
    Status {
        #[arg(long)]
        offline: bool,
        #[arg(long)]
        json: bool,
    },

    /// 退出当前平台的登录（清除 token/userid，保留设备指纹与另一平台会话）
    Logout,

    /// 搜索歌曲
    Search {
        #[arg(value_name = "KEYWORD", num_args = 1.., required = true)]
        keyword: Vec<String>,
        #[arg(long, default_value_t = 1)]
        page: u32,
        #[arg(short = 'n', long, default_value_t = 10)]
        limit: u32,
        /// 额外调用 KMR 补全各音质 hash / 专辑信息
        #[arg(long)]
        kmr: bool,
        #[arg(long)]
        json: bool,
    },

    /// 查看某首歌曲的各音质预检信息（存在性、大小、预检会员要求）
    Privilege {
        #[arg(value_name = "KEYWORD", num_args = 0..)]
        query: Vec<String>,
        /// 指定资源 hash 查询（不填则取关键词搜索结果第 1 条）
        #[arg(long)]
        hash: Option<String>,
        /// 专辑数字 ID（仅与 --hash 配合时写入曲目 album_id，默认 0；关键词模式忽略）
        #[arg(long, default_value_t = 0)]
        album_id: u64,
        /// 曲目参考时长秒数（仅与 --hash 配合且 >0 时覆盖参考时长；关键词模式忽略）
        #[arg(long)]
        duration: Option<u64>,
        #[arg(long)]
        json: bool,
    },

    /// 下载并导出音频（支持内嵌歌词/封面/标签、导出 MP3 / FLAC / 源格式）
    Download {
        /// 搜索关键词（与 --hash 二选一）。默认下载搜索结果第 1 条，可用 --index 指定序号。
        #[arg(value_name = "KEYWORD", num_args = 0..)]
        query: Vec<String>,

        /// 直接指定歌曲 hash 下载（可多次或用逗号分隔），不需要先搜索
        #[arg(long, value_delimiter = ',', value_name = "HASH")]
        hash: Vec<String>,

        /// 搜索结果序号（从 1 开始），支持 `1,3` 或 `2-5` 区间
        #[arg(long, default_value = "1")]
        index: String,

        /// 下载当前搜索页返回的全部结果（配合 --limit）
        #[arg(long)]
        all: bool,

        /// 搜索结果页大小（默认 max(10, 最大序号)）
        #[arg(long)]
        limit: Option<u32>,

        /// 只预检并显示线路、上游格式提示与主机，不下载文件
        #[arg(long)]
        dry_run: bool,

        #[command(flatten)]
        flags: DownloadFlags,
    },

    /// 生成示例配置文件到指定路径（或默认配置路径）
    InitConfig {
        /// 写入路径（默认 ~/.config/neiro/config.toml）
        #[arg(long)]
        path: Option<PathBuf>,
        /// 覆盖已存在的配置文件
        #[arg(long)]
        force: bool,
    },
}

pub struct CliContext {
    pub cfg: AppConfig,
    pub platform: Platform,
    pub session_path: PathBuf,
    pub session: Arc<SessionStore>,
}

pub fn prepare_context(global: &GlobalArgs, extra: Option<&DownloadFlags>) -> Result<CliContext> {
    let mut cfg = AppConfig::load(global.config.as_deref())?;
    let platform = global.platform.unwrap_or(cfg.platform);
    cfg.platform = platform;
    cfg.apply_env_and_overrides(&global.endpoints, global.proxy.as_deref())?;
    if let Some(nf) = &global.nerd_font {
        cfg.nerd_font = nf.parse::<NerdFontMode>().map_err(Error::InvalidArgument)?;
    }
    if let Some(flags) = extra {
        flags.apply_to(&mut cfg)?;
    }
    cfg.platform = platform;
    let session_path = global
        .session_file
        .clone()
        .unwrap_or_else(default_session_path);
    let session = Arc::new(SessionStore::open(session_path.clone())?);
    Ok(CliContext {
        cfg,
        platform,
        session_path,
        session,
    })
}

pub fn build_client(ctx: &CliContext) -> Result<Arc<KugouClient>> {
    Ok(Arc::new(KugouClient::new(
        ctx.cfg.clone(),
        ctx.platform,
        ctx.session.clone(),
    )?))
}

pub async fn run_cli(cli: Cli) -> Result<i32> {
    let extra_flags = match &cli.command {
        Some(Command::Tui { flags, .. } | Command::Download { flags, .. }) => Some(flags),
        _ => None,
    };
    if let Some(Command::InitConfig { path, force }) = &cli.command {
        let target = path
            .clone()
            .or_else(|| cli.global.config.clone())
            .unwrap_or_else(crate::config::default_config_path);
        let mut cfg = AppConfig::default();
        if let Some(platform) = cli.global.platform {
            cfg.platform = platform;
        }
        cfg.save(&target, *force)?;
        println!(
            "{}",
            tf!("cli.out.config_written", "path" => target.display())
        );
        return Ok(0);
    }

    if cli.command.is_none() && !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal())
    {
        println!("{}", t!("cli.out.non_interactive"));
        return Ok(1);
    }

    if matches!(&cli.command, Some(Command::Logout)) {
        let cfg = AppConfig::load(cli.global.config.as_deref())?;
        let platform = cli.global.platform.unwrap_or(cfg.platform);
        let session_path = cli
            .global
            .session_file
            .clone()
            .unwrap_or_else(default_session_path);
        let session = SessionStore::from_path(&session_path);
        let backup = session.quarantine_corrupt()?;
        let cleared = session.clear_platform(platform)?;
        if let Some(bak) = backup {
            println!(
                "{}",
                tf!("cli.out.session_quarantined", "path" => bak.display())
            );
        }
        println!(
            "{}",
            if cleared {
                t!("cli.out.logout_done")
            } else {
                t!("cli.out.logout_none")
            }
        );
        return Ok(0);
    }

    let ctx = prepare_context(&cli.global, extra_flags)?;
    if let Some(Command::Status {
        offline: true,
        json,
    }) = &cli.command
    {
        return cmd_status(None, &ctx, *json).await;
    }
    let client = build_client(&ctx)?;

    match cli.command {
        None => {
            crate::tui::run_with_client(client, None).await?;
            Ok(0)
        }
        Some(Command::Tui { query, .. }) => {
            let initial = if query.is_empty() {
                None
            } else {
                Some(query.join(" "))
            };
            crate::tui::run_with_client(client, initial).await?;
            Ok(0)
        }
        Some(Command::Login {
            timeout,
            qr_png,
            force,
        }) => {
            cmd_login(&client, timeout, qr_png.as_deref(), force).await?;
            Ok(0)
        }
        Some(Command::Status { json, .. }) => cmd_status(Some(&client), &ctx, json).await,
        Some(Command::Logout | Command::InitConfig { .. }) => {
            unreachable!("handled before client creation")
        }
        Some(Command::Search {
            keyword,
            page,
            limit,
            kmr,
            json,
        }) => {
            let mut songs = client.search(&keyword.join(" "), page, limit).await?;
            if kmr {
                client.enrich_kmr(&mut songs).await?;
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&songs).unwrap_or_default()
                );
            } else {
                print_songs(&songs);
            }
            Ok(0)
        }
        Some(Command::Privilege {
            query,
            hash,
            album_id,
            duration,
            json,
        }) => {
            let song = resolve_one_by_query_or_hash(
                &client,
                &query.join(" "),
                hash.as_deref(),
                album_id,
                duration,
            )
            .await?;
            let (membership, membership_error) = match client.union_vip().await {
                Ok(m) => (Some(m), None),
                Err(e @ Error::SsaRequired(_)) => return Err(e),
                Err(e) => {
                    eprintln!("{}", tf!("cli.out.vip_query_warning", "message" => e));
                    (None, Some(e.to_string()))
                }
            };
            let access = client.privilege(&song, membership.as_ref()).await?;
            if json {
                let out = serde_json::json!({
                        "song": song,
                        // JSON 为机器可读输出，固定使用规范中文标签，不随界面语言变化
                "membership": membership.as_ref().map(|m| m.label_lang(Language::Zh)),
                        "membership_error": membership_error,
                        "qualities": access,
                    });
                println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
            } else {
                print_privilege(
                    &song,
                    &access,
                    membership.as_ref().map(|m| m.label()).as_deref(),
                );
            }
            Ok(0)
        }
        Some(Command::Download {
            query,
            hash,
            index,
            all,
            limit,
            dry_run,
            ..
        }) => {
            cmd_download(
                &ctx,
                &client,
                DownloadTargets {
                    query,
                    hashes: hash,
                    index_spec: index,
                    all,
                    limit,
                    dry_run,
                },
            )
            .await
        }
    }
}

async fn cmd_login(
    client: &KugouClient,
    timeout_secs: u64,
    qr_png: Option<&std::path::Path>,
    force: bool,
) -> Result<()> {
    if timeout_secs == 0 {
        return Err(Error::InvalidArgument(t!("cli.out.login_timeout_invalid")));
    }
    let existing = client.session.snapshot(client.platform())?;
    if existing.is_logged_in() && !force {
        println!(
            "{}",
            tf!(
                "cli.out.already_logged_in",
                "platform" => client.platform().app_name(),
                "userid" => existing.userid
            )
        );
        return Ok(());
    }
    println!(
        "{}",
        tf!(
            "cli.out.login_platform",
            "platform" => client.platform().app_name(),
            "appid" => client.platform().appid(),
            "app_name" => client.platform().app_name()
        )
    );
    let qr_png_owned = qr_png.map(PathBuf::from);
    let timeout = Duration::from_secs(timeout_secs);
    let stdout_is_tty = std::io::stdout().is_terminal();
    let sess = client
        .login_qr(timeout, move |ev| match ev {
            QrEvent::Created { url, .. } => {
                println!("{}", tf!("cli.out.qr_url", "url" => url));
                let rendered = if stdout_is_tty {
                    render_qr_ansi(&url)
                } else {
                    render_qr_plain(&url)
                };
                match rendered {
                    Ok(blocks) => println!("\n{blocks}"),
                    Err(e) => eprintln!("{}", tf!("cli.out.qr_render_failed", "message" => e)),
                }
                if let Some(p) = qr_png_owned.as_deref() {
                    match save_qr_png(&url, p) {
                        Ok(()) => {
                            println!("{}", tf!("cli.out.qr_png_saved", "path" => p.display()))
                        }
                        Err(e) => eprintln!("{}", tf!("cli.out.qr_png_failed", "message" => e)),
                    }
                }
            }
            QrEvent::Status { message, .. } => {
                println!("{}", tf!("cli.out.qr_status", "message" => message));
            }
            QrEvent::PollWarning(w) => {
                eprintln!("{}", tf!("cli.out.hint", "message" => w));
            }
        })
        .await?;
    println!(
        "{}",
        tf!(
            "cli.out.login_success",
            "path" => client.session.path().display(),
            "platform" => client.platform().app_name(),
            "userid" => sess.userid
        )
    );
    match client.union_vip().await {
        Ok(m) => println!("{}", tf!("cli.out.vip_status", "label" => m.label())),
        Err(e) => eprintln!("{}", tf!("cli.out.vip_query_failed", "message" => e)),
    }
    Ok(())
}

async fn cmd_status(client: Option<&KugouClient>, ctx: &CliContext, json: bool) -> Result<i32> {
    let sess = ctx.session.existing(ctx.platform)?;
    let logged_in = sess.as_ref().is_some_and(|s| s.is_logged_in());
    let userid = sess.as_ref().map_or(0, |s| s.userid);
    let dfid_ready = sess.as_ref().is_some_and(|s| !s.dfid.is_empty());
    let (membership, membership_error) = match client {
        Some(client) if logged_in => match client.union_vip().await {
            Ok(m) => (Some(m), None),
            Err(e) => {
                if !json && matches!(e, Error::AuthExpired(_)) {
                    eprintln!(
                        "{}",
                        tf!("cli.out.auth_hint", "platform" => ctx.platform.as_str())
                    );
                }
                (None, Some(e.to_string()))
            }
        },
        _ => (None, None),
    };
    if json {
        let out = serde_json::json!({
            "platform": ctx.platform.as_str(),
            "appid": ctx.platform.appid(),
            "session_file": ctx.session_path,
            "logged_in": logged_in,
            "userid": userid,
            "dfid_ready": dfid_ready,
            "nickname": sess.and_then(|s| s.nickname),
            // JSON 为机器可读输出，固定使用规范中文标签，不随界面语言变化
            "membership": membership.as_ref().map(|m| m.label_lang(Language::Zh)),
            "membership_error": membership_error,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return Ok(0);
    }
    println!(
        "{}",
        tf!(
            "cli.out.status_platform",
            "platform" => ctx.platform.app_name(),
            "appid" => ctx.platform.appid()
        )
    );
    println!(
        "{}",
        tf!("cli.out.status_session", "path" => ctx.session_path.display())
    );
    println!(
        "{}",
        tf!(
            "cli.out.status_login",
            "state" => if logged_in { t!("cli.out.login_yes") } else { t!("cli.out.login_no") }
        )
    );
    if logged_in {
        println!("userid       : {userid}");
    }
    println!(
        "{}",
        tf!(
            "cli.out.status_dfid",
            "state" => if dfid_ready { t!("cli.out.dfid_ready") } else { t!("cli.out.dfid_unregistered") }
        )
    );
    if let Some(m) = &membership {
        println!("{}", tf!("cli.out.status_vip", "label" => m.label()));
    } else if let Some(err) = &membership_error {
        println!("{}", tf!("cli.out.status_vip_error", "message" => err));
    }
    Ok(0)
}

async fn resolve_one_by_query_or_hash(
    client: &KugouClient,
    query: &str,
    hash: Option<&str>,
    album_id: u64,
    duration: Option<u64>,
) -> Result<crate::model::Song> {
    if let Some(h) = hash.filter(|s| !s.trim().is_empty()) {
        let mut song = fetch_song_by_hash(client, h.trim(), album_id).await?;
        if let Some(secs) = duration.filter(|d| *d > 0) {
            song.duration_ms = secs.saturating_mul(1000);
        }
        return Ok(song);
    }
    if query.trim().is_empty() {
        return Err(Error::InvalidArgument(t!("cli.out.need_query_or_hash")));
    }
    let songs = client.search(query, 1, 5).await?;
    songs
        .into_iter()
        .next()
        .ok_or_else(|| Error::InvalidArgument(tf!("cli.out.no_song_for_query", "query" => query)))
}

async fn fetch_song_by_hash(
    client: &KugouClient,
    hash: &str,
    album_id: u64,
) -> Result<crate::model::Song> {
    let hash = hash.trim().to_ascii_lowercase();
    if hash.len() != 32 || !hash.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::InvalidArgument(t!("cli.out.invalid_hash")));
    }
    let mut song = crate::model::Song {
        hash: hash.clone(),
        hashes: std::collections::BTreeMap::new(),
        title: tf!("cli.out.unknown_track", "hash" => hash.chars().take(8).collect::<String>()),
        artist: String::new(),
        album: String::new(),
        album_id,
        album_audio_id: 0,
        mix_song_id: 0,
        duration_ms: 0,
        track_no: None,
        cover_url: None,
        privilege: None,
        sizes: Default::default(),
        bitrate_hint: Default::default(),
    };
    // 通过权益接口补充该 hash 对应的真实曲名/歌手/专辑与各音质资源 hash
    let details = client
        .send_json(
            crate::api::ApiRequest::post(
                crate::api::Service::Gateway,
                "/v2/get_res_privilege/lite",
            )
            .json_body(&{
                let mut b = crate::quality::privilege_body(&song);
                if let Some(obj) = b.as_object_mut() {
                    obj.insert("appid".into(), serde_json::json!(client.platform().appid()));
                    obj.insert(
                        "clientver".into(),
                        serde_json::json!(client.platform().clientver()),
                    );
                }
                b
            })?
            .router("media.store.kugou.com"),
        )
        .await;
    let details = match details {
        Ok(details) => Some(details),
        Err(e @ Error::SsaRequired(_)) => return Err(e),
        Err(_) => None,
    };
    if let Some(val) = details
        && let Some(item) = val
            .get("data")
            .and_then(|v| v.as_array())
            .and_then(|items| {
                items
                    .iter()
                    .find(|item| {
                        crate::model::loose_str(item.get("hash")).eq_ignore_ascii_case(&hash)
                    })
                    .or_else(|| items.first())
            })
    {
        song.duration_ms = crate::model::loose_u64(item.get("duration_ms"));
        song.track_no = u32::try_from(crate::model::loose_u64(item.get("track_no")))
            .ok()
            .filter(|n| *n != 0);
        let name = item
            .get("name")
            .map(|v| crate::model::loose_str(Some(v)))
            .unwrap_or_default();
        let singer = item
            .get("singername")
            .map(|v| crate::model::loose_str(Some(v)))
            .unwrap_or_default();
        let album = item
            .get("albumname")
            .map(|v| crate::model::loose_str(Some(v)))
            .unwrap_or_default();
        if !name.is_empty() {
            song.title = name;
        }
        if !singer.is_empty() {
            song.artist = singer;
        }
        if !album.is_empty() {
            song.album = album;
        }
        if let Some(aid) = item
            .get("album_id")
            .map(|v| crate::model::loose_u64(Some(v)))
            .filter(|&v| v != 0)
        {
            song.album_id = aid;
        }
        if let Some(aaid) = item
            .get("album_audio_id")
            .map(|v| crate::model::loose_u64(Some(v)))
            .filter(|&v| v != 0)
        {
            song.album_audio_id = aaid;
            song.mix_song_id = aaid;
        }
        if song.cover_url.is_none()
            && let Some(img) = item
                .pointer("/info/image")
                .map(|v| crate::model::loose_str(Some(v)))
                .filter(|s| s.starts_with("http"))
        {
            song.cover_url = Some(img);
        }
        if let Some(goods) = item.get("relate_goods").and_then(|v| v.as_array()) {
            let mut fallback_128 = None;
            for g in goods {
                let qname = crate::model::loose_str(g.get("quality"));
                let Ok(q) = qname.parse::<crate::quality::Quality>() else {
                    continue;
                };
                let gh = crate::model::loose_str(g.get("hash")).to_ascii_lowercase();
                if gh.is_empty() {
                    continue;
                }
                if q == crate::quality::Quality::K128 {
                    let ext = g
                        .get("info")
                        .map(|i| crate::model::loose_str(i.get("extname")))
                        .unwrap_or_default();
                    if ext.eq_ignore_ascii_case("mp3")
                        || crate::model::loose_i64(g.get("level")) == 2
                    {
                        song.hashes.entry("128".into()).or_insert(gh);
                    } else if fallback_128.is_none() {
                        fallback_128 = Some(gh);
                    }
                } else {
                    song.hashes.entry(q.as_param().to_string()).or_insert(gh);
                }
            }
            if !song.hashes.contains_key("128")
                && let Some(h128) = fallback_128
            {
                song.hashes.insert("128".into(), h128);
            }
        }
    }
    Ok(song)
}

fn print_songs(songs: &[crate::model::Song]) {
    if songs.is_empty() {
        println!("{}", t!("cli.out.no_songs"));
        return;
    }
    for (i, s) in songs.iter().enumerate() {
        let dur = format!(
            "{}:{:02}",
            s.duration_ms / 60_000,
            (s.duration_ms / 1000) % 60
        );
        let album = if s.album.is_empty() { "-" } else { &s.album };
        println!(
            "{}",
            tf!(
                "cli.out.song_row",
                "index" => format!("{:>2}", i + 1),
                "artist" => s.artist,
                "title" => s.title,
                "duration" => dur,
                "album" => album,
                "mix_id" => s.mix_song_id
            )
        );
    }
}

fn print_privilege(
    song: &crate::model::Song,
    items: &[QualityAccess],
    membership_label: Option<&str>,
) {
    println!(
        "{}",
        tf!(
            "cli.out.privilege_song",
            "artist" => song.artist,
            "title" => song.title,
            "hash" => song.hash,
            "album_audio_id" => song.album_audio_id,
            "album_id" => song.album_id,
            "duration" => song.duration_ms / 1000
        )
    );
    if let Some(m) = membership_label {
        println!("{}", tf!("cli.out.privilege_vip", "label" => m));
    }
    println!("{}", t!("cli.out.privilege_header"));
    println!("{}", "-".repeat(74));
    for it in items {
        let br = if it.bitrate > 0 {
            crate::quality::format_bitrate(it.bitrate)
        } else {
            "-".into()
        };
        println!(
            "{:<14}  {:<4}  {:<9} {:<9} {}",
            format!("{} ({})", it.quality.label(), it.quality.as_param()),
            if it.exists {
                t!("cli.out.yes")
            } else {
                t!("cli.out.no")
            },
            it.size_text,
            br,
            it.note
        );
    }
    println!("{}", t!("cli.out.privilege_note"));
}

pub fn parse_indices(spec: &str) -> Result<Vec<usize>> {
    let mut out = Vec::new();
    for part in spec.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        if let Some((a, b)) = p.split_once('-') {
            let start: usize = a.trim().parse().map_err(|_| {
                Error::InvalidArgument(tf!("cli.out.invalid_index_range", "spec" => p))
            })?;
            let end: usize = b.trim().parse().map_err(|_| {
                Error::InvalidArgument(tf!("cli.out.invalid_index_range", "spec" => p))
            })?;
            if start == 0 || end < start || end - start > 200 {
                return Err(Error::InvalidArgument(tf!(
                    "cli.out.invalid_index_range_bounds",
                    "spec" => p
                )));
            }
            for n in start..=end {
                out.push(n);
            }
        } else {
            let n: usize = p
                .parse()
                .map_err(|_| Error::InvalidArgument(tf!("cli.out.invalid_index", "spec" => p)))?;
            if n == 0 {
                return Err(Error::InvalidArgument(t!("cli.out.index_starts_at_one")));
            }
            out.push(n);
        }
    }
    out.sort_unstable();
    out.dedup();
    if out.is_empty() {
        return Err(Error::InvalidArgument(t!("cli.out.no_valid_index")));
    }
    Ok(out)
}

struct DownloadTargets {
    query: Vec<String>,
    hashes: Vec<String>,
    index_spec: String,
    all: bool,
    limit: Option<u32>,
    dry_run: bool,
}

async fn cmd_download(
    ctx: &CliContext,
    client: &KugouClient,
    targets: DownloadTargets,
) -> Result<i32> {
    let DownloadTargets {
        query,
        hashes,
        index_spec,
        all,
        limit,
        dry_run,
    } = targets;
    let mut songs: Vec<(crate::model::Song, Option<String>)> = Vec::new();
    if !hashes.is_empty() {
        if !query.is_empty() {
            return Err(Error::InvalidArgument(t!(
                "cli.out.hash_and_query_conflict"
            )));
        }
        let mut seen = std::collections::HashSet::new();
        for h in hashes {
            let h_clean = h.trim().to_ascii_lowercase();
            if seen.insert(h_clean.clone()) {
                songs.push((
                    fetch_song_by_hash(client, &h_clean, 0).await?,
                    Some(h_clean),
                ));
            }
        }
    } else {
        if query.is_empty() {
            return Err(Error::InvalidArgument(t!(
                "cli.out.need_query_or_flag_hash"
            )));
        }
        let indices = if all {
            vec![1]
        } else {
            parse_indices(&index_spec)?
        };
        let max_idx = indices.iter().copied().max().unwrap_or(1);
        if max_idx > 50 || limit.is_some_and(|limit| !(1..=50).contains(&limit)) {
            return Err(Error::InvalidArgument(t!("cli.out.index_limit_bounds")));
        }
        if limit.is_some_and(|limit| max_idx > limit as usize) {
            return Err(Error::InvalidArgument(t!("cli.out.index_exceeds_limit")));
        }
        let page_size = limit.unwrap_or(max_idx.max(10) as u32);
        let found = client.search(&query.join(" "), 1, page_size).await?;
        if found.is_empty() {
            return Err(Error::InvalidArgument(t!("cli.out.search_empty")));
        }
        if all {
            songs = found.into_iter().map(|s| (s, None)).collect();
        } else {
            for idx in indices {
                let s = found.get(idx - 1).ok_or_else(|| {
                    Error::InvalidArgument(tf!(
                        "cli.out.index_out_of_range",
                        "index" => idx,
                        "count" => found.len()
                    ))
                })?;
                songs.push((s.clone(), None));
            }
        }
    }

    let job_cfg = &ctx.cfg;
    if dry_run {
        let selection = job_cfg.quality.parse::<QualitySelection>()?;
        let mut failed = false;
        for (song, pinned) in &songs {
            let (candidates, warnings) = crate::downloader::plan_candidates(
                client,
                song,
                selection,
                job_cfg,
                pinned.as_deref(),
            )
            .await?;
            for warning in warnings {
                eprintln!("{}", tf!("cli.out.hint", "message" => warning));
            }
            let mut resolved = false;
            for candidate in candidates {
                match client
                    .resolve_stream_for_quality(song, candidate.quality, &candidate.hash)
                    .await
                {
                    Ok(stream) => {
                        let host = stream
                            .urls
                            .first()
                            .and_then(|u| url::Url::parse(u).ok())
                            .and_then(|u| u.host_str().map(str::to_owned))
                            .unwrap_or_default();
                        let declared = match stream.ext_hint.trim_start_matches('.') {
                            hint @ ("mp3" | "flac" | "ogg" | "aac" | "m4a" | "wav" | "dsf") => hint,
                            _ => crate::t_static!("cli.out.unknown"),
                        };
                        println!(
                            "{}",
                            tf!(
                                "cli.out.dry_run_ok",
                                "title" => song.title,
                                "quality" => candidate.quality.label(),
                                "route" => stream.route,
                                "host" => host,
                                "hint" => declared
                            )
                        );
                        resolved = true;
                        break;
                    }
                    Err(e @ Error::SsaRequired(_)) => return Err(e),
                    Err(e) => eprintln!(
                        "{}",
                        tf!(
                            "cli.out.dry_run_failed",
                            "title" => song.title,
                            "quality" => candidate.quality.label(),
                            "message" => e
                        )
                    ),
                }
            }
            failed |= !resolved;
        }
        return Ok(if failed { 1 } else { 0 });
    }

    let cancel = CancellationToken::new();
    let cancel_for_signal = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            eprintln!("{}", t!("cli.out.ctrl_c"));
            cancel_for_signal.cancel();
        }
    });

    let base_ov = JobOverrides::from_config(job_cfg);
    let total_tasks = songs.len();
    let multi = total_tasks > 1 || !std::io::stderr().is_terminal();
    let finished_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    let task_futures: Vec<_> = songs
        .into_iter()
        .map(|(song, pinned_hash)| {
            let mut ov = base_ov.clone();
            ov.track_no = song.track_no;
            ov.pinned_hash = pinned_hash;
            let tc = client;
            let cancel_child = cancel.child_token();
            let done_counter = finished_count.clone();
            let label = format!("{} - {}", song.artist, song.title);
            async move {
                let progress_events = Arc::new(std::sync::Mutex::new(LastProgressState::default()));
                let cb = {
                    let label = label.clone();
                    let pe = progress_events.clone();
                    move |ev: DownloadEvent| {
                        print_cli_progress(&label, ev, multi, &pe);
                    }
                };
                let res = download_one(tc, &song, &ov, &cb, &cancel_child).await;
                let done = done_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                match &res {
                    Ok(out) => {
                        eprintln!();
                        println!(
                            "{}",
                            tf!(
                                "cli.out.download_ok",
                                "done" => done,
                                "total" => total_tasks,
                                "label" => label,
                                "path" => out.path.display(),
                                "quality" => out.actual_quality_label,
                                "transcode" => if out.transcoded { t!("cli.out.transcoded") } else { t!("cli.out.original_encoding") },
                                "tags" => if out.tags_written { t!("cli.out.written") } else { t!("cli.out.not_written") },
                                "lyrics" => if out.lyrics_embedded { t!("cli.out.embedded") } else { t!("cli.out.none") },
                                "cover" => if out.cover_embedded { t!("cli.out.embedded") } else { t!("cli.out.none") }
                            )
                        );
                        for w in &out.warnings {
                            println!("{}", tf!("cli.out.warning_indent", "message" => w));
                        }
                    }
                    Err(e) => {
                        eprintln!("{}", tf!("cli.out.download_failed", "done" => done, "total" => total_tasks, "label" => label, "message" => e));
                    }
                }
                (label, res)
            }
        })
        .collect();

    let results = futures_util::stream::iter(task_futures)
        .buffer_unordered(job_cfg.concurrency)
        .collect::<Vec<_>>()
        .await;
    let summary = summary_from_results(results);
    println!(
        "{}",
        tf!(
            "cli.out.summary",
            "succeeded" => summary.succeeded.len(),
            "failed" => summary.failed.len(),
            "cancelled" => summary.cancelled.len(),
            "total" => total_tasks
        )
    );
    Ok(
        if summary.failed.is_empty() && summary.cancelled.is_empty() {
            0
        } else if summary.failed.is_empty() {
            130
        } else {
            summary
                .failed
                .iter()
                .map(|(_, e)| e.exit_code())
                .max()
                .unwrap_or(1)
                .into()
        },
    )
}

#[derive(Default)]
struct LastProgressState {
    last_stage: String,
    last_pct: i32,
}

fn print_cli_progress(
    label: &str,
    ev: DownloadEvent,
    multi: bool,
    state: &Arc<std::sync::Mutex<LastProgressState>>,
) {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    match ev {
        DownloadEvent::AttemptStarted => *st = LastProgressState::default(),
        DownloadEvent::Stage(s) => {
            if st.last_stage != s {
                st.last_stage = s.clone();
                if multi {
                    eprintln!(
                        "{}",
                        tf!("cli.out.progress_stage", "label" => label, "stage" => s)
                    );
                } else {
                    let _ = write!(
                        std::io::stderr(),
                        "\r\x1b[2K{}",
                        tf!("cli.out.progress_stage", "label" => label, "stage" => s)
                    );
                    let _ = std::io::stderr().flush();
                }
            }
        }
        DownloadEvent::Bytes {
            downloaded,
            total,
            speed_bps,
        } => {
            if let Some(t) = total.filter(|t| *t > 0) {
                let pct = ((downloaded.min(t) * 100 / t) as i32).min(100);
                let step = pct / (if multi { 25 } else { 1 });
                let bucket = step * (if multi { 25 } else { 1 });
                if bucket > st.last_pct || pct == 100 {
                    st.last_pct = bucket;
                    let line = format!(
                        "{:.1}M/{:.1}M ({}%, {:.0} KB/s)",
                        downloaded as f64 / 1048576.0,
                        t as f64 / 1048576.0,
                        pct,
                        speed_bps as f64 / 1024.0
                    );
                    if multi {
                        eprintln!("  [{label}] {line}");
                    } else {
                        let _ = write!(
                            std::io::stderr(),
                            "{}",
                            tf!("cli.out.progress_bytes", "label" => label, "line" => line)
                        );
                        let _ = std::io::stderr().flush();
                    }
                }
            }
        }
        DownloadEvent::QualityResolved { quality, route } => {
            if multi {
                eprintln!(
                    "{}",
                    tf!("cli.out.progress_quality", "label" => label, "quality" => quality.label(), "route" => route)
                );
            }
        }
    }
}
