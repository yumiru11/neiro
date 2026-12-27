# 第三方声明与开源许可（THIRD_PARTY_NOTICES）

`neiro` 本体以 **MITNC-1.1（MIT + No Capture License）** 许可证授权（见 `LICENSE`，SPDX 标识 `LicenseRef-MITNC-1.1`）。该许可证属于 source-available，不是 OSI 认可的开源许可证；它向未实施不对称研究限制或不对称 VIP 门槛的所有人授予 MIT 式权利（含商业使用）。

## 1. 参考的开源项目与代码来源边界

本项目在协议接口理解、客户端交互流程与 TUI 交互设计上参考了下列开源仓库。各仓库源码仅在开发调研阶段只读查阅，**未将其源码树、资源文件或专有文案复制进本项目**。

### MIT 许可（接口行为与协议参数参考）

- **[MakcRe/KuGouMusicApi](https://github.com/MakcRe/KuGouMusicApi)** — MIT License
  - Copyright (c) 2023 MakcRe
  - 调研 commit：`ea838d3`（另参考早期梳理文档中核对的 `514f870d`）
  - 参考内容：酷狗移动端接口路径、请求参数命名、签名盐值与 MD5 拼接规则、概念版（Lite）appid 差异、`relate_goods` 权益结构。
- **[zephyrixel/kugou_sdk](https://github.com/zephyrixel/kugou_sdk)**（本地调研目录名 `kugou_sdk_crate`） — MIT License
  - Copyright (c) 2026 zephyrixel
  - 参考内容：Rust 生态中酷狗接口封装方式、请求头与参数组织。
- **[lianchengwu/lmplayer](https://github.com/lianchengwu/lmplayer)**（`kugou` 模块） — MIT License
  - Copyright (c) 2025 lianchengwu
  - 参考内容：终端播放器集成酷狗音乐源时的取链、歌词与音质映射思路。
- MIT 许可证全文要求保留上述版权声明；本项目未逐字复制其实现代码，上述归属仅作为敬意与来源披露。

### Copyleft 许可项目（**仅参考流程、交互与公开接口行为，未复制代码**）

以下项目采用 GPL/AGPL 许可证，与包含特定主体限制在内的多种许可不兼容。**本项目没有复制、翻译或改写其受版权保护的源代码、界面资源或文案**，只参考了用户操作流、已知的接口行为与 UI/UX 组织方式：

- **[hoowhoami/EchoMusic](https://github.com/hoowhoami/EchoMusic)** — GPL-3.0（调研 commit `23b85d3`）
  - 参考：第三方酷狗客户端的登录态与音质选择交互流程、概念版与标准版差异的已知边界。
- **[MoeKoeMusic/MoeKoeMusic](https://github.com/MoeKoeMusic/MoeKoeMusic)** — GPL-2.0（调研 commit `11e3e81`；另参考调研笔记记录的 `f2574785` 与 `MoeKoeMusic-mobile` `ab71195d`）
  - 参考：酷狗概念版扫码登录状态码、`131001`/`20028` 等风控/权益返回值的含义（用于识别并给出提示，不用于绕过）。
- **[professor-lee/CNMPlayer](https://github.com/professor-lee/CNMPlayer)** — AGPL-3.0（调研 commit `829dee0`）
  - 参考：终端听歌软件的 TUI 信息层级、键盘操作流、搜索-列表-详情-队列布局理念（CNMPlayer 本体为 Flutter/Dart 应用，与本项目 Rust/ratatui 实现无任何代码共享）。
- **MeloX 酷狗概念版调研笔记（`KUGOU-LITE.md`）** — 笔记明确记载 MeloX 本体为 GPL-3.0，其中 `KugouLiteProvider.kt` 等 Kotlin 代码为其按 MIT `KuGouMusicApi` 重写。
  - 参考：概念版独立音乐源需与标准版隔离会话的设计结论、`/youth/...` 领 VIP 接口存在风控与合规争议的事实（因此本项目**明确不实现**自动/每日领 VIP）。

## 2. 外部命令行工具（运行期调用，非链接库）

- **FFmpeg / ffprobe**：本项目通过子进程调用系统中的 `ffmpeg`（转码）与 `ffprobe`（探测编码/码率/声道/时长）。FFmpeg 通常采用 LGPL-2.1+ 或 GPL 许可，具体取决于用户本机安装的构建版本；`neiro` 不静态或动态链接 FFmpeg 库，仅通过命令行交互。

## 3. Rust crate 依赖许可概览

本项目通过 Cargo 依赖以下开源 crate（完整精确版本与许可证文本见各 crate 发布包及其源码目录）。以下为依赖许可示例。发布流程按目标平台及锁定依赖生成 `DEPENDENCY_LICENSES.txt`，收集依赖发布包里的声明和许可文本。

| 许可证（SPDX 表达式） | 代表 crate | 说明 |
| --- | --- | --- |
| `MIT OR Apache-2.0`（含 `MIT/Apache-2.0`、`Apache-2.0/MIT`、`Apache-2.0 OR MIT`） | tokio, reqwest, serde, serde_json, clap, ratatui, lofty, thiserror, base64, uuid 等 | 宽松许可证，可与 `LicenseRef-MITNC-1.1` 项目共同分发/组合使用（各依赖保留原许可证） |
| `MIT` | crossterm, ratatui-widgets, portable-pty（dev）, bytes, hyper, mio 等 | 宽松许可证 |
| `Apache-2.0`（含 `AND ISC`、`WITH LLVM-exception` 组合） | insta（dev）, ring, sync_wrapper 等 | 宽松许可证（`ring` 为 Apache-2.0 AND ISC） |
| `Zlib` / `MIT OR Zlib` / `0BSD OR MIT OR Apache-2.0` | foldhash, zlib-rs, miniz_oxide, bytemuck, adler2 等 | 宽松许可证 |
| `Unicode-3.0` / `Unicode-DFS-2016` | icu_* 系列（IDNA/URL 国际化）、unicode-ident、finl_unicode 等 | Unicode 数据与算法许可 |
| `BSD-2-Clause` / `BSD-3-Clause` | subtle 等 | 宽松许可证 |
| `Unlicense OR MIT` | aho-corasick, memchr, byteorder 等 | 宽松/公共领域授权 |
| `ISC` | rustls-webpki, untrusted | 宽松许可证 |
| `CDLA-Permissive-2.0` | webpki-roots（根证书数据） | 宽松数据许可 |
| `MPL-2.0`（文件级弱 copyleft） | option-ext（dirs-sys 传递依赖）；termina（`MIT OR MPL-2.0` 可选宽松项） | `option-ext` 为未修改的依赖 crate，按 MPL-2.0 原样分发/编译 |
| `WTFPL` | terminfo（仅 `portable-pty` dev 测试依赖，不进入发布二进制） | 公共领域风格许可 |

> 注：dev-dependencies（`insta`、`portable-pty`、`vt100`）只参与编译测试，不会链入 `neiro` 发布二进制。

根目录 `LICENSE-MIT` 与 `LICENSE-APACHE` 是保留的历史许可文本。当前项目授权以 `LICENSE` 为准。
