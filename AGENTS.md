# AGENTS.md

本文件适用于仓库根目录及其全部子目录，用于约束自动化代理和贡献者在 keyden 中的修改、验证与发布产物管理。

## 项目定位

keyden 是使用 Rust 2021、GPUI 0.3.0 与 Win32 构建的 Windows 系统托盘 TOTP 验证器。核心目标是保持 GUI、CLI 以及 macOS keyden 数据格式和行为的一致性。

## 目录职责

| 路径 | 职责 | 修改约束 |
|---|---|---|
| `crates/keyden-core/` | 模型、TOTP、加密、存储、迁移、导入导出、同步、二维码 | 保持无 GUI 依赖；兼容性逻辑必须有测试 |
| `crates/keyden-cli/` | `keyden.exe` 命令行入口 | 复用 `keyden-core`，不得复制核心业务逻辑 |
| `crates/keyden-app/src/ui/` | GPUI 面板、控件和设置页面 | 保留中英文界面及异步任务生命周期 |
| `crates/keyden-app/src/services/` | 写入队列、账户投影、批量处理、偏好与同步 | 复用核心业务，保存成功后发布快照 |
| `crates/keyden-app/src/platform/windows/` | 托盘、热键、窗口和系统集成 | 将 Win32 调用及资源释放集中在平台边界 |
| `scripts/` | 构建与打包脚本 | 脚本必须支持 PowerShell，路径使用仓库根目录推导 |
| `project_docs/` | 架构、功能、会话回顾与变更日志 | 按“文档同步”规则更新 |
| `Keyden-main/` | macOS 原版参考源码 | 默认只读；除非任务明确要求，不修改该目录 |

## 开发规则

1. 核心业务优先放入 `keyden-core`，GUI 和 CLI 只负责适配输入、输出及平台能力。
2. 修改 `Token`、`Vault`、日期编码、`otpauth://`、Gist 负载或加密容器时，必须保留 macOS/Swift 兼容性并补充回归测试。
3. 修改页面事件时同步检查订阅者、忙碌与取消状态、失败提示和测试。文件、扫码与网络操作在后台执行。
4. 运行验证使用 `migration-fixture` 和 `.tmp/gpui-migration/` 下独立合成库。正式构建禁用该特性，打包前核实输入。
5. 不硬编码本机路径、代理地址、GitHub PAT、Gist ID、TOTP secret 或真实账户数据。
6. 不读取、覆盖或提交 `%APPDATA%\keyden`、Windows 凭据管理器内容及任何真实 `vault.enc`。
7. 依赖变更同步 `Cargo.lock`，并用 `scripts/measure-dependencies.ps1` 核对 Windows 依赖数量。
8. 只修改任务相关文件，避免无关重排、批量格式变化或对参考源码的顺手修订。

## 常用命令

```powershell
# PowerShell 7、Rust 1.100.1 MSVC 与 Windows SDK
$env:CARGO_INCREMENTAL = '0'
New-Item -ItemType Directory -Force .tmp/gpui-migration | Out-Null
$env:TEMP = $env:TMP = (Resolve-Path .tmp/gpui-migration).Path
cargo fmt --all -- --check
cargo test --workspace --locked
cargo test --workspace --locked --features keyden-app/migration-fixture
./scripts/run-gpui-fixture.ps1 -Count 20 -Opaque

# 正式构建与打包，安装包需要 NSIS 3.11
cargo build --release --locked -p keyden-app -p keyden-cli
./scripts/build-installer.ps1
./scripts/build-portable.ps1
```

按改动范围选择验证命令。文档或纯资源调整不应仅为“跑全量测试”而恢复数十 GiB 的 Cargo 缓存；未运行的验证需在交付说明中明确。

## 发布产物约定

构建工具的原始输出与仓库最终保留的交付物分开管理：

| 类型 | 路径 | 策略 |
|---|---|---|
| NSIS 原始输出 | `target/release/bundle/nsis/keyden_<VERSION>_x64-setup.exe` | 构建完成后提升到 `target/` 第一层 |
| 便携版原始输出 | `target/release/bundle/portable/keyden_<VERSION>_portable_x64.zip` | 构建完成后提升到 `target/` 第一层 |
| 最终安装包 | `target/keyden_<VERSION>_x64-setup.exe` | 保留 |
| 最终便携包 | `target/keyden_<VERSION>_portable_x64.zip` | 保留 |
| Cargo 中间产物 | `target/debug/`、`target/release/` 其余内容 | 可重新生成，交付前清理 |
| 工具会话数据 | `.zcode/` | 不属于产品产物，可清理 |

当前干净状态下，`target/` 第一层只保留安装包和便携包。整理发布产物时遵循以下顺序：

1. 完成 NSIS、CLI 和便携版构建；
2. 将两个发行文件移动到 `target/` 第一层；
3. 使用 `Get-FileHash -Algorithm SHA256` 校验移动前后文件；
4. 校验通过并确认清理范围后再删除 `target/release/`、`target/debug/` 等可重建内容。

`cargo clean` 会连同 `target/` 第一层的发行文件一起删除；发行包仍位于 `target/` 时不要直接运行该命令。若必须运行，先将发行包复制到工作区内独立保留目录并完成哈希校验。

项目名统一为 `keyden`，主页为 [zihaveaDream/keyden](https://github.com/zihaveaDream/keyden)。下一次发布使用 `v0.1.0`，配置文件使用 `0.1.0`。版本发布时同步检查 `Cargo.toml`、`crates/keyden-app/keyden.rc`、双语 README 中的版本号与产物文件名。

## 文档同步

- `README.md`：面向用户，功能、安装路径、构建命令或目录结构变化时更新。
- `project_docs/README_architecture.md`：模块边界、数据流、平台实现或构建发布流程变化时更新。
- `project_docs/README_features.md`：仅在业务能力变化时更新；纯清理或文档维护不改写功能描述。
- `project_docs/README.review.md`：追加本次操作、验证、错误及解决过程。
- `project_docs/changelog.md`：在顶部 `[Unreleased]` 中按 Added/Changed/Fixed/Removed 记录用户可见或维护层面的变化。
- Markdown 使用相对链接；Mermaid 图必须保持语法完整；路径示例应与仓库实际结构一致。

## 完成标准

- 改动符合模块职责，未触碰真实凭据或用户数据。
- 已执行与改动范围匹配的验证，或明确说明未执行原因。
- README、架构、回顾和 changelog 已按影响范围同步。
- 发布包存在时，仍位于 `target/` 第一层且 SHA-256 校验未变化。
- 未遗留临时脚本、计划文件或可安全删除的大型构建缓存。
