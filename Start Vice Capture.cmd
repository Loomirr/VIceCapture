@echo off
setlocal
set "APP=%~dp0target\release\vice-capture.exe"
if not exist "%APP%" (
  echo Build Vice Capture with cargo build --release --locked first.
  pause
  exit /b 1
)
"%APP%" --config "%~dp0settings.local.json" %*
if errorlevel 1 pause
