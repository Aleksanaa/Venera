# SPDX-License-Identifier: MIT
# Inspect the guest's RDP compositor interval, or change an existing DWORD for an A/B test.
# This setting applies to all RDP connections. Reconnect to measure; no service restart.
#   .\rdp-interval.ps1
#   .\rdp-interval.ps1 -Expected 15 -Interval 6
#   .\rdp-interval.ps1 -Expected 6 -Interval 15
[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [ValidateRange(1, 1000)][int]$Expected,
    [ValidateRange(1, 1000)][int]$Interval
)

$ErrorActionPreference = 'Stop'
$path = 'HKLM:\SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations'
$name = 'DWMFRAMEINTERVAL'
$key = Get-Item -LiteralPath $path
if ($PSBoundParameters.ContainsKey('Interval') -ne $PSBoundParameters.ContainsKey('Expected')) {
    throw 'Supply both -Expected and -Interval, or neither to inspect.'
}
if ($null -eq $key.GetValue($name)) {
    if ($Interval) { throw "$name is not configured; refusing to create a machine-wide override." }
    Write-Output "$name is not configured."
    return
}
if ($key.GetValueKind($name) -ne [Microsoft.Win32.RegistryValueKind]::DWord) {
    throw "Unexpected registry type for $name."
}
$current = $key.GetValue($name)
Write-Output "$name=$current"
if (-not $Interval) { return }
if ($current -ne $Expected) { throw "Expected $Expected ms, found $current ms. No change made." }
if ($current -eq $Interval) { return }
if ($PSCmdlet.ShouldProcess($path, "Change $name from $current to $Interval ms")) {
    if ($key.GetValue($name) -ne $current) { throw "$name changed while waiting for confirmation." }
    Set-ItemProperty -LiteralPath $path -Name $name -Value $Interval
    if ($key.GetValue($name) -ne $Interval) { throw "Failed to verify $name." }
    Write-Output "$name=$Interval; reconnect RDP. Restore with: .\rdp-interval.ps1 -Expected $Interval -Interval $current"
}
