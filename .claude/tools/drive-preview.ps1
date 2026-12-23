# Drive a preview copy of Totems with real input and capture it.
# Steps, separated by ';':  click:x,y  rclick:x,y  keys:<SendKeys>  clip:<text>  wait:ms  shot:name  getclip
# x,y are physical pixels inside the window's client area.
param([string]$Steps, [string]$Dir)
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
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr c);
  public struct RECT { public int L, T, R, B; }
  public struct POINT { public int X, Y; }
  public static IntPtr Find(uint pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p);
      var c = new StringBuilder(200); GetClassName(h, c, 200);
      if (p == pid && IsWindowVisible(h) && c.ToString() == "Window Class") found = h;
      return true; }, IntPtr.Zero);
    return found; }
}
'@
[U]::SetProcessDpiAwarenessContext([IntPtr](-4)) | Out-Null
$old = [Windows.Forms.Clipboard]::GetText()
$p = Start-Process "F:\Dev_storage\Totems\target\preview\release\totems.exe" -PassThru
try {
  $h = [IntPtr]::Zero
  for ($i = 0; $i -lt 50 -and $h -eq [IntPtr]::Zero; $i++) { Start-Sleep -Milliseconds 200; $h = [U]::Find($p.Id) }
  if ($h -eq [IntPtr]::Zero) { throw "no window" }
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
        if ($k -eq 'click') { [U]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); [U]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero) }
        else { [U]::mouse_event(8, 0, 0, 0, [UIntPtr]::Zero); [U]::mouse_event(16, 0, 0, 0, [UIntPtr]::Zero) }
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
  if ($old) { [Windows.Forms.Clipboard]::SetText($old) } else { [Windows.Forms.Clipboard]::Clear() }
}
