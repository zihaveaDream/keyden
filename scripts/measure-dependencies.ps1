#Requires -Version 7
<#
.SYNOPSIS
统计指定包的直接/普通/含构建依赖数量。
#>
[CmdletBinding()]
param(
    [string]$Package = 'keyden-app'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# 工作区根目录：脚本位于 scripts/ 下
$workspace = Split-Path -Parent $PSScriptRoot
$target = 'x86_64-pc-windows-msvc'

# 执行 cargo tree，解析包标识并按完整标识去重排序
function Invoke-CargoTree {
    param([string[]]$ExtraArgs = @())

    $cargoArgs = @(
        '--config', 'build.incremental=false'
        'tree', '--frozen'
        '-p', $Package
        '--target', $target
        '--prefix', 'none'
        '--format', '{p}'
    ) + $ExtraArgs

    $raw = & cargo @cargoArgs 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "cargo tree 退出码 $LASTEXITCODE：$($raw -join [Environment]::NewLine)"
    }
    if (-not $raw) {
        throw 'cargo tree 输出为空'
    }

    # 仅保留包标识行，去掉尾随空格与 (*) 标记
    $ids = foreach ($line in $raw) {
        $text = [string]$line
        if ($text -match '^\S+ v\d') {
            ($text -replace '\s+\(\*\)\s*$', '').TrimEnd()
        }
    }
    $sorted = @($ids | Sort-Object -Unique)
    if ($sorted.Count -eq 0) {
        throw 'cargo tree 未解析到任何包标识'
    }
    return $sorted
}

$previousIncremental = $env:CARGO_INCREMENTAL
try {
    # 临时关闭增量编译
    $env:CARGO_INCREMENTAL = '0'
    Push-Location $workspace
    try {
        $normalIds = @(Invoke-CargoTree -ExtraArgs @('-e', 'normal'))
        $normalBuildIds = @(Invoke-CargoTree -ExtraArgs @('-e', 'normal,build'))
        $depthOneIds = @(Invoke-CargoTree -ExtraArgs @('-e', 'normal', '--depth', '1'))

        # 直接普通依赖：减去根包自身
        $rootPattern = '^' + [regex]::Escape($Package) + ' v\d'
        $directIds = @($depthOneIds | Where-Object { $_ -notmatch $rootPattern })
    }
    finally {
        Pop-Location
    }
}
finally {
    # 恢复原有 CARGO_INCREMENTAL
    if ($null -eq $previousIncremental) {
        Remove-Item -Path Env:CARGO_INCREMENTAL -ErrorAction SilentlyContinue
    }
    else {
        $env:CARGO_INCREMENTAL = $previousIncremental
    }
}

[PSCustomObject]@{
    Package     = $Package
    Direct      = $directIds.Count
    Normal      = $normalIds.Count
    NormalBuild = $normalBuildIds.Count
}
