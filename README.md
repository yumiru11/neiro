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
  - 格式：`mp3`（MP3 源直出不二次转码，其它源用 ffmpeg 转码）、`flac`（仅接受无损源）、`source`（保持源容器原样封装）；源为 m4a 且导出 m4a（`source`）时也可内嵌标签、歌词与封面。
  - 声道与码率：多声道（如 5.1 全景声）可保留源声道（`source`）或下混立体声（`stereo`，别名 `2`）；MP3 转码支持 `128k/192k/256k/320k`。
  - `--hash` 精确锁定资源：按指定资源 hash 下载，不拿其它 hash 顶替；登录 token 失效时最后回退一次不携带 token 的匿名直连（风控验证仍会明确中断提示）。
- **元数据完整**：`lofty` 写入并保留未指定的原有标签（标题/歌手/专辑等）、歌词（内嵌 + 同名 `.lrc`）、封面（JPEG/PNG 原图、WebP 自动转 PNG），附 `KUGOU_HASH` 与 `AUDIO_QUALITY` 自定义标签；同名附件已存在且不覆盖时保留原文件并提示。
- **现代化 TUI**：
  - 列表 + 四标签详情（歌词 / 音质权益 / 自适应缩放的封面半块预览 / 曲目信息）+ 底部导出配置栏与状态栏；
  - 中文输入法与终端**括号粘贴**支持、250ms 高亮防抖预览、过期异步响应丢弃、多选批量下载、任务队列与提交前取消；
  - 默认 **Nerd Font**，`--nerd-font off` 一键回退普通 Unicode/ASCII（内置图标使用普通字符）；
  - 鼠标捕获默认关闭（方便直接拖选复制），`m` 可开启鼠标点击/滚轮；`q` / `Ctrl+C` / 外部 `SIGTERM` 安全恢复终端。

---

## 1. 安装与运行依赖

### 从 GitHub Release 安装（推荐）

