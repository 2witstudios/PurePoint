# Fails if one of these programs isn't for this machine's own chip: an x64 one would run on ARM too, and prove nothing.
$ErrorActionPreference = 'Stop'
$want = @{ x64 = 0x8664; arm64 = 0xAA64 }[$env:CHIP]
foreach ($file in $args | ForEach-Object { $_ }) {
  $bytes = [IO.File]::ReadAllBytes((Resolve-Path $file)); $is = [BitConverter]::ToUInt16($bytes, [BitConverter]::ToInt32($bytes, 0x3C) + 4)
  '{0}: {1:X}' -f $file, $is; if ($is -ne $want) { throw "$file isn't for $env:CHIP" }
}
