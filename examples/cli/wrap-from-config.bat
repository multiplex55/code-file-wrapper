@echo off
setlocal DisableDelayedExpansion
set "ERRORLEVEL="
rem Thin pass-through: root, output, and all recipe paths come from the TOML.
rem Create the configured output parent separately; this launcher never creates it.
set "CFW_EXE=%~dp0..\..\target\debug\code-file-wrapper.exe"
set "CONFIG_PATH=%~dp0context.example.toml"

if exist "%CFW_EXE%" goto :exe_ok
>&2 echo Missing executable: "%CFW_EXE%". Build the CLI or edit CFW_EXE.
exit /b 2
:exe_ok
if exist "%CONFIG_PATH%" goto :config_ok
>&2 echo Missing recipe: "%CONFIG_PATH%"
exit /b 2
:config_ok
"%CFW_EXE%" context --config "%CONFIG_PATH%"
set "RC=%ERRORLEVEL%"
if "%RC%"=="0" goto :success
:failed
>&2 echo Code File Wrapper exited with code %RC%.
exit /b %RC%
:success
exit /b %RC%
