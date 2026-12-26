#Requires -Version 7
<#
.SYNOPSIS
生成 keyden 便携版 ZIP（仅消费预构建二进制，不执行编译）。

.DESCRIPTION
使用正式 GUI 包 keyden-app 和命令行包 keyden-cli。
ZIP 直接写入输出目录下的唯一临时文件，校验清单与 SHA-256 后原子发布。
若目标已存在且哈希不同，必须显式传入 -Force 才允许覆盖。
#>
[CmdletBinding()]
param(
    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression

function Fail {
    param([string]$Location, [string]$Message)
    throw "[$Location] $Message"
}

function Get-RequiredProperty {
    param($Object, [string]$Name, [string]$Location)
    if ($null -eq $Object) {
        Fail $Location "对象为空，无法读取字段 $Name"
    }
    $property = $Object.PSObject.Properties[$Name]
    if ($null -eq $property) {
        Fail $Location "缺少字段 $Name"
    }
    return $property.Value
}

function Assert-FileExists {
    param([string]$Path, [string]$Label)
    if (-not [IO.File]::Exists($Path)) {
        Fail $Label "缺少文件：$Path"
    }
}

function Get-StreamSha256Hex {
    param([IO.Stream]$Stream)
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        return [Convert]::ToHexString($sha.ComputeHash($Stream))
    }
    finally {
        $sha.Dispose()
    }
}

function Get-FileSha256Hex {
    param([string]$Path)
    $stream = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    try {
        return Get-StreamSha256Hex $stream
    }
    finally {
        $stream.Dispose()
    }
}

function Get-BytesSha256Hex {
    param([byte[]]$Bytes)
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        return [Convert]::ToHexString($sha.ComputeHash($Bytes))
    }
    finally {
        $sha.Dispose()
    }
}

function Assert-NotFixtureBinary {
    param([string]$Path, [string]$Label)
    $bytes = [IO.File]::ReadAllBytes($Path)
    $text = [Text.Encoding]::Latin1.GetString($bytes)
    if ($text.Contains('KEYDEN_FIXTURE_KEY_HEX', [StringComparison]::Ordinal)) {
        Fail $Label "二进制包含 KEYDEN_FIXTURE_KEY_HEX 隔离标记，拒绝打包：$Path"
    }
}

