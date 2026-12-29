# Changelog

本项目遵循 [Semantic Versioning](https://semver.org/lang/zh-CN/)。

## [Unreleased]

- 下载与导出：
  - `--hash` 精确锁定指定资源 hash，音质标签按权益预检中该资源实际档位判定，不再伪造 128 映射或跨档顶替；`--dry-run` 同步使用锁定 hash。
  - 标签写入改为先复制到同目录临时副本、写好标签再原子提交，写标签失败回滚为原音频副本；内嵌标签状态（`tags_written`/`lyrics_embedded`/`cover_embedded`）按实际结果如实上报。保留文件中未指定的原有标签并去重，ID3v2.3 下年份写入 `TYER` 并清理冲突时间帧，m4a 支持内嵌标签、歌词与封面。
  - 非覆盖导出不再因同名 `.lrc`/`.krc`/`.jpg`/`.png` 附件而给音频改名（跨格式音频扩展名仍避让）；同名歌词/封面附件由 `persist_noclobber` 保护，已存在时保留原文件并给出告警。
  - 登录 token 失效（`AuthExpired`/`AuthRequired`）导致取链失败时，登录态最后回退一次不携带 token 的匿名直连（`20028`/`ssa-code` 风控仍立即中断返回）。
- 会话、登录与状态：
  - `logout` 遇到损坏会话文件时先备份为 `.bak` 再重建干净会话并清除当前平台凭据；`SessionStore` 无变更更新不再重写磁盘或改动 `last_platform`。
  - `init-config` 写入 `--platform` 指定的平台；非 TTY 环境不带子命令时提示后返回退出码 `1`（不再返回 0 假装成功）。
  - 在线 `status` 与 `privilege` 在会员详情查询失败（非 SSA 风控）时仍返回结果并在 JSON 中给出 `membership_error`，`privilege` 遇到 SSA 风控正确报错退出；`union_vip` 仅查询 `busi_type=concept`，不携带领 VIP 参数；修正账号会员类型解析（`active_product` 校验 `product_type`/`is_vip`、`svip`/`tvip` 与 `vip_type`/`user_type` 映射）。
  - 扫码登录仅在上游返回非空字符串 `t1` 时覆盖已有 `t1`；`login --timeout` 按指定秒数生效（须大于 0，不再静默抬升到 10 秒）；stdout 非 TTY 时改为输出无 ANSI 转义的纯文本块二维码；二维码 PNG 原子写入并设为 Unix `0600`。
- 歌词、封面与音质预检：
  - 歌词候选匹配将确定的同义版本标记归组（Live/现场、翻唱/Cover、伴奏/karaoke/instrumental、加速/sped），不同语言写法的同一版本不再互斥误杀；移除低标题相似度（`0.40..0.55`）短时长差放行分支。
  - 纯文本歌词剥除行首时间戳与 `[ti:]` 等字母键元数据标签时，保留 `[副歌]` 等结构标记及其后整行歌词正文。
  - KRC 解压超过 2 MiB（含截断点落在多字节 UTF-8 字符中间）统一报超限校验错误，未超长但非法 UTF-8 报解码错误。
  - 封面候选获取各阶段使用独立下载预算（跨阶段去重 URL），过滤歌手头像类图片链接；移除从未构造的 `DownloadEvent::Warning` 死事件。
- 配置与 TUI：
  - `--channels` 与配置文件 `channels` 统一通过同一解析器接受 `source` 与 `stereo`（及 `src`/`keep`/`2`/`2ch` 别名），序列化规范名为 `source`/`stereo`；`--proxy` 与 `NEIRO_PROXY` 显式给出空白串时统一表示强制直连（禁用环境代理）。
  - TUI 表头 Nerd Font 状态显示为 `NF:开`/`NF:关`（原为 `NF:NF`/`NF:ASCII`）；`--nerd-font off` 下全部内置图标严格占 1 列宽（原 `🔒` 占 2 列），欢迎页快捷键列按显示宽度对齐。
  - TUI 封面预览按详情面板可用空间等比降采样绘制，80×24 常规尺寸与窄屏详情页均可正常查看封面与原图尺寸说明；小尺寸封面图缓存不再放大模糊。
  - 鼠标悬停在右侧详情区时滚轮只滚动详情内容（不再因焦点在列表而误移动歌曲选中项）。
  - `PgDn` 向后搜索翻页去掉最多前 10 页（300 首）的硬编码限制，分页大小统一为常量；导出参数弹窗新增独立的「严格模式」开关，不再与「允许降档回退」耦合隐藏配置真值或静默关闭 `strict`。
  - 导出弹窗「输出目录」编辑支持左右/Home/End 光标移动、Backspace/Delete 删除、光标处插入与粘贴、单独 `~` 展开为主目录，编辑态横向滚动切片与光标屏幕列位置正确。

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

- 固定 `IsFreePart=0`；拒绝响应含 `hash_offset`、hash 不一致、空 URL；预期时长 ≥90s 时实测 <80% 判试听拒绝（该固定 90s 门槛自 Unreleased 起调整为任意已知参考时长均校验）。
- 假无损拦截：请求无损却返回有损编码声明、或 `format=flac` 源为有损时直接报 `FakeLossless`；导出前及转码后通过 `ffprobe` 复核编码参数。
- `320` 音质实测码率 <200kbps 判 `QualityDowngrade`；显式指定音质默认不静默降档（需显式 `--fallback` 并输出告警）。
- 风控保护：遇 `ssa-code` 响应头或 `error_code=20028` 返回 `Error::SsaRequired`；不伪造滑块/`sid/edt`，不自动签到领 VIP，不解密 `.kgm/.kgma`。
- 转码原子落盘与取消透传：卡顿下载可及时取消（`Error::Cancelled`），写入使用同目录临时文件。覆盖与取消边界在后续版本继续加固。

### 测试

- 历史 0.1.0 发布时的测试套件配套 11 张 `insta` 界面快照，全部离线可重复运行；当前测试规模以仓库实时测试目标与 CI 运行结果为准，不再在文档中固化数量。

[Unreleased]: https://github.com/yumiru11/neiro/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/yumiru11/neiro/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/yumiru11/neiro/releases/tag/v0.1.0
