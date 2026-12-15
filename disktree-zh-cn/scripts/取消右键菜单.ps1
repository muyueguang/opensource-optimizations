# 撤销「通过 DiskTree 打开」。只删本脚本自己写的那三个键，不动别的右键菜单。
#
# 用法：右键本文件 →「使用 PowerShell 运行」，或在 PowerShell 里执行本文件。

$ErrorActionPreference = 'Stop'
$base = 'HKCU:\Software\Classes'

$keys = @(
    "$base\Directory\shell\DiskTree",
    "$base\Drive\shell\DiskTree",
    "$base\Directory\Background\shell\DiskTree"
)

foreach ($key in $keys) {
    if (Test-Path -Path $key) {
        Remove-Item -Path $key -Recurse -Force
        Write-Host "已删除 $key"
    } else {
        Write-Host "本来就没有 $key"
    }
}

# 让资源管理器立刻重读关联，不必注销或重启 explorer。
try {
    Add-Type -Namespace Win32 -Name Shell -MemberDefinition '[DllImport("shell32.dll")] public static extern void SHChangeNotify(int e, uint f, IntPtr a, IntPtr b);' -ErrorAction SilentlyContinue
    [Win32.Shell]::SHChangeNotify(0x08000000, 0x1000, [IntPtr]::Zero, [IntPtr]::Zero)
} catch { }

Write-Host "撤销完成（已通知资源管理器刷新）。" -ForegroundColor Green
