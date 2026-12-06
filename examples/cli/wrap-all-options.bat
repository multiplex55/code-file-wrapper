@echo off
setlocal DisableDelayedExpansion
set "ERRORLEVEL="
rem Full editable flag-route example; use context.example.toml for long lists
rem and arbitrary text. Every path below is synthetic and batch-relative.
rem Full option/key inventory and exact alternatives: ../../docs/CLI_REFERENCE.md
rem Keep delayed expansion disabled so exclamation marks in path variables survive.
rem In a .bat file, double a literal percent sign as %%; prefer TOML/file inputs
rem for long text, percent-heavy values, repeated lists, and special characters.
set "CFW_EXE=%~dp0..\..\target\debug\code-file-wrapper.exe"
set "PROJECT_ROOT=%~dp0fixture with spaces"
set "OUTPUT_DIR=%~dp0exports with spaces"
set "OUTPUT_PATH=%OUTPUT_DIR%\all-options.txt"
set "FILETYPES_FILE=%~dp0filetypes.example.json"
set "PRESETS_FILE=%~dp0presets.example.json"
set "SEARCH_TEXT=greeting"

rem Boolean switches: edit each 0/1 value. The emitted flags are explicit pairs.
set "RECURSIVE=1"
set "RECURSIVE_ARG=--recursive"
if "%RECURSIVE%"=="0" set "RECURSIVE_ARG=--no-recursive"
rem search-subtree requires recursive project search; drop it with root-only mode.
set "SEARCH_SUBTREE_ARG=--search-subtree src"
if "%RECURSIVE%"=="0" set "SEARCH_SUBTREE_ARG="
set "SMART_EXCLUSIONS=1"
set "SMART_ARG=--smart-exclusions"
if "%SMART_EXCLUSIONS%"=="0" set "SMART_ARG=--no-smart-exclusions"
set "RESPECT_GITIGNORE=1"
set "GITIGNORE_ARG=--respect-gitignore"
if "%RESPECT_GITIGNORE%"=="0" set "GITIGNORE_ARG=--no-respect-gitignore"
set "CASE_SENSITIVE=0"
set "CASE_ARG=--ignore-case"
if "%CASE_SENSITIVE%"=="1" set "CASE_ARG=--case-sensitive"
set "WHOLE_WORD=0"
set "WHOLE_WORD_ARG=--no-whole-word"
if "%WHOLE_WORD%"=="1" set "WHOLE_WORD_ARG=--whole-word"
set "LINE_NUMBERS=0"
set "LINE_NUMBERS_ARG=--no-line-numbers"
if "%LINE_NUMBERS%"=="1" set "LINE_NUMBERS_ARG=--line-numbers"
set "COPY_OUTPUT=0"
set "COPY_ARG=--no-copy"
if "%COPY_OUTPUT%"=="1" set "COPY_ARG=--copy"
set "OPEN_OUTPUT=0"
set "OPEN_ARG=--no-open"
if "%OPEN_OUTPUT%"=="1" set "OPEN_ARG=--open"
set "REVEAL_OUTPUT=0"
set "REVEAL_ARG=--no-reveal"
if "%REVEAL_OUTPUT%"=="1" set "REVEAL_ARG=--reveal"
set "DRY_RUN=0"
if "%DRY_RUN%"=="0" goto :dry_run_value_ok
if "%DRY_RUN%"=="1" goto :dry_run_value_ok
>&2 echo DRY_RUN must be 0 or 1.
exit /b 2
:dry_run_value_ok
set "DRY_RUN_ARG="
if "%DRY_RUN%"=="1" set "DRY_RUN_ARG=--dry-run"
set "ALLOW_PARTIAL=0"
set "PARTIAL_ARG="
if "%ALLOW_PARTIAL%"=="1" set "PARTIAL_ARG=--allow-partial"
set "QUIET=0"
set "QUIET_ARG="
if "%QUIET%"=="1" set "QUIET_ARG=--quiet"
set "VERBOSE=0"
set "VERBOSE_ARG="
if "%VERBOSE%"=="1" set "VERBOSE_ARG=--verbose"

