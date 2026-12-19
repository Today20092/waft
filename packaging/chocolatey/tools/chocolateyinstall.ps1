# Runs the release's NSIS installer silently. chocolateyuninstall.ps1 removes
# it with the uninstaller this installs.
$ErrorActionPreference = 'Stop'

Install-ChocolateyPackage -PackageName 'waft' `
  -FileType 'exe' `
  -SilentArgs '/S' `
  -Url64bit '@URL@' `
  -Checksum64 '@SHA256@' `
  -ChecksumType64 'sha256'
