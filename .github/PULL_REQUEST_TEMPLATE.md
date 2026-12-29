---
title: 变更类型
---

<!-- 遵循 Conventional Commits，如 feat / fix / refactor / docs / test / chore -->

- [ ] `feat`：新功能
- [ ] `fix`：缺陷修复
- [ ] `docs` / `test` / `chore` / `refactor`：非功能或工程维护

## 变更说明

<!-- 简要说明做了什么、为什么做 -->

## 验证情况

- [ ] 已运行 `cargo fmt --all -- --check`
- [ ] 已运行 `cargo clippy --locked --all-targets --all-features -- -D warnings`
- [ ] 已运行 `cargo test --locked --all-targets`（全离线 mock，无需真实 token）
- [ ] 已运行 `cargo +1.89.0 check --locked --all-targets`（若本机已安装 Rust 1.89.0 toolchain）
- [ ] 涉及 TUI 变更时，已运行并审阅快照与真实 PTY 测试

## 合规确认

- [ ] 未引入 `.kgm/.kgma` 解密、试听拼接、`hash_offset` 绕过、假无损封装或风控指纹伪造逻辑
- [ ] 未在代码、测试或提交信息中写入真实 token / cookie / 完整签名 URL
