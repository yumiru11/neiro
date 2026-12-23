# 酷狗音质下载与终端工作站：调研、协议分析与测试报告

本文记录 `neiro` 的设计依据、参考开源仓库结论、接口与签名机制、音质/歌词/封面处理策略、合规边界以及实际执行的测试证据。

## 1. 参考开源仓库调研结论

| 仓库 | 版本 / Commit | 许可证 | 参考内容与取舍 |
| --- | --- | --- | --- |
| [MakcRe/KuGouMusicApi](https://github.com/MakcRe/KuGouMusicApi) | `ea838d3` | MIT | 接口路径、参数命名、Android/Web 签名盐值、概念版 `appid=3116`、Lite 权益 `relate_goods` 结构。协议事实无版权，代码由本项目按 Rust 独立实现。 |
| [zephyrixel/kugou_sdk](https://github.com/zephyrixel/kugou_sdk) | 本地浅克隆 | MIT | Rust 端接口封装习惯与请求头组织。 |
| [lianchengwu/lmplayer](https://github.com/lianchengwu/lmplayer) | `3b53228` | MIT | 终端播放器内酷狗音源音质映射与歌词获取流程。 |
| [hoowhoami/EchoMusic](https://github.com/hoowhoami/EchoMusic) | `23b85d3` | GPL-3.0 | 仅核对第三方客户端登录/选音质流程与已知限制，未复制代码。 |
| [MoeKoeMusic/MoeKoeMusic](https://github.com/MoeKoeMusic/MoeKoeMusic) | `11e3e81` | GPL-2.0 | 仅核对概念版扫码流程与 `20028`/`131001` 状态含义，未复制代码；不采纳其领 VIP 自动化做法。 |
| [professor-lee/CNMPlayer](https://github.com/professor-lee/CNMPlayer) | `829dee0` | AGPL-3.0 | 参考听歌终端的“列表 + 详情 + 状态/控制栏”信息架构与键盘可达性，UI 由本项目用 ratatui 独立设计实现。 |
| MeloX `KUGOU-LITE.md` 笔记 | 前序调研产物 | 笔记 / GPL-3.0 项目 | 确认 Standard 与 Lite 的 `appid`、签名盐、token、会员权益互不通用，必须做会话隔离；确认 `/youth/v1/recharge/...` 每日领 VIP 接口涉及风控与协议灰区，故主动排除。 |

### 为什么不复用某个单一第三方库？

1. **协议行为漂移快**：酷狗各端 `appid`、签名盐与风控规则随版本变化，纯 Rust 自研薄封装便于精确控制参数（尤其是 `IsFreePart=0`、`quality`、`hash`）并做单元测试。
2. **许可证兼容**：社区流行客户端（MoeKoeMusic、EchoMusic、CNMPlayer）多为 GPL/AGPL，若直接移植源码会迫使整个项目 GPL/AGPL 化，不符合用户期望的常规 Rust 开源工程（MIT/Apache-2.0）规范。
3. **合规可控**：第三方客户端常默认请求试听 `IsFreePart=1` 或提供“解锁 VIP / 自动签到领会员”开关。本项目在架构层固定合规参数并内置试听/假无损/风控拦截，从代码路径上杜绝误用。

## 2. 平台身份、签名与默认服务

### 2.1 双平台身份（会话严格隔离）

| 属性 | 酷狗音乐标准版（`standard`） | 酷狗概念版（`lite`） |
| --- | --- | --- |
| 业务请求 `appid` | `1005` | `3116` |
| 会话 token / userid / `t1` | 独立存储于 `sessions.standard` | 独立存储于 `sessions.lite` |
| 扫码来源 App | 酷狗音乐官方 App | 酷狗概念版官方 App |
| 二维码接口 `appid` | 固定 `1001`（扫码服务自身 appid） | 固定 `1001` |
| 二维码 `qrcode_txt` | 内嵌目标平台 `appid=1005` 等参数 | 内嵌目标平台 `appid=3116` 等参数 |

- 二维码地址形如 `https://h5.kugou.com/apps/loginQRCode/html/index.html?appid=...`，服务端按 `qrcode_txt` 中的业务 `appid` 下发对应平台的 token。
- 会话文件默认 `~/.neiro/session.json`（或 `NEIRO_SESSION_FILE` / `--session-file`），写入时 Unix 权限 `0600`、父目录 `0700`。设备指纹 `dfid`/`guid` 跨平台共享以便设备识别，`logout` 只删当前平台 token/userid。

### 2.2 七个可覆盖的上游服务

通过 `--endpoint SERVICE=URL`（可多次）或配置文件 `[endpoints]` 覆盖：

| SERVICE 名 | 默认基础 URL | 用途 |
| --- | --- | --- |
| `gateway` | `https://gateway.kugou.com` | 搜索、权益、取链 `/v5/url`、登录鉴权 |
| `login` | `https://login.user.kugou.com` | 账号登录/验证辅助 |
| `qr_login` | `https://login-user.kugou.com` | `/v2/qrcode`、`/v2/get_userinfo_qrcode` |
| `user_service` | `https://userservice.kugou.com` | `/risk/v3/r_register_dev` 设备指纹注册 |
| `lyrics` | `https://lyrics.kugou.com` | `/v1/search`、`/download` |
| `vip` | `https://kugouvip.kugou.com` | `/v1/get_union_vip` 联合会员查询 |
| `cover` | `https://expendablekmr.kugou.com` | `/container/v2/image` 专辑封面查询 |

### 2.3 签名与请求头

- 支持 `SignKind::Android` 与 `SignKind::Web` 两种 MD5 签名，统一放在 query 参数 **`signature`**（不是 `sign`）。
- 请求参数按键排序后拼接 `key=value`、前后包夹平台盐值做 MD5（十六进制小写）。所有业务请求附带 `appid`、`clientver`、`clienttime`、平台 User-Agent 等参数；登录态附带 `token`/`userid`（通过 header 或参数按接口要求传递，绝不写入日志）。

## 3. 关键流程协议与防错设计

### 3.1 搜索与音质权益

1. **搜索**：`GET {gateway}/v2/search/song`，参数 `keyword`、`page`、`pagesize`、`appid` 等；解析 `data.lists[]`（`FileHash`、`HQFileHash`、`SQFileHash`、`FileName`/`SongName`、`SingerName`、`AlbumName`、`Duration`（秒）、`Privilege`）。可选 `--kmr` 调用 KMR 补全缺失音质 hash 与专辑信息。
2. **权益预检**：`POST {gateway}/v2/get_res_privilege/lite`（按平台组装 hash 列表），读取 `data[].relate_goods[]` 的音质标识与 `level`（如 128k level 1、320k level 4、flac level 5 等）。
   - **预检不等于服务端最终放行**：`privilege != 0` 仅作 UI 提示（“会员/付费权益要求”），实际能否拿到完整链路由取链接口与下载后校验决定，避免预检误杀可听资源。
3. **音质档位**：`128`（MP3 128k）、`320`（MP3 320k）、`flac`（无损）、`high`（Hi-Res/高解析）、`super`（DSD/超清）、`viper_atmos`（全景声）、`viper_tape`（黑胶/磁带音效源）、`viper_clear`（清澈人声等 VIP 音质标识），以及逻辑档位 `best`（默认 `best_chain = flac → high → 320 → 128`）。

### 3.2 取链、试听拦截与下载导出

- 取链 `GET {gateway}/v5/url`：参数 `hash`（小写）、`quality`、`IsFreePart=0`、`appid` 等，带登录态/鉴权参数（如 key）并按签名算法计算 `signature`。
- 可选 **Auth 链**（`prefer_auth_chain` 配置 / `--prefer-auth-chain` 开关）：改用登录态 Auth 播放链 `/tracker/v5/url`（常为 OGG）而非普通 `/v5/url` 直连。默认走标准取链以减少非必要风控触发（**Auth 链在真实 VIP 账号下未在线实测**）。
- `validate_playback` 阶段拒绝以下响应（不发起媒体下载）：
  1. `hash_offset` 字段非 null 且非空（典型试听片段偏移标记）；
  2. `url` 为空且 `backupUrl`/`urls` 也为空；
  3. 响应中的 `hash` 与请求 hash 不一致（防止静默换源成别的歌曲/版本）；
  4. 请求无损音质但响应声明 `extName`/`extname` 为 `mp3`/`ogg`/`m4a`/`aac`。
- 下载阶段（`download_urls_to_file`）：
  - 依次尝试主 URL 与 `backupUrl`/`urls` 备用地址；
  - 连接/响应头超时 ≥15s，body 空闲超时受 `body_idle_timeout_secs` 控制；支持 `tokio_util::sync::CancellationToken` 立即取消（取消直接透传 `Error::Cancelled`）；
  - 收到首个 ≥12 字节 chunk 先做 magic 嗅探，非音频（如 HTML 风控页）立即中止并删除 `.neiro-` 临时文件。
- 导出计划（`build_export_plan`）按顺序拦截：
  1. 请求无损音质但实测源编码有损 → `Error::QualityDowngrade`；
  2. 目标格式 `flac` 但源有损 → `Error::FakeLossless`（**绝不用 MP3/AAC 封装/转码出假 `.flac`**）；
  3. 请求 `K320` 且 MP3 实测码率 <200kbps → `Error::QualityDowngrade`；
  4. 预期时长 ≥90s 且实测时长 < 预期 80% → `Error::Verification("疑似试听片段")`（拦截无 `hash_offset` 的漏网试听）。
- 落盘与标签：
  - 源 MP3 → 目标 MP3：直接写入标签（lofty ID3v2），MPEG 音频帧与源**逐字节一致**（零二次有损压缩）；
  - 源 FLAC → 目标 FLAC：直出 + Vorbis Comment 标签；FLAC → MP3：调用 `ffmpeg` 转码到 `.neiro-ff-<pid>-<rand>.mp3`，成功后原子 `rename`；
  - 多声道（如 5.1 FLAC）默认 `Source` 保留原声道；`--channels 2` 时强制转码下混为立体声；
  - 转码/直出完成后用 `ffprobe` 再次复核编码：目标 `.flac` 若编码非 `flac` 立即删除错误文件并报 `FakeLossless`；`AUDIO_QUALITY` 标签按最终 probe 结果如实写入（如 `MP3 有损 / 320kbps / 44100Hz / 2ch` 或 `FLAC 无损`）。

### 3.3 歌词选优与防错配

- 两阶段搜索 `{lyrics}/v1/search`：先按歌曲 `hash` 精确搜（`man=yes`），无合适候选再按关键词搜（`man=no`）。
- 候选打分（`score_candidate`）：时长差须 ≤8000ms（兼容上游秒/毫秒混合单位：0<dur<2000 视为秒乘 1000），歌名与歌手相似度须达阈值（优先匹配带相同版本后缀/翻唱标记的候选）。
- 下载 `{lyrics}/download`：`contenttype=1` 直接取 base64 LRC；`contenttype=0` 或 `krc1` 头走 KRC 解密/解压并转 LRC 文本。
- **身份复核**（`verify_lrc_identity`）：解析 LRC 内 `[ti:]`（相似度 ≥0.4）与 `[ar:]`（相似度 ≥0.42），不匹配宁可放弃内嵌歌词并给出警告，也不写错词。
- 歌词或封面接口失败、空结果均为**非致命错误**：音频与基础曲目信息照常导出，警告汇总展示。

### 3.4 封面处理

- 优先尝试 `song.cover_url`（酷狗封面模板中的 `{size}` 展开为大图尺寸），再回退 `{cover}/container/v2/image` 查询得到的 URL（最多 6 个候选）。
- URL 展开保留原始协议（`http://` 原地址优先，再追加 `https://` 候选），兼容纯 HTTP 镜像与测试服务。
- `validate_cover`：JPEG/PNG 保留原始字节与正确 MIME；WebP 用 `image` crate 解码并重新编码为 PNG，确保 ID3v2 APIC / FLAC Picture 兼容性。预览面板用 `▀`（U+2580，前景色=上半像素、背景色=下半像素）绘制半块真彩图。

### 3.5 风控与会员边界

- **遇到风控立即停止**：响应头出现 `ssa-code` 或业务 JSON `error_code == 20028` → 返回 `Error::SsaRequired`，提示用户前往官方 App 完成滑块/安全验证后重试。不实现滑块轨迹模拟，不生成 `sid`/`edt` 行为指纹。
- **明确不实现的功能**：自动/每日签到领取畅听 VIP 或概念版升级奖励、`.kgm/.kgma` 解密、破解 VIP 或把试听片段拼成完整曲。

## 4. TUI 交互与 UI/UX 设计

参考 CNMPlayer 等现代听歌终端的信息层级，并结合 Rust `ratatui 0.30` + `crossterm 0.29`（启用 `event-stream` 与 `bracketed-paste`）实现：

- **布局自适应**：
  - 宽屏（≥80 列等）：左侧搜索/队列列表 + 右侧详情四标签页（歌词 / 音质权益 / 封面 / 曲目信息），底部固定导出参数栏与状态栏；
  - 中/窄屏（如 85×24、60×20）：自动压缩列宽、隐藏次要说明、导出栏在高度 `<14` 时退化为单行无边框避免画穿边框；
  - 极小尺寸（如 `<40×9`）：显示放大窗口提示，绝不 panic。
- **输入与导航**：
  - `/` 或 `i` 进入搜索输入态（支持中文 IME 逐字输入与括号粘贴 `\x1b[200~...\x1b[201~`），`Enter` 搜索并退出输入态，`Esc` 只退输入态；
  - `1`/`2` 切换列表/队列，`Tab`/`Shift+Tab` 切换列表与详情焦点，`j/k` 或方向键移动，`Space` 多选，`d` 直接按底部当前参数入队（也可多选批量入队），`Enter` 打开导出草稿弹窗（弹窗内修改先存草稿，字段 `Enter` 才提交，`Esc` 丢弃草稿）；
  - `t` 或 `[`/`]` 切换详情标签；`u` 扫码登录弹窗、`U` 退出登录确认；`r` 刷新权益/歌词/封面；`q`/`Ctrl+C` 退出（有活动任务时需确认，`Esc` 取消确认绝不误退程序）。
- **流畅性与并发正确性**：
  - 所有 HTTP/下载/转码均在 tokio worker 异步执行，UI 事件循环通过 channel 接收 `AppEvent`，按 `dirty` 标记按需重绘，不阻塞按键；
  - 高亮停止 250ms 防抖后才请求歌词/权益/封面预览，且每次请求携带自增 `epoch`，**过期 epoch 响应直接丢弃**，快速滚动不会串歌词；
  - 转码/下载可单个 `x` 取消或 `X` 全部取消，队列任务状态实时更新（排队/百分比/速率/完成摘要/失败原因）。
- **Nerd Font 与可访问性**：
  - 默认 `--nerd-font on`（标题、标签、队列状态等使用私用区图标）；
  - `--nerd-font off` 时 `Icons` 全部映射到普通 Unicode/ASCII（如 `>`、`[x]`、`#`、`*`），`tests/tui_render.rs` 与 `tests/tui_pty.rs` 均扫描断言无私用区码点（U+E000–F8FF、U+F0000+ 等）。
  - 终端二维码弹窗使用白底 + `▀` 真黑/白前景背景绘制（与 Nerd Font 开关无关，任何字体都可扫）；支持 `r` 刷新二维码、`Esc` 取消，宽屏左右并排（二维码 + 状态说明），中屏上下排列，小屏回退纯文本提示与 URL 分块。
- **鼠标与退出安全**：
  - 鼠标捕获默认关闭，方便用户在终端里直接拖选复制文字/链接；按 `m` 开启后支持点击列表行、详情标签与滚轮滚动，弹窗打开时点击不会穿透到底层列表。
  - 终端恢复覆盖：正常 `q` 退出、`Ctrl+C`、外部 `SIGTERM`（`tokio::signal` 监听后走 `handle_interrupt`）、错误提前返回（RAII guard）。恢复项包括离开 alternate screen（`?1049l`）、关闭括号粘贴（`?2004l`）、关闭鼠标上报、显示光标（`?25h`）以及 `crossterm::terminal::disable_raw_mode()`。

## 5. 测试与验证记录

### 5.1 自动化测试体系（全部离线、无需真实账号）

运行环境：Linux x86_64（Ubuntu 22.04 沙箱），Rust stable `1.99.1`（代码声明 `rust-version = "1.89"`，edition `2024`）。

| 层级 | 文件 | 数量 | 验证要点 | 实测结果 |
| --- | --- | --- | --- | --- |
| 单元测试 | `src/**` | 35 | 签名、平台隔离会话、歌词匹配/校验、音质解析、导出计划拦截、封面模板、TUI 状态机与窄屏区域计算 | 35 passed |
| 导出流水线集成 | `tests/export_pipeline.rs` | 12 | 真实 ffmpeg 生成 128k/320k MP3、FLAC、OGG、5.1 FLAC、PNG/JPG/WebP 样本 + 本地 mock server | 12 passed |
| CLI 子进程 E2E | `tests/cli_e2e.rs` | 5 | 启动真实 `neiro` 二进制跑 `search/download/privilege/login/logout/status/init-config` | 5 passed |
| TUI 快照与状态 | `tests/tui_render.rs` + `tests/snapshots/`（11 张） | 7 | `TestBackend` 宽/中/窄/极小尺寸与 7 类弹窗快照；Off 模式全弹窗无私用区；Esc 优先级；草稿提交/放弃；粘贴目录；鼠标命中；防抖与过期 epoch | 7 passed |
| **真实 PTY 测试** | `tests/tui_pty.rs` | 2 | `portable-pty` 打开伪终端运行编译后的 `neiro` 二进制，`vt100` 重建 2D 屏幕 | 2 passed（约 2.1s） |

重点验证证据：

1. **零二次转码证明**：MP3 源导出 MP3 后，用 `strip_id3v2_len` 剥离新增 ID3v2 头，剩余 MPEG 帧字节与源文件完全相等。
2. **标签独立复核**：lofty 0.26 的通用 `Tag::items()` 不暴露 `split_tag()` 后落入内部 companion tag 的自定义键，因此测试用独立的 `ffprobe -show_entries format_tags:stream_tags -of json` 校验 `KUGOU_HASH`、`AUDIO_QUALITY`、`LYRICS`，避免“自写自读”假象。
3. **真实 PTY 场景 1（Nerd On 完整工作流）**：
   - 启动二进制（120×34）→ `/` 输入态 → 发送括号粘贴中文「周杰伦」→ 发送 UTF-8 ` 晴天` → `Enter`；
   - 断言 mock 收到 `keyword == "周杰伦 晴天"` 且带 `signature`；屏幕出现结果与 250ms 防抖后的歌词「故事的小黄花」；
   - `t` 两次切到音质权益表与封面 `▀` 预览 → `Enter` 开导出弹窗 → `Esc` 只关弹窗且进程仍存活；
   - `d` 入队 → `2` 切队列 → 等待「导出完成 / 原编码直出」→ 磁盘上恰好 1 个 MP3（lofty 验证标题/歌手/内嵌歌词/封面图片，`ffprobe` 验证 `KUGOU_HASH`/`AUDIO_QUALITY`）与 1 个同名 `.lrc`，无 `.neiro-*` 临时残留；所有 `/v5/url` 请求 `IsFreePart=0` 且带 `signature`；
   - `m` 开关鼠标捕获 → `resize(20, 60)` 触发 `SIGWINCH` 窄屏不崩溃 → 恢复尺寸按 `?` 开关帮助 → `q` 退出，退出码 0；
   - 校验原始 PTY 字节流最后一次转义为恢复序列（`?1049l`、`?2004l`、`?25h` 均在对应开启之后），并用 `stty -a` 验证 `icanon`、`echo`、`isig`、`icrnl`、`opost` 均已恢复开启。
4. **真实 PTY 场景 2（Nerd Off + 扫码弹窗 + 外部 SIGTERM）**：
   - `--nerd-font off` 启动 → 屏幕显示 ASCII 回退标识且全屏无私用区字符；
   - `u` 打开扫码登录弹窗（mock 设备注册 `/risk/v3/r_register_dev` 与 `/v2/qrcode`），验证真实二维码矩阵渲染；
   - 外部 `kill -TERM <pid>` → 5 秒内干净退出，同样验证转义恢复序列与 `stty` termios 恢复。
5. **排错中的真实改进**：测试期间发现并修复了若干真实缺陷，包括：下载取消错误被包装成 `DownloadFailed` 而非 `Cancelled`、导出弹窗目录行不支持括号粘贴、60×20 导出栏画穿下边框、登录弹窗并排分支数学上不可达与兜底文案叠画/丢色、未加载歌词误显示永久 spinner、`http://` 封面被强制改写为 `https://` 导致握手失败、窄宽字符行在 `vt100::Screen::contents()` 中因软换行标记拼接两行（测试侧改为逐单元格 2D 网格重建）。

### 5.2 未在线验证项（诚实声明）

- **沙箱外网限制**：在本次交付环境中尝试匿名只读请求 `GET https://gateway.kugou.com/v2/search/song`（未登录、隔离临时会话文件），客户端立即报错 `无法建立连接（请检查网络或代理设置）`（同时可观察到错误信息中的 URL 已正确剥离全部 query，未泄露签名参数）。因此**线上真实接口联调未能在本环境完成**。
- 以下能力代码与离线 mock 已实现并测试，但**未经真实线上账号实测**，首次在联网环境使用时请留意：
  1. 真实酷狗/概念版 App 扫码后服务端下发的 token 换取会员权益与 `Auth` 播放授权链（`/tracker/v5/url`）；
  2. 已开通 VIP / 豪华 VIP / 超级会员账号获取 `flac`、`high`（Hi-Res）、`super`（DSD）及 `viper_*` 音质直链的实际成功率（受账号权益、地区与风控策略影响）；
  3. 线上 KRC 加密歌词样本、真实封面 CDN（部分为 HTTP 或带防盗链）与风控 `ssa-code` 触发率。
