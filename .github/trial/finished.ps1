# Puts files that are given out into a folder: finished.ps1 purepoint VERSION TO, or finished.ps1 thirdhand RUN TO
# (RUN: thirdhand's release.yml, whose files are the ones that its release gets). PurePoint's come out of its installer, as people
# get them, and are compared with those in the archive for the command line.
param($whose, $which, $to, $version, $commit, $expected, [switch]$pinned)
$ErrorActionPreference = 'Stop'
$from = New-Item -ItemType Directory -Force "$env:RUNNER_TEMP/from-$whose-$which"
if ($whose -eq 'purepoint') {
  $name = "purepoint-$which-$(if ($env:CHIP -eq 'arm64') { 'aarch64' } else { 'x86_64' })-pc-windows-msvc"
  $setup = "PurePoint_${which}_$env:CHIP-setup.exe"
  gh release download "v$which" -R 2witstudios/PurePoint -p "$name.zip*" -p "$setup*" -D $from; if ($LASTEXITCODE) { throw "GitHub didn't give $whose $which" }
  foreach ($file in "$name.zip", $setup) {
    $sum = (Get-FileHash "$from/$file").Hash; "${file}: sha256 $sum"
    $pin = [Environment]::GetEnvironmentVariable("PU_$(if ($file -eq $setup) { 'SETUP' } else { 'ZIP' })_$env:CHIP")
    if ($pinned -and $sum -ne $pin) { throw "$file isn't the published one, whose sum is $pin" }
    if ((Get-Content "$from/$file.sha256" -Raw).Trim().Split(' ')[0] -ne $sum) { throw "$file isn't what its sum says" }
  }
  Expand-Archive "$from/$name.zip" $from
  7z x "$from/$setup" "-o$from/setup" pu-engine.exe pu.exe -r -y | Out-Null; if ($LASTEXITCODE) { throw "7-Zip can't read $setup" }
  $files = foreach ($exe in 'pu-engine.exe', 'pu.exe') {
    $in = @(Get-ChildItem "$from/setup" -Recurse -Filter $exe); if ($in.Count -ne 1) { throw "$setup has $($in.Count) $exe, not one" }
    $sums = (Get-FileHash $in[0].FullName).Hash, (Get-FileHash "$from/$name/$exe").Hash
    "${exe}: $($sums[0]) in the installer, $($sums[1]) in the archive: $(if ($sums[0] -eq $sums[1]) { 'the same' } else { 'NOT the same, and the installer''s is tried' })" | Out-Host
    $in[0].FullName
  }
} else {
  $of = gh api "repos/2witstudios/thirdhand/actions/runs/$which" | ConvertFrom-Json; if ($LASTEXITCODE) { throw "GitHub didn't give $whose $which" }
  "run ${which}: $($of.path) by $($of.event), $($of.status) $($of.conclusion), attempt $($of.run_attempt), on $($of.head_sha)"
  # What thirdhand's draft.sh asks for later.
  if ($of.path -ne '.github/workflows/release.yml' -or $of.event -ne 'workflow_dispatch' -or $of.conclusion -ne 'success') { throw "that isn't a green run of release.yml that was started by hand" }
  if ($commit -and $of.head_sha -ne $commit) { throw "that run isn't on $commit" }
  gh run download $which -R 2witstudios/thirdhand -n "release-windows-$env:CHIP" -D $from; if ($LASTEXITCODE) { throw "GitHub didn't give $whose $which" }
  $zip = "$from/thirdhand-windows-$env:CHIP.zip"; $sum = (Get-FileHash $zip).Hash
  Expand-Archive $zip $from; $files = , "$from/thirdhand.exe"
}
if ($expected -and $sum -ne $expected) { throw "its sum is $sum, and not $expected" }
New-Item -ItemType Directory -Force $to | Out-Null; Copy-Item $files $to -Force
if ($whose -eq 'thirdhand') { "thirdhand-windows-$env:CHIP.zip: sha256 $sum" }
$files | ForEach-Object {
  $says = (Get-Item $_).VersionInfo; "$(Split-Path $_ -Leaf): $($says.FileVersionRaw), marked: $($says.IsPreRelease)"
}
if ($version) {
  $says = (Get-Item $files[0]).VersionInfo
  if ("$($says.FileVersionRaw)" -ne "$version.0" -or $says.IsPreRelease) { throw "$($files[0]) doesn't say $version" }
}
