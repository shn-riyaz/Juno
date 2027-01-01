@echo off
setlocal
cd /d "%~dp0"
set "PY="
py -3 -c "import sys; raise SystemExit(0 if sys.version_info >= (3, 11) else 1)" >nul 2>&1 && set "PY=py -3"
if not defined PY (
  python -c "import sys; raise SystemExit(0 if sys.version_info >= (3, 11) else 1)" >nul 2>&1 && set "PY=python"
)
if not defined PY (
  echo Python 3.11 or newer is required.
  pause
  exit /b 1
)
if not exist ".venv\Scripts\python.exe" (
  %PY% -m venv .venv || (echo Failed to create virtual environment. & pause & exit /b 1)
)
".venv\Scripts\python.exe" -m pip install --disable-pip-version-check -r requirements.txt || (pause & exit /b 1)
rem The Start menu shortcut runs .venv\Scripts\pythonw.exe, so Juno never shows a console window.
".venv\Scripts\python.exe" -c "from juno import config, startup; startup.install(config.load())" || (pause & exit /b 1)
echo.
echo Juno is installed and added to the Start menu. Starting at sign-in is chosen in setup. Press Ctrl+Alt+L anywhere to open it.
start "" ".venv\Scripts\pythonw.exe" -m juno
