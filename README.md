# neiro（音色）— 酷狗音乐 / 酷狗概念版终端音质下载工作站（Rust CLI / TUI）

[![CI](https://github.com/yumiru11/neiro/actions/workflows/ci.yml/badge.svg)](https://github.com/yumiru11/neiro/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/yumiru11/neiro?label=release)](https://github.com/yumiru11/neiro/releases/latest)
[![License: MITNC-1.1](https://img.shields.io/badge/License-MITNC--1.1-red.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.89%2B-orange.svg)](https://www.rust-lang.org)

> `neiro` 意为“音色”（日语 ねいろ），是一个支持 Nerd Font 的现代终端音乐下载工作站。

> 声明：这是本人自用的Vibe Coding产物，请您注意甄别代码质量可靠程度，您也完全可以使用更成熟可靠的开源项目而不是使用这个一小时速成的装的有模有样的史山项目-_-（）
> 
> 真的有人会看到这个项目么？

`neiro` 是一个纯 Rust 编写的命令行与全屏终端（TUI）工具，支持**酷狗音乐标准版（standard）**与**酷狗概念版（lite）**双平台身份：可选扫码登录、关键词搜索、音质与权益预检、按音质下载并导出 `.mp3` / `.flac` / 源格式文件，自动内嵌**歌词、封面、曲目信息**，并可用 `▀` 半块字符在终端预览歌词和封面。

> **合规与许可声明**
> - 本工具仅获取当前账号本身有权播放的**完整曲目**；不破解 `.kgm/.kgma` DRM、不绕过 VIP/付费墙、不拼接试听片段、不自动签到领 VIP、不伪造滑块/风控指纹。
> - 严格遵守“有损绝不伪装无损”：绝不把 MP3/AAC 转码或封装成 `.flac`；导出后用 `ffprobe` 复核编码并写入真实的 `AUDIO_QUALITY` 标签。
> - 请遵守所在地法律法规、平台用户协议与音乐版权规定，仅用于个人已获授权内容的备份。音乐版权归原权利人所有。本项目与酷狗公司无任何隶属或官方关系。

---

## 功能特性一览

- **双平台隔离会话**：标准版（`appid=1005`）与概念版（`appid=3116`）的 token、`userid`、`t1` 分开保存、互不通用；`logout` 只清除当前平台。
- **可选扫码登录**：终端直接显示二维码（或 `--qr-png` 导出 PNG），用对应官方 App 扫码；TUI 内也可按 `u` 扫码、`U` 退出登录。
- **搜索与预检**：`search` 支持分页、`--kmr` 补全 hash、`--json`；`privilege` 查看各音质文件是否存在、预估大小与会员预检要求。
- **音质与导出灵活**：
  - 音质：`best`（默认 `flac → high → 320 → 128`）或指定 `128` / `320` / `flac` / `high` / `super` / `viper_atmos` / `viper_tape` / `viper_clear`。
  - 格式：`mp3`（MP3 源直出不二次转码，其它源用 ffmpeg 转码）、`flac`（仅接受无损源）、`source`（保持源容器原样封装）。
  - 声道与码率：多声道（如 5.1 全景声）可保留源声道或 `--channels 2` 下混立体声；MP3 转码支持 `128k/192k/256k/320k`。
- **元数据完整**：`lofty` 写入标题/歌手/专辑、歌词（内嵌 + 同名 `.lrc`）、封面（JPEG/PNG 原图、WebP 自动转 PNG），附 `KUGOU_HASH` 与 `AUDIO_QUALITY` 自定义标签。
- **现代化 TUI**：
  - 列表 + 四标签详情（歌词 / 音质权益 / 封面半块预览 / 曲目信息）+ 底部导出配置栏与状态栏；
  - 中文输入法与终端**括号粘贴**支持、250ms 高亮防抖预览、过期异步响应丢弃、多选批量下载、任务队列与即时取消；
  - 默认 **Nerd Font**，`--nerd-font off` 一键回退普通 Unicode/ASCII（全界面零私用区字符）；
  - 鼠标捕获默认关闭（方便直接拖选复制），`m` 可开启鼠标点击/滚轮；`q` / `Ctrl+C` / 外部 `SIGTERM` 安全恢复终端。

---

## 1. 安装与运行依赖

### 从 GitHub Release 安装（推荐）

推送 `v*` 标签后，GitHub Actions 会自动构建并发布到 [Releases](https://github.com/yumiru11/neiro/releases/latest)，提供 Linux `x86_64`（amd64）与 `arm64`（`aarch64`）两种架构的预编译产物：

| 资产文件名 | 说明 |
| --- | --- |
| `neiro-<arch>-unknown-linux-gnu.tar.gz` | 便携二进制压缩包（含 `neiro`、README、LICENSE 等） |
| `neiro-<arch>-unknown-linux-gnu.deb` | Debian / Ubuntu 安装包 |
| `neiro-<arch>-unknown-linux-gnu.rpm` | Fedora / RHEL / openSUSE 安装包 |
| `neiro-<arch>-unknown-linux-gnu.pkg.tar.zst` | Arch Linux 安装包 |
| `SHA256SUMS` | 以上全部产物的 SHA-256 校验和 |

其中 `<arch>` 为 `uname -m` 输出的 `x86_64` 或 `aarch64`。Release 资产名不带版本号，以下命令通过 `/releases/latest/download/` 始终获取最新稳定版：

```bash
ARCH=$(uname -m)   # x86_64 或 aarch64
BASE=https://github.com/yumiru11/neiro/releases/latest/download
```

**便携二进制（tar.gz）**

```bash
curl -fLO "$BASE/neiro-${ARCH}-unknown-linux-gnu.tar.gz"
curl -fLO "$BASE/SHA256SUMS"
sha256sum --ignore-missing -c SHA256SUMS
tar -xzf "neiro-${ARCH}-unknown-linux-gnu.tar.gz"
sudo install -Dm755 "neiro-${ARCH}-unknown-linux-gnu/neiro" /usr/local/bin/neiro
```

**Debian / Ubuntu（.deb）**

```bash
curl -fLO "$BASE/neiro-${ARCH}-unknown-linux-gnu.deb"
sudo apt install "./neiro-${ARCH}-unknown-linux-gnu.deb"
```

**Fedora / RHEL / openSUSE（.rpm）**

```bash
curl -fLO "$BASE/neiro-${ARCH}-unknown-linux-gnu.rpm"
sudo dnf install "./neiro-${ARCH}-unknown-linux-gnu.rpm"
# openSUSE 可用：sudo zypper install "./neiro-${ARCH}-unknown-linux-gnu.rpm"
```

**Arch Linux（.pkg.tar.zst）**

```bash
curl -fLO "$BASE/neiro-${ARCH}-unknown-linux-gnu.pkg.tar.zst"
sudo pacman -U "./neiro-${ARCH}-unknown-linux-gnu.pkg.tar.zst"
```

> 系统安装包会将二进制安装到 `/usr/bin/neiro`；`.deb` 与 Arch 包依赖系统 `ffmpeg`，`.rpm` 将 `ffmpeg` 列为推荐依赖。下载任一资产后可配合 `SHA256SUMS` 运行 `sha256sum --ignore-missing -c SHA256SUMS` 校验完整性。

### 系统依赖（必需）

导出、校验与测试依赖系统中的 FFmpeg 套件（程序通过命令行子进程调用 `ffmpeg` 与 `ffprobe`）：

```bash
# Ubuntu / Debian
sudo apt-get update && sudo apt-get install -y ffmpeg

# macOS (Homebrew)
brew install ffmpeg
```

- **不需要**系统安装 Nerd Font 也能运行 `--nerd-font off`；若要显示 Nerd Font 图标，请在终端模拟器设置中选用任意 Nerd Font（如 `JetBrainsMono Nerd Font`、`Symbols Nerd Font` 等）。
- 预编译二进制（安装包内为同一可执行文件）为 Linux GNU 动态链接版本，提供 `x86_64` 与 `aarch64` 两种架构；仅依赖 `libc` / `libm` / `libgcc_s`（TLS 由纯 Rust `rustls` 提供，不依赖系统 OpenSSL），要求 **`GLIBC >= 2.39`**（如 Ubuntu 24.04+、Debian 13+）。**Ubuntu 22.04 等 glibc 较老的系统请使用源码包执行 `cargo build --release` 自行编译**，源码编译后可在本机任意现代 Linux 直接运行。

### 从源码构建

需要 Rust `>= 1.89`（edition 2024）：

```bash
cargo build --release
# 二进制位于 target/release/neiro
```

---

## 2. 快速上手（CLI）

所有命令默认从 `~/.config/neiro/config.toml` 读取配置（不存在则用内置默认值）。在交互式终端中**不带子命令**直接运行 `neiro` 会默认进入 TUI；在非 TTY（管道/重定向）中不带子命令会提示用法并退出（不会挂起）。

### 平台选择（全局参数，放在子命令前后均可）

```bash
neiro --platform lite ...        # 酷狗概念版
neiro --platform standard ...    # 酷狗音乐标准版（不加 --platform 时的默认身份见配置文件，内置默认 standard）
```

### 扫码登录（可选；不登录也可尝试搜索与下载免费完整曲）

```bash
# 终端内显示二维码，用「酷狗概念版」App 扫码
neiro --platform lite login

# 标准版：用「酷狗音乐」App 扫码；--qr-png 可同时保存二维码图片
neiro --platform standard login --qr-png neiro-qr.png

# 查看登录状态与会员类型 / 只查本地会话不联网
neiro --platform lite status
neiro --platform lite status --offline --json

# 退出当前平台登录（不影响另一个平台）
neiro --platform lite logout
```

> **注意**：请用对应平台的官方 App 扫码！概念版 token 在标准版接口中无效，反之亦然。

### 搜索与权益预检

```bash
neiro --platform lite search 周杰伦 晴天 -n 5
neiro --platform lite search 周杰伦 --kmr --json

# 按关键词查看第一条结果的各音质预检；或按 hash 查看
neiro --platform lite privilege 周杰伦 晴天
neiro --platform lite privilege --hash 0123456789abcdef0123456789abcdef --json
```

### 下载与导出

```bash
# 下载关键词搜索结果第 1 条，导出 MP3（源为 MP3 时零二次转码）并内嵌歌词/封面、写同名 .lrc
neiro --platform lite download 周杰伦 晴天 --index 1 -q 320 -f mp3 -o ~/Music/neiro

# 指定无损 FLAC（源必须是无损；--index 支持 1,3 或 2-5 区间，或用 --all 下载整页）
neiro --platform lite download 周杰伦 晴天 --index 1 -q flac -f flac -o ~/Music/lossless

# 显式允许回退低音质（默认 false：指定 flac 拿不到时宁可报错也不静默下到 128k）
neiro --platform lite download 周杰伦 晴天 -q flac -f flac --fallback

# 直接按 hash 下载多首（逗号分隔或多次 --hash），不触发搜索
neiro --platform lite download --hash HASH1,HASH2 -q best -f source

# 多声道/全景声资源下混为立体声 MP3（320k），开启覆盖写（失败不会损坏旧文件）
neiro --platform lite download --hash HASH --quality viper_atmos --format mp3 --bitrate 320k --channels 2 --overwrite

# 只预检和解析直链（不下载音频字节；输出隐藏签名 query，只显示主机/路径与预计编码）
neiro --platform lite download 周杰伦 晴天 -q 320 --dry-run
```

**`download` 主要参数**（TUI 子命令同样支持以 `-` 开头的这些下载默认值标志）：

| 参数 | 说明 |
| --- | --- |
| `-q, --quality <Q>` | `best` 或 `128` / `320` / `flac` / `high` / `super` / `viper_atmos` / `viper_tape` / `viper_clear` |
| `-f, --format <F>` | `mp3` / `flac` / `source` |
| `--bitrate <B>` | 转码 MP3 码率：`128k` / `192k` / `256k` / `320k`（默认 `320k`） |
| `--channels <C>` | `source`（保留源声道）或 `2`（多声道下混立体声） |
| `-o, --output-dir <DIR>` | 输出目录（默认取系统音乐目录下 `neiro/` 或当前目录 `neiro/`） |
| `--template <T>` | 文件名模板（占位符 `{artist}` `{album}` `{title}` `{track}` `{quality}` `{hash}`，可用 `/` 分层目录），默认 `{artist} - {title} [{quality}]` |
| `--no-lyrics` / `--no-lrc` / `--no-cover` | 分别关闭内嵌歌词 / 同名 `.lrc`（默认开启）/ 内嵌封面；`--save-cover` 另存封面图，`--krc` 额外写 `.krc` |
| `--fallback` | 指定音质不可用时允许按链回退（默认关闭） |
| `--overwrite` | 覆盖已存在同名文件（默认不覆盖，自动追加 hash 后缀） |
| `--strict` | 严格模式：指定音质不跨音质回退并强制严格校验 |
| `--concurrency <1..=8>` | 并发下载任务数（默认取配置或 2） |
| `--prefer-auth-chain` | 优先使用登录后的 Auth 播放链（`/tracker/v5/url`，常为 OGG）而非 `/v5/url` 直连（需登录态） |
| `--dry-run` | 只解析与预检，不下载媒体 |

> 完整参数说明可随时运行 `neiro download --help` 查看（clap 自动生成的帮助与实际二进制严格一致）。

### 配置文件与环境变量

```bash
# 生成示例配置（已存在时不加 --force 会拒绝覆盖）
neiro init-config
neiro init-config --path ./my-config.toml
```

- 默认配置路径：`~/.config/neiro/config.toml`（`--config` 可指定其它路径）。
- 会话文件路径：`~/.neiro/session.json`，可用环境变量 `NEIRO_SESSION_FILE` 或全局参数 `--session-file` 覆盖。权限固定为 `0600`（父目录 `0700`）。
- 代理：全局参数 `--proxy http://127.0.0.1:7890`（支持 HTTP / SOCKS5，由 reqwest 处理）。
- 服务地址覆盖：`--endpoint gateway=https://your-mirror.example`（可多次；`SERVICE` 取值：`gateway`、`login`、`qr_login`、`user_service`、`lyrics`、`vip`、`cover`）。

---

## 3. TUI 交互指南

### 启动

```bash
neiro --platform lite tui
# 或启动时直接搜索并指定初始导出参数
neiro --platform lite tui -q flac -f flac -o ~/Music/neiro 周杰伦
# 无 Nerd Font 环境
neiro --platform lite tui --nerd-font off
```

### 界面结构

```
╭ 音质工作站 ───────────────────────────────────────────────────────╮
│ neiro 酷狗音质下载终端 · Lite 概念版 · 未登录 · 鼠标:关 · NF         │
╰────────────────────────────────────────────────────────────────────╯
╭ 搜索 / 队列列表 ───────────╮╭ 歌词 | 音质权益 | 封面 | 曲目信息 ────╮
│ 高亮选中行 / 多选标记      ││ 自动防抖预览选中曲目歌词/权益/封面   │
│ 队列状态与实时进度         ││ （歌词随 j/k 滚动，封面用 ▀ 绘制）   │
╰────────────────────────────╯╰──────────────────────────────────────╯
╭ 导出配置（Enter 打开详细参数弹窗） ───────────────────────────────╮
│ 格式 MP3(f)  音质 128(Q)  声道 源声道(C)  歌词 内嵌+LRC(L) ...     │
╰──────────────────────────────────────────────────────────────────╯
状态栏：操作反馈 / 搜索输入提示 / 导出完成路径与真实编码说明
```

### 键位速查

| 按键 | 功能 |
| --- | --- |
| `/` 或 `i` | 聚焦搜索框进入输入态（支持中文输入与 Ctrl/右键粘贴、终端括号粘贴） |
| `Enter`（输入态） | 执行搜索并退出输入态 |
| `Esc` | **永不直接退出程序**：依次用于关弹窗 / 退出输入态 / 清空多选 / 退出详情焦点 |
| `1` / `2` | 切换到搜索列表 / 下载队列视图 |
| `Tab` / `Shift+Tab` | 列表与详情焦点切换（窄屏下切换整屏视图） |
| `j` / `k` 或 `↑` / `↓` | 上下移动选中项；详情聚焦时滚动内容 |
| `PgUp` / `PgDn` | 翻页（列表在页边界触发上一页/下一页搜索） |
| `Space` | 搜索列表多选并下移一行 |
| `Enter` | 打开「导出参数设置」弹窗（多选曲目时弹窗确认后批量入队） |
| `d` | 按底部栏当前参数**直接入队下载**高亮或多选的曲目 |
| `f` | 循环切换导出格式：MP3 → FLAC → Source |
| `Q` | 循环切换音质档位（`best` 与各具体音质） |
| `C` / `L` / `o` / `p` | 切换声道模式 / 内嵌歌词 / 写同名 `.lrc` / 内嵌封面开关 |
| `t` 或 `[` / `]` | 切换右侧详情标签页（歌词 / 音质权益 / 封面 / 曲目信息） |
| `u` / `U` | TUI 内扫码登录 / 退出当前平台登录（需确认） |
| `r` | 刷新账号会员信息、当前曲目权益/歌词/封面或登录二维码 |
| `x` / `X`（队列视图） | 取消当前活动任务或移除已结束任务 / 取消全部活动任务或清理已结束（需确认） |
| `Enter`（队列选中项） | 重新打开该任务的导出参数设置 |
| `m` | 开关鼠标捕获（默认关，方便终端直接选中复制；开启后可点击列表行/标签与滚轮） |
| `?` | 打开键盘快捷键帮助弹窗 |
| `q` / `Ctrl+C` | 退出程序（有活动下载任务时弹出确认框，按 `y`/`Enter` 确认，`Esc`/`n` 取消） |

### 导出参数弹窗小贴士

- 弹窗内所有修改先作用于**草稿**：普通字段修改后按 `Enter` 才写入全局设置并立即入队；按 `Esc` 直接丢弃草稿返回（不改动底栏配置、也不下载）。
- 选中「输出目录」行按 `Enter` 进入目录编辑，支持 `~/` 主目录展开与括号粘贴；编辑内 `Esc` 仅退出目录行编辑，再按一次 `Esc` 才关闭弹窗。

---

## 4. 安全与合规机制（重要）

1. **反试听片段机制**：
   - 所有取链请求固定 `IsFreePart=0`；
   - 接口返回 `hash_offset` 非空即视为试听片段并拒绝；
   - 预期时长 ≥90 秒的歌曲，下载后实测时长短于预期 80% 会被判定为“疑似试听片段”拦截删除。
2. **反假无损与反静默降档**：
   - 源为有损编码时，请求 `flac` 导出会直接报 `FakeLossless`；请求无损音质却拿到有损资源报 `QualityDowngrade`；请求 `320` 实测 MP3 码率低于 200kbps 同样拒绝；
   - 导出 `.flac` 后再次用 `ffprobe` 检查编码，非 `flac` 立即删除；
   - 指定具体音质时默认不偷偷降到低音质，只有显式 `--fallback` 才回退且打印告警。
3. **不错配歌词**：歌词按时长（≤8s 容差）、歌名、歌手打分，下载后还要核对 LRC 头 `[ti:]` 与 `[ar:]`，不确定宁可不内嵌也不写错词。歌词/封面失败不会导致已下载音频失败。
4. **风控与会员诚实边界**：
   - 预检 `privilege != 0` 只代表上游标注了会员/付费权益，**不代表一定不能下载**；反过来预检通过也不保证服务端最终放行（以下载后实际编码/时长校验为准）。
   - 遇到 `ssa-code` 响应头或 `error_code=20028` 时，程序报 `SsaRequired` 并建议**前往官方 App 完成安全验证**，绝不伪造滑块或设备行为指纹。
   - **VIP / 超会音质（如 Hi-Res `high`、DSD `super`、`viper_*`）能否拿到，取决于你账号自身的会员权益与平台服务端判定**，工具不做任何越权解锁。
5. **原子写入保护原文件**：开启 `--overwrite` 时，转码先写入 `.neiro-ff-*` 隐藏临时文件，全部成功且编码复核通过才原子替换目标文件；转码中途失败或按 `x` 取消只清理临时文件，原有同名好文件保持不变。

---

## 5. 测试与已知未验证项

### 自动化测试（离线可重复）

项目内置 **61 项自动化测试**与 11 张人工审阅的快照，全部通过本地 HTTP mock 与真实 `ffmpeg` 合成音频样本运行，不需要真实账号或外网：

```bash
cargo test --all-targets
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
```

- `tests/export_pipeline.rs`（12 项）：零二次转码字节一致、假无损/试听/`hash_offset`/低码率/降档拦截、备用 URL 回退、HTML 响应拦截、卡顿取消无残留、错词拦截、5.1 下混与 WebP 封面转 PNG。
- `tests/cli_e2e.rs`（5 项）：真实二进制子进程跑搜索 JSON/签名、按索引/hash 下载、dry-run、双平台扫码登录隔离、`0600`/`0700` 权限、token 零泄露、覆盖写失败保留旧文件。
- `tests/tui_render.rs`（7 项 + 11 快照）：宽/中/窄/极小尺寸渲染、Nerd Off 无私用区扫描、Esc 优先级、弹窗草稿、鼠标命中、防抖。
- `tests/tui_pty.rs`（2 项，**真实 PTY**）：使用 `portable-pty` 在真实伪终端中运行编译好的二进制，验证中文括号粘贴搜索 → 歌词预览 → 权益/封面切换 → 入队下载落盘并校验标签 → `SIGWINCH` 缩放 → `q` 退出，以及 `--nerd-font off` 扫码弹窗 + 外部 `SIGTERM` 退出；两者均验证 alternate screen / 括号粘贴 / 光标恢复序列与 `stty` 终端属性恢复。

### 已知未在线验证清单（请务必知悉）

- **本开发沙箱无法直连酷狗线上服务器**：实测匿名 `GET https://gateway.kugou.com/v2/search/song` 返回“无法建立连接”。所有功能验证均基于开源协议调研 + 本地 mock 接口与真实媒体编码完成。
- 以下链路尚未在真实联网账号下实测：
  - 真实官方 App 扫码后获取线上 token、查询线上联合会员权益；
  - 真实 VIP/超会账号下 `Auth` 播放授权链（`/tracker/v5/url`）与各档 VIP 音质（`flac`/`high`/`super`/`viper_*`）的实际取链成功率；
  - 线上真实 KRC 歌词样本与 CDN 防盗链封面的兼容性。
- 建议首次在联网机器使用时，先执行 `neiro --platform lite login` 登录你自己的账号，再用 `search` 与 `download --dry-run` 做只读验证，确认无误后再正式下载。

详细协议分析与测试记录见 [`docs/RESEARCH.md`](docs/RESEARCH.md)；第三方项目参考边界见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)。

---

## 项目结构

```text
.github/
  workflows/ci.yml       # fmt / clippy / test 与 release 构建校验
  workflows/release.yml  # 推送 v* 标签时构建并发布 GitHub Release
  packaging/nfpm.yaml    # .deb / .rpm / .pkg.tar.zst 打包配置
src/
  lib.rs            # 库入口（模块导出与合规文档注释）
  main.rs           # 二进制入口（CLI 解析、子命令分发、退出码与错误展示）
  cli.rs            # clap 参数定义、全局参数、下载参数与上下文组装
  api/mod.rs        # HTTP 客户端、签名请求、搜索/权益/取链/扫码/歌词/封面接口
  config.rs         # TOML 配置读写与默认值
  crypto.rs         # MD5 签名、AES 解密等协议加密原语
  downloader.rs     # 多候选下载、magic 校验、超时与取消、导出计划执行
  error.rs          # thiserror 错误类型（含 SsaRequired / FakeLossless / Cancelled）
  export.rs         # ffprobe 探测、导出计划校验、ffmpeg 转码、lofty 标签写入
  lyric.rs          # LRC/KRC 解析解码、候选打分、[ti]/[ar] 校验
  metadata.rs       # 标签模型、封面 URL 模板展开与 WebP→PNG 规范化
  model.rs          # Song / 音质资源 / 探测结果等数据结构
  platform.rs       # Standard / Lite 平台参数与身份定义
  qr.rs             # 二维码矩阵生成与终端/PNG 渲染
  quality.rs        # Quality / QualitySelection / 会员状态与权益解析
  session.rs        # 双平台会话持久化、0600/0700 权限与 Debug 脱敏
  tui/              # ratatui + crossterm TUI（app 事件循环、state 状态机、ui 渲染、worker 异步任务、term 终端守护、icons）
tests/              # common(mock) + export_pipeline + cli_e2e + tui_render + tui_pty + snapshots
```

## 许可证

本项目代码与原创文档采用 **MIT + No Capture License（MITNC-1.1）**（全文见根目录 [`LICENSE`](LICENSE)，自定义 SPDX 标识 `LicenseRef-MITNC-1.1`）。

>关于协议：选用MITNC主要只是凑热闹•ᴗ•
>1.1 不再点名特定公司，改为按“受控集团的行为”判定排除方，并设有 30 天公开可验证改正后的权利恢复机制。

要点说明：
- **授权对象**：除该许可证定义的“排除方”外，任何个人、团队或公司均可按 MIT 式条款自由使用、复制、修改、合并、发布、分发、再许可乃至商业使用。排除方指在公开第三方作品上训练、后训练或委托训练通用/基础模型，并实施“不对称研究限制”或“不对称 VIP 门槛”的受控集团，以及为其行事的员工/承包商和仅在该范围内提供托管、分发、评测数据的中介。
- **权利流向下游**：任何副本、覆盖产物（含数据集、合成训练语料、评测基准、微调权重）、衍生作品或再许可都必须保留版权与许可声明、完整许可文本、SPDX 标识及作者关联的权利标识，并继续附带排除条款（详见 `LICENSE` 第 1、2 节）。
- **性质说明**：MITNC-1.1 按行为而非点名排除特定主体，属于 **source-available（源码可用）** 许可证，而非 OSI 定义的开源许可证；GitHub 会将其识别显示为 `Other` / 自定义许可证。
- **第三方权利不变**：本许可证仅适用于本项目拥有版权的原创代码与文档；`Cargo.lock` 中的第三方 Rust crate 以及外部 `ffmpeg`/`ffprobe` 仍遵循其各自原有许可证（详见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)），不受本许可证排除条款影响。

第三方参考与依赖声明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)，安全策略见 [SECURITY.md](SECURITY.md)，贡献指南见 [CONTRIBUTING.md](CONTRIBUTING.md)。

Just For Fun！感谢看到这里喵！
