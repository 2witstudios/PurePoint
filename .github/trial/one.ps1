# one.ps1 <form> <place>: the test 300 times in new processes; `bare` once, which has to go red at its first answer.
param($form, $place)
$one = 'ipc_server::caller_tests::from_the_app::given_the_installed_app_should_take_the_persons_word_from_it'
$private = "$env:RUNNER_TEMP\private"; $open = "$env:RUNNER_TEMP\open"
foreach ($at in $private, $open) { New-Item -ItemType Directory $at | Out-Null }
icacls $private /inheritance:r /grant:r "${env:USERDOMAIN}\${env:USERNAME}:(OI)(CI)F" '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' | Out-Null
icacls $open /grant '*S-1-5-11:(OI)(CI)(M)' | Out-Null
foreach ($at in $private, $open) { Copy-Item "$env:DEPS\$form.exe" $at }
$exe = "$(@{ build = $env:DEPS; private = $private; open = $open }[$place])\$form.exe"; icacls $exe
if ($form -eq 'bare') {
  $out = & $exe --exact $one --nocapture 2>&1 | Out-String; $code = $LASTEXITCODE; $out
  $first = $out -match 'ComputerTrustSet \{ trust: Full \}: Error \{ code: "CALLER_REFUSED"'
  "PLACE $env:RUNNER_ARCH bare: exit $code, red at the first answer with CALLER_REFUSED: $first"
  exit [int](-not ($code -and $first))
}
$red = 0; $watch = [Diagnostics.Stopwatch]::StartNew()
foreach ($n in 1..300) {
  $out = & $exe --exact $one --nocapture 2>&1 | Out-String; $code = $LASTEXITCODE
  if ($out -notmatch '1 passed|1 failed') { $out; throw 'the test was not run' }
  if ($code) { $red++; if ($red -le 2) { $out } }
}
"PLACE $env:RUNNER_ARCH $form ${place}: refused $red of 300 in $([int]$watch.Elapsed.TotalSeconds) s"
exit [int]($red -gt 0)
