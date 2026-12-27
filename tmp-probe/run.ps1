$ErrorActionPreference='Continue'
Set-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize EnableTransparency 1 -Type DWord
& C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe /nologo /out:probe.exe /r:System.Windows.Forms.dll /r:System.Drawing.dll tmp-probe\probe.cs
if ($LASTEXITCODE) { exit 1 }
New-Item -ItemType Directory -Force out, rel | Out-Null
$tag = (Get-Content tmp-probe\tag.txt).Trim()
gh release download $tag -R $env:GITHUB_REPOSITORY -D rel
foreach ($f in 'dction.exe','Dction-Setup.exe') { "$f $((Get-FileHash rel\$f).Hash.ToLower()) $((Get-Item rel\$f).VersionInfo.ProductVersion) / $((Get-Item rel\$f).VersionInfo.FileVersion)" | Add-Content out\info.txt; Get-Content rel\$f.sha256 | Add-Content out\info.txt }
# 真的装一遍，再打开装好的程序
$p = Start-Process rel\Dction-Setup.exe -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -PassThru; $p.WaitForExit(60000) | Out-Null
Start-Sleep 2; Get-Process dction -EA 0 | Stop-Process -Force
$exe = Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*','HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*','HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*' -EA 0 | Where-Object DisplayName -like '*Dction*'
"installed: $($exe.DisplayName) $($exe.DisplayVersion) $($exe.InstallLocation)" | Add-Content out\info.txt
$inst = Join-Path $exe.InstallLocation 'dction.exe'
$p = Start-Process .\probe.exe -ArgumentList $inst,'out','rel','6','plain-back' -PassThru -NoNewWindow; $p.WaitForExit(90000) | Out-Null
