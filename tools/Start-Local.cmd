@echo off
setlocal
cd /d "%~dp0"
set "CLUB_VOICE_SERVER_DIR=club-voice-local-data"
powershell.exe -NoProfile -Command ^
 "$ErrorActionPreference = 'Stop';" ^
 "$interfaces = [System.Net.NetworkInformation.NetworkInterface]::GetAllNetworkInterfaces() | Where-Object { $_.OperationalStatus -eq 'Up' -and $_.NetworkInterfaceType -in @('Ethernet','GigabitEthernet','FastEthernetT','FastEthernetFx','Wireless80211') };" ^
 "$addresses = @($interfaces | ForEach-Object { $adapter = $_; $_.GetIPProperties().UnicastAddresses | Where-Object { $_.Address.AddressFamily -eq 'InterNetwork' -and $_.DuplicateAddressDetectionState -eq 'Preferred' -and $_.Address.IPAddressToString -match '^(10[.]|172[.](1[6-9]|2[0-9]|3[01])[.]|192[.]168[.])' } | ForEach-Object { [pscustomobject]@{IPAddress=$_.Address.IPAddressToString; InterfaceAlias=$adapter.Name; Prefix=$_.PrefixLength} } } | Sort-Object IPAddress -Unique);" ^
 "if ($addresses.Count -eq 0) { Write-Host 'No private IPv4 address was found on a connected adapter. Use Start-Online.cmd to enter an address manually.'; exit 1 };" ^
 "$chosen = 1;" ^
 "if ($addresses.Count -gt 1) { for ($i = 0; $i -lt $addresses.Count; $i++) { Write-Host ('{0}. {1} ({2})' -f ($i + 1), $addresses[$i].IPAddress, $addresses[$i].InterfaceAlias) }; if (-not [int]::TryParse((Read-Host 'Choose the local network'), [ref]$chosen) -or $chosen -lt 1 -or $chosen -gt $addresses.Count) { Write-Host 'Invalid selection.'; exit 1 } };" ^
 "$selected = $addresses[$chosen - 1];" ^
 "& (Join-Path (Get-Location) 'online_host.exe') --setup-local $selected.IPAddress $selected.Prefix;" ^
 "exit $LASTEXITCODE"
set "HOST_EXIT=%ERRORLEVEL%"
echo.
pause
exit /b %HOST_EXIT%
