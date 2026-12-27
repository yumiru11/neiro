# neiro（音色）— 酷狗音乐 / 酷狗概念版终端音质下载工作站（Rust CLI / TUI）

[![CI](https://github.com/yumiru11/neiro/actions/workflows/ci.yml/badge.svg)](https://github.com/yumiru11/neiro/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/yumiru11/neiro?label=release)](https://github.com/yumiru11/neiro/releases/latest)
[![License: MITNC-1.1](https://img.shields.io/badge/License-MITNC--1.1-red.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.89%2B-orange.svg)](https://www.rust-lang.org)

> `neiro` 意为“音色”（日语 ねいろ），是一个支持 Nerd Font 的现代终端音乐下载工作站。

> 早期实验项目。当前自动化验证使用本地模拟服务，线上接口兼容性可能随平台更新而变化。

`neiro` 是一个纯 Rust 编写的命令行与全屏终端（TUI）工具，支持**酷狗音乐标准版（standard）**与**酷狗概念版（lite）**双平台身份：可选扫码登录、关键词搜索、音质与权益预检、按音质下载并导出 `.mp3` / `.flac` / 源格式文件，自动内嵌**歌词、封面、曲目信息**，并可用 `▀` 半块字符在终端预览歌词和封面。

> **合规与许可声明**
> - 本工具仅获取当前账号本身有权播放的**完整曲目**；不破解 `.kgm/.kgma` DRM、不绕过 VIP/付费墙、不拼接试听片段、不自动签到领 VIP、不伪造滑块/风控指纹。
> - 导出前用 `ffprobe` 核对编码，拒绝把识别为有损的源转成 FLAC。`AUDIO_QUALITY` 标签记录输出编码。探测只能识别编码，无法证明音源的制作历史。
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
  - 中文输入法与终端**括号粘贴**支持、250ms 高亮防抖预览、过期异步响应丢弃、多选批量下载、任务队列与提交前取消；
  - 默认 **Nerd Font**，`--nerd-font off` 一键回退普通 Unicode/ASCII（内置图标使用普通字符）；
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

### Android / Termux

Release 中的 `aarch64-unknown-linux-gnu` 使用 glibc，Termux 原生环境使用 Android/Bionic。可在原生 Termux 安装 `rust` 和 `ffmpeg` 后尝试从源码构建。建议先在 `$HOME` 下测试导出与会话存储，再检查共享存储是否支持所需的文件提交操作。当前发布矩阵只验证 GNU/Linux。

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

> 请用对应平台的官方 App 扫码。`status --offline --json` 只检查本地是否保存了会话，在线 `status` 才会查询会员状态。如果在线返回 `20017`，可以用同一平台的 `login --force` 重新扫码。反馈时请省略二维码、扫码链接和凭据。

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

# 允许回退到较低档位，并统一输出 MP3
neiro --platform lite download 周杰伦 晴天 -q flac -f mp3 --fallback

# 直接按 hash 下载多首（逗号分隔或多次 --hash），不触发搜索
neiro --platform lite download --hash HASH1,HASH2 -q best -f source

# 多声道/全景声资源下混为立体声 MP3（320k），开启覆盖写（失败不会损坏旧文件）
neiro --platform lite download --hash HASH --quality viper_atmos --format mp3 --bitrate 320k --channels 2 --overwrite

# 只预检和解析直链（不下载音频字节；输出隐藏签名 query，只显示主机与上游格式提示）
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
| `--strict` | 禁止指定音质跨档回退，并要求已知曲目时长用于校验 |
| `--no-overwrite` | 即使配置启用了覆盖也保留现有文件 |
| `--concurrency <1..=8>` | 并发下载任务数（默认取配置或 2） |
| `--prefer-auth-chain` | 优先使用登录后的 Auth 播放链（`/tracker/v5/url`，常为 OGG）而非 `/v5/url` 直连（需登录态） |
| `--dry-run` | 共用下载候选规划，仅解析 URL。无可用候选时返回非零，媒体编码和完整性尚未验证 |

> 完整参数说明可随时运行 `neiro download --help` 查看（clap 自动生成的帮助由 clap 根据参数定义生成）。

### 配置文件与环境变量

```bash
# 生成示例配置（已存在时不加 --force 会拒绝覆盖）
neiro init-config
neiro init-config --path ./my-config.toml
```

- 默认配置路径：`~/.config/neiro/config.toml`（`--config` 可指定其它路径）。
- 会话文件路径：`~/.neiro/session.json`，可用环境变量 `NEIRO_SESSION_FILE` 或全局参数 `--session-file` 覆盖。Unix 下新写入的会话文件采用私有权限，新建的会话目录使用 `0700`，已有父目录权限保持原样。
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
| `Enter`（队列选中项） | 以队列选中曲目新建导出任务 |
| `m` | 开关鼠标捕获（默认关，方便终端直接选中复制；开启后可点击列表行/标签与滚轮） |
| `?` | 打开键盘快捷键帮助弹窗 |
| `q` / `Ctrl+C` | 退出程序（有活动下载任务时弹出确认框，按 `y`/`Enter` 确认，`Esc`/`n` 取消） |

### 导出参数弹窗小贴士

- 弹窗内所有修改先作用于**草稿**：普通字段修改后按 `Enter` 才写入全局设置并立即入队；按 `Esc` 直接丢弃草稿返回（不改动底栏配置、也不下载）。
- 选中「输出目录」行按 `Enter` 进入目录编辑，支持 `~/` 主目录展开与括号粘贴；编辑内 `Esc` 仅退出目录行编辑，再按一次 `Esc` 才关闭弹窗。

---

## 4. 导出与会话行为

- 下载阶段拒绝已标记的试听资源和 HTTP 部分响应。已知曲目时长时也会拒绝明显过短的音频。缺少参考时长时，常规模式会给出提示，严格模式会拒绝导出。
- `best` 按 `best_chain` 顺序尝试各档，同档先尝试主编码。`--format flac` 只接受可识别为无损的源。DSD 转 PCM 或多声道下混会改变信号。
- `{quality}` 取自输出文件的实测编码，`{track}` 仅在上游提供音轨号时有效。音频在临时文件验证并准备好后提交。默认导出使用不覆盖提交，`--overwrite` 可替换同名音频。
- 歌词、封面和标签获取或写入失败会给出提示。辅助文件分别写入，覆盖导出时未生成的新附件会保留原有文件并给出提示。
- `--endpoint` 会将相应请求交给自定义服务。请只使用可信端点，反馈问题时附上脱敏信息。[安全策略](SECURITY.md)

## 5. 验证范围

运行 `cargo test --locked --all-targets` 可执行配置、会话、下载导出、CLI、布局和 PTY 测试。模拟服务监听本地回环地址，媒体夹具由测试生成。通过记录见 CI 对应提交。真实账号扫码、会员取链和线上歌词与封面服务仍需独立联调。参数来源与边界见 [协议笔记](docs/RESEARCH.md)。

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

要点说明：
- **授权对象**：除该许可证定义的“排除方”外，任何个人、团队或公司均可按 MIT 式条款自由使用、复制、修改、合并、发布、分发、再许可乃至商业使用。排除方指在公开第三方作品上训练、后训练或委托训练通用/基础模型，并实施“不对称研究限制”或“不对称 VIP 门槛”的受控集团，以及为其行事的员工/承包商和仅在该范围内提供托管、分发、评测数据的中介。
- **权利流向下游**：任何副本、覆盖产物（含数据集、合成训练语料、评测基准、微调权重）、衍生作品或再许可都必须保留版权与许可声明、完整许可文本、SPDX 标识及作者关联的权利标识，并继续附带排除条款（详见 `LICENSE` 第 1、2 节）。
- **性质说明**：MITNC-1.1 按行为而非点名排除特定主体，属于 **source-available（源码可用）** 许可证，而非 OSI 定义的开源许可证；GitHub 会将其识别显示为 `Other` / 自定义许可证。
- **第三方权利不变**：本许可证仅适用于本项目拥有版权的原创代码与文档；`Cargo.lock` 中的第三方 Rust crate 以及外部 `ffmpeg`/`ffprobe` 仍遵循其各自原有许可证（详见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)），不受本许可证排除条款影响。

第三方参考与依赖声明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)，安全策略见 [SECURITY.md](SECURITY.md)，贡献指南见 [CONTRIBUTING.md](CONTRIBUTING.md)。
