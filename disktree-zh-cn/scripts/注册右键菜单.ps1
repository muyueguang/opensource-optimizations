# 给 Windows 资源管理器加一条「通过 DiskTree 打开」。
# 三处入口：文件夹、盘符、文件夹空白处。只写当前用户（HKCU），不需要管理员，
# 不改系统文件，随时可用同目录的「取消右键菜单.ps1」撤销。
#
# 用法：
#   1) 把 disktree.exe 放到本脚本同目录，或
#   2) 右键本文件 →「使用 PowerShell 运行」，或
#   3) 在 PowerShell 里：powershell -ExecutionPolicy Bypass -File .\注册右键菜单.ps1 -Exe "D:\tools\disktree.exe"

param(
    [string]$Exe = ""
)

$ErrorActionPreference = 'Stop'

# 脚本所在目录。不能用 $MyInvocation.MyCommand.Path —— 它在函数里是空的（PS 5.1 会直接报
# "Cannot bind argument to parameter 'Path' because it is null"），这正是「右键运行没反应」的原因。
$ScriptDir = $PSScriptRoot
if (-not $ScriptDir) { $ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path }
if (-not $ScriptDir) { $ScriptDir = (Get-Location).Path }

function Find-Exe {
    param([string]$Given, [string]$Here)
    if ($Given -ne "") {
        if (-not (Test-Path -LiteralPath $Given)) { throw "找不到这个文件：$Given" }
        return (Resolve-Path -LiteralPath $Given).Path
    }
    # 本脚本所在的几个上层目录里找一个 disktree.exe：交付包里、或程序旁边都行。
    foreach ($dir in @($Here, (Join-Path $Here '..'), (Join-Path $Here '..\..'), (Join-Path $Here '..\..\02-汉化版\中文版-交付包'))) {
        $candidate = Join-Path $dir 'disktree.exe'
        if (Test-Path -LiteralPath $candidate) { return (Resolve-Path -LiteralPath $candidate).Path }
    }
    throw "没找到 disktree.exe，请用 -Exe 指定它的完整路径。"
}

$exePath = Find-Exe -Given $Exe -Here $ScriptDir
$label = '通过 DiskTree 打开'
$base = 'HKCU:\Software\Classes'

# %1 = 右键点中的那个文件夹或盘符；%V = 空白处所属的文件夹。
# 盘符项必须写成 %1. —— 资源管理器传给盘符根的路径带尾反斜杠（如 "C:\"），
# 被引号包住后末尾的 \ 会被当成转义符，程序收到坏路径直接退出（现象：转圈、不弹窗口）。
# 加一个点变成 "C:\."，指同一个目录但没有尾反斜杠，实测可正常打开。
# 空白处（%V）同理：在 C 盘根空白处 %V 也是 "C:\"，必须写成 %V.；
# 普通文件夹后缀那个点由系统忽略，仍指向原目录（2026-12-16 实测：标题显示 C:\dt-demo）。
# MSM：MultiSelectModel。文件夹/盘符写 Single（只对单个目标显示，多选时不出现，避免传参歧义）；
# 空白处必须留空 —— 空白右键时选中项数量是 0，带 Single 会被资源管理器判定为「不满足条件」而整条隐藏。
$entries = @(
    @{ Key = "$base\Directory\shell\DiskTree";            Arg = '%1';  MSM = 'Single' },
    @{ Key = "$base\Drive\shell\DiskTree";                Arg = '%1.'; MSM = 'Single' },
    @{ Key = "$base\Directory\Background\shell\DiskTree"; Arg = '%V.'; MSM = '' }
)

foreach ($entry in $entries) {
    New-Item -Path $entry.Key -Force | Out-Null
    Set-Item -Path $entry.Key -Value $label
    New-ItemProperty -Path $entry.Key -Name 'Icon' -Value "$exePath,0" -PropertyType String -Force | Out-Null
    if ($entry.MSM -ne '') {
        New-ItemProperty -Path $entry.Key -Name 'MultiSelectModel' -Value $entry.MSM -PropertyType String -Force | Out-Null
    } else {
        # 清掉旧版脚本可能留下的值
        Remove-ItemProperty -Path $entry.Key -Name 'MultiSelectModel' -ErrorAction SilentlyContinue
    }
    $commandKey = Join-Path $entry.Key 'command'
    New-Item -Path $commandKey -Force | Out-Null
    Set-Item -Path $commandKey -Value ('"' + $exePath + '" "' + $entry.Arg + '"')
}

# 让资源管理器立刻重读关联，不必注销或重启 explorer。
try {
    Add-Type -Namespace Win32 -Name Shell -MemberDefinition '[DllImport("shell32.dll")] public static extern void SHChangeNotify(int e, uint f, IntPtr a, IntPtr b);' -ErrorAction SilentlyContinue
    [Win32.Shell]::SHChangeNotify(0x08000000, 0x1000, [IntPtr]::Zero, [IntPtr]::Zero)
} catch { }

Write-Host "已写入三处右键菜单：" -ForegroundColor Green
foreach ($entry in $entries) { Write-Host ("  " + $entry.Key) }
Write-Host "程序：$exePath"
Write-Host "菜单文字：$label"
Write-Host "资源管理器已收到刷新通知，直接右键就能看到；若个别窗口没变，按 F5 刷新该窗口即可。"
