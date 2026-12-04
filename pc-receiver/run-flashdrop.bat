@echo off
setlocal
cd /d "%~dp0"
if not exist "target\release\flashdrop-pc.exe" (
    call "%~dp0build.bat"
    if errorlevel 1 exit /b 1
)
"target\release\flashdrop-pc.exe" %*
