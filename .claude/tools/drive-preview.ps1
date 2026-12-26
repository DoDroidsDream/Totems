# Drive a preview copy of Totems with real input and capture it.
# Steps, separated by ';':  click:x,y  rclick:x,y  keys:<SendKeys>  clip:<text>  wait:ms  shot:name  getclip
# wheel:x,y,notches (up is positive)  cwheel: the same with Ctrl held  swheel: with Shift held
# move:x,y (hover)  drag:x1,y1,x2,y2  size:w,h (client area; un-maximises)
# x,y are physical pixels inside the window's client area.
# A mouse step is skipped, and says so, unless the preview is what's under the pointer at that moment: someone may be
# using the PC. The clipboard is put back (its text only) if a step may have changed it, and otherwise not touched.
# [Liam] The preview never appears on the screen he works on: it is born on -Screen (TOTEMS_PREVIEW_AT), by default
# DISPLAY2 (the portrait one), and shown maximised there. Coordinates are of the client area there.
# It runs on its own copy of the settings (TOTEMS_PREVIEW, target\preview\data), made new each run unless -KeepData:
# settings may be changed in it. Its library, index and playlists are its own too (preview-library.ps1); only the sound
# card is shared. [Liam] It never reads his drives.
param([string]$Steps, [string]$Dir, [string]$Screen = 'DISPLAY2', [switch]$KeepData,
  [string]$Exe = 'F:\Dev_storage\Totems\target\preview\release\totems.exe')
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @'
using System; using System.Text; using System.Runtime.InteropServices;
public class U {
  public delegate bool P(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(P p, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint f);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int w, int hh, uint f);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] static extern bool GetCursorPos(out POINT p);
  [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(POINT p);
  public static bool Over(IntPtr h, POINT at) { POINT p; return GetCursorPos(out p) && p.X == at.X && p.Y == at.Y && WindowFromPoint(p) == h; }
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint f, UIntPtr e);
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr c);
  [DllImport("user32.dll")] public static extern uint GetDpiForSystem();
  public static bool WasVisible;
  public struct RECT { public int L, T, R, B; }
  public struct POINT { public int X, Y; }
  public static IntPtr Find(uint pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p);
      var c = new StringBuilder(200); GetClassName(h, c, 200);
      if (p == pid && c.ToString() == "Window Class") found = h;
      return true; }, IntPtr.Zero);
    return found; }
}
'@
[U]::SetProcessDpiAwarenessContext([IntPtr](-4)) | Out-Null
$clip = $Steps -match 'clip:|rclick:|\^c'   # the steps that may change the clipboard
$old = if ($clip) { [Windows.Forms.Clipboard]::GetText() }
$to = [Windows.Forms.Screen]::AllScreens | Where-Object { $_.DeviceName -like "*$Screen" } | Select-Object -First 1
if (-not $to -or $to.Primary) { throw "no screen $Screen other than the main one: not showing the preview" }
# The preview gets its own copy of the settings as they are now (so nothing done in it reaches the
# real ones; -KeepData: the copy from the last run), without the window's saved place: eframe shows
# a window after its first frame wherever that place is, and the saved one is on the main screen.
$data = 'F:\Dev_storage\Totems\target\preview\data'
New-Item -ItemType Directory -Force $data | Out-Null
$real = Join-Path $env:APPDATA 'Totems\data\app.ron'
if (-not $KeepData -or -not (Test-Path (Join-Path $data 'app.ron'))) {
  Remove-Item (Join-Path $data '*.ron') -ErrorAction SilentlyContinue
  if (Test-Path $real) { Get-Content -LiteralPath $real -Encoding UTF8 | Where-Object { $_ -notmatch '^\s*"window":' } | Set-Content -LiteralPath (Join-Path $data 'app.ron') -Encoding UTF8 }
}
& (Join-Path $PSScriptRoot 'preview-library.ps1') -Data $data -Keep:$KeepData
$env:TOTEMS_PREVIEW = $data
# Born on the other screen (in points: the system's scale), where it may be seen for a moment.
$scale = [U]::GetDpiForSystem() / 96.0
$env:TOTEMS_PREVIEW_AT = '{0},{1}' -f [int](($to.WorkingArea.X + 40) / $scale), [int](($to.WorkingArea.Y + 40) / $scale)
$p = Start-Process $Exe -PassThru
try {
  $h = [IntPtr]::Zero
  for ($i = 0; $i -lt 50 -and $h -eq [IntPtr]::Zero; $i++) { Start-Sleep -Milliseconds 200; $h = [U]::Find($p.Id) }
  if ($h -eq [IntPtr]::Zero) { throw "no window" }
  [U]::WasVisible = [U]::IsWindowVisible($h)
  $w = New-Object U+RECT; [U]::GetWindowRect($h, [ref]$w) | Out-Null
  if ($w.R -gt $to.Bounds.Right -or $w.L -lt $to.Bounds.Left - 16) { "WARNING: born at $($w.L),$($w.T)..$($w.R),$($w.B), not inside $Screen ($($to.Bounds))" }
  Start-Sleep -Milliseconds 800   # its first frame, drawn unseen
  $b = $to.WorkingArea
  [U]::SetWindowPos($h, [IntPtr]::Zero, $b.X + 40, $b.Y + 40, [Math]::Min(1600, $b.Width - 80), [Math]::Min(1000, $b.Height - 80), 0x94) | Out-Null   # no activate, no z-order, hidden
  [U]::ShowWindow($h, 3) | Out-Null   # maximised, on the screen it is now on
  "visible before the move: $([U]::WasVisible)"
  # On top of everything without needing the foreground; a real click then gives it focus.
  [U]::SetWindowPos($h, [IntPtr](-1), 0, 0, 0, 0, 0x13) | Out-Null
  Start-Sleep -Milliseconds 1500
  $r = New-Object U+RECT; [U]::GetClientRect($h, [ref]$r) | Out-Null
  "client $($r.R)x$($r.B)"
  foreach ($s in $Steps -split ';') {
    $k, $v = $s -split ':', 2
    switch ($k) {
      { $_ -in 'click', 'rclick' } {
        $x, $y = $v -split ','; $pt = New-Object U+POINT; $pt.X = [int]$x; $pt.Y = [int]$y
        [U]::ClientToScreen($h, [ref]$pt) | Out-Null
        [U]::SetCursorPos($pt.X, $pt.Y) | Out-Null; Start-Sleep -Milliseconds 120
        if (-not [U]::Over($h, $pt)) { "NOT OVER THE PREVIEW, skipped: $s"; continue }
        if ($k -eq 'click') { [U]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); [U]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero) }
        else { [U]::mouse_event(8, 0, 0, 0, [UIntPtr]::Zero); [U]::mouse_event(16, 0, 0, 0, [UIntPtr]::Zero) }
        Start-Sleep -Milliseconds 350
      }
      { $_ -in 'move', 'drag' } {
        $c = [int[]]($v -split ',')
        $at = { param($x, $y) $pt = New-Object U+POINT; $pt.X = [int]$x; $pt.Y = [int]$y
          [U]::ClientToScreen($h, [ref]$pt) | Out-Null; [U]::SetCursorPos($pt.X, $pt.Y) | Out-Null; Start-Sleep -Milliseconds 30 }
        & $at $c[0] $c[1]; Start-Sleep -Milliseconds 150
        if ($k -eq 'drag') {
          $pt = New-Object U+POINT; $pt.X = $c[0]; $pt.Y = $c[1]; [U]::ClientToScreen($h, [ref]$pt) | Out-Null
          if (-not [U]::Over($h, $pt)) { "NOT OVER THE PREVIEW, skipped: $s"; continue }
          [U]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
          try { for ($i = 1; $i -le 10; $i++) { & $at ($c[0] + ($c[2] - $c[0]) * $i / 10) ($c[1] + ($c[3] - $c[1]) * $i / 10) } }
          finally { [U]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero) }
          Start-Sleep -Milliseconds 350
        }
      }
      'size' {
        $w, $t = $v -split ','
        [U]::ShowWindow($h, 9) | Out-Null; Start-Sleep -Milliseconds 400   # 9: restore
        $o = New-Object U+RECT; [U]::GetWindowRect($h, [ref]$o) | Out-Null; [U]::GetClientRect($h, [ref]$r) | Out-Null
        $w = [int]$w + ($o.R - $o.L) - $r.R; $t = [int]$t + ($o.B - $o.T) - $r.B
        [U]::SetWindowPos($h, [IntPtr](-1), $b.X + 40, $b.Y + 40, $w, $t, 0x10) | Out-Null; Start-Sleep -Milliseconds 600   # still on $Screen
        [U]::GetClientRect($h, [ref]$r) | Out-Null; "client $($r.R)x$($r.B)"
      }
      { $_ -in 'wheel', 'cwheel', 'swheel' } {
        $x, $y, $n = $v -split ','; $pt = New-Object U+POINT; $pt.X = [int]$x; $pt.Y = [int]$y
        [U]::ClientToScreen($h, [ref]$pt) | Out-Null
        [U]::SetCursorPos($pt.X, $pt.Y) | Out-Null; Start-Sleep -Milliseconds 120
        if (-not [U]::Over($h, $pt)) { "NOT OVER THE PREVIEW, skipped: $s"; continue }
        $vk = if ($k -eq 'cwheel') { 0x11 } elseif ($k -eq 'swheel') { 0x10 } else { 0 }
        # A held key goes to the foreground window: only while that is the preview.
        if ($vk -and [U]::GetForegroundWindow() -ne $h) { "NOT FOREGROUND, $k skipped"; continue }
        if ($vk) { [U]::keybd_event($vk, 0, 0, [UIntPtr]::Zero) }
        try {
          $step = if ([int]$n -lt 0) { [uint32]4294967176 } else { [uint32]120 }   # -120 / +120
          for ($i = 0; $i -lt [Math]::Abs([int]$n); $i++) { [U]::mouse_event(0x0800, 0, 0, $step, [UIntPtr]::Zero); Start-Sleep -Milliseconds 40 }
        } finally { if ($vk) { [U]::keybd_event($vk, 0, 2, [UIntPtr]::Zero) } }
        Start-Sleep -Milliseconds 350
      }
      'keys' {
        if ([U]::GetForegroundWindow() -eq $h) { [Windows.Forms.SendKeys]::SendWait($v); Start-Sleep -Milliseconds 350 }
        else { "NOT FOREGROUND, keys skipped: $v" }
      }
      'clip' { [Windows.Forms.Clipboard]::SetText($v) }
      'getclip' { "CLIPBOARD: " + [Windows.Forms.Clipboard]::GetText() }
      'wait' { Start-Sleep -Milliseconds ([int]$v) }
      'shot' {
        $bmp = New-Object Drawing.Bitmap $r.R, $r.B
        $g = [Drawing.Graphics]::FromImage($bmp); $dc = $g.GetHdc()
        [U]::PrintWindow($h, $dc, 3) | Out-Null   # 3: client area only, rendered content
        $g.ReleaseHdc($dc); $g.Dispose(); $bmp.Save("$Dir\$v.png"); $bmp.Dispose(); "saved $Dir\$v.png"
      }
    }
  }
} finally {
  Stop-Process -Id $p.Id -Force
  if ($clip) { if ($old) { [Windows.Forms.Clipboard]::SetText($old) } else { [Windows.Forms.Clipboard]::Clear() } }
}
