<#
.SYNOPSIS
  Fails unless pu-engine.exe says which version it is.
.DESCRIPTION
  thirdhand reads the version from the installed file, and puts its questions
  into the chat only for a daemon from the first version that takes the
  person's word from the app alone (HAND-5.19). A daemon without it, or with
  another number than its release, would quietly lose that.

  Only a release says that it is one: a dry run (0.0.0) and every other build
  are marked as a trial (VS_FF_PRERELEASE), which thirdhand refuses.

  -File reads one program that no release built. -Dist reads the one in every finished archive and
  installer of a release, for both architectures.
#>
param(
    [Parameter(Mandatory)][string]$Version,
    [string]$File,
    [string]$Dist
)
$ErrorActionPreference = 'Stop'
$engine = 'pu-engine.exe'

function Assert-Version([string]$Path, [string]$From, [bool]$Trial) {
    $info = (Get-Item -LiteralPath $Path).VersionInfo
    $numbers = [version]"$Version.0"
    $said = "file $($info.FileVersionRaw) '$($info.FileVersion)', product $($info.ProductVersionRaw) '$($info.ProductVersion)', trial $($info.IsPreRelease)"
    if ($info.FileVersionRaw -ne $numbers -or $info.ProductVersionRaw -ne $numbers -or
        $info.FileVersion -ne $Version -or $info.ProductVersion -ne $Version -or $info.IsPreRelease -ne $Trial) {
        throw "$engine in $From isn't version $Version with trial ${Trial}: $said"
    }
    Write-Host "$engine in ${From}: $said"
}

if ($File) { Assert-Version $File $File $true }
if ($Dist) {
    $finished = foreach ($name in
        "purepoint-$Version-x86_64-pc-windows-msvc.zip", "purepoint-$Version-aarch64-pc-windows-msvc.zip",
        "PurePoint_${Version}_x64-setup.exe", "PurePoint_${Version}_arm64-setup.exe") {
        Get-Item -LiteralPath (Join-Path $Dist $name)
    }
    foreach ($one in $finished) {
        # 7-Zip reads the installer without running it, so the ARM one too.
        $out = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid())
        & 7z x $one.FullName "-o$out" $engine -r -y | Out-Null
        if ($LASTEXITCODE) { throw "7-Zip can't read $($one.Name)" }
        $found = @(Get-ChildItem $out -Recurse -Filter $engine)
        if ($found.Count -ne 1) { throw "$($one.Name) has $($found.Count) $engine, not one" }
        Assert-Version $found[0].FullName $one.Name ($Version -eq '0.0.0')
        Remove-Item $out -Recurse -Force
    }
}
if (-not $File -and -not $Dist) { throw 'nothing to read: give -File or -Dist' }
