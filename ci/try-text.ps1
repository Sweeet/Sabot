Add-Type -AssemblyName System.Drawing, System.Windows.Forms
Add-Type 'using System; using System.Runtime.InteropServices; public static class W { [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out R r); public struct R { public int L,T,Rt,B; } }'
"smoothing: $([System.Windows.Forms.SystemInformation]::IsFontSmoothingEnabled) type $([System.Windows.Forms.SystemInformation]::FontSmoothingType)"
$dir = "$([Environment]::GetFolderPath('MyDocuments'))\WindowsPowerShell"
New-Item -ItemType Directory -Force $dir | Out-Null
@'
Clear-Host
$e=[char]27
"The quick brown fox jumps over the lazy dog 0123456789"
"core-rtr-01# show interfaces GigabitEthernet0/0/1 status"
"RTRV-ALM-ALL:NODE1:ALL:123::; WWW MMM %% @@ && {}[]()<>/\|"
"$e[1mBold: core-rtr-01# show version 0O 1lI 8B sS aeo$e[0m"
"$e[32mup$e[0m $e[31mdown$e[0m $e[33mwarning$e[0m $e[36m10.0.0.1/24$e[0m $e[34mdirectory$e[0m $e[90mcomment$e[0m"
function prompt { '> ' }
'@ | Set-Content "$dir\profile.ps1"
Invoke-WebRequest https://github.com/JetBrains/JetBrainsMono/releases/download/v2.304/JetBrainsMono-2.304.zip -OutFile jb.zip
Expand-Archive jb.zip jb
New-Item -ItemType Directory fonts | Out-Null
Copy-Item jb/fonts/ttf/JetBrainsMono-Regular.ttf, jb/fonts/ttf/JetBrainsMono-Bold.ttf fonts
$env:TRY_FONTS = "$PWD/fonts"
$cases = @(
 @{n='consolas-default'}, @{n='consolas-sub';t='sub'}, @{n='consolas-gray';t='gray'},
 @{n='consolas-sub-sym';t='sub';y=1}, @{n='consolas-gray-sym';t='gray';y=1},
 @{n='jetbrains-sub';t='sub';f='JetBrains Mono'}, @{n='jetbrains-gray';t='gray';f='JetBrains Mono'},
 @{n='jetbrains-sub-13';t='sub';f='JetBrains Mono';s=13},
 @{n='cascadia-sub';t='sub';f='Cascadia Mono'}
)
foreach ($c in $cases) {
  $env:TRY_TEXT=$c.t; $env:TRY_FONT=$c.f; $env:TRY_SIZE=$c.s; $env:TRY_SYM=$c.y; $env:TRY_LOG="$PWD/log-$($c.n).txt"
  $app = Start-Process target/release/app.exe -PassThru -ArgumentList 'shell Windows PowerShell'
  Start-Sleep 6; $app.Refresh()
  $r = New-Object W+R; [void][W]::GetWindowRect($app.MainWindowHandle, [ref]$r)
  $i = [System.Drawing.Bitmap]::new(560,200)
  [System.Drawing.Graphics]::FromImage($i).CopyFromScreen($r.L, $r.T, 0, 0, $i.Size)
  Stop-Process $app
  "CASE $($c.n)"; Get-Content $env:TRY_LOG -ErrorAction SilentlyContinue | Group-Object | ForEach-Object { "$($_.Count) x $($_.Name)" }
  $ms = [IO.MemoryStream]::new(); $i.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
  $b=[Convert]::ToBase64String($ms.ToArray())
  "IMG $($c.n) BEGIN"
  for ($k=0; $k -lt $b.Length; $k+=2000) { 'B64 ' + $b.Substring($k,[Math]::Min(2000,$b.Length-$k)) }
  "IMG END"
}
