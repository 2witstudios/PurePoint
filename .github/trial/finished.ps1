# Puts files that are given out into a folder: finished.ps1 purepoint VERSION TO, or finished.ps1 thirdhand RUN TO
# (RUN: thirdhand's release.yml, whose files are the ones that its release gets).
param($whose, $which, $to)
$ErrorActionPreference = 'Stop'
$from = New-Item -ItemType Directory -Force "$env:RUNNER_TEMP/from-$whose-$which"
if ($whose -eq 'purepoint') {
  $name = "purepoint-$which-$(if ($env:CHIP -eq 'arm64') { 'aarch64' } else { 'x86_64' })-pc-windows-msvc"
  gh release download "v$which" -R 2witstudios/PurePoint -p "$name.zip*" -D $from; if ($LASTEXITCODE) { exit 1 }
  $sum = (Get-FileHash "$from/$name.zip").Hash
  if ((Get-Content "$from/$name.zip.sha256" -Raw).Trim().Split(' ')[0] -ne $sum) { throw "$name.zip isn't what its sum says" }
  Expand-Archive "$from/$name.zip" $from; $files = "$from/$name/pu-engine.exe", "$from/$name/pu.exe"
} else {
  gh run download $which -R 2witstudios/thirdhand -n "release-windows-$env:CHIP" -D $from; if ($LASTEXITCODE) { exit 1 }
  $zip = "$from/thirdhand-windows-$env:CHIP.zip"; $sum = (Get-FileHash $zip).Hash
  Expand-Archive $zip $from; $files = , "$from/thirdhand.exe"
}
New-Item -ItemType Directory -Force $to | Out-Null; Copy-Item $files $to -Force
"$whose ${which}: sha256 $sum"; $files | ForEach-Object { "$(Split-Path $_ -Leaf): $((Get-Item $_).VersionInfo.FileVersion)" }