推送 `v*` 标签后，GitHub Actions 会自动构建并发布到 [Releases](https://github.com/yumiru11/neiro/releases/latest)，提供 Linux `x86_64`（amd64）与 `arm64`（`aarch64`）两种架构的预编译产物：

| 资产文件名 | 说明 |
| --- | --- |
| `neiro-<version>-linux-<arch>.tar.gz` | 便携二进制压缩包（含 `neiro`、README、LICENSE 等） |
| `neiro-<version>-linux-<arch>.deb` | Debian / Ubuntu 安装包 |
| `neiro-<version>-linux-<arch>.rpm` | Fedora / RHEL / openSUSE 安装包 |
| `neiro-<version>-linux-<arch>.pkg.tar.zst` | Arch Linux 安装包 |
| `SHA256SUMS` | 以上全部产物的 SHA-256 校验和 |

其中 `<version>` 为版本号（不带 `v` 前缀，如 `0.1.1`），`<arch>` 为 `uname -m` 输出的 `x86_64` 或 `aarch64`。以下示例使用最新版本号，按 Releases 页面替换 `VERSION`：

```bash
VERSION=0.1.1      # 替换为实际版本号
ARCH=$(uname -m)   # x86_64 或 aarch64
NAME="neiro-${VERSION}-linux-${ARCH}"
BASE="https://github.com/yumiru11/neiro/releases/download/v${VERSION}"
```

**便携二进制（tar.gz）**

```bash
curl -fLO "$BASE/${NAME}.tar.gz"
curl -fLO "$BASE/SHA256SUMS"
sha256sum --ignore-missing -c SHA256SUMS
tar -xzf "${NAME}.tar.gz"
sudo install -Dm755 "${NAME}/neiro" /usr/local/bin/neiro
```

**Debian / Ubuntu（.deb）**

```bash
curl -fLO "$BASE/${NAME}.deb"
sudo apt install "./${NAME}.deb"
```

**Fedora / RHEL / openSUSE（.rpm）**

```bash
curl -fLO "$BASE/${NAME}.rpm"
sudo dnf install "./${NAME}.rpm"
# openSUSE 可用：sudo zypper install "./${NAME}.rpm"
```

**Arch Linux（.pkg.tar.zst）**

```bash
curl -fLO "$BASE/${NAME}.pkg.tar.zst"
sudo pacman -U "./${NAME}.pkg.tar.zst"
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

所有命令默认从 `~/.config/neiro/config.toml` 读取配置（不存在则用内置默认值）。在交互式终端（stdin 与 stdout 均为 TTY）中**不带子命令**直接运行 `neiro` 会默认进入 TUI；在非 TTY（管道/重定向/CI）中不带子命令会提示用法并以退出码 `1` 退出（不挂起也不返回 0 假装成功）。

### 平台选择（全局参数，放在子命令前后均可）

```bash
neiro --platform lite ...        # 酷狗概念版
neiro --platform standard ...    # 酷狗音乐标准版（不加 --platform 时的默认身份见配置文件，内置默认 standard）
```

### 界面语言（简体中文 / English）

CLI 帮助、输出、错误信息与 TUI 界面支持 `zh`（默认）和 `en` 两种语言。优先级为 `--lang` > `NEIRO_LANG` > 配置文件 `language` > 默认 `zh`；`--lang` 在解析帮助前生效，因此 `neiro --lang en --help` 也会直接显示英文帮助。

```bash
neiro --lang en --help                 # 英文帮助
NEIRO_LANG=en neiro status --offline   # 环境变量切换英文
neiro --lang zh tui                    # 显式指定中文 TUI
```

配置文件中也可固定语言：`language = "en"`（`neiro init-config` 会生成 `language = "zh"`）。`--lang` 和 `NEIRO_LANG` 接受 `zh`、`zh_CN`、`en`、`en-US` 等常见写法。歌曲名、歌手、专辑与歌词等内容数据不受界面语言影响。

### 扫码登录（可选；不登录也可尝试搜索与下载免费完整曲）

```bash
# 终端内显示 ANSI 半块二维码（非 TTY 输出时自动改用无转义序列的纯文本块字符），用「酷狗概念版」App 扫码
neiro --platform lite login

# 标准版：用「酷狗音乐」App 扫码；--qr-png 可同时保存二维码图片（Unix 权限 0600）
neiro --platform standard login --qr-png neiro-qr.png

# 指定扫码等待秒数（默认 180，必须大于 0，按指定值计时不再被静默抬高）
neiro --platform lite login --timeout 120 --force

# 查看登录状态与会员类型 / 只查本地会话不联网
neiro --platform lite status
neiro --platform lite status --offline --json

# 退出当前平台登录（不影响另一个平台；若会话文件损坏会先备份为 .bak 再重建）
neiro --platform lite logout
```

> 请用对应平台的官方 App 扫码。`status --offline --json` 只检查本地是否保存了会话，在线 `status` 才会查询会员状态。在线查询会员详情失败（非 SSA 风控）时 `status`/`privilege` 仍以退出码 `0` 返回已有信息并在 JSON 中给出 `membership_error`（stderr 打提示），不会因为会员查询失败把已下载/已保存结果判为失败。如果上游返回 `20017` 等 token 失效码，可用同一平台的 `login --force` 重新扫码；遇到 `20028`/`ssa-code` 风控会明确报错退出，请在官方 App 完成验证。反馈问题时请省略二维码、扫码链接和凭据。

### 搜索与权益预检

```bash
neiro --platform lite search 周杰伦 晴天 -n 5
neiro --platform lite search 周杰伦 --kmr --json

# 按关键词查看第一条结果的各音质预检；或按 hash 查看
neiro --platform lite privilege 周杰伦 晴天
neiro --platform lite privilege --hash 0123456789abcdef0123456789abcdef --json
```

`privilege` 的 `--album-id` 与 `--duration <秒>` 仅在配合 `--hash` 查询时用于补充 `album_id` 和参考时长，关键词搜索模式忽略这两个参数。

### 下载与导出

```bash
# 下载关键词搜索结果第 1 条，导出 MP3（源为 MP3 时零二次转码）并内嵌歌词/封面、写同名 .lrc
neiro --platform lite download 周杰伦 晴天 --index 1 -q 320 -f mp3 -o ~/Music/neiro

# 指定无损 FLAC（源必须是无损；--index 支持 1,3 或 2-5 区间，或用 --all 下载整页）
neiro --platform lite download 周杰伦 晴天 --index 1 -q flac -f flac -o ~/Music/lossless

# 允许回退到较低档位，并统一输出 MP3
neiro --platform lite download 周杰伦 晴天 -q flac -f mp3 --fallback

# 直接按精确 hash 下载多首（逗号分隔或多次 --hash），不触发搜索、不拿其它 hash 顶替
neiro --platform lite download --hash HASH1,HASH2 -f source

# 多声道/全景声资源下混为立体声 MP3（320k），开启覆盖写（失败不会损坏旧文件）
neiro --platform lite download --hash HASH --quality 320 --format mp3 --bitrate 320k --channels stereo --overwrite

# 只预检和解析直链（不下载音频字节；输出隐藏签名 query，只显示主机与上游格式提示）
neiro --platform lite download 周杰伦 晴天 -q 320 --dry-run
```

> **`--hash` 与 `-q` 的关系**：使用 `--hash` 时锁定下载该精确资源 hash。程序先读取权益预检，若能在预检结果中匹配到该 hash，则按其实际音质档位请求取链（若与 `-q` 指定的档位不一致会输出告警并按匹配档位处理）；匹配不到时按所选 `-q` 档位（或 `best` 回退到 128）发起请求，但资源 hash 始终是 `--hash` 给定的值。

**`download` 主要参数**（`tui` 子命令同样支持这些以 `-` 开头的下载默认值标志）：

| 参数 | 说明 |
| --- | --- |
| `-q, --quality <Q>` | `best` 或 `128` / `320` / `flac` / `high` / `super` / `viper_atmos` / `viper_tape` / `viper_clear` |
| `-f, --format <F>` | `mp3` / `flac` / `source` |
| `--bitrate <B>` | 转码 MP3 码率：`128k` / `192k` / `256k` / `320k`（默认 `320k`） |
| `--channels <C>` | `source`（保留源声道）或 `stereo`（多声道下混立体声，别名 `2`）；配置文件 `channels` 同样接受这组值，写出规范名为 `source`/`stereo` |
| `-o, --output-dir <DIR>` | 输出目录（默认取系统音乐目录下 `neiro/` 或当前目录 `neiro/`） |
| `--template <T>` | 文件名模板（占位符 `{artist}` `{album}` `{title}` `{track}` `{quality}` `{hash}`，可用 `/` 分层目录），默认 `{artist} - {title} [{quality}]`；上游未提供音轨号时 `{track}` 为 `00` |
| `--no-lyrics` / `--no-lrc` / `--no-cover` | 分别关闭内嵌歌词 / 同名 `.lrc`（默认开启）/ 内嵌封面；`--save-cover` 另存封面图，`--krc` 额外写 `.krc` |
| `--fallback` | 指定音质不可用时允许按链回退（默认关闭，与 `--strict` 互斥） |
| `--overwrite` / `--no-overwrite` | 覆盖已存在同名音频（默认不覆盖，自动追加 hash 后缀） / 强制保留现有文件 |
| `--strict` | 禁止指定音质跨档回退，并要求已知曲目参考时长（默认还要求实测时长达标；时长未知时严格模式拒绝导出） |
| `--concurrency <1..=8>` | 并发下载任务数（默认取配置或 2） |
| `--prefer-auth-chain` | 优先使用登录后的 Auth 播放链（`/tracker/v5/url`，常为 OGG）而非 `/v5/url` 直连（需登录态） |
| `--dry-run` | 共用下载候选规划，仅解析 URL。无可用候选时返回非零，媒体编码和完整性尚未验证 |

> 完整参数说明可随时运行 `neiro download --help` 查看（帮助文本由 clap 根据参数定义自动生成）。

### 配置文件与环境变量

```bash
# 生成示例配置（写入 --platform 指定的平台；已存在时不加 --force 会拒绝覆盖）
neiro init-config
neiro --platform lite init-config --path ./my-config.toml
```

- 默认配置路径：`~/.config/neiro/config.toml`（遵循 XDG 目录；`--config` 或全局参数可指定其它路径）。
- 会话文件路径：`~/.neiro/session.json`。Unix 下新写入的会话文件权限为 `0600`，新建的会话目录为 `0700`，已有父目录权限保持原样。

| 环境变量 | 作用与优先级 |
| --- | --- |
| `NEIRO_SESSION_FILE` | 会话文件路径（优先级低于 `--session-file`，高于默认路径） |
| `NEIRO_PROXY` | HTTP/SOCKS5 代理地址；显式设为空白串（`NEIRO_PROXY=""`）表示**强制直连并禁用环境代理**。`--proxy` 优先级高于 `NEIRO_PROXY`，两者显式给出时均覆盖配置文件 `proxy`；都未给且配置 `proxy` 为空时不做改动（由 reqwest 默认处理系统/环境代理） |
| `NEIRO_NERD_FONT` | `on` / `off`（也接受 `true/false`、`1/0`、`yes/no`）；`--nerd-font` 优先级更高 |
| `NEIRO_LANG` | 界面语言 `zh` / `en`（也接受 `zh_CN`、`en-US` 等地区写法）。优先级：`--lang` > `NEIRO_LANG` > 配置文件 `language` > 默认 `zh` |
| `NEIRO_FFMPEG` / `NEIRO_FFPROBE` | 指定 `ffmpeg` / `ffprobe` 可执行文件路径（空白串忽略，默认从 `PATH` 查找） |
| `NEIRO_ENDPOINT_GATEWAY` / `NEIRO_ENDPOINT_LOGIN` / `NEIRO_ENDPOINT_QR_LOGIN` / `NEIRO_ENDPOINT_USER_SERVICE` / `NEIRO_ENDPOINT_LYRICS` / `NEIRO_ENDPOINT_VIP` / `NEIRO_ENDPOINT_COVER` | 各服务基础 URL 覆盖。优先级：`--endpoint SERVICE=URL`（及配置文件 `[endpoints]`） > `NEIRO_ENDPOINT_*` 环境变量 > 内置官方默认地址。`SERVICE` 取值：`gateway`、`login`、`qr_login`、`user_service`、`lyrics`、`vip`、`cover` |

> 代理与自定义端点涉及凭据与签名请求流向，请只配置自己信任的服务器（详见 [SECURITY.md](SECURITY.md)）。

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

以下为布局示意（图标随 `--nerd-font on/off` 变化，具体字符以实际渲染与快照测试为准）：

```text
╭ 音质工作站 ────────────────────────────────────────────────────────────────╮
│ ♪ neiro  酷狗音质下载终端  ♪ Lite 概念版     @ 未登录 · 鼠标:可选中复制 · NF:关│
╰────────────────────────────────────────────────────────────────────────────╯
╭ / 搜索（按 / 或 i 输入） ─────────╮╭ 周杰伦 - 晴天 ─────────────────────────╮
│ › 周杰伦 晴天                    ││ ¶ 歌词    ◉ 音质权益  ♪ 封面  i 曲目信息│
│ 搜索列表（j/k 移动，Space 多选） ││ 歌词匹配信息 / 候选歌词正文             │
│                                  ││ （歌词随 j/k 滚动，封面按面板大小用     │
│                                  ││  ▀ 半块真彩自适应缩放绘制）            │
╰──────────────────────────────────╯╰────────────────────────────────────────╯
╭ ⌘ 导出配置（Enter 打开详细参数） ────────────────────────────────────────────╮
│ 格式 MP3(f)  音质 best(Q)  声道 源声道(C)  歌词 内嵌+LRC(L)  封面 内嵌(p)      │
╰────────────────────────────────────────────────────────────────────────────╯
● 状态栏：操作反馈 / 搜索输入提示 / 导出完成路径与真实编码说明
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
| `m` | 开关鼠标捕获（默认关，方便终端直接选中复制；开启后可点击列表行/标签与滚轮：悬停列表区滚轮移动选中项，悬停详情区滚轮只滚动详情） |
| `?` | 打开键盘快捷键帮助弹窗 |
| `q` / `Ctrl+C` | 退出程序（有活动下载任务时弹出确认框，按 `y`/`Enter` 确认，`Esc`/`n` 取消） |

### 导出参数弹窗小贴士

- 弹窗内所有修改先作用于**草稿**：普通字段修改后按 `Enter` 才写入全局设置并立即入队；按 `Esc` 直接丢弃草稿返回（不改动底栏配置、也不下载）。
- 「允许降档回退」（`fallback`）与「严格模式」（`strict`）是弹窗内两个**独立开关**：`fallback` 控制指定音质失败后是否允许按链降档，`strict` 额外要求已知曲目时长并禁止跨档回退；开启/关闭其中一个不会静默改写另一个的界面显示值（`candidate_qualities` 内部仍按 `fallback && !strict` 决定降档链，`strict` 为真时自然不会降档）。
- 选中「输出目录」行按 `Enter` 或 `i` 进入目录编辑：支持左右方向键 / `Home` / `End` 移动光标、`Backspace` 删除光标左字符、`Delete` 删除光标处字符、`Ctrl+U` 清空、光标处输入与括号粘贴；提交（`Enter`）时 `~` 或 `~/...` 展开为用户主目录。编辑内 `Esc` 仅放弃本次目录修改并退出目录行编辑，再按一次 `Esc` 才关闭整个弹窗。

---

## 4. 导出与会话行为

- 下载阶段拒绝已标记的试听资源和 HTTP 部分响应。已知曲目参考时长（`duration_ms > 0`）时，实测时长非正或 `实测 + 2.0s < 预期 × 0.80` 判为疑似试听/残缺音频拒绝导出；缺少参考时长时，常规模式给出提示并继续，严格模式（`--strict`）拒绝导出。
- `best` 按 `best_chain` 顺序尝试各档，同档先尝试主编码。`--format flac` 只接受可识别为无损的源。DSD 转 PCM 或多声道下混会改变信号。
- `{quality}` 取自输出文件的实测编码，`{track}` 在上游未提供音轨号时为 `00`。音频先在临时文件完成 `ffprobe` 探测/转码与标签写入并校验后再原子提交（写标签失败会回滚为原音频副本并告警，不会损坏原音频帧）。默认导出使用不覆盖提交（跨格式音频扩展名避让，已有同名 `.lrc`/封面附件不会触发音频改名），`--overwrite` 可替换同名音频。
- 歌词、封面和标签获取或写入失败会给出提示。辅助文件（`.lrc`/`.krc`/封面图）分别写入；非覆盖模式下已有同名附件会保留原文件并报告「未写入」告警，覆盖导出时未生成的新附件也会保留原有文件并给出提示。
- 标签写入支持 MP3/FLAC/OGG（ID3v2/Vorbis 系）与 m4a（MP4 `ilst`）：保留未指定的原有标签并去重，ID3v2.3 年份写 `TYER` 并清理冲突的 `TDRC`/`TDAT`/`TIME`。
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
  error.rs          # 错误类型（含 SsaRequired / FakeLossless / Cancelled，按语言渲染 Display）
  export.rs         # ffprobe 探测、导出计划校验、ffmpeg 转码、lofty 标签写入
  i18n/             # 语言解析、文案目录加载与 zh/en TOML 文案（core/cli/domain/tui）
  lyric.rs          # LRC/KRC 解析解码、候选打分、[ti]/[ar] 校验
  metadata.rs       # 标签模型、封面 URL 模板展开与 WebP→PNG 规范化
  model.rs          # Song / 音质资源 / 探测结果等数据结构
  platform.rs       # Standard / Lite 平台参数与身份定义
  qr.rs             # 二维码矩阵生成与终端/PNG 渲染
  quality.rs        # Quality / QualitySelection / 会员状态与权益解析
  session.rs        # 双平台会话持久化、0600/0700 权限与 Debug 脱敏
  tui/              # ratatui + crossterm TUI（app 事件循环、state 状态机、ui 渲染、worker 异步任务、term 终端守护、icons）
tests/              # common(mock) + i18n + export_pipeline + cli_e2e + tui_render + tui_pty + snapshots
```

## 许可证

本项目代码与原创文档采用 **MIT + No Capture License（MITNC-1.1）**（全文见根目录 [`LICENSE`](LICENSE)，自定义 SPDX 标识 `LicenseRef-MITNC-1.1`）。

要点说明：
- **授权对象**：除该许可证定义的“排除方”外，任何个人、团队或公司均可按 MIT 式条款自由使用、复制、修改、合并、发布、分发、再许可乃至商业使用。排除方指在公开第三方作品上训练、后训练或委托训练通用/基础模型，并实施“不对称研究限制”或“不对称 VIP 门槛”的受控集团，以及为其行事的员工/承包商和仅在该范围内提供托管、分发、评测数据的中介。
- **权利流向下游**：任何副本、覆盖产物（含数据集、合成训练语料、评测基准、微调权重）、衍生作品或再许可都必须保留版权与许可声明、完整许可文本、SPDX 标识及作者关联的权利标识，并继续附带排除条款（详见 `LICENSE` 第 1、2 节）。
- **性质说明**：MITNC-1.1 按行为而非点名排除特定主体，属于 **source-available（源码可用）** 许可证，而非 OSI 定义的开源许可证；GitHub 会将其识别显示为 `Other` / 自定义许可证。
- **第三方权利不变**：本许可证仅适用于本项目拥有版权的原创代码与文档；`Cargo.lock` 中的第三方 Rust crate 以及外部 `ffmpeg`/`ffprobe` 仍遵循其各自原有许可证（详见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)），不受本许可证排除条款影响。

第三方参考与依赖声明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)，安全策略见 [SECURITY.md](SECURITY.md)，贡献指南见 [CONTRIBUTING.md](CONTRIBUTING.md)。
