@echo off
setlocal
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"

where cl.exe >nul 2>nul
if %errorlevel% equ 0 goto :runtests

set "VSINSTALL="
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
if exist "%VSWHERE%" (
    for /f "usebackq tokens=*" %%i in (`"%VSWHERE%" -latest -prerelease -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSINSTALL=%%i"
)
if defined VSINSTALL if exist "%VSINSTALL%\VC\Auxiliary\Build\vcvars64.bat" (
    call "%VSINSTALL%\VC\Auxiliary\Build\vcvars64.bat" >nul
)

:runtests
cd /d "%~dp0"
cargo test --lib --bin codex-rust
if %errorlevel% neq 0 exit /b %errorlevel%
echo [OK] All unit and regression tests passed!
