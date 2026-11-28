# Collects facts about this Windows machine for the E0 Windows report. READ-ONLY: it changes nothing.
# usage (PowerShell, no admin needed):  .\collect-info.ps1 -Label friend-desktop
# UNTESTED (written on macOS). If a line errors, leave it out, note it in the report and carry on.
param([Parameter(Mandatory=$true)][string]$Label)
$ErrorActionPreference = "Continue"
New-Item -ItemType Directory -Force -Path "..\results" | Out-Null
$o = [ordered]@{}
$os  = Get-CimInstance Win32_OperatingSystem
$cs  = Get-CimInstance Win32_ComputerSystem
$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
$o.label = $Label
$o.date_utc = (Get-Date).ToUniversalTime().ToString("o")
$o.os = "$($os.Caption) $($os.Version) build $($os.BuildNumber)"
$o.edition = (Get-ItemProperty "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion").EditionID
$o.cpu = $cpu.Name; $o.cores = $cpu.NumberOfCores; $o.logical = $cpu.NumberOfLogicalProcessors
$o.arch = $env:PROCESSOR_ARCHITECTURE
$o.ram_gb = [math]::Round($os.TotalVisibleMemorySize / 1MB, 1)
$o.virtualization_enabled_in_firmware = $cpu.VirtualizationFirmwareEnabled
$o.hypervisor_present = $cs.HypervisorPresent
$o.hyperv_features = (Get-WindowsOptionalFeature -Online -ErrorAction SilentlyContinue | Where-Object { $_.FeatureName -match "Hyper-V$|VirtualMachinePlatform|Windows-Subsystem-Linux|HypervisorPlatform" } | ForEach-Object { "$($_.FeatureName)=$($_.State)" })
$prev = [Console]::OutputEncoding; [Console]::OutputEncoding = [System.Text.Encoding]::Unicode   # wsl.exe writes UTF-16
$o.wsl_version = (wsl --version 2>&1) -join " | "
$o.wsl_distros = (wsl -l -v 2>&1) -join " | "
[Console]::OutputEncoding = $prev
$wslcfg = Join-Path $env:USERPROFILE ".wslconfig"
$o.wslconfig = if (Test-Path $wslcfg) { Get-Content $wslcfg -Raw } else { "(none)" }
$mp = Get-MpComputerStatus -ErrorAction SilentlyContinue
$o.defender = if ($mp) { "antivirus=$($mp.AntivirusEnabled) realtime=$($mp.RealTimeProtectionEnabled)" } else { "(not readable)" }
$o.other_antivirus = (Get-CimInstance -Namespace root/SecurityCenter2 -ClassName AntiVirusProduct -ErrorAction SilentlyContinue | ForEach-Object { $_.displayName }) -join ", "
$o.disks = (Get-PhysicalDisk -ErrorAction SilentlyContinue | ForEach-Object { "$($_.FriendlyName) $($_.MediaType) $([math]::Round($_.Size/1GB)) GB" }) -join "; "
$o.docker_desktop_installed = [bool](Get-Command "Docker Desktop.exe" -ErrorAction SilentlyContinue) -or (Test-Path "C:\Program Files\Docker\Docker")
$o.firewall_profiles = (Get-NetFirewallProfile | ForEach-Object { "$($_.Name)=$($_.Enabled)" }) -join ", "
$json = $o | ConvertTo-Json -Depth 4
$file = "..\results\machine-$Label.json"
$json | Out-File -Encoding utf8 $file
$json
Write-Host "written to $file"
