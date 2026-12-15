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

Write-Host "撤销完成。" -ForegroundColor Green
