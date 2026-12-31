param([int]$Steps)
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class D {
 [DllImport("user32.dll")] public static extern int GetDisplayConfigBufferSizes(uint f, out uint p, out uint m);
 [DllImport("user32.dll")] public static extern int QueryDisplayConfig(uint f, ref uint p, byte[] pa, ref uint m, byte[] ma, IntPtr t);
 [DllImport("user32.dll")] public static extern int DisplayConfigGetDeviceInfo(byte[] b);
 [DllImport("user32.dll")] public static extern int DisplayConfigSetDeviceInfo(byte[] b);
 [DllImport("user32.dll")] public static extern IntPtr SetProcessDpiAwarenessContext(IntPtr c);
 [DllImport("user32.dll")] public static extern IntPtr GetWindowDpiAwarenessContext(IntPtr h);
 [DllImport("user32.dll")] public static extern int GetAwarenessFromDpiAwarenessContext(IntPtr c);
 [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
 [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out R r);
 public struct R { public int L,T,Rt,B; }
 static byte[] Head(int type, int size, byte[] path) { var b=new byte[size]; BitConverter.GetBytes(type).CopyTo(b,0); BitConverter.GetBytes(size).CopyTo(b,4); Array.Copy(path,0,b,8,12); return b; }
 public static string Scale(int steps) {
  uint p,m; int e=GetDisplayConfigBufferSizes(2,out p,out m); if(e!=0) return "sizes "+e;
  var pa=new byte[p*72]; var ma=new byte[m*64]; e=QueryDisplayConfig(2,ref p,pa,ref m,ma,IntPtr.Zero); if(e!=0) return "query "+e;
  var g=Head(-3,32,pa); e=DisplayConfigGetDeviceInfo(g);
  string s="get "+e+" min "+BitConverter.ToInt32(g,20)+" cur "+BitConverter.ToInt32(g,24)+" max "+BitConverter.ToInt32(g,28);
  if(steps<0) return s;
  var t=Head(-4,24,pa); BitConverter.GetBytes(BitConverter.ToInt32(g,20)+steps).CopyTo(t,20); return s+" set "+DisplayConfigSetDeviceInfo(t);
 }
}
'@
[void][D]::SetProcessDpiAwarenessContext([IntPtr]-4)
if ($Steps -eq 0) { Set-DisplayResolution -Width 1920 -Height 1080 -Force -ErrorAction Continue }
Start-Sleep 2
[D]::Scale($Steps); Start-Sleep 3; [D]::Scale(-1)
foreach ($layer in 'aware','unaware') {
  $env:__COMPAT_LAYER = if ($layer -eq 'unaware') { 'DPIUNAWARE' } else { $null }
  $app = Start-Process target/release/app.exe -PassThru -ArgumentList 'shell Windows PowerShell'
  Start-Sleep 6
  $app.Refresh(); $h = $app.MainWindowHandle
  $r = New-Object D+R; [void][D]::GetWindowRect($h, [ref]$r)
  "$layer awareness $([D]::GetAwarenessFromDpiAwarenessContext([D]::GetWindowDpiAwarenessContext($h))) dpi $([D]::GetDpiForWindow($h)) rect $($r.L),$($r.T),$($r.Rt),$($r.B)"
  $w=700; $hh=300
  $i = [System.Drawing.Bitmap]::new($w,$hh)
  [System.Drawing.Graphics]::FromImage($i).CopyFromScreen($r.L, $r.T, 0, 0, $i.Size)
  $ms = [IO.MemoryStream]::new(); $i.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
  $b=[Convert]::ToBase64String($ms.ToArray())
  "IMG $Steps-$layer BEGIN"
  for ($k=0; $k -lt $b.Length; $k+=2000) { 'B64 ' + $b.Substring($k,[Math]::Min(2000,$b.Length-$k)) }
  "IMG END"
  Stop-Process $app
}
