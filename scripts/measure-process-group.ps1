#requires -Version 7.0
<#
只读采样脚本：按秒采集 keyden-app.exe / keyden-gpui.exe 根进程及其后代的进程组资源指标。
仅输出 PSCustomObject 样本，不写文件、不修改系统状态；不读取命令行、路径、账户与环境变量。
#>

[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateRange(1, [int]::MaxValue)]
    [int]$RootId,

    [ValidateRange(0, 60)]
    [int]$WarmupSeconds = 60,

    [ValidateRange(1, 300)]
    [int]$Samples = 300
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# 允许作为根进程的名称（Get-Process.ProcessName 不含 .exe 后缀）
$script:AllowedRootNames = @('keyden-app', 'keyden-gpui')

function Assert-RootName {
    param([string]$Name)

    foreach ($allowed in $script:AllowedRootNames) {
        if ([string]::Equals($Name, $allowed, [System.StringComparison]::OrdinalIgnoreCase)) { return }
    }
    throw "根进程名称不在允许范围：$Name"
}

function Get-ProcessSnapshot {
    # 每轮仅一次查询：同一行同时提供进程树字段与性能指标字段
    $rows = @(Get-CimInstance -ClassName Win32_PerfRawData_PerfProc_Process -Property IDProcess, CreatingProcessID, ElapsedTime, WorkingSetPrivate, PrivateBytes, PercentProcessorTime -ErrorAction Stop)
    $byPid = @{}
    $childrenOf = @{}
    foreach ($row in $rows) {
        $pidRaw = $row.IDProcess
        if ($null -eq $pidRaw) { throw '性能样本缺少字段 IDProcess' }
        $pidValue = [int]$pidRaw
        # 排除 IDProcess=0 的虚拟项
        if ($pidValue -eq 0) { continue }
        if ($byPid.ContainsKey($pidValue)) { throw "性能样本出现重复 PID：$pidValue" }
        if ($null -eq $row.ElapsedTime) { throw "性能样本缺少字段 ElapsedTime：PID=$pidValue" }
        if ($null -eq $row.CreatingProcessID) { throw "性能样本缺少字段 CreatingProcessID：PID=$pidValue" }
        $byPid[$pidValue] = $row
        $parentValue = [int]$row.CreatingProcessID
        if (-not $childrenOf.ContainsKey($parentValue)) {
            $childrenOf[$parentValue] = [System.Collections.Generic.List[object]]::new()
        }
        $childrenOf[$parentValue].Add($row)
    }
    return [pscustomobject]@{
        ByPid      = $byPid
        ChildrenOf = $childrenOf
    }
}

function Get-RequiredUInt64 {
    param(
        $Row,
        [string]$PropertyName
    )

    $value = $Row.$PropertyName
    if ($null -eq $value) { throw "性能样本缺少字段 $PropertyName：PID=$([int]$Row.IDProcess)" }
    return [uint64]$value
}

function Get-GroupState {
    param(
        [pscustomobject]$Snapshot,
        [int]$RootIdValue,
        [uint64]$RootElapsed,
        [hashtable]$KnownCreation
    )

    $byPid = $Snapshot.ByPid
    $childrenOf = $Snapshot.ChildrenOf

    if (-not $byPid.ContainsKey($RootIdValue)) { throw "根进程已退出：RootId=$RootIdValue" }
    $rootRow = $byPid[$RootIdValue]
    [uint64]$rootElapsedValue = $rootRow.ElapsedTime
    if ($rootElapsedValue -ne $RootElapsed) {
        throw "根进程 PID 复用或创建时间不一致：RootId=$RootIdValue"
    }

    # 广度优先展开后代：ElapsedTime 为进程创建时间的原始 100ns 整数，要求父 <= 子；已访问集合禁止重复与循环
    $visited = [System.Collections.Generic.HashSet[int]]::new()
    $queue = [System.Collections.Generic.Queue[object]]::new()
    $group = [System.Collections.Generic.List[object]]::new()
    [void]$visited.Add($RootIdValue)
    $queue.Enqueue($rootRow)
    while ($queue.Count -gt 0) {
        $current = $queue.Dequeue()
        $group.Add($current)
        $currentPid = [int]$current.IDProcess
        [uint64]$currentElapsed = $current.ElapsedTime
        if (-not $childrenOf.ContainsKey($currentPid)) { continue }
        foreach ($child in $childrenOf[$currentPid]) {
            $childPid = [int]$child.IDProcess
            if ($visited.Contains($childPid)) { continue }
            [uint64]$childElapsed = $child.ElapsedTime
            # 子创建时间早于当前进程，说明 CreatingProcessID 是过期引用（父 PID 已被复用），不纳入
            if ($childElapsed -lt $currentElapsed) { continue }
            [void]$visited.Add($childPid)
            $queue.Enqueue($child)
        }
    }

    $entries = @{}
    [int64]$workingSet = 0
    [int64]$privateBytes = 0
    foreach ($row in $group) {
        $pidValue = [int]$row.IDProcess
        [uint64]$created = $row.ElapsedTime
        # 同一 PID 的创建时间原值必须保持不变，否则视为 PID 复用
        if ($KnownCreation.ContainsKey($pidValue)) {
            if ($KnownCreation[$pidValue] -ne $created) { throw "检测到 PID 复用：PID=$pidValue" }
        } else {
            $KnownCreation[$pidValue] = $created
        }

        # PercentProcessorTime 原始值本身是合计的 100ns CPU 计数器
        [uint64]$cpuTicks = Get-RequiredUInt64 -Row $row -PropertyName 'PercentProcessorTime'
        [uint64]$processWorkingSet = Get-RequiredUInt64 -Row $row -PropertyName 'WorkingSetPrivate'
        [uint64]$processPrivateBytes = Get-RequiredUInt64 -Row $row -PropertyName 'PrivateBytes'
        $workingSet += [int64]$processWorkingSet
        $privateBytes += [int64]$processPrivateBytes
        $entries[$pidValue] = [pscustomobject]@{
            ProcessId    = $pidValue
            CreationDate = $created
            CpuTicks     = [int64]$cpuTicks
        }
    }

    return [pscustomobject]@{
        Processes         = [int]$group.Count
        Entries           = $entries
        WorkingSetPrivate = $workingSet
        PrivateBytes      = $privateBytes
    }
}

