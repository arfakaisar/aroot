# Print the CHANGELOG.md section of one version: the notes of its release (.github/workflows/release.yml).
#   pwsh -File scripts\release-notes.ps1 1.1.0
# Fails when the version has no section or an empty one.
param([Parameter(Mandatory)][string]$Version)
$ErrorActionPreference = 'Stop'
$file = Join-Path (Split-Path $PSScriptRoot -Parent) 'CHANGELOG.md'
$heading = '^## \[' + [regex]::Escape($Version) + '\]'
$in = $false
$notes = [Collections.Generic.List[string]]::new()
foreach ($line in Get-Content $file -Encoding UTF8) {
    if ($line -match '^## ') {
        if ($in) { break }
        $in = $line -match $heading
    } elseif (-not $in -or $line -match '^\[[^\]]+\]: ') {
        # Another version, or a link target at the end of the file.
        continue
    } elseif ($line -match '^\s*([^\s#|>*-].*|\*\*.*)$' -and $notes.Count -and $notes[-1] -match '\S' -and $notes[-1] -notmatch '^#') {
        # A wrapped line: release pages keep line breaks, so it joins the line before.
        $notes[$notes.Count - 1] += ' ' + $line.Trim()
    } else {
        $notes.Add($line)
    }
}
$text = ($notes -join "`n").Trim()
if (-not $text) { throw "CHANGELOG.md has no notes for version $Version" }
$text
