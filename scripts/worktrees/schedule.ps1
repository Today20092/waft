# Registers the daily Windows task that runs `pnpm worktrees maintain --apply` in the shared checkout,
# half an hour after `Waft prune cargo target`. Safe to run again: it replaces the task.
#   pwsh scripts/worktrees/schedule.ps1            install or update
#   pwsh scripts/worktrees/schedule.ps1 -Remove    take it away
param([switch]$Remove)
$ErrorActionPreference = 'Stop'
$name = 'Waft maintain worktrees'

if ($Remove) {
	Unregister-ScheduledTask -TaskName $name -Confirm:$false
	Write-Output "Removed '$name'."
	return
}

# The first worktree git lists is the shared checkout, even when this runs from another one.
$checkout = (git -C $PSScriptRoot worktree list --porcelain | Select-Object -First 1) -replace '^worktree ', ''
$node = (Get-Command node).Source
$log = Join-Path $env:USERPROFILE '.cache\waft-tools\maintain.log'
New-Item -ItemType Directory -Force (Split-Path $log) | Out-Null

$action = New-ScheduledTaskAction -Execute 'cmd.exe' -WorkingDirectory $checkout `
	-Argument "/d /c `"`"$node`" scripts/worktrees/main.mjs maintain --apply > `"$log`" 2>&1`""
$trigger = New-ScheduledTaskTrigger -Daily -At '04:30'
$settings = New-ScheduledTaskSettingsSet -StartWhenAvailable -AllowStartIfOnBatteries `
	-DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Hours 1)
Register-ScheduledTask -TaskName $name -Action $action -Trigger $trigger -Settings $settings -Force | Out-Null
Write-Output "'$name' runs daily at 04:30 in $checkout. Its last output: $log"
