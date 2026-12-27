$ErrorActionPreference='Continue'
Set-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize EnableTransparency 1 -Type DWord
& C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe /nologo /out:probe.exe /r:System.Windows.Forms.dll /r:System.Drawing.dll tmp-probe\probe.cs
if ($LASTEXITCODE) { exit 1 }
New-Item -ItemType Directory -Force out | Out-Null
$new = (Resolve-Path target\release\dction.exe).Path
function T { $n = $args[0]; $p = Start-Process .\probe.exe -ArgumentList (@($new,'out') + $args) -PassThru -NoNewWindow -RedirectStandardOutput "out\$n.log"; if (-not $p.WaitForExit(100000)) { "$n timed out" | Add-Content out\info.txt; $p.Kill(); Get-Process dction -EA 0 | Stop-Process -Force } }
"start" | Set-Content out\info.txt
T normal 6 plain
T cut 6 plain FLUSHES=0
T cut-noheal 6 plain FLUSHES=0 NOHEAL=1
T cut-fix 6 plain FLUSHES=0 FIX=1
T cut-noheal-fix 6 plain FLUSHES=0 NOHEAL=1 FIX=1
T ime 4 plain IME=900
T ime-fix 4 plain IME=900 FIX=1
T load 8 stress
T load-noheal 8 stress NOHEAL=1
T load-fix 8 stress FIX=1
