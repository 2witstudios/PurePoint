# Between two trials, on this hosted machine alone.
if (-not $env:GITHUB_ACTIONS) { throw "only on a hosted machine" }
Get-Process pu-engine, thirdhand, contract-form, pu -ErrorAction SilentlyContinue | Stop-Process -Force; Get-CimInstance Win32_Process -Filter "Name='node.exe'" | Where-Object CommandLine -like '*agent.mjs*' | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }; Start-Sleep 2
Remove-Item "$env:USERPROFILE/AppData/Local/PurePoint", "$env:USERPROFILE/AppData/Local/Programs/thirdhand", "$env:USERPROFILE/.pu", "$env:USERPROFILE/elsewhere" -Recurse -Force -ErrorAction SilentlyContinue
Remove-ItemProperty HKCU:/Software/thirdhand test-vouching -ErrorAction SilentlyContinue
exit 0
