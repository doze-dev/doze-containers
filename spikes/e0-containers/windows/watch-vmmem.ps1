# Samples the memory of the WSL 2 VM (the vmmem / vmmemWSL process) every 5 seconds into a CSV, until you press Ctrl-C.
# Run it in its own PowerShell window while the tests run in WSL. READ-ONLY. UNTESTED (written on macOS).
# usage:  .\watch-vmmem.ps1 -Label friend-desktop
param([Parameter(Mandatory=$true)][string]$Label, [int]$Seconds = 5)
$file = "..\results\vmmem-$Label.csv"
New-Item -ItemType Directory -Force -Path "..\results" | Out-Null
"time_utc,process,working_set_mb,private_mb" | Out-File -Encoding ascii $file
Write-Host "sampling every $Seconds s into $file (Ctrl-C to stop)"
while ($true) {
  $t = (Get-Date).ToUniversalTime().ToString("o")
  $p = Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.ProcessName -like "vmmem*" }
  if ($p) { foreach ($x in $p) { "$t,$($x.ProcessName),$([math]::Round($x.WorkingSet64/1MB,1)),$([math]::Round($x.PrivateMemorySize64/1MB,1))" | Out-File -Append -Encoding ascii $file } }
  else    { "$t,(none: the WSL VM is not running),0,0" | Out-File -Append -Encoding ascii $file }
  Start-Sleep -Seconds $Seconds
}
