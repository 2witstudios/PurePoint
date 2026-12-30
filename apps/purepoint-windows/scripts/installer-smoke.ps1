# installer-smoke.ps1 <setup.exe>: really installs PurePoint, updates it and uninstalls it, and
# checks what of ours starts at login after each (src-tauri/windows/installer-hooks.nsh). It
# removes the PurePoint of the user it runs as, so it runs on a hosted runner only.
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'This uninstalls PurePoint: it runs on GitHub Actions only.' }

$dir = Join-Path $env:LOCALAPPDATA 'PurePoint'
$app = Join-Path $dir 'purepoint-windows.exe'
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$approved = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
$ours = 'PurePoint', 'PurePoint Engine', 'PurePoint Point Guard'
$other = 'PurePoint Smoke Test'

function Start-AndWait([string]$file, [string[]]$with) {
  $process = Start-Process -FilePath $file -ArgumentList $with -PassThru
  $null = $process.Handle # without it the exit code can stay empty
  if (-not $process.WaitForExit(300000)) { $process.Kill(); throw "$file $with did not end" }
  if ($process.ExitCode -ne 0) { throw "$file $with ended with $($process.ExitCode)" }
  $process
}
# The uninstaller goes on in a copy of itself, so its own end says nothing. Neither does the end of
# $dir: Tauri's template deletes "Launch at login" after it. While $process is held, no other
# process gets its ID.
function Uninstall([string[]]$with) {
  $process = Start-AndWait (Join-Path $dir 'uninstall.exe') $with
  $started = "ParentProcessId = $($process.Id)"
  for ($i = 0; (Get-CimInstance Win32_Process -Filter $started) -and $i -lt 120; $i++) { Start-Sleep 1 }
  $left = Get-CimInstance Win32_Process -Filter $started
  if ($left) { throw "Still running after 120 s: $($left.CommandLine -join ', ')" }
  Write-Output "the uninstaller's copy ran for about $i s more"
  if (Test-Path $dir) { throw "Still there: $((Get-ChildItem -Recurse $dir).FullName -join ', ')" }
}
function Set-Entries {
  foreach ($key in $run, $approved) { if (-not (Test-Path $key)) { New-Item -Force $key | Out-Null } }
  foreach ($name in $ours + $other) {
    Set-ItemProperty $run $name "`"$app`""
    Set-ItemProperty $approved $name ([byte[]](2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)) -Type Binary
  }
}
function Assert-Entries([string]$after, [string[]]$wanted) {
  foreach ($key in $run, $approved) {
    $names = (Get-Item $key).GetValueNames()
    $has = @($ours + $other | Where-Object { $names -contains $_ })
    if (($has -join ', ') -ne ($wanted -join ', ')) { throw "$after, $key has: $($has -join ', ')" }
  }
  Write-Output "ok: $after, these are left: $($wanted -join ', ')"
}

if (Test-Path $dir) { throw "$dir is already there" }
try {
  $null = Start-AndWait $Setup '/S'
  if (-not (Test-Path $app)) { throw "$app was not installed" }
  Set-Entries
  # As the app's updater starts it, without /R, which opens the app.
  $null = Start-AndWait $Setup '/P', '/UPDATE'
  if (-not (Test-Path $app)) { throw "$app is gone after the update" }
  Assert-Entries 'after an update' ($ours + $other)
  Uninstall '/S', '/UPDATE'
  Assert-Entries 'after the uninstall of an update' ($ours + $other)
  $null = Start-AndWait $Setup '/S'
  Uninstall '/S'
  Assert-Entries 'after an uninstall' $other
} finally {
  foreach ($key in $run, $approved) {
    foreach ($name in $ours + $other) { Remove-ItemProperty $key $name -ErrorAction SilentlyContinue }
  }
}
