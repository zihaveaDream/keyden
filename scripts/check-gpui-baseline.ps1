# 从历史提交只读核对旧版命令、事件常量与 main 窗口配置。
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Fail {
    param([string]$Location, [string]$Message)
    throw "[$Location] $Message"
}

function Read-TextFile {
    param([string]$Path)
    $text = & git -C $root show ($revision + ':' + $Path)
    if ($LASTEXITCODE) { Fail $Path '请检查仓库是否包含迁移前的基线提交' }
    return $text -join [Environment]::NewLine
}

function Get-RequiredProperty {
    param($Object, [string]$Name, [string]$Location)
    if ($null -eq $Object) {
        Fail $Location "对象为空，无法读取字段 $Name"
    }
    $prop = $Object.PSObject.Properties[$Name]
    if ($null -eq $prop) {
        Fail $Location "缺少字段 $Name"
    }
    return $prop.Value
}

function Assert-Number {
    param($Value, [double]$Expected, [string]$Location, [string]$Name)
    $isNumber = ($Value -is [int]) -or ($Value -is [long]) -or ($Value -is [double]) -or ($Value -is [decimal])
    if (-not $isNumber) {
        Fail $Location "$Name 不是数字：$Value"
    }
    if ([double]$Value -ne $Expected) {
        Fail $Location "$Name 期望 $Expected，实际 $Value"
    }
}

function Assert-Bool {
    param($Value, [bool]$Expected, [string]$Location, [string]$Name)
    if (-not ($Value -is [bool])) {
        Fail $Location "$Name 不是布尔值：$Value"
    }
    if ($Value -ne $Expected) {
        Fail $Location "$Name 期望 $Expected，实际 $Value"
    }
}

$root = Split-Path -Parent $PSScriptRoot
$revision = '01dd85d3b98c0046d102b967012ee62779c2db89'
$libPath = 'src-tauri/src/lib.rs'
$statePath = 'src-tauri/src/state.rs'
$trayPath = 'src-tauri/src/tray.rs'
$commandsDir = 'src-tauri/src/commands'
$confPath = 'src-tauri/tauri.conf.json'

# 基线 35 个命令函数名（显式固定）
$baseline = [string[]]@(
    'get_tokens',
    'get_codes',
    'add_token',
    'update_token',
    'delete_token',
    'toggle_pin',
    'reorder_tokens',
    'clear_all_tokens',
    'generate_preview',
    'parse_text',
    'scan_clipboard',
    'scan_file',
    'scan_screen',
    'copy_text',
    'read_clipboard_text',
    'export_json_file',
    'export_txt_file',
    'import_file',
    'save_token_qr',
    'sync_get_config',
    'sync_set_token',
    'sync_validate_token',
    'sync_bind_gist',
    'sync_push',
    'sync_pull',
    'sync_remote_newer',
    'get_settings',
    'set_settings',
    'get_autostart',
    'set_autostart',
    'set_keep_open',
    'app_version',
    'check_update',
    'quit_app',
    'minimize_panel'
)
if ($baseline.Count -ne 35) {
    Fail $PSCommandPath "基线必须包含 35 个函数名，实际 $($baseline.Count)"
}
$baselineSet = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
foreach ($name in $baseline) {
    if (-not $baselineSet.Add($name)) {
        Fail $PSCommandPath "基线函数名重复：$name"
    }
}

# 1. 提取 generate_handler! 中的 commands::模块::函数名
$libText = Read-TextFile $libPath
$handlerLoc = "$libPath : generate_handler!"
$handlerMatch = [regex]::Match($libText, 'generate_handler!\s*\[(?<body>[\s\S]*?)\]')
if (-not $handlerMatch.Success) {
    Fail $libPath '未找到 generate_handler![...]'
}
$handlerBody = $handlerMatch.Groups['body'].Value
$entryPattern = '^commands::(?<module>[A-Za-z_][A-Za-z0-9_]*)::(?<fn>[A-Za-z_][A-Za-z0-9_]*)$'
$entries = @()
$rawEntries = @($handlerBody -split ',')
for ($i = 0; $i -lt $rawEntries.Count; $i++) {
    $token = $rawEntries[$i].Trim()
    if ($token.Length -eq 0) {
        continue
    }
    $entryMatch = [regex]::Match($token, $entryPattern)
    if (-not $entryMatch.Success) {
        Fail $handlerLoc "第 $($i + 1) 个条目无法解析：$token"
    }
    $entries += [pscustomobject]@{
        Module = $entryMatch.Groups['module'].Value
        Fn = $entryMatch.Groups['fn'].Value
    }
}
if ($entries.Count -eq 0) {
    Fail $handlerLoc '未提取到任何 commands::模块::函数名'
}

$seenPath = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
$seenFn = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
foreach ($entry in $entries) {
    $full = "commands::$($entry.Module)::$($entry.Fn)"
    if (-not $seenPath.Add($full)) {
        Fail $handlerLoc "注册命令重复：$full"
    }
    if (-not $seenFn.Add($entry.Fn)) {
        Fail $handlerLoc "命令函数名重复：$($entry.Fn)"
    }
}

$actualNames = [string[]]@($entries | ForEach-Object { $_.Fn })
$actualSorted = [string[]]$actualNames.Clone()
[System.Array]::Sort($actualSorted, [System.StringComparer]::Ordinal)
$expectedSorted = [string[]]$baseline.Clone()
[System.Array]::Sort($expectedSorted, [System.StringComparer]::Ordinal)

