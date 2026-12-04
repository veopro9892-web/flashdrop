@echo off
setlocal
if "%~1"=="" (
    echo Drag and drop one or more files onto this script while FlashDrop PC Receiver is running.
    pause
    exit /b 1
)

:loop
if "%~1"=="" goto :done
powershell -NoProfile -Command "try { $r = Invoke-RestMethod -Uri 'http://127.0.0.1:47890/api/outgoing/register-path' -Method Post -Body '%~1' -ContentType 'text/plain; charset=utf-8'; Write-Host ('Queued for iPhone: ' + $r.file_name) -ForegroundColor Green } catch { Write-Host 'Is FlashDrop PC Receiver running? Could not queue file.' -ForegroundColor Red; exit 1 }"
shift
goto :loop

:done
timeout /t 2 >nul
