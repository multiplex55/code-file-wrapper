@echo off
setlocal DisableDelayedExpansion
set "ERRORLEVEL="
rem Simple repeatable recipe. Paths are relative to this batch file.
rem Edit CFW_EXE if you installed the binary elsewhere.
set "CFW_EXE=%~dp0..\..\target\debug\code-file-wrapper.exe"
set "PROJECT_ROOT=%~dp0fixture with spaces"
set "OUTPUT_DIR=%~dp0exports with spaces"
set "OUTPUT_PATH=%OUTPUT_DIR%\project-context.txt"

if exist "%CFW_EXE%" goto :exe_ok
>&2 echo Missing executable: "%CFW_EXE%". Build the CLI or edit CFW_EXE.
exit /b 2
:exe_ok
if exist "%PROJECT_ROOT%\." goto :root_ok
>&2 echo Missing synthetic project root: "%PROJECT_ROOT%"
exit /b 2
:root_ok
if exist "%OUTPUT_DIR%\." goto :output_dir_ready
mkdir "%OUTPUT_DIR%"
set "RC=%ERRORLEVEL%"
if not "%RC%"=="0" goto :failed
:output_dir_ready

"%CFW_EXE%" context ^
  --dir "%PROJECT_ROOT%" ^
  --output "%OUTPUT_PATH%" ^
  --select auto ^
  --recursive ^
  --smart-exclusions ^
  --respect-gitignore ^
  --format ai-text ^
  --summary standard ^
  --overwrite verified
set "RC=%ERRORLEVEL%"
if "%RC%"=="0" goto :success
:failed
>&2 echo Code File Wrapper exited with code %RC%.
exit /b %RC%
:success
echo Wrote or planned: "%OUTPUT_PATH%"
exit /b 0
