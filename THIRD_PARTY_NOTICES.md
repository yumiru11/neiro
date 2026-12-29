# 第三方声明与开源许可（THIRD_PARTY_NOTICES）

`neiro` 本体以 **MIT + No Capture License（MITNC-1.1）** 许可证授权（见根目录 [`LICENSE`](LICENSE)，SPDX 标识 `LicenseRef-MITNC-1.1`）。该许可证属于 source-available，不是 OSI 认可的开源许可证；其授权范围与排除条款以 `LICENSE` 全文为准。

## 1. 参考的开源项目与代码来源边界

本项目在协议接口理解、客户端交互流程与界面交互设计上参考了下列开源项目。除特别说明的协议常量、参数命名与算法规则外，**未将其源码树、资源文件或界面文案复制进本项目**；`src/crypto.rs` 等模块为独立 Rust 实现。

### MIT 许可项目（协议与接口行为参考）

- **[MakcRe/KuGouMusicApi](https://github.com/MakcRe/KuGouMusicApi)** — MIT License（`Copyright (c) 2023 MakcRe`）
  - 调研 commit：`ea838d3`（另参考 `514f870d`，两个 commit 链接均已核对存在）
  - 参考内容：酷狗移动端接口路径与参数命名、Android/Web 签名盐值与 MD5 拼接规则、概念版（Lite）appid 差异、`relate_goods` 权益结构、歌词搜索与下载接口参数（见 `module/search_lyric.js`、`module/lyric.js` 与 `util/request.js` 的业务状态码处理）。
- **[zephyrixel/kugou_sdk](https://github.com/zephyrixel/kugou_sdk)**（crates.io 同名 crate `kugou_sdk`，仓库地址与 MIT 许可声明均核对自 crates.io 发布元数据） — MIT License
  - 参考内容：Rust 侧酷狗接口封装与协议加密代码组织方式（如 `src/auth/crypto.rs`）；`src/crypto.rs` 为独立实现，本项目不依赖 `kugou_sdk` crate。
- **[lianchengwu/lmplayer](https://github.com/lianchengwu/lmplayer)** — MIT License（`Copyright (c) 2025 lianchengwu`，核对自其仓库 `LICENSE`）
  - 参考内容：第三方播放器集成酷狗音乐源时的取链、歌词与音质映射思路。

### Copyleft 许可项目（**仅参考流程、状态码含义与公开接口行为，未复制代码**）

以下项目采用 GPL / AGPL copyleft 许可证。本项目未复制、翻译或改写其源代码、界面资源或文案，仅参考其公开接口使用方式、状态码含义与交互流程：

- **[hoowhoami/EchoMusic](https://github.com/hoowhoami/EchoMusic)** — GPL-3.0（commit `23b85d3`；许可证核对自其仓库 `LICENSE`）
  - 参考：第三方酷狗客户端的登录态与音质选择交互流程、概念版与标准版差异的已知边界。
- **[MoeKoeMusic/MoeKoeMusic](https://github.com/MoeKoeMusic/MoeKoeMusic)** — GPL-2.0（commit `11e3e81` 与 `f2574785`；许可证核对自其仓库 `LICENSE`）
  - 参考：酷狗概念版扫码登录状态码流转、`error_code=20028` 与 `ssa-code` 风控返回值的识别含义（见其 `src/utils/riskVerify.js`；仅用于识别并提示用户去官方 App 验证，不用于绕过）。注：上游每日领 VIP 接口的 `131001` 为重复签到提示码，本项目不实现任何签到领 VIP 接口。
- **[professor-lee/CNMPlayer](https://github.com/professor-lee/CNMPlayer)** — AGPL-3.0（commit `829dee0`；许可证核对自其仓库 `LICENSE`）
  - 参考：第三方音乐客户端的播放列表、音质选择与下载交互流程理念（仅交互流程，无代码共享）。

## 2. 外部命令行工具（运行期调用，非链接库）

- **FFmpeg / ffprobe**：本项目通过子进程调用用户系统中的 `ffmpeg`（转码）与 `ffprobe`（探测编码/容器/码率/声道/时长）。FFmpeg 通常采用 LGPL-2.1+ 或 GPL 许可，具体取决于用户本机安装的构建版本；`neiro` 不静态或动态链接 FFmpeg 库，仅通过命令行参数交互。

## 3. Rust crate 依赖许可概览

以下许可证表达式核对自当前 `Cargo.lock` 锁定版本在各 crate 发布包 `Cargo.toml` 中声明的 `license` 字段（覆盖所有目标平台的锁定依赖，故部分 Windows/macOS 专属依赖也会出现在下表中）。发布流程通过 `.github/scripts/dependency-notices.py` 按目标平台与 `Cargo.lock` 收集实际链接的非 dev 依赖许可证与 NOTICE 文本，生成 `DEPENDENCY_LICENSES.txt` 并随 Release 便携压缩包分发。

| 许可证（SPDX 表达式） | 代表 crate | 说明 |
| --- | --- | --- |
| `MIT OR Apache-2.0`（含 `Apache-2.0 OR MIT`、`MIT/Apache-2.0`、`Apache-2.0/MIT`） | tokio, reqwest, serde, serde_json, clap, lofty, image, qrcode, thiserror, dirs 等 | 宽松许可证，可与 `LicenseRef-MITNC-1.1` 项目共同分发/组合使用（各依赖保留原许可证） |
| `Apache-2.0 OR MIT`（含 `Apache-2.0 OR ISC OR MIT`） | uuid, base64ct, hyper-rustls, rustls, indexmap 等 | 宽松许可证（多许可证任选其一） |
| `MIT` | ratatui, ratatui-core, ratatui-widgets, crossterm, hyper, bytes, portable-pty（dev） 等 | 宽松许可证（`ratatui` 0.30 系列声明为 `MIT`） |
| `Apache-2.0` / `Apache-2.0 AND ISC` / `Apache-2.0 WITH LLVM-exception`（含组合） | insta（dev）, sync_wrapper, ring, rustix 等 | 宽松许可证（`ring` 为 `Apache-2.0 AND ISC`） |
| `Zlib` / `MIT OR Zlib OR Apache-2.0` / `Zlib OR Apache-2.0 OR MIT` / `0BSD OR MIT OR Apache-2.0` | foldhash, zlib-rs, miniz_oxide, bytemuck, adler2 | 宽松许可证 |
| `Unicode-3.0` / `Unicode-DFS-2016`（含与 MIT/Apache-2.0 的 AND 组合） | icu_* 系列、tinystr、zerovec、unicode-ident、finl_unicode 等 | Unicode 数据与算法许可 |
| `BSD-3-Clause` / `BSD-3-Clause OR Apache-2.0` / `BSD-2-Clause OR Apache-2.0 OR MIT` | subtle, moxcms, zerocopy 等 | 宽松许可证 |
| `Unlicense OR MIT` | aho-corasick, memchr, byteorder 等 | 宽松/公共领域授权 |
| `ISC` | rustls-webpki, untrusted | 宽松许可证 |
| `CDLA-Permissive-2.0` | webpki-roots（根证书数据） | 宽松数据许可 |
| `MPL-2.0` / `MIT OR MPL-2.0` | option-ext（`dirs-sys` 传递依赖，`MPL-2.0`）；termina（`MIT OR MPL-2.0`） | 未修改的依赖 crate，按各自许可证原样分发/编译 |

> 注：`insta`、`portable-pty`、`vt100` 等 dev-dependencies 只参与测试编译，不会链入 `neiro` 发布二进制；发布脚本的 `dependency-notices.py` 也会跳过纯 dev 依赖边。本项目当前授权仅以根目录 `LICENSE` 为准。
