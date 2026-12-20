#Requires -Version 7
[CmdletBinding()]
param(
    [ValidateSet(0, 20, 200, 1000)]
    [int]$Count = 20,
    [switch]$Hidden,
    [switch]$Dark,
    [switch]$Opaque,
    [string]$Hotkey = 'Ctrl+Shift+K'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$scratch = Join-Path $root '.tmp/gpui-migration'
$session = Join-Path $scratch ("fixture-" + [guid]::NewGuid())
$target = Join-Path $scratch 'gpui-target'
$previous = @{}
foreach ($name in 'CARGO_INCREMENTAL', 'CARGO_TARGET_DIR', 'TEMP', 'TMP') {
    $previous[$name] = [Environment]::GetEnvironmentVariable($name)
}

Push-Location $root
try {
    New-Item -Type Directory -Path $session | Out-Null
    $env:CARGO_INCREMENTAL = '0'
    $env:CARGO_TARGET_DIR = $target
    $env:TMP = $env:TEMP = $scratch

    # 两个构建都使用锁文件。密钥只传给本次运行的两个子进程。
    cargo --config build.incremental=false build --locked -p keyden-core --features migration-fixture --example migration_fixture
    if ($LASTEXITCODE) { throw '合成库生成器构建失败' }
    cargo --config build.incremental=false build --locked -p keyden-app --features migration-fixture
    if ($LASTEXITCODE) { throw 'GPUI 隔离程序构建失败' }

    $key = [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(32))
    $options = @("--hotkey=$Hotkey")
    if ($Hidden) { $options += '--hidden' }
    if ($Dark) { $options += '--dark' }
    if ($Opaque) { $options += '--opaque' }

    $programs = @(
        @{ Path = 'debug/examples/migration_fixture.exe'; Options = @([string]$Count) }
        @{ Path = 'debug/keyden-app.exe'; Options = $options }
    )
    foreach ($program in $programs) {
        $start = [Diagnostics.ProcessStartInfo]::new((Join-Path $target $program.Path))
        $start.WorkingDirectory = $session
        $start.UseShellExecute = $false
        $start.Environment['KEYDEN_DATA_DIR'] = $session
        $start.Environment['KEYDEN_FIXTURE_KEY_HEX'] = $key
        foreach ($argument in $program.Options) { $start.ArgumentList.Add($argument) }
        $process = [Diagnostics.Process]::Start($start)
        try {
            $process.WaitForExit()
            if ($process.ExitCode) { throw "$($program.Path) 退出码 $($process.ExitCode)" }
        } finally {
            if (!$process.HasExited) { $process.Kill($true) }
            $process.Dispose()
        }
    }
} finally {
    foreach ($name in $previous.Keys) {
        [Environment]::SetEnvironmentVariable($name, $previous[$name])
    }
    Pop-Location
}
