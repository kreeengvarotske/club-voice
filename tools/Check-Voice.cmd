@echo off
setlocal
cd /d "%~dp0"
echo Club Voice - connection check on 13.60.64.17:40772
echo No microphone or speakers needed. Two checks take about 15 seconds.
set "CLUB_VOICE_EXTENDED_CHECK=1"
echo(| "%~dp0headset_player.exe" --check-hosted 13.60.64.17:40772
set "RESULT=%ERRORLEVEL%"
echo.
echo Please share a screenshot of both results with the server owner.
pause
exit /b %RESULT%
