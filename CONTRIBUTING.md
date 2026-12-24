# 参与贡献（CONTRIBUTING）

感谢关注 `neiro`！提交代码前请阅读本指南，确保改动符合项目的工程质量与合规边界。

## 开发环境

- Rust `>= 1.89`（edition `2024`，推荐 stable 最新版）
- 运行与测试依赖：`ffmpeg` 与 `ffprobe`（测试样本由 `ffmpeg` 现场合成，导出编码由 `ffprobe` 复核；PT­Y 测试还会调用系统 `stty` 验证 termios 恢复）
- 构建：

  ```bash
  cargo build
  cargo build --release
  ```

## 提交门禁（CI 会逐条检查）

```bash
cargo fmt --all
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets
```

测试全部为**离线自动化测试**（内置 HTTP mock server 监听 `127.0.0.1:0`），无需真实酷狗账号、无需联网。请勿在单元测试或集成测试中硬编码真实 token 或请求真实账号接口。

## 测试体系说明

| 测试目标 | 覆盖范围 |
| --- | --- |
| `src/**` 内单元测试（35 个） | 签名/加密、会话隔离、歌词选优与 `[ti]/[ar]` 校验、音质与导出规则、封面模板、TUI 纯状态机 |
| `tests/export_pipeline.rs`（12 个） | mock 服务端到端下载导出：零二次转码字节一致、假无损/试听/`hash_offset`/低码率/静默降档拦截、备用源回退、HTML magic 拦截、卡顿取消、5.1 下混与 WebP→PNG |
| `tests/cli_e2e.rs`（5 个） | `CARGO_BIN_EXE_neiro` 真实子进程：搜索 JSON/签名、按索引/hash 下载、dry-run、登录隔离与 `0600`/`0700` 权限、token 零泄露、覆盖失败保留旧文件 |
| `tests/tui_render.rs`（7 个 + 11 快照） | `ratatui::backend::TestBackend` 快照（宽/中/窄/极小尺寸、各弹窗）、Nerd Font Off 无私用区扫描、Esc 优先级、鼠标命中、防抖与过期事件丢弃 |
| `tests/tui_pty.rs`（2 个） | `portable-pty` + `vt100` 真实伪终端驱动编译后的二进制：中文括号粘贴搜索、预览、入队下载落盘校验、`SIGWINCH` 缩放、`q`/`SIGTERM` 退出后 alternate screen/括号粘贴/光标恢复与 `stty` `icanon`/`echo` 恢复 |

更新 `insta` 快照时请显式执行并**人工审阅** `.snap` 差异：

```bash
INSTA_UPDATE=always cargo test --test tui_render
```

## 不可妥协的合规与工程约束

1. 不实现 `.kgm/.kgma` 解密，不绕过 VIP/付费墙，不自动签到“领 VIP”。
2. 取链固定 `IsFreePart=0`，拒绝 `hash_offset` 与过短试听；不伪造 `sid/edt` 等风控参数；遇 `ssa-code`/`20028` 明确报 `SsaRequired`。
3. 有损源绝不以 `.flac` 导出；导出后 `ffprobe` 复核并在 `AUDIO_QUALITY` 如实标注真实编码。
4. `--nerd-font off` 下任何界面、弹窗、错误提示均不得出现 Unicode 私用区（U+E000–U+F8FF 等）字符。
5. 公开 API、模块与错误类型请补充中文 doc comment；错误信息不得泄露 token 或完整签名 URL。

## 发布流程

发布由 Git 标签自动触发，遵循 [Semantic Versioning](https://semver.org/lang/zh-CN/) 与 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)：

1. 更新 `Cargo.toml` 的 `version` 与 `CHANGELOG.md` 中对应版本条目（日期使用 `YYYY-MM-DD`）。
2. 提交后创建并推送标签：`git tag v0.1.0 && git push origin v0.1.0`；预发布使用 `v0.2.0-rc.1` 这类带连字符后缀的标签，会自动标记为 prerelease。
3. `.github/workflows/release.yml` 会校验标签与 `Cargo.toml` 版本一致，在 `ubuntu-24.04` / `ubuntu-24.04-arm` 原生 runner 上构建 `x86_64` 与 `aarch64` 二进制，并使用 `nfpm` 生成 `.deb`、`.rpm`、`.pkg.tar.zst` 与 `SHA256SUMS` 后统一发布 Release。
4. Release 资产使用不含版本号的稳定文件名（如 `neiro-x86_64-unknown-linux-gnu.deb`），方便 README 通过 `/releases/latest/download/` 引用最新版本；Release 正文由 `CHANGELOG.md` 对应章节与 GitHub 自动生成的 release notes 组成。

## Commit 与 PR 规范

- Commit message 遵循 [Conventional Commits](https://www.conventionalcommits.org/zh-hans/)（`feat:` / `fix:` / `refactor:` / `test:` / `docs:` / `chore:` 等），一次提交聚焦一个逻辑变更，破坏性变更使用 `feat!:` 或在正文注明 `BREAKING CHANGE:`。
- 贡献到本项目的代码默认按根目录 `LICENSE` 的 MITNC-1.0 授权。请勿提交你无权再许可的第三方代码。
- PR 描述中请说明：动机、行为变化、新增的测试覆盖，以及是否涉及上游协议或合规边界。
