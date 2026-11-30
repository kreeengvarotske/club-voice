# Logs why the egui shell repaints while idle and while minimized on Windows.
#   powershell -ExecutionPolicy Bypass -File diag-egui-repaint.ps1 -Exe <path to cv-shell-egui.exe>
param([Parameter(Mandatory = $true)][string]$Exe, [int]$Seconds = 30)
$ErrorActionPreference = "Stop"
Add-Type -Namespace CvDiag -Name Win -MemberDefinition @"
[DllImport("user32.dll")] public static extern bool ShowWindow(System.IntPtr hWnd, int nCmdShow);
"@
foreach ($mode in "idle", "minimized") {
    $err = Join-Path $PSScriptRoot "egui-repaint-$mode.log"
    $env:CV_DEBUG_REPAINT = "1"
    $p = Start-Process -FilePath $Exe -ArgumentList "--demo --exit-after $($Seconds + 5)" -RedirectStandardError $err `
        -RedirectStandardOutput (Join-Path $env:TEMP "egui-diag-$mode.out") -PassThru
    while ($p.MainWindowHandle -eq 0 -and -not $p.HasExited) { Start-Sleep -Milliseconds 20; $p.Refresh() }
    Start-Sleep -Seconds 3
    if ($mode -eq "minimized") { [void][CvDiag.Win]::ShowWindow($p.MainWindowHandle, 6) }
    $p.WaitForExit(($Seconds + 30) * 1000) | Out-Null
    $lines = Get-Content $err | Where-Object { $_ -like "frame *" }
    Write-Host "== $mode : $($lines.Count) frames"
    # Group by repaint causes and event kinds, without coordinates.
    $lines | ForEach-Object { ($_ -replace '^frame t=[0-9.]+s ', '') -replace '\[[0-9., -]+\]', '' -replace '\([0-9., -]+\)', '()' } |
        Group-Object | Sort-Object Count -Descending | Select-Object -First 12 |
        ForEach-Object { Write-Host ("{0,5}  {1}" -f $_.Count, $_.Name.Substring(0, [Math]::Min(300, $_.Name.Length))) }
}
Remove-Item Env:CV_DEBUG_REPAINT