rem Do not combine dry-run with any post-action. Quiet and verbose conflict.
if "%DRY_RUN%"=="1" if "%COPY_OUTPUT%"=="1" goto :invalid_toggles
if "%DRY_RUN%"=="1" if "%OPEN_OUTPUT%"=="1" goto :invalid_toggles
if "%DRY_RUN%"=="1" if "%REVEAL_OUTPUT%"=="1" goto :invalid_toggles
if "%QUIET%"=="1" if "%VERBOSE%"=="1" goto :invalid_toggles
if exist "%CFW_EXE%" goto :exe_ok
>&2 echo Missing executable: "%CFW_EXE%". Build the CLI or edit CFW_EXE.
exit /b 2
:exe_ok
if exist "%PROJECT_ROOT%\." goto :root_ok
>&2 echo Missing synthetic project root: "%PROJECT_ROOT%"
exit /b 2
:root_ok
if exist "%FILETYPES_FILE%" goto :filetypes_ok
>&2 echo Missing example store: "%FILETYPES_FILE%"
exit /b 2
:filetypes_ok
if exist "%PRESETS_FILE%" goto :presets_ok
>&2 echo Missing example store: "%PRESETS_FILE%"
exit /b 2
:presets_ok
if exist "%OUTPUT_DIR%\." goto :output_dir_ready
mkdir "%OUTPUT_DIR%"
set "RC=%ERRORLEVEL%"
if not "%RC%"=="0" goto :failed
:output_dir_ready

"%CFW_EXE%" context ^
  --dir "%PROJECT_ROOT%" ^
  --output "%OUTPUT_PATH%" ^
  --filetypes-file "%FILETYPES_FILE%" ^
  --presets-file "%PRESETS_FILE%" ^
  --select extensions ^
  --file-type "Rust" ^
  --ext toml ^
  --ext md ^
  --include-file "LICENSE" ^
  --include "docs/**/*.md" ^
  --exclude "target/**" ^
  --exclude "node_modules/**" ^
  %RECURSIVE_ARG% ^
  %SMART_ARG% ^
  %GITIGNORE_ARG% ^
  --search "%SEARCH_TEXT%" ^
  --search-mode content ^
  --search-action add ^
  --search-scope project ^
  %SEARCH_SUBTREE_ARG% ^
  --search-ext rs ^
  %CASE_ARG% ^
  %WHOLE_WORD_ARG% ^
  --search-coverage full ^
  --detail full ^
  --detail-rule "src/**/*.rs=compact" ^
  --summary standard ^
  %LINE_NUMBERS_ARG% ^
  --duplicates detect ^
  --format ai-text ^
  --overview-file "%~dp0project overview.txt" ^
  --template builtin-explanation ^
  --preset "Synthetic review note" ^
  --task-file "%~dp0task-instructions.txt" ^
  --constraints-file "%~dp0constraints.txt" ^
  --response-requirements-file "%~dp0response-requirements.txt" ^
  --acceptance-file "%~dp0acceptance.txt" ^
  --project-instructions-file "%~dp0project-instructions.txt" ^
  --additional-file "%~dp0additional-instructions.txt" ^
  --additional "Mention any important limits." ^
  %DRY_RUN_ARG% ^
  --report text ^
  %QUIET_ARG% ^
  %VERBOSE_ARG% ^
  %PARTIAL_ARG% ^
  --overwrite verified ^
  %COPY_ARG% ^
  %OPEN_ARG% ^
  %REVEAL_ARG%
set "RC=%ERRORLEVEL%"
if "%RC%"=="0" goto :success
:failed
>&2 echo Code File Wrapper exited with code %RC%.
exit /b %RC%
:invalid_toggles
>&2 echo Invalid toggles: dry-run cannot use copy/open/reveal; quiet and verbose conflict.
exit /b 2
:success
echo Completed with exit code 0: "%OUTPUT_PATH%"
exit /b 0

rem Repeatable/list alternatives (edit the invocation, do not use call/eval):
rem --ext css --ext ts                 repeated extension values
rem --include-file "src/name with spaces.rs" exact root-relative key
rem --include "web/**/*.ts"            root-relative forward-slash glob
rem --search "TODO" --search "greeting" multiple queries
rem --detail-rule "src/**/*.rs=outline" last matching rule wins
rem --duplicates omit --duplicate-prefer "src/lib.rs" selected representative only
rem --overview-file "C:\notes\overview.txt" repeated user-authored overview input
rem --additional-file "C:\notes\extra.txt" repeated instruction input
rem --task "Short task" --task-file "task-instructions.txt" file then inline
rem --constraints "Constraint" --constraints-file "constraints.txt"
rem --response-requirements "Format" --response-requirements-file "response-requirements.txt"
rem --acceptance "Criterion" --acceptance-file "acceptance.txt"
rem --format tagged                 clear overview-file first; tagged rejects overview
rem --search-coverage excerpts --excerpt-radius 4
rem --dry-run                       plans only; must leave copy/open/reveal off
rem --allow-partial                 accepted partial result still returns code 3
rem --overwrite never               reject existing destination
rem --overwrite external            only ordinary destination outside project
