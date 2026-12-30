# The test's check in the build folder, in a private one, and in one that others may write.
$ErrorActionPreference = 'Stop'; $times = 300 # of each form in each place
$one = 'ipc_server::caller_tests::from_the_app::given_the_installed_app_should_take_the_persons_word_from_it'
$private = "$env:RUNNER_TEMP\private"; $open = "$env:RUNNER_TEMP\open"
foreach ($at in $private, $open) { New-Item -ItemType Directory $at | Out-Null }
icacls $private /inheritance:r /grant:r "${env:USERDOMAIN}\${env:USERNAME}:(OI)(CI)F" '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' | Out-Null
icacls $open /grant '*S-1-5-11:(OI)(CI)(M)' | Out-Null
foreach ($at in $private, $open) { Copy-Item "$env:DEPS\old.exe", "$env:DEPS\new.exe" $at }
$bad = $false
foreach ($form in 'old', 'new') {
  foreach ($place in @(@('build', $env:DEPS), @('private', $private), @('open', $open))) {
    $exe = "$($place[1])\$form.exe"; $red = 0; $said = ''
    icacls $exe; $watch = [Diagnostics.Stopwatch]::StartNew()
    foreach ($n in 1..$times) {
      $out = & $exe --exact $one --nocapture 2>&1 | Out-String; $code = $LASTEXITCODE
      if ($out -notmatch '1 passed|1 failed') { $out; throw 'the test was not run' }
      if ($code) { $red++; if ($red -le 2) { $out } }
    }
    "PLACE $env:RUNNER_ARCH $form $($place[0]): refused $red of $times in $([int]$watch.Elapsed.TotalSeconds) s"
    # The old form speaks from where it lies, the new one from a private folder of its own.
    if ($place[0] -eq 'private' -or $form -eq 'new') { if ($red) { $bad = $true } }
    if ($place[0] -eq 'open' -and $form -eq 'old' -and $red -ne $times) { $bad = $true }
    if ($place[0] -eq 'build' -and $red -notin 0, $times) { $bad = $true }
  }
}
# As the daemon's child it has to go red at the first answer.
$out = & "$env:DEPS\bare.exe" --exact $one --nocapture 2>&1 | Out-String; $code = $LASTEXITCODE; $out
if (-not $code -or $out -notmatch 'CALLER_REFUSED') { $bad = $true }
"PLACE $env:RUNNER_ARCH bare: exit $code, says CALLER_REFUSED: $($out -match 'CALLER_REFUSED')"
exit [int]$bad
