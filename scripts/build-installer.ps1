#Requires -Version 7
# 使用已编译的 Windows x64 GUI 生成当前用户安装包。
[CmdletBinding()]
param(
    [string]$MakeNsis = 'makensis.exe',
    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$nsis = (Get-Command $MakeNsis -CommandType Application -ErrorAction Stop).Source
$sdk = Get-ChildItem (Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Windows Kits\10\bin\*\x64\fxc.exe') |
    Sort-Object -Property FullName -Descending | Select-Object -First 1
if (!$sdk -or !(Test-Path (Join-Path $sdk.DirectoryName 'rc.exe') -PathType Leaf)) {
    throw '需要包含 fxc.exe 与 rc.exe 的 Windows SDK。'
}
if (!(Get-Command cl.exe -CommandType Application -ErrorAction SilentlyContinue)) {
    $vswhere = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (!(Test-Path -LiteralPath $vswhere -PathType Leaf)) { throw '未找到 MSVC 或 vswhere.exe。' }
    $cl = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -find 'VC\Tools\MSVC\**\bin\Hostx64\x64\cl.exe'
    if ($LASTEXITCODE -or !$cl) { throw '需要 Visual Studio x64 C++ 工具链。' }
}

$package = 'keyden-app'
$previous = $env:CARGO_INCREMENTAL
Push-Location -LiteralPath $root
try {
    $env:CARGO_INCREMENTAL = '0'
    $raw = & cargo --config build.incremental=false metadata --locked --no-deps --format-version 1
    if ($LASTEXITCODE) { throw 'cargo metadata 失败。' }
    $metadata = ($raw -join [Environment]::NewLine) | ConvertFrom-Json -Depth 100
    $gui = @($metadata.packages | Where-Object name -eq $package)
    if ($gui.Count -ne 1) { throw "找不到唯一的 $package 包。" }
    $version = $gui[0].version
    if ($version -notmatch '^\d+\.\d+\.\d+$') { throw '版本号必须是三段数字。' }
    $exe = Join-Path $metadata.target_directory "release\$package.exe"
    $icon = Join-Path $root 'crates\keyden-app\icon.ico'
    $mit = Join-Path $root 'LICENSE'
    $apache = Join-Path $root 'crates\keyden-app\LICENSE-APACHE'
    foreach ($path in $exe, $icon, $mit, $apache) {
        if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw "缺少输入文件：$path" }
    }
    if ([Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($exe)).Contains('KEYDEN_FIXTURE_KEY_HEX')) {
        throw '拒绝打包隔离测试程序。'
    }
    if ((Get-Item -LiteralPath $exe).VersionInfo.ProductVersion -ne $version) { throw 'GUI 版本不匹配。' }
    $sourceHash = (Get-FileHash -LiteralPath $exe).Hash
    $dir = Join-Path $metadata.target_directory 'release\bundle\nsis'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $dest = Join-Path $dir ('keyden_{0}_x64-setup.exe' -f $version)
    if ((Test-Path -LiteralPath $dest) -and !$Force) { throw "已存在：$dest；重建请用 -Force。" }
    $staged = Join-Path $dir ("keyden-" + [guid]::NewGuid() + ".exe")
    try {
        $options = @('/V2', "/DVERSION=$version", "/DOUTFILE=$staged", "/DGUI=$exe",
                     "/DICON=$icon", "/DMIT_LICENSE=$mit", "/DAPACHE_LICENSE=$apache",
                     (Join-Path $PSScriptRoot 'keyden.nsi'))
        & $nsis @options
        if ($LASTEXITCODE) { throw "makensis 失败，退出码 $LASTEXITCODE。" }
        if ((Get-FileHash -LiteralPath $exe).Hash -ne $sourceHash) { throw '打包时 GUI 发生变化。' }
        $info = Get-Item -LiteralPath $staged
        if (!$info.Length -or $info.VersionInfo.ProductVersion -ne $version) { throw '安装程序版本校验失败。' }
        $digest = (Get-FileHash -LiteralPath $staged).Hash
        [IO.File]::Move($staged, $dest, [bool]$Force)
        if ((Get-FileHash -LiteralPath $dest).Hash -ne $digest) { throw '安装包哈希不一致。' }
        "SHA256: $digest"
        "完整路径: $dest"
    } finally {
        if (Test-Path -LiteralPath $staged -PathType Leaf) { Remove-Item -LiteralPath $staged }
    }
} finally {
    $env:CARGO_INCREMENTAL = $previous
    Pop-Location
}
