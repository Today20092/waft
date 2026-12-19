# Runs Waft's own NSIS uninstaller silently. Chocolatey's auto-uninstaller
# can't tell what kind of installer the Add/Remove Programs entry belongs to,
# so it skips it and leaves Waft installed.
$ErrorActionPreference = 'Stop'

[array]$keys = Get-UninstallRegistryKey -SoftwareName 'Waft'
if ($keys.Count -eq 0) {
  Write-Warning 'Waft is not in Add/Remove Programs, so it may already be uninstalled.'
  return
}
foreach ($key in $keys) {
  Uninstall-ChocolateyPackage -PackageName 'waft' `
    -FileType 'exe' `
    -SilentArgs '/S' `
    -File ($key.UninstallString -replace '"', '')
}
