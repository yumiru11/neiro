# Changelog

本项目遵循 [Semantic Versioning](https://semver.org/lang/zh-CN/)。

## [Unreleased]

## [0.1.1] - 2026-12-28

- 修正扫码轮询使用的平台 App ID，分别显示会话保存结果和会员查询状态。
- 修复取消时误删现有音频、并发同名输出、分层模板和转码文件名标注。
- 会话写入增加跨进程锁，损坏文件保留原样，脱机查询避免隐式创建会话。
- 下载和预检使用同一套候选顺序。改善重试、错误分类、歌词与封面失败提示。
- 修复 TUI 登录刷新和退出竞态，等待下载任务确认取消。音质菜单与预览增加全部已声明档位。
- 发布使用 CI 门禁。在 CI 增加声明的最低 Rust 版本检查。
- 调整测试模块位置以通过新版 Clippy 的 `items_after_test_module` 检查。
- Release 资产文件名包含版本号与架构（如 `neiro-0.1.1-linux-x86_64.deb`），便携包顶层目录同名。

## [0.1.0] - 2026-12-23

### 新增（Added）

- **纯 Rust 协议与下载核心**（`lib.rs` + `main.rs` 双目标，清晰模块化）：
  - 支持酷狗音乐标准版（`standard`，appid `1005`）与酷狗概念版（`lite`，appid `3116`）双平台身份，Android/Web 签名、设备注册（`dfid`）与加密响应解密。
  - 可选扫码登录：终端字符二维码（`▀` 半块渲染）与 `--qr-png` PNG 导出；会话按平台隔离存储（Unix `0600`/`0700`），`logout` 仅清当前平台。
  - 搜索（关键词、分页、`--kmr` 补全音质 hash）、单曲多音质资源权益预检（`privilege`）。
- **CLI 子命令**：`tui`、`login`、`status`、`logout`、`search`、`privilege`、`download`、`init-config`；支持 `--hash` 直下载、 `--index` 序号/区间、`--all`、`--dry-run`（只解析不下载）、`--json`、`--proxy`、`--endpoint SERVICE=URL` 覆盖与 TOML 配置文件。
- **音质选择与导出**：
  - 目标音质 `best`（默认链 `flac → high → 320 → 128`）或显式 `128/320/flac/high/super/viper_atmos/viper_tape/viper_clear`。
  - 导出格式 `mp3` / `flac` / `source`：MP3 源导出 MP3 零二次转码直出（音频帧逐字节一致）；FLAC 源导出 FLAC 直出；多声道可选 `--channels 2` 下混；MP3 转码码率可选 128k/192k/256k/320k。
  - 元数据内嵌（`lofty`）：标题/歌手/专辑/音轨号、歌词（内嵌 + 可选同名 `.lrc`）、封面（JPEG/PNG 原字节，WebP 自动转 PNG），自定义标签 `KUGOU_HASH` 与 `AUDIO_QUALITY`（如实记录真实编码）。
- **TUI 终端工作站**（`ratatui` + `crossterm`，异步非阻塞 worker）：
  - 三栏工作站：搜索/队列列表、多标签详情（歌词滚动预览、音质权益表、封面 `▀` 半块真彩预览、曲目信息）、底部快捷导出栏与状态栏。
  - 搜索输入态支持中文 IME 与终端括号粘贴（bracketed paste）、250ms 高亮防抖预览、多选批量入队、任务并发队列与即时取消、确认弹窗、帮助弹窗。
  - Nerd Font 默认开启，`--nerd-font off` 全局回退普通 Unicode/ASCII（全界面无私用区字符）。
  - 终端安全退出：`q`/`Ctrl+C`/外部 `SIGTERM` 均恢复 alternate screen、括号粘贴、鼠标模式、光标与 termios；有活动任务时 `q` 二次确认。
  - 鼠标捕获默认关闭以便直接选中复制，`m` 可切换。

### 安全与合规防护

- 固定 `IsFreePart=0`；拒绝响应含 `hash_offset`、hash 不一致、空 URL；预期时长 ≥90s 时实测 <80% 判试听拒绝。
- 假无损拦截：请求无损却返回有损编码声明、或 `format=flac` 源为有损时直接报 `FakeLossless`；导出后 `ffprobe` 二次复核编码。
- `320` 音质实测码率 <200kbps 判 `QualityDowngrade`；显式指定音质默认不静默降档（需显式 `--fallback` 并输出告警）。
- 风控保护：遇 `ssa-code` 响应头或 `error_code=20028` 返回 `Error::SsaRequired`；不伪造滑块/`sid/edt`，不自动签到领 VIP，不解密 `.kgm/.kgma`。
- 转码原子落盘与取消透传：卡顿下载可及时取消（`Error::Cancelled`），写入使用同目录临时文件。覆盖与取消语义在后续版本修复。

### 测试

- 共 61 项自动化测试（35 单元 + 12 导出流水线 + 5 CLI 子进程 E2E + 7 快照/状态机 + 2 真实 PTY），配套 11 张经人工审阅的 `insta` 界面快照，全部离线可重复运行。

[0.1.0]: https://semver.org/lang/zh-CN/
