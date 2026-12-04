# Runs the release's NSIS installer silently. Chocolatey's auto-uninstaller
# removes it through its Add/Remove Programs entry, so there's no uninstall script.
$ErrorActionPreference = 'Stop'

Install-ChocolateyPackage -PackageName 'waft' `
  -FileType 'exe' `
  -SilentArgs '/S' `
  -Url64bit '@URL@' `
  -Checksum64 '@SHA256@' `
  -ChecksumType64 'sha256'
