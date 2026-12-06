@echo off
setlocal DisableDelayedExpansion
set "ERRORLEVEL="
rem Search terms are examples; refine the query and inspect incomplete reports.
rem Starts in dry-run. Set DRY_RUN=0 to save the .txt package.
set "CFW_EXE=%~dp0..\..\target\debug\code-file-wrapper.exe"
set "PROJECT_ROOT=%~dp0fixture with spaces"
set "OUTPUT_DIR=%~dp0exports with spaces"
set "OUTPUT_PATH=%OUTPUT_DIR%\focused-search.txt"
set "DRY_RUN=1"
if "%DRY_RUN%"=="0" goto :dry_run_value_ok
if "%DRY_RUN%"=="1" goto :dry_run_value_ok
>&2 echo DRY_RUN must be 0 or 1.
exit /b 2
:dry_run_value_ok
set "DRY_RUN_ARG=--dry-run"
if "%DRY_RUN%"=="0" set "DRY_RUN_ARG="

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
  --select none ^
  --search "greeting" ^
  --search-mode content ^
  --search-action replace ^
  --search-scope project ^
  --search-ext rs ^
  --search-coverage excerpts ^
  --excerpt-radius 3 ^
  --detail full ^
  --line-numbers ^
  --summary standard ^
  --template builtin-bug-diagnosis ^
  %DRY_RUN_ARG% ^
  --report text ^
  --overwrite verified
set "RC=%ERRORLEVEL%"
if "%RC%"=="0" goto :success
:failed
>&2 echo Code File Wrapper exited with code %RC%.
exit /b %RC%
:success
if "%DRY_RUN%"=="1" echo Dry-run only; set DRY_RUN=0 to publish: "%OUTPUT_PATH%"
if "%DRY_RUN%"=="0" echo Wrote: "%OUTPUT_PATH%"
exit /b 0

rem Alternatives: --search "TODO" --search "greeting" (queries union)
rem --search-mode symbol for bounded Rust declaration/identifier search
rem --search-mode regex for a bounded regular expression
rem --search-action add or intersect; this recipe uses replace
rem --search-coverage full to include whole matched files; remove excerpt-radius
rem --search-subtree "src" to narrow recursive project search
rem --case-sensitive or --ignore-case; --whole-word or --no-whole-word