$missing = @($baseline | Where-Object { -not $seenFn.Contains($_) })
$extra = @($actualNames | Where-Object { -not $baselineSet.Contains($_) })
if ($missing.Count -gt 0 -or $extra.Count -gt 0) {
    Fail $handlerLoc ("命令集合不一致：缺少 [{0}]，多余 [{1}]" -f ($missing -join ', '), ($extra -join ', '))
}
if ($actualSorted.Count -ne $expectedSorted.Count) {
    Fail $handlerLoc "命令数量不一致：实际 $($actualSorted.Count)，基线 $($expectedSorted.Count)"
}
for ($i = 0; $i -lt $expectedSorted.Count; $i++) {
    if ($actualSorted[$i] -cne $expectedSorted[$i]) {
        Fail $handlerLoc "命令排序第 $($i + 1) 项不一致：实际 $($actualSorted[$i])，基线 $($expectedSorted[$i])"
    }
}

# 2. 核对 emit 字符串常量（去重后集合严格相等）
$commandFiles = @(git -C $root ls-tree -r --name-only $revision -- $commandsDir | Where-Object { $_ -like '*.rs' })
if ($LASTEXITCODE) { Fail $commandsDir '基线读取失败' }
if ($commandFiles.Count -eq 0) {
    Fail $commandsDir '未找到 commands/*.rs'
}

$emitFiles = @($libPath, $statePath, $trayPath) + $commandFiles
$emitSet = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
foreach ($file in $emitFiles) {
    $text = Read-TextFile $file
    $callCount = [regex]::Matches($text, '\.emit\(').Count
    $emitMatches = [regex]::Matches($text, '\.emit\(\s*"(?<name>[^"\\]*)"')
    if ($emitMatches.Count -ne $callCount) {
        Fail $file "emit 调用共 $callCount 处，字符串常量仅 $($emitMatches.Count) 处（存在非常量或非常规写法）"
    }
    foreach ($m in $emitMatches) {
        $null = $emitSet.Add($m.Groups['name'].Value)
    }
}

$actualEmits = [string[]]@($emitSet)
[System.Array]::Sort($actualEmits, [System.StringComparer]::Ordinal)
$expectedEmits = [string[]]@('navigate', 'sync:auto-pushed', 'sync:done', 'vault-changed')
[System.Array]::Sort($expectedEmits, [System.StringComparer]::Ordinal)
$emitLoc = $revision + ':src-tauri/src'
if ($actualEmits.Count -ne $expectedEmits.Count) {
    Fail $emitLoc ("emit 常量集合不一致：实际 [{0}]，期望 [{1}]" -f ($actualEmits -join ', '), ($expectedEmits -join ', '))
}
for ($i = 0; $i -lt $expectedEmits.Count; $i++) {
    if ($actualEmits[$i] -cne $expectedEmits[$i]) {
        Fail $emitLoc "emit 常量排序第 $($i + 1) 项不一致：实际 $($actualEmits[$i])，期望 $($expectedEmits[$i])"
    }
}

# 3. 核对 tauri.conf.json 中 main 窗口唯一性与属性
$confText = Read-TextFile $confPath
try {
    $conf = $confText | ConvertFrom-Json
} catch {
    Fail $confPath "JSON 解析失败：$($_.Exception.Message)"
}
$appNode = Get-RequiredProperty $conf 'app' $confPath
$windowsRaw = Get-RequiredProperty $appNode 'windows' "$confPath : app"
$windows = @($windowsRaw)
$mainWindows = @()
for ($i = 0; $i -lt $windows.Count; $i++) {
    $win = $windows[$i]
    $labelLoc = "$confPath : app.windows[$i]"
    $label = Get-RequiredProperty $win 'label' $labelLoc
    if (($label -is [string]) -and ($label -ceq 'main')) {
        $mainWindows += $win
    }
}
if ($mainWindows.Count -ne 1) {
    Fail "$confPath : app.windows" "label=main 的窗口应唯一，实际 $($mainWindows.Count) 个"
}
$mainWin = $mainWindows[0]
$winLoc = "$confPath : app.windows[label=main]"

Assert-Number (Get-RequiredProperty $mainWin 'width' $winLoc) 340 $winLoc 'width'
Assert-Number (Get-RequiredProperty $mainWin 'height' $winLoc) 560 $winLoc 'height'
Assert-Number (Get-RequiredProperty $mainWin 'minWidth' $winLoc) 340 $winLoc 'minWidth'
Assert-Number (Get-RequiredProperty $mainWin 'minHeight' $winLoc) 400 $winLoc 'minHeight'
Assert-Bool (Get-RequiredProperty $mainWin 'visible' $winLoc) $false $winLoc 'visible'
Assert-Bool (Get-RequiredProperty $mainWin 'decorations' $winLoc) $false $winLoc 'decorations'
Assert-Bool (Get-RequiredProperty $mainWin 'maximizable' $winLoc) $false $winLoc 'maximizable'
Assert-Bool (Get-RequiredProperty $mainWin 'alwaysOnTop' $winLoc) $true $winLoc 'alwaysOnTop'
Assert-Bool (Get-RequiredProperty $mainWin 'skipTaskbar' $winLoc) $true $winLoc 'skipTaskbar'
Assert-Bool (Get-RequiredProperty $mainWin 'resizable' $winLoc) $true $winLoc 'resizable'

Write-Output ("gpui-baseline-ok commands={0} emit={1} commandFiles={2} mainWindows=1" -f $actualNames.Count, $actualEmits.Count, $commandFiles.Count)
