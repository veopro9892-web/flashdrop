@echo off
setlocal
cd /d "%~dp0"

where link.exe >nul 2>nul
if errorlevel 1 (
    for %%V in (
        "%ProgramFiles(x86)%\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
        "%ProgramFiles%\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat"
        "%ProgramFiles%\Microsoft Visual Studio\2022\Professional\VC\Auxiliary\Build\vcvars64.bat"
        "%ProgramFiles%\Microsoft Visual Studio\2022\Enterprise\VC\Auxiliary\Build\vcvars64.bat"
    ) do (
        if exist %%V (
            call %%V >nul
            goto :build
        )
    )
)

:build
echo Building FlashDrop PC Receiver (Release)...
cargo build --release
if errorlevel 1 (
    echo Build failed!
    pause
    exit /b 1
)
echo Built: "%~dp0target\release\flashdrop-pc.exe"
