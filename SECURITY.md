# 安全策略与凭据保护（SECURITY）

## 凭据与本地文件安全

- **平台会话隔离**：酷狗音乐标准版（Standard，appid `1005`）与酷狗概念版（Lite，appid `3116`）的 token、userid、`t1`、设备指纹（`dfid`/`guid`）分开存储、互不通用。`logout` 只清除当前平台的登录凭据，保留另一平台会话与设备指纹。
- **会话文件权限**：默认会话文件位于 `~/.neiro/session.json`（可用 `--session-file` 或环境变量 `NEIRO_SESSION_FILE` 覆盖）。写入时文件权限固定为 `0600`，所在目录权限为 `0700`（Unix）。
- **敏感信息不落日志**：`PlatformSession` 的 `Debug` 实现会将 token / `t1` 显示为 `<redacted>`；错误链中的 URL 仅保留 `scheme://host/path`（去除含 `signature`、`token`、`key` 的完整 query）；`--dry-run` 输出同样不打印完整签名 URL。
- **切勿提交凭据**：`.gitignore` 已忽略 `session*.json`、`/config.toml`、`*.local.toml`、`.env` 等文件。不要在 issue、日志截图或 PR 中粘贴真实 token、`userid` 对应的敏感凭证或完整签名链接。

## 接口安全边界

- **无特权提升**：本工具只请求当前账号本身已具备权限的资源。不破解 `.kgm/.kgma` DRM、不伪造 VIP 身份、不绕过付费墙。
- **不拼接试听片段**：所有取链请求固定 `IsFreePart=0`；响应含 `hash_offset`（非空非 null）即拒绝；预期时长 ≥90s 时实测时长不足预期 80% 直接拦截。
- **不伪造风控指纹**：不伪造滑块结果，不构造 `sid/edt` 等行为指纹；遇到上游风控（响应头 `ssa-code` 或 `error_code=20028`）返回 `Error::SsaRequired`，请在官方 App 完成验证。
- **覆盖写安全**：默认不覆盖已有文件（`--overwrite` 需显式开启）。开启覆盖时，转码先写入 `.neiro-ff-<pid>-<rand>.<ext>` 临时文件，全部成功后才原子 `rename`，转码失败只删除临时文件，绝不损坏原有目标文件。

## 漏洞报告

如果你发现凭据泄露、越权下载、恶意文件写入或其他安全问题，请**不要**在公开 issue 中附带可复现的真实账号 token。可通过仓库维护者的私密安全渠道报告，并附上：

1. 受影响的版本或 commit；
2. 最小复现步骤（优先使用项目 `tests/common` 中的本地 mock server，避免请求真实线上接口）；
3. 预期行为与实际行为。

我们会在收到报告后尽快确认并修复。

## 合规声明

请遵守所在地法律法规、酷狗音乐/酷狗概念版用户协议及版权规定，仅将本工具用于个人已获授权的内容备份与格式转换。音乐作品的版权归原权利人所有。
