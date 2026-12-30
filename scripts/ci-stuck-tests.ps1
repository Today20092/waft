# Saves a dump of each waft-core test process still open after 4 minutes, before
# nextest ends it at 5: one passed and never closed (#826). CI runs this beside
# the Windows tests. To read a dump: `!analyze -v -hang` and `~*k` in WinDbg.
param([Parameter(Mandatory)][string]$Out, [int]$AfterSeconds = 240)

Add-Type -Namespace Waft -Name Dump -MemberDefinition @'
[DllImport("dbghelp.dll", SetLastError = true)]
public static extern bool MiniDumpWriteDump(IntPtr process, int id, IntPtr file, int type, IntPtr a, IntPtr b, IntPtr c);
'@
$threadsAndHandles = 0x1004
$done = @{}
while ($true) {
    foreach ($test in Get-Process -Name 'waft_core-*' -ErrorAction SilentlyContinue) {
        $age = (Get-Date) - $test.StartTime
        if ($done[$test.Id] -or $age.TotalSeconds -lt $AfterSeconds) { continue }
        $done[$test.Id] = $true
        New-Item -ItemType Directory -Force $Out | Out-Null
        $file = [IO.File]::Create((Join-Path (Resolve-Path $Out) "$($test.Id).dmp"))
        try {
            $saved = [Waft.Dump]::MiniDumpWriteDump($test.Handle, $test.Id, $file.SafeFileHandle.DangerousGetHandle(), $threadsAndHandles, 0, 0, 0)
        } finally { $file.Close() }
        $command = (Get-CimInstance Win32_Process -Filter "ProcessId = $($test.Id)").CommandLine
        "saved: $saved, threads: $($test.Threads.Count)`n$command" | Set-Content (Join-Path $Out "$($test.Id).txt")
        # Only this build's own program and symbols can name what the dump shows.
        Copy-Item $test.Path, ([IO.Path]::ChangeExtension($test.Path, 'pdb')) $Out
    }
    Start-Sleep -Seconds 10
}
