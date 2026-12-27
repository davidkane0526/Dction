$ErrorActionPreference='Continue'
Set-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize EnableTransparency 1 -Type DWord
& C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe /nologo /out:probe.exe /r:System.Windows.Forms.dll /r:System.Drawing.dll tmp-probe\probe.cs
if ($LASTEXITCODE) { exit 1 }
New-Item -ItemType Directory -Force out | Out-Null
"start" | Set-Content out\info.txt
function T($exe, $n, $rest) { $p = Start-Process .\probe.exe -ArgumentList (@((Resolve-Path $exe).Path,'out',$n) + $rest) -PassThru -NoNewWindow -RedirectStandardOutput "out\$n.log"; if (-not $p.WaitForExit(80000)) { "$n timed out" | Add-Content out\info.txt; $p.Kill(); Get-Process dction -EA 0 | Stop-Process -Force } }
foreach ($e in 'old','new') {
  T "$e.exe" "$e-plain" @('6','plain-back')
  T "$e.exe" "$e-ime" @('5','plain','IME=900')
  T "$e.exe" "$e-ime700" @('5','plain','IME=700')
  T "$e.exe" "$e-stuck" @('5','plain','STUCK=1')
  T "$e.exe" "$e-stuck-noheal" @('5','plain','STUCK=1','NOHEAL=1')
}
