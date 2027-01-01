@echo off
rem Removes Juno from this PC: stops it, removes its start-at-sign-in and Start menu shortcuts and its Windows
rem registration, and (if you agree) its data, saved API keys and this folder. It never touches the files Juno searched.
setlocal
title Uninstall Juno
set "HERE=%~dp0"
set "HERE_DIR=%HERE:~0,-1%"
set "DATA=%LOCALAPPDATA%\Juno"
if defined JUNO_HOME set "DATA=%JUNO_HOME%"

echo.
echo  Uninstall Juno
echo  --------------
echo  This stops Juno and removes its shortcuts from this PC.
echo  The files and folders you searched with Juno are never touched.
echo.
choice /c YN /n /m " Continue? [Y/N] "
if errorlevel 2 goto :cancelled

echo.
echo  Stopping Juno...
taskkill /im Juno.exe /f >nul 2>&1
rem Only the search engine copies Juno started (from its data folder or this folder), never another program's.
powershell -NoProfile -Command "$d = [System.IO.Path]::GetFullPath($env:DATA).TrimEnd('\') + '\'; $h = [System.IO.Path]::GetFullPath($env:HERE).TrimEnd('\') + '\'; Get-Process llama-server -ErrorAction SilentlyContinue | Where-Object { $_.Path -and ($_.Path.StartsWith($d, [System.StringComparison]::OrdinalIgnoreCase) -or $_.Path.StartsWith($h, [System.StringComparison]::OrdinalIgnoreCase)) } | Stop-Process -Force" >nul 2>&1
timeout /t 2 /nobreak >nul

echo  Removing shortcuts...
del /q "%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup\Juno.lnk" >nul 2>&1
del /q "%APPDATA%\Microsoft\Windows\Start Menu\Programs\Juno.lnk" >nul 2>&1
reg delete "HKCU\Software\Classes\AppUserModelId\Juno.Desktop" /f >nul 2>&1
rem The right-click entries in File Explorer, if they were switched on.
reg delete "HKCU\Software\Classes\*\shell\AskJuno" /f >nul 2>&1
reg delete "HKCU\Software\Classes\*\shell\JunoSimilar" /f >nul 2>&1
reg delete "HKCU\Software\Classes\Directory\shell\AskJuno" /f >nul 2>&1
rem Leftovers from before Juno was renamed (it was called Alfred until November 2026).
del /q "%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup\Alfred.lnk" >nul 2>&1
del /q "%APPDATA%\Microsoft\Windows\Start Menu\Programs\Alfred.lnk" >nul 2>&1
reg delete "HKCU\Software\Classes\AppUserModelId\Alfred.Desktop" /f >nul 2>&1

echo.
echo  Juno keeps your settings, the search index, downloaded models and saved chats in:
echo    %DATA%
choice /c YN /n /m " Delete them too? [Y/N] "
if errorlevel 2 goto :keys
if not exist "%DATA%" (
  echo  Nothing was there.
) else (
  rmdir /s /q "%DATA%"
  if exist "%DATA%" (
    echo  Could not delete everything in %DATA%. Close any program using it and delete it manually.
  ) else (
    echo  Deleted.
  )
)

:keys
echo.
choice /c YN /n /m " Delete API keys Juno saved in Windows Credential Manager? [Y/N] "
if errorlevel 2 goto :folder
powershell -NoProfile -Command "cmdkey /list | ForEach-Object { if ($_ -match 'target=(.+)$') { $t = $Matches[1].Trim(); if ($t -eq 'Juno' -or $t -like '*@Juno' -or $t -eq 'Alfred' -or $t -like '*@Alfred') { Start-Process -FilePath cmdkey -ArgumentList ('/delete:' + [char]34 + $t + [char]34) -NoNewWindow -Wait } } }" >nul 2>&1
echo  Done.

:folder
echo.
echo  If you connected Juno to AI tools (Claude Code, Codex, Claude Desktop,
echo  Cursor, VS Code, Windsurf, Gemini CLI, etc.), remove it there too, for example:
echo    claude mcp remove juno
echo    codex mcp remove juno
echo  Or remove Juno in Settings -^> AI tools before uninstalling.
echo.
if not exist "%HERE%Juno.exe" goto :finished
set "SAFE_DEL=1"
if not defined HERE_DIR set "SAFE_DEL=0"
if "%HERE_DIR:~2%"=="" set "SAFE_DEL=0"
if /i "%HERE_DIR%"=="%USERPROFILE%" set "SAFE_DEL=0"
if /i "%HERE_DIR%"=="%USERPROFILE%\Downloads" set "SAFE_DEL=0"
if /i "%HERE_DIR%"=="%USERPROFILE%\Desktop" set "SAFE_DEL=0"
if /i "%HERE_DIR%"=="%USERPROFILE%\Documents" set "SAFE_DEL=0"
if /i "%HERE_DIR%"=="%LOCALAPPDATA%" set "SAFE_DEL=0"
if /i "%HERE_DIR%"=="%APPDATA%" set "SAFE_DEL=0"
if /i "%HERE_DIR%"=="%ProgramFiles%" set "SAFE_DEL=0"
if /i "%HERE_DIR%"=="%ProgramFiles(x86)%" set "SAFE_DEL=0"
if "%SAFE_DEL%"=="0" (
  echo  Skipping folder deletion because Juno appears to be inside a shared or root folder:
  echo    %HERE_DIR%
  goto :finished
)
echo  The program itself is this folder:
echo    %HERE_DIR%
choice /c YN /n /m " Delete this folder now? [Y/N] "
if errorlevel 2 goto :finished
echo  Juno is removed. This window closes in a moment.
cd /d "%TEMP%"
start "" /b cmd /v:on /c "ping -n 3 127.0.0.1 >nul & rmdir /s /q "!HERE_DIR!""
exit /b 0

:finished
echo.
echo  Finished. To remove the program itself, delete the folder that holds Juno.exe.
echo.
pause
exit /b 0

:cancelled
echo.
echo  Nothing was changed.
echo.
pause
exit /b 0
