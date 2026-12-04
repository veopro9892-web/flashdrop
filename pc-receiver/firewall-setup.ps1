# Run in an elevated PowerShell prompt if Windows Firewall blocks your iPhone on Wi-Fi
$ErrorActionPreference = "Stop"

$exePath = Join-Path $PSScriptRoot "target\release\flashdrop-pc.exe"
$rules = @(
    @{ Name = "FlashDrop TCP 47890-47891 (Private)"; Protocol = "TCP"; LocalPort = "47890-47891" },
    @{ Name = "FlashDrop mDNS UDP 5353 (Private)"; Protocol = "UDP"; LocalPort = "5353" }
)

foreach ($r in $rules) {
    $existing = Get-NetFirewallRule -DisplayName $r.Name -ErrorAction SilentlyContinue
    if ($existing) {
        Remove-NetFirewallRule -DisplayName $r.Name
    }
    New-NetFirewallRule `
        -DisplayName $r.Name `
        -Direction Inbound `
        -Action Allow `
        -Protocol $r.Protocol `
        -LocalPort $r.LocalPort `
        -Profile Private | Out-Null
    Write-Host "Added firewall rule: $($r.Name)" -ForegroundColor Green
}

if (Test-Path $exePath) {
    $appRuleName = "FlashDrop PC Executable (Private)"
    $existingApp = Get-NetFirewallRule -DisplayName $appRuleName -ErrorAction SilentlyContinue
    if ($existingApp) {
        Remove-NetFirewallRule -DisplayName $appRuleName
    }
    New-NetFirewallRule `
        -DisplayName $appRuleName `
        -Direction Inbound `
        -Action Allow `
        -Program $exePath `
        -Profile Private | Out-Null
    Write-Host "Added executable firewall rule: $exePath" -ForegroundColor Green
}
