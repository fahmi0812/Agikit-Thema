@echo off
setlocal EnableExtensions
set "REPO_ROOT=%~dp0"
if "%REPO_ROOT:~-1%"=="\" set "REPO_ROOT=%REPO_ROOT:~0,-1%"
set "CLI_EXE=%REPO_ROOT%\target\release\agy-theme.exe"
set "DAEMON_EXE=%REPO_ROOT%\target\release\agy-theme-daemon.exe"

pushd "%REPO_ROOT%" >nul 2>&1

if not "%~1"=="" (
    call :ensure_built
    if errorlevel 1 (
        popd >nul 2>&1
        exit /b 1
    )
    "%CLI_EXE%" --root "%REPO_ROOT%" %*
    set "EXIT_CODE=%errorlevel%"
    popd >nul 2>&1
    exit /b %EXIT_CODE%
)

call :ensure_built
if errorlevel 1 (
    pause
    popd >nul 2>&1
    exit /b 1
)

:menu
cls
echo ============================================================================
echo   Antigravity Custom Theme Engine - Tawa Rust Edition
echo ============================================================================
echo   [1] Install ^& start background daemon (Task Scheduler + Daemon)
echo   [2] Rebuild Lazy HTTP payload (build)
echo   [3] Check daemon status ^& live RAM usage (status)
echo   [4] Run live CDP verification on Antigravity (verify)
echo   [5] List built-in theme presets (themes)
echo   [6] Enable dev watch mode for theme auto-rebuild (install --watch-themes)
echo   [7] Stop background daemon (stop)
echo   [8] Clean uninstall (uninstall)
echo   [9] Rebuild Rust release binaries from source (cargo build --release)
echo   [0] Exit
echo ============================================================================
set /p "CHOICE=Select an option [0-9]: "

if "%CHOICE%"=="1" goto do_install
if "%CHOICE%"=="2" goto do_build
if "%CHOICE%"=="3" goto do_status
if "%CHOICE%"=="4" goto do_verify
if "%CHOICE%"=="5" goto do_themes
if "%CHOICE%"=="6" goto do_watch
if "%CHOICE%"=="7" goto do_stop
if "%CHOICE%"=="8" goto do_uninstall
if "%CHOICE%"=="9" goto do_rebuild_rust
if "%CHOICE%"=="0" goto do_exit

echo [!] Invalid choice. Please enter a number from 0 to 9.
pause
goto menu

:do_install
"%CLI_EXE%" --root "%REPO_ROOT%" install
echo.
pause
goto menu

:do_build
"%CLI_EXE%" --root "%REPO_ROOT%" build
echo.
pause
goto menu

:do_status
"%CLI_EXE%" --root "%REPO_ROOT%" status
echo.
pause
goto menu

:do_verify
"%CLI_EXE%" --root "%REPO_ROOT%" verify
echo.
pause
goto menu

:do_themes
"%CLI_EXE%" --root "%REPO_ROOT%" themes
echo.
pause
goto menu

:do_watch
"%CLI_EXE%" --root "%REPO_ROOT%" install --watch-themes
echo.
pause
goto menu

:do_stop
"%CLI_EXE%" --root "%REPO_ROOT%" stop
echo.
pause
goto menu

:do_uninstall
"%CLI_EXE%" --root "%REPO_ROOT%" uninstall
echo.
pause
goto menu

:do_rebuild_rust
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%REPO_ROOT%\scripts\install-win.ps1" -EnsureBinariesOnly -FromSource
if errorlevel 1 (
    echo [Error] Rust release build failed!
) else (
    echo [OK] Rust release binaries built successfully!
)
echo.
pause
goto menu

:do_exit
popd >nul 2>&1
exit /b 0

:ensure_built
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%REPO_ROOT%\scripts\install-win.ps1" -EnsureBinariesOnly
if errorlevel 1 (
    echo [Error] Failed to prepare Rust release binaries.
    exit /b 1
)
exit /b 0