function Add-ZipEntryFromStream {
    param($Archive, [string]$EntryName, [IO.Stream]$Source)
    $entry = $Archive.CreateEntry($EntryName, [System.IO.Compression.CompressionLevel]::Optimal)
    # 固定时间戳，使相同输入的 ZIP 内容稳定
    $entry.LastWriteTime = [DateTimeOffset]::new(2000, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
    $target = $entry.Open()
    try {
        $Source.CopyTo($target)
    }
    finally {
        $target.Dispose()
    }
}

function Add-ZipEntryFromFile {
    param($Archive, [string]$EntryName, [string]$FilePath)
    $source = [IO.File]::Open($FilePath, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    try {
        Add-ZipEntryFromStream -Archive $Archive -EntryName $EntryName -Source $source
    }
    finally {
        $source.Dispose()
    }
}

function Add-ZipEntryFromBytes {
    param($Archive, [string]$EntryName, [byte[]]$Bytes)
    $source = [IO.MemoryStream]::new($Bytes, $false)
    try {
        Add-ZipEntryFromStream -Archive $Archive -EntryName $EntryName -Source $source
    }
    finally {
        $source.Dispose()
    }
}

function Assert-ZipContents {
    param(
        [string]$ZipPath,
        [string[]]$ExpectedNames,
        $ExpectedHashes,
        [string]$Label
    )
    $stream = [IO.File]::Open($ZipPath, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    try {
        $archive = [System.IO.Compression.ZipArchive]::new(
            $stream,
            [System.IO.Compression.ZipArchiveMode]::Read,
            $true)
        try {
            $entries = @($archive.Entries)
            if ($entries.Count -ne $ExpectedNames.Count) {
                Fail $Label "ZIP 清单数量不符：期望 $($ExpectedNames.Count)，实际 $($entries.Count)"
            }
            $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
            foreach ($entry in $entries) {
                $name = $entry.FullName
                if (-not $seen.Add($name)) {
                    Fail $Label "ZIP 包含重复条目：$name"
                }
                if ($name.EndsWith('/')) {
                    Fail $Label "ZIP 包含目录条目而非文件：$name"
                }
                if (-not $ExpectedHashes.ContainsKey($name)) {
                    Fail $Label "ZIP 包含未预期条目：$name"
                }
                $entryStream = $entry.Open()
                try {
                    $actual = Get-StreamSha256Hex $entryStream
                }
                finally {
                    $entryStream.Dispose()
                }
                $expected = [string]$ExpectedHashes[$name]
                if ($actual -ne $expected) {
                    Fail $Label "ZIP 条目 SHA-256 与源不一致：$name（期望 $expected，实际 $actual）"
                }
            }
            foreach ($name in $ExpectedNames) {
                if (-not $seen.Contains($name)) {
                    Fail $Label "ZIP 缺少条目：$name"
                }
            }
        }
        finally {
            $archive.Dispose()
        }
    }
    finally {
        $stream.Dispose()
    }
}

if ([string]::IsNullOrWhiteSpace($PSScriptRoot)) {
    Fail '脚本根' '无法从 $PSScriptRoot 推导脚本目录'
}
$root = Split-Path -Parent $PSScriptRoot
$rootFull = [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetFullPath($root))

$guiPackage = 'keyden-app'
$guiExeName = 'keyden-app.exe'
$guiLabel = '正式 GUI'

$previousIncremental = [Environment]::GetEnvironmentVariable('CARGO_INCREMENTAL')
$locationPushed = $false
$tempZip = $null
$published = $false

try {
    Push-Location -LiteralPath $root
    $locationPushed = $true
    $env:CARGO_INCREMENTAL = '0'

    # 仅读取元数据，不触发编译
    $metadataArgs = @(
        '--config', 'build.incremental=false',
        'metadata',
        '--no-deps',
        '--format-version', '1',
        '--locked'
    )
    $metadataOutput = & cargo @metadataArgs
    if ($LASTEXITCODE -ne 0) {
        Fail 'cargo metadata' "执行失败，退出码 $LASTEXITCODE"
    }
    $metadataText = (@($metadataOutput) -join [Environment]::NewLine).Trim()
    if ([string]::IsNullOrWhiteSpace($metadataText)) {
        Fail 'cargo metadata' '输出为空'
    }
    try {
        $metadata = $metadataText | ConvertFrom-Json -Depth 100
    }
    catch {
        Fail 'cargo metadata' "JSON 解析失败：$($_.Exception.Message)"
    }

    $workspaceRoot = [IO.Path]::GetFullPath([string](Get-RequiredProperty $metadata 'workspace_root' 'cargo metadata'))
    $workspaceRootFull = [IO.Path]::TrimEndingDirectorySeparator($workspaceRoot)
    if (-not [string]::Equals($workspaceRootFull, $rootFull, [StringComparison]::OrdinalIgnoreCase)) {
        Fail 'cargo metadata' "workspace root 与脚本推导的仓库根不一致：$workspaceRoot"
    }
    $targetDir = [IO.Path]::GetFullPath([string](Get-RequiredProperty $metadata 'target_directory' 'cargo metadata'))

    $packages = @(Get-RequiredProperty $metadata 'packages' 'cargo metadata')
    $guiFound = @($packages | Where-Object { $_.name -eq $guiPackage })
    if ($guiFound.Count -ne 1) {
        Fail 'cargo metadata' "未唯一找到 GUI 包 $guiPackage（匹配 $($guiFound.Count) 个）"
    }
    $cliFound = @($packages | Where-Object { $_.name -eq 'keyden-cli' })
    if ($cliFound.Count -ne 1) {
        Fail 'cargo metadata' "未唯一找到 CLI 包 keyden-cli（匹配 $($cliFound.Count) 个）"
    }
    $guiVersion = [string](Get-RequiredProperty ($guiFound[0]) 'version' "包 $guiPackage")
    $cliVersion = [string](Get-RequiredProperty ($cliFound[0]) 'version' '包 keyden-cli')
    if ([string]::IsNullOrWhiteSpace($guiVersion) -or $guiVersion -notmatch '^[0-9A-Za-z][0-9A-Za-z.+-]*$') {
        Fail 'cargo metadata' "GUI 包 $guiPackage 版本号非法：$guiVersion"
    }
    if ($guiVersion -ne $cliVersion) {
        Fail 'cargo metadata' "GUI 包 $guiPackage 版本 $guiVersion 与 CLI 包 keyden-cli 版本 $cliVersion 不一致"
    }
    $version = $guiVersion

    $releaseDir = Join-Path $targetDir 'release'
    $guiSource = Join-Path $releaseDir $guiExeName
    $cliSource = Join-Path $releaseDir 'keyden.exe'
    Assert-FileExists $guiSource $guiLabel
    Assert-FileExists $cliSource 'CLI'
    Assert-NotFixtureBinary $guiSource $guiLabel
    Assert-NotFixtureBinary $cliSource 'CLI'

    $licenseSource = Join-Path $root 'LICENSE'
    $apacheSource = Join-Path $root 'crates/keyden-app/LICENSE-APACHE'
    Assert-FileExists $licenseSource '许可证'
    Assert-FileExists $apacheSource 'Apache 许可证'

    $guiSourceHash = Get-FileSha256Hex $guiSource
    $cliSourceHash = Get-FileSha256Hex $cliSource
    $licenseBytes = [IO.File]::ReadAllBytes($licenseSource)
    $apacheBytes = [IO.File]::ReadAllBytes($apacheSource)
    $licenseHash = Get-BytesSha256Hex $licenseBytes
    $apacheHash = Get-BytesSha256Hex $apacheBytes

    $readmeText = @"
keyden v$version 便携版 | Windows 离线 OTP 验证器

在电脑上取码
  1. 解压后双击 keyden.exe，无需安装。切换版本前请从托盘右键菜单退出旧实例。
  2. 按 Ctrl+Shift+K 或点击托盘图标，输入服务商、账户名或标签。
  3. 单击目标账户行复制验证码，或用上下方向键选择账户、按 Enter 复制高亮行的验证码，再回到登录页粘贴。
  4. 点击底栏图钉可保持窗口置顶。向顶部或左右边缘拖动，出现圆角手柄后松手停靠。悬停在手柄上可展开面板。

添加与迁移
  - 网站显示绑定二维码：点左下角“+”→“全屏识别”，或按 Win+Shift+S 截图后选“扫描剪贴板”。
  - Google Authenticator：在手机上导出账号，安全地将迁移码图片传到电脑。
    点“+”→“选择图片”，逐张导入，核对勾选的新账户后点“添加所选”。只迁移 TOTP，跳过 HOTP。
  - 密钥或链接：粘贴 Base32 密钥、otpauth:// 或 otpauth-migration:// 链接，每行一条，按 Ctrl+Enter 解析。
  - 热键、外观和列表密度在“设置 → 通用”调整。点击系统托盘图标可收起或打开面板，右键菜单可退出。

备份与换机
  - 在“设置 → 数据”选择“导出完整备份”保存 JSON，换机后点“导入账户”追加新账户。相同密钥会去重。
  - “导出验证器链接”生成每行一条 OTP 链接的 TXT 文件。只迁移一个账户时，右键该账户选择“下载二维码”。
  - 数据默认保存在 %APPDATA%\keyden，保管库密钥由 Windows 凭据管理器保存。
    便携版和安装版默认共享当前用户的数据。复制程序目录或单独复制 vault.enc 都不足以换机。
    KEYDEN_DATA_DIR 可指定数据目录，密钥仍保存在 Windows 凭据管理器中。
  - 导出文件、迁移二维码和 OTP 链接包含长期密钥，请加密保管。新设备验证成功后再停用原验证器。
    GitHub Gist 同步可选。Gist 内容是明文，确认拉取会替换本机账户，请先备份。

命令行工具（在解压目录的 PowerShell 中运行）
  .\cli\keyden.exe get "GitHub:work@example.com"   查询指定账户，请替换示例账户
  .\cli\keyden.exe search GitHub                   查找相关账户
  .\cli\keyden.exe list                            列出全部账户和当前验证码
  命令行和桌面版共用本地保管库，查询时可关闭桌面版。共享屏幕时请留意终端输出。

项目与许可
  - 项目主页：https://github.com/zihaveaDream/keyden
  - 本项目基于 tasselx/Keyden（macOS）移植，采用 MIT License（见 LICENSE）；
    部分组件采用 Apache License 2.0（见 LICENSE-APACHE）。
"@
    $readmeText = $readmeText -replace '\r?\n', "`r`n"
    $readmeBytes = [Text.UTF8Encoding]::new($false).GetBytes($readmeText)
    $readmeHash = Get-BytesSha256Hex $readmeBytes

    $expectedNames = [string[]]@(
        'keyden.exe',
        'cli/keyden.exe',
        'README.txt',
        'LICENSE',
        'LICENSE-APACHE'
    )
    $expectedHashes = [Collections.Generic.Dictionary[string, string]]::new([StringComparer]::Ordinal)
    $expectedHashes.Add('keyden.exe', $guiSourceHash)
    $expectedHashes.Add('cli/keyden.exe', $cliSourceHash)
    $expectedHashes.Add('README.txt', $readmeHash)
    $expectedHashes.Add('LICENSE', $licenseHash)
    $expectedHashes.Add('LICENSE-APACHE', $apacheHash)

    $outDir = Join-Path $targetDir 'release/bundle/portable'
    $outDir = [IO.Path]::GetFullPath($outDir)
    [IO.Directory]::CreateDirectory($outDir) | Out-Null

    $fileName = "keyden_${version}_portable_x64.zip"
    $targetPath = [IO.Path]::GetFullPath((Join-Path $outDir $fileName))
    do {
        $tempZip = Join-Path $outDir ("keyden_${version}_portable_x64_{0}.tmp.zip" -f [guid]::NewGuid().ToString('N'))
    } while ([IO.File]::Exists($tempZip))

    $stream = $null
    $archive = $null
    try {
        $stream = [IO.File]::Open(
            $tempZip,
            [IO.FileMode]::CreateNew,
            [IO.FileAccess]::ReadWrite,
            [IO.FileShare]::None)
        $archive = [System.IO.Compression.ZipArchive]::new(
            $stream,
            [System.IO.Compression.ZipArchiveMode]::Create,
            $false)
        Add-ZipEntryFromFile -Archive $archive -EntryName 'keyden.exe' -FilePath $guiSource
        Add-ZipEntryFromFile -Archive $archive -EntryName 'cli/keyden.exe' -FilePath $cliSource
        Add-ZipEntryFromBytes -Archive $archive -EntryName 'README.txt' -Bytes $readmeBytes
        Add-ZipEntryFromBytes -Archive $archive -EntryName 'LICENSE' -Bytes $licenseBytes
        Add-ZipEntryFromBytes -Archive $archive -EntryName 'LICENSE-APACHE' -Bytes $apacheBytes
    }
    finally {
        if ($null -ne $archive) {
            $archive.Dispose()
        }
        if ($null -ne $stream) {
            $stream.Dispose()
        }
    }

    # 重新打开实际 ZIP，校验清单与内容哈希
    Assert-ZipContents -ZipPath $tempZip -ExpectedNames $expectedNames -ExpectedHashes $expectedHashes -Label 'ZIP 校验'
    if ((Get-FileSha256Hex $guiSource) -ne $guiSourceHash) {
        Fail $guiLabel "源文件在打包期间发生变化：$guiSource"
    }
    if ((Get-FileSha256Hex $cliSource) -ne $cliSourceHash) {
        Fail 'CLI' "源文件在打包期间发生变化：$cliSource"
    }

    $tempZipHash = Get-FileSha256Hex $tempZip
    $overwrite = $false
    if ([IO.File]::Exists($targetPath)) {
        $existingHash = Get-FileSha256Hex $targetPath
        if ($existingHash -ne $tempZipHash -and -not $Force) {
            Fail $targetPath "目标已存在且 SHA-256 不同，如需覆盖请显式传入 -Force"
        }
        $overwrite = $true
    }

    [IO.File]::Move($tempZip, $targetPath, $overwrite)
    $published = $true
    $tempZip = $null

    $finalHash = Get-FileSha256Hex $targetPath
    if ($finalHash -ne $tempZipHash) {
        Fail $targetPath "发布后 SHA-256 与临时包不一致"
    }
    Write-Output "SHA256: $finalHash"
    Write-Output "完整路径: $targetPath"
}
finally {
    if ($null -eq $previousIncremental) {
        [Environment]::SetEnvironmentVariable('CARGO_INCREMENTAL', $null, [EnvironmentVariableTarget]::Process)
    }
    else {
        [Environment]::SetEnvironmentVariable('CARGO_INCREMENTAL', $previousIncremental, [EnvironmentVariableTarget]::Process)
    }
    if ($locationPushed) {
        Pop-Location
    }
    if (-not $published -and $null -ne $tempZip -and [IO.File]::Exists($tempZip)) {
        [IO.File]::Delete($tempZip)
    }
}
