<#
算出这次要发布的版本，需要时改写 Cargo.toml。结果按 key=value 写到 $OutFile。

- beta 分支：最新稳定版的次版本号加一，序号递增，如 0.1.9 之后是 0.2.0-beta.1、0.2.0-beta.2。
  稳定版的补丁号怎么涨都不会超过它，测试版用户不会被热修复换回旧功能。
- main 分支：默认补丁号加一；如果合并进来了发过测试版的提交，就直接发那个次版本（如 0.2.0）。
- v* 标签：按标签发布，带 “-” 的算测试版。
#>
param(
  [Parameter(Mandatory)][string]$Ref,
  [string]$Bump = 'auto',
  [Parameter(Mandatory)][string]$OutFile
)
$ErrorActionPreference = 'Stop'

$pattern = '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"'
$cargoToml = Get-Content -Path Cargo.toml -Raw
if ($cargoToml -notmatch $pattern) { throw 'Cannot parse version from Cargo.toml' }
$cur = [version]$Matches[1]

$tags = @(git tag -l 'v*')
$stable = @($tags | Where-Object { $_ -match '^v\d+\.\d+\.\d+$' } | ForEach-Object { [version]$_.Substring(1) })
$bumped = $false

if ($Ref -like 'refs/tags/v*') {
  $ver = $Ref.Substring('refs/tags/v'.Length)
}
elseif ($Ref -eq 'refs/heads/beta') {
  $top = @($stable + $cur) | Sort-Object -Descending | Select-Object -First 1
  $base = "$($top.Major).$($top.Minor + 1).0"
  $last = 0
  foreach ($t in $tags) {
    if ($t -match "^v$([regex]::Escape($base))-beta\.(\d+)$") { $last = [Math]::Max($last, [int]$Matches[1]) }
  }
  $ver = "$base-beta.$($last + 1)"
}
elseif ($Ref -eq 'refs/heads/main') {
  $next = $cur
  $tested = @(git tag --merged HEAD -l 'v*-beta.*') |
    Where-Object { $_ -match '^v(\d+\.\d+\.\d+)-beta\.\d+$' } | ForEach-Object { [version]$Matches[1] } |
    Sort-Object -Descending | Select-Object -First 1
  if ($Bump -eq 'major') { $next = [version]"$($cur.Major + 1).0.0" }
  elseif ($Bump -eq 'minor') { $next = [version]"$($cur.Major).$($cur.Minor + 1).0" }
  elseif ($Bump -eq 'auto' -and $tested -and $tested -gt $cur) { $next = $tested }
  elseif ($Bump -eq 'patch' -or ($Bump -eq 'auto' -and $stable -contains $cur)) {
    $next = [version]"$($cur.Major).$($cur.Minor).$($cur.Build + 1)"
  }
  if ($Bump -ne 'none') {
    while ($stable -contains $next) { $next = [version]"$($next.Major).$($next.Minor).$($next.Build + 1)" }
  }
  $bumped = $next -ne $cur
  $ver = "$next"
}
else { throw "Releases only come from main, beta or v* tags, not $Ref" }

$beta = $ver.Contains('-')
if ($ver -ne "$cur") {
  $text = [regex]::new($pattern).Replace($cargoToml, "version = `"$ver`"", 1)
  Set-Content -Path Cargo.toml -Value $text -NoNewline
  cargo metadata --format-version 1 | Out-Null
  if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
}

@(
  "version=$ver"
  "tag=v$ver"
  "base=v$(($ver -split '-')[0])"
  "file_version=$($ver -replace '-[a-zA-Z]*', '')"
  "beta=$("$beta".ToLower())"
  "bumped=$("$bumped".ToLower())"
) | Tee-Object -FilePath $OutFile -Append
