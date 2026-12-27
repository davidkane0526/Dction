$ErrorActionPreference='Continue'
Set-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize EnableTransparency 1 -Type DWord
& C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe /nologo /out:probe.exe /r:System.Windows.Forms.dll /r:System.Drawing.dll tmp-probe\probe.cs
if ($LASTEXITCODE) { exit 1 }
New-Item -ItemType Directory -Force old, out | Out-Null
foreach ($v in 'v0.1.9','v0.2.0-beta.11','v0.2.0-beta.17') {
  New-Item -ItemType Directory -Force "old\$v" | Out-Null
  gh release download $v -R $env:GITHUB_REPOSITORY -p dction.exe -D "old\$v"
}
$new = (Resolve-Path target\release\dction.exe).Path
$b17 = (Resolve-Path old\v0.2.0-beta.17\dction.exe).Path
"$([Environment]::OSVersion.Version) cpu $([Environment]::ProcessorCount)" | Set-Content out\info.txt
.\probe.exe $new out head-plain 15 plain-back
.\probe.exe $new out head-stress 15 stress-back
.\probe.exe $new out head-steal 10 plain-steal
.\probe.exe $new out head-slow 5 plain-back 1500
.\probe.exe $b17 out b17-plain 8 plain-back
.\probe.exe (Resolve-Path old\v0.2.0-beta.11\dction.exe).Path out b11-plain 8 plain-back
.\probe.exe (Resolve-Path old\v0.2.0-beta.11\dction.exe).Path out b11-stress 8 stress-back
.\probe.exe (Resolve-Path old\v0.1.9\dction.exe).Path out v019-plain 8 plain-back
.\probe.exe (Resolve-Path old\v0.1.9\dction.exe).Path out v019-stress 8 stress-back
