@echo off
rem Compiles the engine's dependencies (Bevy and the rest) once into the build
rem folder, the way the editor builds a game, so the first project opens
rem without waiting for them. Installed in bin\ by the setup.
rem Usage: prepare-build-cache.cmd "<build folder>" [--quiet]
rem --quiet: started by the setup, which shows the output itself: no pause at the end.
setlocal
title OxideEngine: preparing the build cache
set "BIN=%~dp0"
if not "%~1"=="" set "CARGO_BUILD_BUILD_DIR=%~1"
set "PROJECT=%TEMP%\OxideEngine-prepare-%RANDOM%%RANDOM%"

echo Preparing the build cache in %CARGO_BUILD_BUILD_DIR%
echo This compiles the engine's libraries once: about 10 minutes.
echo.
"%BIN%oxide.exe" new "%PROJECT%" --template blank --name Prepare
if errorlevel 1 goto failed
pushd "%PROJECT%"
cargo build --profile development
set "RESULT=%ERRORLEVEL%"
popd
rmdir /s /q "%PROJECT%"
if not "%RESULT%"=="0" goto failed
echo.
echo Done: new projects reuse these libraries.
if /i not "%~2"=="--quiet" pause
exit /b 0

:failed
echo.
echo Preparing the build cache failed. Check that Rust and the Microsoft C++ build tools are installed.
if /i not "%~2"=="--quiet" pause
exit /b 1
