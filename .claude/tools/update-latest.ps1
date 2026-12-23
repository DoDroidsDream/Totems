# [Liam 2026-12-24] His desktop shortcut (C:\Users\Liam\Desktop\Totems.lnk) opens target\latest\totems.exe, which must
# always be the newest build that passed its tests: run this after every such build (default: the preview build).
# A copy he has running can't be overwritten but can be renamed, so it is moved aside; old ones are cleared when free.
param([string]$From = "F:\Dev_storage\Totems\target\preview\release\totems.exe")
$dir = "F:\Dev_storage\Totems\target\latest"
New-Item -ItemType Directory -Force $dir | Out-Null
Get-ChildItem $dir -Filter 'totems-old-*.exe' | ForEach-Object { try { Remove-Item $_.FullName -ErrorAction Stop } catch {} }
$to = Join-Path $dir 'totems.exe'
if (Test-Path $to) {
  try { Copy-Item $From $to -Force -ErrorAction Stop }
  catch { Rename-Item $to ("totems-old-{0}.exe" -f (Get-Date -Format 'yyyyMMddHHmmss')); Copy-Item $From $to }
} else { Copy-Item $From $to }
"latest: $((Get-Item $to).LastWriteTime)  $((Get-FileHash $to).Hash.Substring(0,12)) (source $((Get-FileHash $From).Hash.Substring(0,12)))"