function Get-GroupCpuPercent {
    param(
        [pscustomobject]$Previous,
        [pscustomobject]$Current,
        [double]$IntervalSeconds,
        [int]$LogicalCpuCount
    )

    if ($IntervalSeconds -le 0) { throw "采样间隔无效：$IntervalSeconds 秒" }
    [double]$deltaTicks = 0
    foreach ($entry in $Current.Entries.Values) {
        $pidValue = $entry.ProcessId
        if (-not $Previous.Entries.ContainsKey($pidValue)) { continue }
        $previousEntry = $Previous.Entries[$pidValue]
        # 仅当相邻两轮 PID 与创建时间都一致才配对计算差值
        if ($previousEntry.CreationDate -ne $entry.CreationDate) { continue }
        [double]$delta = [double]($entry.CpuTicks - $previousEntry.CpuTicks)
        if ($delta -lt 0) { throw "CPU 时间回退：PID=$pidValue" }
        $deltaTicks += $delta
    }
    # PercentProcessorTime 原始计数单位 100ns：差值 -> 秒，再除以真实间隔与逻辑 CPU 数
    return ($deltaTicks / 10000000.0) / $IntervalSeconds / $LogicalCpuCount * 100.0
}

# 校验根进程身份：进程名用 Get-Process 读取，创建时间取首次性能快照根的 ElapsedTime 原始整数
$rootProcess = Get-Process -Id $RootId -ErrorAction Stop
Assert-RootName -Name ([string]$rootProcess.ProcessName)
$initialSnapshot = Get-ProcessSnapshot
if (-not $initialSnapshot.ByPid.ContainsKey($RootId)) { throw "根进程已退出：RootId=$RootId" }
$initialRootRow = $initialSnapshot.ByPid[$RootId]
if ($null -eq $initialRootRow.ElapsedTime) { throw "根进程缺少创建时间：RootId=$RootId" }
[uint64]$rootElapsed = $initialRootRow.ElapsedTime
$logicalCpuCount = [Environment]::ProcessorCount
if ($logicalCpuCount -lt 1) { throw "逻辑 CPU 数无效：$logicalCpuCount" }
$knownCreation = @{}

# 预热：按 Stopwatch 绝对截止点等待 WarmupSeconds 秒
if ($WarmupSeconds -gt 0) {
    $warmupClock = [System.Diagnostics.Stopwatch]::StartNew()
    [double]$warmupDeadlineMs = [double]$WarmupSeconds * 1000.0
    while ($warmupClock.Elapsed.TotalMilliseconds -lt $warmupDeadlineMs) {
        [double]$remain = $warmupDeadlineMs - $warmupClock.Elapsed.TotalMilliseconds
        $sleepMs = [int][Math]::Floor([Math]::Min($remain, 50.0))
        if ($sleepMs -gt 0) { Start-Sleep -Milliseconds $sleepMs }
    }
    $warmupClock.Stop()
}

# 热身后先取基点，再启动 Stopwatch；之后每轮截止点固定为 index*1000ms，时间取各自采样真实完成时刻
$previousState = Get-GroupState -Snapshot (Get-ProcessSnapshot) -RootIdValue $RootId -RootElapsed $rootElapsed -KnownCreation $knownCreation
$clock = [System.Diagnostics.Stopwatch]::StartNew()
$previousTime = $clock.Elapsed

for ($index = 1; $index -le $Samples; $index++) {
    [double]$deadlineMs = [double]$index * 1000.0
    while ($clock.Elapsed.TotalMilliseconds -lt $deadlineMs) {
        [double]$remain = $deadlineMs - $clock.Elapsed.TotalMilliseconds
        $sleepMs = [int][Math]::Floor([Math]::Min($remain, 20.0))
        if ($sleepMs -gt 0) { Start-Sleep -Milliseconds $sleepMs }
    }
    $currentState = Get-GroupState -Snapshot (Get-ProcessSnapshot) -RootIdValue $RootId -RootElapsed $rootElapsed -KnownCreation $knownCreation
    $currentTime = $clock.Elapsed
    [double]$intervalSeconds = ($currentTime - $previousTime).TotalSeconds
    [double]$cpuPercent = Get-GroupCpuPercent -Previous $previousState -Current $currentState -IntervalSeconds $intervalSeconds -LogicalCpuCount $logicalCpuCount

    [pscustomobject]@{
        ElapsedMs         = [int64]$currentTime.TotalMilliseconds
        Processes         = $currentState.Processes
        WorkingSetPrivate = $currentState.WorkingSetPrivate
        PrivateBytes      = $currentState.PrivateBytes
        CpuPercent        = $cpuPercent
    }

    $previousState = $currentState
    $previousTime = $currentTime
}
$clock.Stop()
