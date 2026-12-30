# Three real daemons: a release, one from before thirdhand's SINCE, and one that is marked as a trial.
$ErrorActionPreference = 'Stop'
foreach ($one in @(@('new', '99.0.0'), @('below', '0.23.0'), @('marked', '99.0.0-trial'))) {
  $env:PU_RELEASE_VERSION = $one[1]
  cargo build --locked -p pu-cli -p pu-engine --bins --example says; if ($LASTEXITCODE) { exit 1 }
  $to = New-Item -ItemType Directory -Force "target/debug/engines/$($one[0])"; Copy-Item target/debug/pu-engine.exe, target/debug/pu.exe, target/debug/examples/says.exe $to
  $says = (Get-Item "$to/pu-engine.exe").VersionInfo; "$($one[0]): $($says.FileVersion), marked: $($says.IsPreRelease)"
  if ($says.IsPreRelease -ne ($one[0] -eq 'marked') -or $says.FileMajorPart -ne $(if ($one[0] -eq 'below') { 0 } else { 99 })) { throw 'it says something else' }
}
