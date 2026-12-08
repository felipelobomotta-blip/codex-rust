@echo off
setlocal
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"

where cl.exe >nul 2>nul
if %errorlevel% equ 0 goto :build

set "VSINSTALL="
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
if exist "%VSWHERE%" (
    for /f "usebackq tokens=*" %%i in (`"%VSWHERE%" -latest -prerelease -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSINSTALL=%%i"
)
if defined VSINSTALL if exist "%VSINSTALL%\VC\Auxiliary\Build\vcvars64.bat" (
    call "%VSINSTALL%\VC\Auxiliary\Build\vcvars64.bat" >nul
)

:build
cd /d "%~dp0"
cargo build --release --bin codex-rust
if %errorlevel% neq 0 exit /b %errorlevel%
copy /Y target\release\codex-rust.exe codex-rust.exe >nul
echo [OK] codex-rust.exe built successfully!
