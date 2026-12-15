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

function Find-Exe {
    param([string]$Given)
    if ($Given -ne "") {
        if (-not (Test-Path -LiteralPath $Given)) { throw "找不到这个文件：$Given" }
        return (Resolve-Path -LiteralPath $Given).Path
    }
    $here = Split-Path -Parent $MyInvocation.MyCommand.Path
    # 本脚本所在的几个上层目录里找一个 disktree.exe：交付包里、或程序旁边都行。
    foreach ($dir in @($here, (Join-Path $here '..'), (Join-Path $here '..\..'), (Join-Path $here '..\..\02-汉化版\中文版-交付包'))) {
        $candidate = Join-Path $dir 'disktree.exe'
        if (Test-Path -LiteralPath $candidate) { return (Resolve-Path -LiteralPath $candidate).Path }
    }
    throw "没找到 disktree.exe，请用 -Exe 指定它的完整路径。"
}

$exePath = Find-Exe $Exe
$label = '通过 DiskTree 打开'
$base = 'HKCU:\Software\Classes'

# %1 = 右键点中的那个文件夹或盘符；%V = 空白处所属的文件夹。
# MSM：MultiSelectModel。文件夹/盘符写 Single（只对单个目标显示，多选时不出现，避免传参歧义）；
# 空白处必须留空 —— 空白右键时选中项数量是 0，带 Single 会被资源管理器判定为「不满足条件」而整条隐藏。
$entries = @(
    @{ Key = "$base\Directory\shell\DiskTree";            Arg = '%1'; MSM = 'Single' },
    @{ Key = "$base\Drive\shell\DiskTree";                Arg = '%1'; MSM = 'Single' },
    @{ Key = "$base\Directory\Background\shell\DiskTree"; Arg = '%V'; MSM = '' }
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

Write-Host "已写入三处右键菜单：" -ForegroundColor Green
foreach ($entry in $entries) { Write-Host ("  " + $entry.Key) }
Write-Host "程序：$exePath"
Write-Host "菜单文字：$label"
Write-Host "如果资源管理器没立刻变化，注销一次或重启 explorer 即可。"
