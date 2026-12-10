@echo off
setlocal
cd /d "%~dp0"
echo Checking default audio devices without opening the microphone...
"%~dp0headset_player.exe" --check-devices
set "DEVICE_EXIT=%ERRORLEVEL%"
echo.
echo Checking the hosted connection...
"%~dp0headset_player.exe" --check-hosted
set "NETWORK_EXIT=%ERRORLEVEL%"
echo.
if not "%DEVICE_EXIT%"=="0" echo Audio device check failed. See the details above.
if not "%NETWORK_EXIT%"=="0" echo Hosted connection check failed. See the details above.
if "%DEVICE_EXIT%"=="0" if "%NETWORK_EXIT%"=="0" echo PASS: ready for a live voice test.
pause
if not "%NETWORK_EXIT%"=="0" exit /b %NETWORK_EXIT%
exit /b %DEVICE_EXIT%
