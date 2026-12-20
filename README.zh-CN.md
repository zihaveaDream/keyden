<div align="center">

<img src="app-icon.png" alt="keyden" width="76" height="76" />

# keyden

**简洁优雅的 Windows 托盘 TOTP 验证器，离线运行，开箱即用**

常驻 Windows 托盘的双因素认证器。随手唤起，搜索账户，复制验证码，让登录不打断工作流。

[English](README.md) · **简体中文**

[![版本](https://img.shields.io/badge/version-v0.1.0-5856D6?style=flat-square)](crates/keyden-app/Cargo.toml)
[![Windows x64](https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078D6?style=flat-square)](#快速上手)
[![许可证](https://img.shields.io/badge/License-MIT-green?style=flat-square)](LICENSE)

**[下载 Windows 版](https://github.com/zihaveaDream/keyden/releases)** · [快速上手](#快速上手) · [扫码添加](#扫码添加) · [从 Google 迁移](#从-google-authenticator-迁移) · [备份与导出](#备份与迁移) · [命令行](#命令行) · [构建](#构建与运行)

</div>

keyden 常驻 Windows 系统托盘，在本机生成基于时间的一次性密码（TOTP）。把已有账户从 Google Authenticator 迁入，或直接扫描网站的两步验证二维码。下次登录时，在电脑上就能复制验证码，切回浏览器即可粘贴。

- **毫秒级唤出，低占用常驻。** Windows 11 本机测试，20 个示例账户，面板从托盘再次显示的中位耗时为 **2.86 ms**，收起后私有工作集约 **12.1 MiB**。
- **解压即用。** 便携版自带图形界面和命令行工具，无需安装 Node.js 或 WebView2。日常取码无需联网，也无需绑定 GitHub。
- **迁入和导出都方便。** 从截图、图片文件或屏幕识别二维码，批量添加账户。换电脑可导出 JSON，换验证器可用 TXT、单账户二维码或 `otpauth://` 链接。

<p align="center">
  <a href="assets/images/gpui-panel-light-zh-v0.1.0.png"><img src="assets/images/gpui-panel-light-zh-v0.1.0.png" alt="浅色模式：按服务商分组的四个示例账户" width="270" /></a>
  <a href="assets/images/gpui-panel-dark-zh-v0.1.0.png"><img src="assets/images/gpui-panel-dark-zh-v0.1.0.png" alt="深色模式：底栏图钉已点亮，窗口保持置顶" width="270" /></a>
</p>

## 快速上手

适用于 Windows 10 1809 及以上版本和 Windows 11（x64）。在 [Releases](https://github.com/zihaveaDream/keyden/releases) 选择发行包。以下文件名以 v0.1.0 为例。

| 版本 | 下载文件 | 使用方式 |
|---|---|---|
| 便携版，免安装或需要 CLI | `keyden_0.1.0_portable_x64.zip` | 解压后双击根目录的 `keyden.exe`。命令行程序位于 `cli\keyden.exe`。 |
| 安装版，日常在同一台电脑使用 | `keyden_0.1.0_x64-setup.exe` | 按向导安装，从桌面或开始菜单启动。默认目录为 `%LOCALAPPDATA%\keyden`。 |

**便携的是程序，账户跟随当前 Windows 用户。** 两个版本默认共用同一份本地保管库。切换版本前先从托盘右键菜单退出旧实例。换机或重装系统前请[导出账户](#备份与迁移)，仅复制程序目录会遗漏密钥。

### 扫码添加

在网站上启用两步验证时，选择「验证器应用」并保留二维码页面。点击 keyden 左下角的 **＋**，按二维码所在的位置选择入口：

| 二维码来源 | 操作 |
|---|---|
| 就在当前屏幕上 | 让二维码完整露出，点击「全屏识别」。识别到首个二维码后即停止，适合只有一个码的页面。 |
| 网页上有多个码，或只想识别其中一个 | 按 `Win+Shift+S` 框选目标码，四周留一点白边。回到 keyden 点击「扫描剪贴板」，无需另存截图。 |
| 已保存成图片 | 点击「选择图片…」，支持 PNG、JPEG、BMP、WebP 和 GIF。 |

核对服务商和账户名，点击「添加」→「完成」。回到列表，单击账户行复制验证码，粘贴到网站完成验证。妥善保存网站提供的恢复码。

**使用密钥或链接添加。** 将 Base32 密钥或 `otpauth://totp/` 链接每行粘贴一条，点击「解析」。需要指定参数时，点击添加页右上角的铅笔，按网站要求选用 SHA1、SHA256 或 SHA512。验证码支持 6、7、8 位，刷新周期可设为 1–3600 秒，默认 6 位、30 秒。

### 从 Google Authenticator 迁移

如果已经在手机上使用 Google Authenticator，可以一次迁移多个账户，省去逐个网站重新绑定的步骤。

1. **在手机上导出。** 在 Google Authenticator（Google 身份验证器）菜单中找到「转移账号 → 导出账号」，按提示验证身份，勾选要迁移的账户，生成迁移二维码。不同版本的菜单用词可能略有差异。
2. **在电脑上识别。** 将迁移码图片安全传到电脑，用「＋ → 选择图片…」打开。若它已显示在电脑屏幕上，可直接用「全屏识别」或截图后「扫描剪贴板」。已有 `otpauth-migration://` 链接时，直接粘贴并点「解析」。
3. **核对并添加。** 逐条选择「添加」或「跳过」，也可点击「全部添加」。相同密钥会去重。若手机生成多张二维码，请逐张导入，最后核对新增、重复和失败数量。
4. **验证登录。** 保留原验证器和恢复码，先用 keyden 生成的验证码完成一次登录。确认迁移成功后，清理临时图片和剪贴板历史中的迁移资料。

<p align="center">
  <a href="assets/images/gpui-add-zh-v0.1.0.png"><img src="assets/images/gpui-add-zh-v0.1.0.png" alt="添加账户：扫描剪贴板、选择图片或全屏识别" width="270" /></a>
  <a href="assets/images/gpui-migration-zh-v0.1.0.png"><img src="assets/images/gpui-migration-zh-v0.1.0.png" alt="Google 迁移向导：一条迁移链接中识别出四个待添加账户" width="270" /></a>
</p>

图中的 `1 / 4` 表示正在核对四个待添加账户中的第一个。keyden 支持按时间刷新的 **TOTP**，会跳过 Google 迁移码中的计数型 **HOTP**。识别在电脑本地完成，无需摄像头或 Google 账号授权。

## 界面预览

以上截图取自 Windows 上运行的 keyden v0.1.0，使用合成账户。分组标题和验证码以粗体显示。更多界面：[通用设置](assets/images/gpui-general-zh-v0.1.0.png)、[账户右键菜单](assets/images/gpui-menu-zh-v0.1.0.png)、[数据管理](assets/images/gpui-data-zh-v0.1.0.png)、[同步设置](assets/images/gpui-sync-zh-v0.1.0.png)。

## 功能清单

### 查找与整理账户

| 操作 | 使用方式 |
|---|---|
| 快速取码 | 按 `Ctrl+Shift+K` 或单击托盘图标，输入服务商、账户名或标签。单击目标账户行复制验证码，按 `Enter` 则复制第一条可见结果。复制成功后圆环短暂变成对勾。 |
| 看剩余时间 | 右侧圆环显示剩余时间占该账户刷新周期的比例，临近过期时变色。复制时会按当前时间重新取码。 |
| 整理多套账户 | 右键编辑账户、设置标签或置顶常用账户。底栏的分组按钮可切换分组和平铺视图。选择手动排序后可拖动账户。 |
| 找到折叠的账户 | 搜索时匹配组临时展开，清空搜索后恢复原折叠状态。未置顶的面板收起后自动清空搜索。 |
| 调整外观与启动 | 点击齿轮进入「设置 → 通用」，选择中英文、浅色或深色主题，也可跟随系统。支持调整字号、排序方式、开机自启和全局热键。 |

### 固定与移动窗口

- **临时置顶**：需要连续登录多个网站时，点击底栏图钉，切换应用也能看到验证码。再次点击取消置顶，退出程序后图钉复位。右键账户的「置顶」只改变列表顺序。
- **记忆位置**：拖动搜索框周围或底栏中间的空白处。下次打开时，面板会回到上次的位置。点「设置 → 通用 → 恢复默认窗口位置」可重新跟随托盘。
- **贴边停靠**：向工作区顶部、左侧或右侧拖动，看到蓝紫色圆角手柄时松手。把指针停在手柄上，面板会沿箭头方向展开，悬停期间保持在普通窗口上方，键盘焦点留在原应用。图钉关闭时，鼠标移开后面板自动收起。向屏幕内拖离边缘可解除停靠。
- **收起和退出**：在列表页按 `Esc`，或再次点击托盘图标即可收起。完全退出程序请右键托盘图标并选择退出。

## 备份与迁移

> [!WARNING]
> **绑定或迁移二维码、OTP 链接、JSON 和 TXT 导出文件都含有长期密钥。** 拿到密钥的人也能生成后续验证码。请使用加密存储和可信传输方式，避免将这些资料发到聊天群、公开工单或在线解码网站。

### 通过文件换机

| 目的 | 在 keyden 中操作 | 得到的内容 |
|---|---|---|
| 换电脑、重装系统或在 Windows 与 macOS 原版之间迁移 | 设置 → 数据 → 导出 JSON | 包含账户参数、标签和置顶信息的保管库 JSON。优先用它备份 keyden 账户。 |
| 批量转到支持 OTP 链接的工具 | 设置 → 数据 → 导出 TXT | 每行一条 `otpauth://totp/` 链接，适合交换验证码参数。 |
| 只迁移一个账户 | 右键账户 → 下载二维码，或复制 otpauth 链接 | 系统下载目录中的 512 × 512 PNG，或可粘贴到目标验证器的链接。 |

在新电脑上选择「设置 → 数据 → 导入文件…」，打开 UTF-8 编码的 JSON 或 TXT。支持 keyden 保管库 JSON、账户对象数组和每行一条 OTP 链接的文本文件。**文件导入按密钥去重，只追加新账户，保留本地已有账户。** 导入完成后核对账户并试用验证码。

### 通过 GitHub Gist 同步

本地生成验证码和文件迁移都可以离线完成。需要在多台设备间共享账户时，再配置 Gist。Windows 和 macOS 原版使用相同的 `keyden_vault.json` 格式。

> [!IMPORTANT]
> Gist 中保存的是**明文 JSON**。秘密 Gist 不公开列出，但知道链接的人也能读取。希望密钥只留在本机时，使用本地加密保管库和妥善保管的离线备份。

在 [GitHub 令牌设置](https://github.com/settings/tokens)创建带 `gist` 权限的令牌。打开「设置 → 同步」，填写 GitHub Token，点击「验证」，通过后「保存」。

| 场景 | 操作与影响 |
|---|---|
| 第一次上传 | 未绑定 Gist ID 时，点击「推送到 Gist」会新建秘密 Gist 并保存 ID。 |
| 接入已有备份 | 填写 Gist ID，点击「绑定」和「检查远端」。先备份本机独有的账户，再选择「从 Gist 拉取」。**确认后远端账户会替换本地全部账户。** |
| 自动备份 | 绑定后检查「变更后自动同步」开关。启用时，本地保存后约 2 秒自动推送；其他设备手动拉取。 |
| 两边都改过 | 暂停自动同步，先导出本地 JSON，再拉取远端并导入本地备份。相同密钥的不同标签需手动核对，确认后再推送。 |

普通推送会检查远端版本、同版本内容冲突和空库覆盖风险。两端数据相同时直接完成同步。「强制推送」会跳过这些检查，直接用本地账户覆盖远端。

自动推送遇到网络中断、连接超时或临时服务错误时，会在本次运行中依次等待 5、15、45 秒重试，最多 3 次。新修改优先同步，遇到冲突或权限错误时停止重试。手动推送和强制推送由用户重新发起。

### 本地数据与升级

| 位置 | 内容 |
|---|---|
| `%LOCALAPPDATA%\keyden` | 默认程序目录。安装程序在桌面和开始菜单创建快捷方式，账户数据单独存放。 |
| `%APPDATA%\keyden\vault.enc` | 使用 AES-256-GCM 加密的账户保管库。 |
| `%APPDATA%\keyden\settings.json` | 主题、语言、窗口尺寸、热键等偏好。 |
| `%APPDATA%\keyden\ui-state.json` | 分组折叠状态；文件不存在时分组默认展开。 |
| `%APPDATA%\keyden\window-position.json` | 手动移动后的显示器、相对位置和停靠边。恢复默认位置后清除。 |
| Windows 凭据管理器 · `com.keyden.app` | 保管库密钥 `encryption_key`，以及配置同步后保存的 `github_token` 和 `gist_id`。 |

**升级旧版。** 退出旧版后，用同一 Windows 用户启动新版，即可继续使用原保管库、设置和 Windows 凭据。首次升级时若没有 `ui-state.json`，分组默认展开。设置 `KEYDEN_DATA_DIR` 可指定数据目录，密钥仍由 Windows 凭据管理器保存。

本地保管库使用 AES-256-GCM 加密，无需另设主密码。具备该 Windows 用户凭据和文件访问权限的程序也可能取得账户密钥。重装系统或删除 `encryption_key` 后，仅凭 `vault.enc` 无法恢复账户。

## 命令行

便携包附带 CLI。它与图形界面读取同一份本地保管库，托盘程序退出后也能查询。在解压目录打开 PowerShell，把示例中的服务商和账户名换成自己的：

```powershell
.\cli\keyden.exe help
.\cli\keyden.exe search GitHub
.\cli\keyden.exe get "GitHub:work@example.com"
.\cli\keyden.exe list
```

- `get` 只匹配一个账户时，标准输出只有验证码。仅有一个 GitHub 账户时可写 `get GitHub`；多个账户可用 `服务商:账户名` 缩小范围，也可右键账户选择「复制 CLI 命令」。
- `search` 和 `list` 会显示账户、当前验证码和剩余秒数。查询忽略大小写，支持部分名称。`code` 等同于 `get`，`ls` 等同于 `list`。
- `get` 匹配多个账户时会将候选账户和验证码写入标准错误并返回退出码 1。录屏或共享终端时请留意这些输出。

**复制到剪贴板。** 下面的示例仅在查询成功且返回 6–8 位数字时更新剪贴板，保留前导零。

```powershell
$code = .\cli\keyden.exe get "GitHub:work@example.com"
if ($LASTEXITCODE -eq 0 -and $code -cmatch '^[0-9]{6,8}$') {
    Set-Clipboard -Value $code
}
```

## 常见问题

**快捷键没有反应。** 展开任务栏通知区域，点击 keyden 图标。进入「设置 → 通用 → 全局热键」，确认已启用，或重新录制无冲突的组合键。

**二维码识别失败。** 放大二维码，按 `Win+Shift+S` 单独截取完整图案和白边，再点「扫描剪贴板」。若网站提供手动密钥，也可以在添加页粘贴解析。

**迁移后账户数量偏少。** 确认已逐张导入所有迁移码，检查完成页的重复与失败数量。同一密钥只保留一条，Google 迁移码中的 HOTP 账户会被过滤。若原应用限制截图，可在对应网站按其安全流程重新绑定。

**验证码被网站拒绝。** 先检查账户和剩余时间。如果验证码即将过期，等下一组再提交。若仍报错，在 Windows「时间和语言 → 日期和时间」中同步系统时钟，并核对网站要求的算法、位数和周期。

## 构建与运行

以下步骤面向从源码构建的开发者。直接使用安装包或便携包时无需准备开发工具。

- Windows x64、PowerShell 7、Rust 1.100.1 MSVC（Rust 2021）
- Visual Studio「使用 C++ 的桌面开发」工作负载，以及含 `rc.exe` 和 `fxc.exe` 的 Windows SDK
- 生成安装包时另需独立的 NSIS 3.11（`makensis.exe`）

桌面端使用 GPUI 0.3.0 与 Win32，构建和运行均无需 Node.js 或 WebView2。以下命令在仓库根目录执行。

### GPUI 隔离启动

开始前先通过托盘退出正在运行的旧版 keyden。在已配置 Rust 1.100.1 MSVC 与 Windows SDK `rc.exe`、`fxc.exe` 的 PowerShell 7 中执行：

```powershell
pwsh -NoProfile -File ./scripts/run-gpui-fixture.ps1 -Count 20 -Opaque -Hotkey Ctrl+Alt+F10
```

[启动脚本](scripts/run-gpui-fixture.ps1)在 `.tmp/gpui-migration/` 下创建独立合成库，使用进程内凭据。账户数量可选 0、20、200、1000。`-Hidden` 静默启动，`-Dark` 选择深色，去掉 `-Opaque` 后按 Windows 设置决定背景材质。每轮之间通过托盘退出后再启动下一轮。

### 检查与打包

在仓库根目录的 PowerShell 7 中依次执行：

```powershell
$env:CARGO_INCREMENTAL='0'
New-Item -ItemType Directory -Force .tmp/gpui-migration | Out-Null
$env:TEMP = $env:TMP = (Resolve-Path .tmp/gpui-migration).Path
cargo fmt --all -- --check
cargo test --workspace --locked
cargo build --release --locked -p keyden-app -p keyden-cli
pwsh -NoProfile -File ./scripts/build-installer.ps1
pwsh -NoProfile -File ./scripts/build-portable.ps1
```

[安装脚本](scripts/build-installer.ps1)和[便携版打包脚本](scripts/build-portable.ps1)使用上一步生成的正式 Release 程序，会拒绝带隔离测试标记的二进制。若 `makensis.exe` 不在 `PATH` 中，使用安装脚本的 `-MakeNsis` 指定路径。两个脚本都可用 `-Force` 覆盖同名输出。

| 产物 | 原始输出路径 |
|---|---|
| 图形界面 | `target/release/keyden-app.exe` |
| 命令行工具 | `target/release/keyden.exe` |
| NSIS 安装包 | `target/release/bundle/nsis/keyden_0.1.0_x64-setup.exe` |
| 便携包 | `target/release/bundle/portable/keyden_0.1.0_portable_x64.zip` |

便携包根目录的 `keyden.exe` 来自正式 `keyden-app.exe`，命令行工具位于 `cli\keyden.exe`。发布时将安装包和便携包移到 `target/` 第一层，用 `Get-FileHash -Algorithm SHA256` 比对移动前后的哈希值。`cargo clean` 会删除整个 `target/`，包括已整理的发行包。详见[发布产物约定](AGENTS.md#发布产物约定)。

## 目录结构

- [crates/keyden-core](crates/keyden-core)：TOTP、保管库加密、存储、导入导出、二维码和 Gist 同步。
- [crates/keyden-cli](crates/keyden-cli)：命令行入口、账户匹配与输出。
- [crates/keyden-app](crates/keyden-app)：GPUI 桌面程序与 Win32 适配。输入控件参考了 GPUI 0.3.0 的 [Apache-2.0 示例](crates/keyden-app/LICENSE-APACHE)。
- [scripts](scripts)：GPUI 隔离启动与发行打包脚本。
- [assets/images](assets/images)：中英文 Windows 实机截图。

---

## 致谢

感谢 **[tasselx/Keyden](https://github.com/tasselx/Keyden)** 的作者 [tasselx](https://github.com/tasselx) 开源 macOS 菜单栏验证器。Windows 移植版沿用了原版的弹出面板与点击复制交互，并参考了账户模型、日期编码、Gist 同步格式和命令行查询规则。

本项目采用 [MIT 许可证](LICENSE)。

<div align="center">
  Windows 移植版 · <strong>r3d</strong> &nbsp;|&nbsp; macOS 原版 · <a href="https://github.com/tasselx/Keyden"><strong>tasselx/Keyden</strong></a>
</div>
