@echo off
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0run.ps1" -TestBinary "%~dp0hash-diagnostic.exe" -OutputRoot "%~dp0."
set "qualification_exit=%ERRORLEVEL%"
echo Diagnostic exit code: %qualification_exit%
echo Results are in %~dp0fixture\timings.json
pause
exit /b %qualification_exit%
