# Code File Wrapper — AI Context Builder Goal

**Execution environment:** OpenCode, using the project's configured ChatGPT/OpenAI models and specialist agents. The `CODEX_` filename is a retained naming convention; these are OpenCode execution instructions.

**Companion:** `CODEX_KICKSTART_AI_CONTEXT_BUILDER.md`.

**Recommended repository location:** `docs/plans/ai-context-builder/`, with both documents together. The orchestrator maintains one concise `PROGRESS.md` there during execution, reusing an equivalent existing ledger when present.

**Authority:** Read the current repository's `AGENTS.md`, applicable local instructions, this entire Goal, the Kickstart, `opencode.jsonc`, the actual `.opencode/agents/` and `.opencode/commands/` definitions, and `docs/OPENCODE_WORKFLOW.md`. The current checkout is authoritative for source locations. This Goal is the adopted feature contract. It authorizes the bounded implementation, focused verification, checkpoint commits and ordinary best-effort pushes described below. It does not authorize a framework migration, permission bypass or final integration merge.

## A0. Mandatory chained Git branch bootstrap — before all application work

### M0-A: Required first execution checkpoint

After reading the governing instructions, the **first execution step is the Git bootstrap below**. Do not edit application code, run implementation builds/tests, or begin M1 before it succeeds. Read-only instruction and Git inspection are permitted beforehand. This Goal and its Kickstart describe **one shared task branch**.

1. **Inspect the single existing checkout.** Record `git status -sb`, current branch, `HEAD`, remotes, upstream/default integration branch, staged and unstaged changes, untracked files, and any preceding Goal's completion record. Inspect relevant diffs before making a branch transition. Treat existing user changes as owned by the user.
2. **Resolve the required parent.** For a continuing sequence, the parent is the **exact `final_tip_sha` of the immediately preceding completed Goal/category branch**. Record `parent_branch` and `parent_tip_sha`; verify the commit exists and matches the completion record. Current checkout position does not override this requirement. If only a remote predecessor is available, fetch safely and verify the recorded exact commit. A local unpushed predecessor is valid; a stale remote substitute is not. If the required commit is absent on this machine, or records conflict, report that precise prerequisite blocker.
3. **Start a new chain only when there is no predecessor.** Only the first Goal in a genuinely new chain may default to the up-to-date primary integration branch, usually `main` or `master`. Inspect/fetch without destructive synchronization. A safe current-HEAD base is allowed for this first Goal only when its use and reason are explicitly recorded and no user changes are lost or inadvertently committed. Never silently treat an uncertain predecessor as a new chain.
4. **Choose one unique category branch.** Use an available lowercase name such as `feat/ai-context-builder`, adding a meaningful unique suffix if occupied. An existing unrelated active feature branch does not waive creation of the required child branch. Ordinary milestones, checkpoints and agents do not receive branches.
5. **Protect dirty work.** Do not reset, clean, stash, hard-pull, rebase, merge, force-checkout, discard, or stage unrelated changes to manufacture a clean transition. A safe transition may carry demonstrably nonconflicting user changes without committing them. If switching to the required parent cannot preserve those changes, stop with the exact conflict; do not choose a different parent. Check staged content especially carefully before the baseline commit.
6. **Create and switch at the exact parent SHA.** Execute the equivalent of `git switch -c <unique-task-branch> <parent_tip_sha>`. Verify the active branch and that its initial HEAD equals the required parent. All later application work happens here.
7. **Create this branch's own baseline commit.** Prefer a small, task-owned ledger under `docs/plans/ai-context-builder/`; an intentional empty commit is also acceptable: `git commit --allow-empty -m "chore: [M0-A] establish AI context builder baseline"`. The plain command is permitted only when the index contains no unrelated staged changes: `--allow-empty` does not exclude staged content. If user changes are already staged, use a verified scoped/empty-commit procedure that preserves their index and working tree, or report a prerequisite blocker if that cannot be done safely. Do not unstage or discard their work to simplify the baseline. Stage only the intended ledger content, if any. Record the resulting `baseline_sha` separately from `parent_tip_sha`. Verify `git rev-parse <baseline_sha>^` equals `parent_tip_sha` and that the baseline has exactly one parent. The predecessor's last commit is not this Goal's baseline.
8. **Attempt one normal upstream push.** Use the verified intended remote, for example `git push -u origin HEAD`. Honor actual OpenCode approvals. If denied, unavailable, unauthenticated, or unsupported, record the exact outcome and retain the local commit. Do not retry in a loop, change permissions, or block safe local implementation because of a push failure. If no remote or permitted push exists, record that fact as the initial push disposition.
9. **Record and continue.** Store branch identity, parent identity, baseline, push disposition, preserved user changes and next action in the ledger. A commit cannot contain its own SHA; record the baseline SHA after creating it and include that record in the next legitimate checkpoint. All remaining checkpoints use this branch.

**NO GIT WORKTREES:** Never run `git worktree add`, `git worktree move` or `git worktree prune`. Do not create auxiliary checkouts, helper clones, agent-specific working directories, independent implementation branches or parallel source-writing workspaces. All branch transitions and source edits occur sequentially in the current repository checkout. Independent read-only reasoning may overlap.

**M0-A acceptance:** The unique child branch is active; the required predecessor or first-chain base is verified; the new baseline is its direct child; initial push disposition is recorded; no user work was lost or accidentally staged; no worktree or alternate checkout was created. If branch creation or baseline creation is blocked by permissions, this prerequisite is incomplete and application implementation must not begin. Push failure alone is nonblocking.

**Resume rule:** A resumed session for this same already-bootstrapped Goal verifies and continues its recorded branch/baseline. It does not create another baseline or child branch. A genuinely new Goal/category always performs its own bootstrap.

**Final-tip handoff:** Finish the approved work on this branch and record its exact final HEAD as `final_tip_sha` in the final report and available execution queue. The next Goal must create its child directly from that SHA. Do not merge, rebase, squash or cherry-pick intermediate branches to advance the sequence. The last branch in the approved sequence contains the cumulative work for one final integration PR/merge at the separately authorized boundary. This Goal does not perform that integration.

## A. Goal and desired outcome

Turn Code File Wrapper into a local, persistent desktop tool for finding, inspecting, selecting and packaging the precise source context needed by an external AI that cannot access the user's repository.

The primary workflow is: load one project; receive sensible language recommendations and exclusions; inspect a virtualized file tree; search the whole eligible project; accumulate full files or deliberate excerpts; adjust detail and task instructions; preview/export/copy the package; remain in the same window for the next iteration.

**Search-based selection, the interactive tree and the persistent generation window are the central product outcome.** Deliver their integrated working path before spending time on secondary polish. Keep egui and the existing CLI. The application itself remains offline and provider-independent; OpenCode's use of ChatGPT models is an implementation workflow choice, not an application feature.

## B. Current codebase findings

These are source-specific starting facts to revalidate after M0-A. Adapt moved symbols without weakening the approved behavior or restarting the entire plan.

| Current path and symbols | Current behavior and consequence |
| --- | --- |
| `Cargo.toml` | Rust 2021, package `code-file-wrapper` 1.1.0; eframe/egui 0.30, Clap, Serde/serde_json, rfd, winit, platform clipboard dependencies and `tempfile` tests. Retain this stack. |
| `src/main.rs`: `main`, `run_gui_flow`, `mode_selection_gui` | Startup dispatches to CLI or a one-shot GUI. `run_gui_flow` waits for the GUI to close, then generates and exits. A normal window close can still lead to generation after valid selections. Replace this lifecycle seam with explicit in-window generation; never export on close. |
| `src/gui.rs`: `ModeSelector<'a>`, its `eframe::App::update`, `validate_output_path_input` | The GUI borrows caller-owned result/configuration fields. The directory field displays a temporary read-only string; the initial window is 600 × 450. File type selection is group-based, and preset selection behaves as single selection. Existing group/preset management dialogs are reusable. |
| `src/generation.rs`: `TagGenerationRequest`, `GenerationSummary`, `generate_tag_output`, `combine_additional_commands` | Shared synchronous generation already exists. Requests carry extension-based selection, recursive/ignore settings, destination, presets and manual instructions. Presets precede additional text. Clipboard failure currently returns an error after the file was written; `open_after` is handled by callers. Preserve the shared engine while separating artifact success from secondary action status. |
| `src/file_ops.rs`: `write_folder_tags`, `write_folder_tags_recursive`, `is_human_readable`, `write_tagged_file`, `append_additional_commands` | The destination is created/truncated before traversal. Matching is case-sensitive by extension, with no extensionless inclusion. Recursive traversal skips dot-prefixed directories and ignored basenames, follows `path.is_dir()`, and is unsorted. Files are read as UTF-8. Output uses relative native-path tags, a fixed footer and optional `[Additional Commands]`. Fix source/output collision and publication safety before layering new exports onto this path. |
| `src/cli.rs`: `Cli`, `Command`, `RunArgs`, `BuiltRunRequest`, `build_run_request`, `resolve_extensions`, `resolve_presets`, `resolve_additional_commands` | Existing commands cover GUI, run, profiles and file-type listing. Recursion is opt-in; a file type or explicit extensions are required. Extension normalization trims whitespace/leading dots without changing case. Named groups/presets match case-insensitively. Additional-file content precedes inline additional instructions. Preserve these contracts. |
| `src/filetypes.rs`: `FileTypeGroup`, `get_filetypes`, `save_filetypes`, `find_filetype_group` | Custom `{name, extensions}` groups use working-directory `filetypes.json`. Auto detection must not overwrite them. GUI group deletion currently risks shifting the selected index; use stable selection identity when integrating the manager. |
| `src/presets.rs`: `PresetCommand`, `get_presets`, `save_presets` | Legacy `{name, text}` entries live in working-directory `presets.json`. Preserve literal user text and CLI lookup behavior. Current save failures are not surfaced reliably; correct that along touched management paths. |
| `src/profiles.rs`: `RunProfile`, `load_profiles_from_path`, `save_profiles_to_path`, `profile_from_run_args`, `profile_to_run_request` | Existing JSON profiles mirror CLI arguments and feed the shared CLI builder. Preserve schema compatibility and semantics; a new GUI profile manager is unnecessary. |
| `src/utils.rs`: `copy_to_clipboard`, `get_cursor_position`; `src/main.rs`: `open_output_file` | Clipboard helpers currently accept a file path and read its contents. Copy Path needs a distinct text-copy boundary. Existing open behavior uses platform commands with separate arguments; keep safe argument handling. |
| Existing tests in `cli.rs`, `file_ops.rs`, `generation.rs`, `gui.rs`, `filetypes.rs`, `profiles.rs` | Focused unit tests use temporary directories and cover parsing, request validation, selection, output destination, instruction order and persistence. Extend meaningful boundaries. The empty-instructions test counts a footer mention of `[Additional Commands]`; distinguish that from an actual additional section. |
| `.gitignore` | `Cargo.lock` is ignored. Do not require `--locked` without checking whether the current checkout actually has a usable lockfile. Do not turn this Goal into a lockfile-policy migration. |

### OpenCode configuration to use

`opencode.jsonc` declares `default_agent: orchestrator` and base model `openai/gpt-6.2-sol`. The actual agent files define the following routing:

| Agent | Configured model | Responsibility |
| --- | --- | --- |
| `orchestrator` | `openai/gpt-6.2-sol#low` | Scope, routing, integration, verification coordination, Git and progress records |
| `planner` | `openai/gpt-6.2-sol#low` | Read-only architecture and bounded implementation handoffs |
| `explorer` | `openai/gpt-6-luna#high` | Focused read-only discovery |
| `bulk_implementer` | `openai/gpt-6-luna#high` | Established-pattern, mechanical and low-risk work |
| `implementer` | `openai/gpt-6-luna#max` | Bounded nontrivial implementation |
| `complex_implementer` | `openai/gpt-6.2-sol#low` | Shared contracts and cross-component or high-risk changes |
| `escalation_implementer` | `openai/gpt-6.2-sol#medium` | Difficult blockers supported by failed-attempt evidence |
| `reviewer` | `openai/gpt-6.2-sol#low` | Independent read-only review of diffs and actual verification evidence |

These are **configured values**, not proof of account availability. After M0-A, inspect the installed runtime's available models/variants and actual session model, using the locally configured workflow and available UI such as `/models`. Verify that the selected primary agent is `orchestrator`. Use only available, approved OpenAI/ChatGPT models for this task. Do not invent model identifiers, assume a subscription entitlement, or silently fall back to another provider.

`README-OPENCODE.md` contains older setup/model guidance that conflicts with the current agent files. The actual definitions, `AGENTS.md` and `docs/OPENCODE_WORKFLOW.md` govern routing. Do not import `.codex/` thread counts, quotas, service tiers, sandbox assumptions or reviewer test permissions into OpenCode.

The orchestrator may edit planning records under `docs/plans/`; it delegates substantive application edits. It must not use shell writes to bypass its edit restriction. Read-only agents, including the reviewer, do not build or test. Workers do not stage, commit, push or alter branches. One source-writing child, one Cargo process and one native GUI controller are active at a time. A spawn acknowledgement is not a completion report.

## C. Approved functional requirements

The numbered requirements below are the complete product scope. Proposed internal names in later sections are design suggestions, not claims that those modules already exist.

### C1. Interactive file selection tree

Show folders and files for the active root with file checkboxes and folder states of none/some/all eligible descendants selected. A folder operation applies to its eligible descendants, including collapsed and offscreen entries. A separate tree filename/path filter changes visibility only. Expansion, filtering, sorting and virtualization must never change selection.

Auto-detected languages and existing file-type groups establish the initial recommendation. Users can include individual readable supporting files or extensionless files regardless of the chosen language group. Maintain explicit user overrides separately from default recommendations. Changing language/group settings must not silently erase manual choices; offer a deliberate **Reset to recommended selection** action.

Show selected counts, known size, file type, full/excerpt/path-only state, exclusion reasons and effective detail mode. Clicking a row focuses a read-only preview; the checkbox toggles inclusion. Folder counts refer to the model, not the rendered rows. During incomplete discovery, label counts as incomplete and define folder selections as rules that also apply to subsequently discovered eligible children.

### C2. Automatic language and project detection

Use local filenames, extensions and bounded reads of eligible manifests to identify languages and recommend source plus useful supporting files. Recognize Rust/Cargo, JavaScript/TypeScript/package.json, Python/pyproject or common Python manifests, .NET project/solution files, Go/go.mod, Java/Maven/Gradle, C/C++/CMake, HTML/CSS/JavaScript, Ruby/Gemfile and Docker/Compose files. Mixed projects can show multiple languages. A manifest's mere presence is evidence of a project type, not proof of runtime architecture.

Show **Auto — Rust**, **Mixed — Rust + TypeScript**, or an explicit unknown state with observed extensions. Explain key detection evidence. Keep manual language/group override and existing custom groups. Never execute manifests, build scripts or package managers for detection. Never conflate language detection with availability of syntax-aware compression.

### C3. Intelligent default exclusions

Enable smart exclusions and project `.gitignore` rules in the GUI. Prune irrelevant dependency/build/cache directories before reading their contents. Defaults include applicable `target`, `node_modules`, virtual environments, Python caches, generated `bin`/`obj`/`dist`/`build`, temporary/cache artifacts, binaries, Git internals and known wrapper exports. Use project evidence and clear reasons so a legitimately named source directory can be deliberately included.

Support nested `.gitignore` rules with standard pattern/negation semantics and a user-editable ignore-pattern list. Do not invent a home-grown partial glob interpretation. Preserve the existing CLI's basename `--ignore` semantics through its legacy adapter. A new `.contextignore` format is optional and unnecessary for completion; the visible user-pattern list is required.

Use explicit precedence: non-overridable safety eligibility first; sensitive-path acknowledgement when applicable; explicit include/exclude choice; user patterns; project ignore rules; smart recommendations. Explicit inclusion can override ordinary ignores after the user sees the reason. Reincluding a pruned directory starts bounded discovery there; do not pretend its undiscovered children already exist in the catalog. Respect standard ignore negation limitations for pruned parents and explain them in the UI.

Default-protect likely credential files such as `.env`, private-key names and private-key formats. Useful example/template environment files can be treated separately. Deliberately including a protected file requires a clear acknowledgement; bulk folder selection must not acknowledge it implicitly. This is a filename/pattern safeguard, not a guarantee of secret detection. Useful hidden directories such as `.github` are not universally excluded in the new GUI.

For this release, exclude directory symlinks/junctions and file symlinks from traversal/read eligibility; show the reason, and do not offer an ordinary ignore override that follows them. Resolve an explicitly chosen root once, then enforce containment beneath it. This prevents an innocent-looking alias from bypassing a protected target such as `.env`, Git internals or a generated output. Do not escape root containment, traverse cycles or read Git internals. Ordinary hard links still require source/output identity checks. Apply these checks independently of ignore overrides. Show excluded roots with reasons without enumerating enormous pruned trees. Report discovered exclusions and pruned directories separately; unknown descendant counts remain unknown.

### C4. Automatic project structure summary

Provide Disabled, Compact, Standard and Detailed summary modes; Standard is the GUI default. Compact gives project identity, detected languages and included paths. Standard adds a directory tree and selection/detail status. Detailed adds available file information and declared manifest dependencies with their evidence paths. Disabled leaves legacy source-only output available when other new formatting is disabled.

Bound dependency extraction to tested, non-executed `Cargo.toml` and `package.json` declarations in this Goal. Show unresolved workspace/path declarations as declarations, not a resolved dependency graph. Other detected project types may show manifest identity and an explicit dependency-detail-unavailable status; detection does not require implementing every ecosystem's manifest language.

Distinguish supplied full source, excerpts, outlines, public interface, path-only entries, duplicate aliases, unselected files, excluded paths and read failures. A path listed in the summary must not imply its contents were supplied. Collapse pruned directories and label unenumerated contents. Derive facts locally; never invent module purposes, call graphs, architecture or dependency relationships. Prefer root-relative paths; do not expose absolute workstation paths in package metadata by default.

### C5. Intelligent code compression and detail modes

Offer Full source, Compact source, Code outline, Public interface and Path only. Full is the default. Effective mode precedence is file override, nearest directory override, then global setting. Provide **Inherit** and clear override indicators. Changing modes changes exported context only; never modify source.

| Mode | Required first-release behavior |
| --- | --- |
| Full source | Preserve the original supported text without semantic edits. Existing wrapping behavior remains available. |
| Compact source | Perform only demonstrably safe formatting reductions for supported syntax; preserve strings, raw strings, comments/docs, significant indentation and macro contents. Do not promise large savings. |
| Code outline | Preserve imports, declarations, types, signatures and relevant documentation; replace omitted implementations with explicit markers and source coordinates. |
| Public interface | Show syntactically declared public API items and relevant documentation, explaining the visibility interpretation. Do not claim compiler-resolved reachability or macro expansion. |
| Path only | Emit path/basic metadata and an explicit statement that contents were not included. |

**Bounded syntax support:** Rust must have tested Compact, Outline and Public interface support in this Goal. All eligible text supports Full and Path only. Other detected languages visibly fall back to Full for unsupported transformations. HTML/CSS/Python whitespace must not be generically stripped. Further syntax adapters are optional only if necessary for a required case, not a condition for closing this Goal. The UI must show the actual capability matrix and per-file fallback reason.

For Rust, use syntax-aware local analysis. Preserve unsupported macro bodies intact or fall back for the affected file; do not guess their contents. Parsing failure produces a visible original-source fallback, not an empty outline. Fallback always preserves selected coverage: a whole-file selection falls back to the whole file, while an excerpt falls back to its original selected lines. For Compact on excerpts, analyze the complete original source where needed and retain the selected lines unchanged when safe compaction cannot be established; do not require isolated snippets to parse as complete programs. Restricted visibility and nested modules must be labeled accurately; public-interface mode is a syntactic view, not a compiler ABI or complete export graph.

Show before/after source bytes and lines per file and in aggregate, with package overhead distinguished from reduced source size. Do not claim exact model tokens. Label every omitted body and gap. Keep original source mappings through transformations. For this release, excerpt coverage supports Full/Compact/Path-only representations; selecting Outline/Public interface for an excerpt prompts an explicit switch to whole-file coverage or retains the previous compatible setting. Never silently expand or narrow coverage.

### C6. Improved AI task templates

Preserve existing named presets and their arbitrary literal text. Add create/edit/delete/duplicate/search/preview and ordered multi-template composition. Let users combine a primary task, coding constraints, response format, project instructions and free-form additional instructions. Built-ins cover feature implementation, bug diagnosis, code review, refactoring, performance analysis, test generation, explanation, documentation, feature discovery, security review, architecture analysis and compilation errors.

Support explicitly documented placeholders such as `{{PROJECT_NAME}}`, `{{PRIMARY_LANGUAGE}}`, `{{TASK_DESCRIPTION}}`, `{{SELECTED_FILE_COUNT}}`, `{{OUTPUT_REQUIREMENTS}}` and `{{ACCEPTANCE_CRITERIA}}`. Expansion is plain substitution, with a documented literal escape and visible unresolved-variable validation; never evaluate code or shell expressions. Legacy preset text is literal unless the user explicitly opts it into template expansion. `SELECTED_FILE_COUNT` means selected file entries before optional duplicate omission; label other export counts separately.

Show the final combined instruction block and allow editing before generation. Define a clear custom-text state: direct edits remain authoritative until the user explicitly rebuilds from templates. Later template/variable changes must not silently discard custom edits. Repeated generation builds one composition per request and does not accumulate duplicate preset text.

Keep source content, summary metadata and actual instructions distinguishable in the package. Templates do not change selection automatically. Any optional selection suggestion must be an explicit action. Imported repository instructions are data unless deliberately chosen by the user; opening a repository never makes its text executable application instructions.

Maintain working-directory legacy `presets.json` compatibility. Loading, migration and automatic template enrichment must preserve existing CLI preset names/text/order. Deliberate user edits, renames and deletions of a legacy preset still update its legacy store and therefore its existing CLI behavior. Store richer new templates in a separate versioned application-owned store; they do not become CLI presets automatically. Clearly distinguish legacy presets from new rich templates in management. Surface save failures and preserve invalid original configuration files; do not replace failed loads with an empty successful save. Use stable template/group identities within the UI so rename/delete operations preserve the intended selection.

### C7. Search-based context selection — primary feature

Place repository search prominently in the main window, visibly separate from **Filter tree**. Default to literal content search over the entire eligible project, independent of current selection or language-group recommendations. Searching must not select anything until the user invokes a selection action.

**Modes and controls:** content, exact phrase, filename, relative path, regular expression, function/type/symbol and multiple terms; case sensitivity, whole word and explicit extension/language filters. Use explicit mode controls. In multiple-term mode, provide All terms/Any term; a normal literal query containing spaces remains one literal phrase. Do not silently interpret `*.rs` as an extension restriction outside the dedicated filter. Validate regexes inline; a bad expression is an error, not zero matches. Define empty queries as no active search with selection unchanged.

**Scopes:** entire eligible project, selected files, unselected files, chosen subtree, and specific file types. Label the active scope. Searching excluded content requires a deliberate scoped override, with the same safety/protected-file rules as the tree. It must not silently broaden export selection or scan every excluded dependency directory.

**Results:** group by file; show relative path, type, size, match count, original line numbers, highlighted snippets, selection state and current coverage/detail. Expand occurrences on demand. Clicking one opens the read-only preview at the original line. Show progress and whether results are complete, capped or interrupted. Filename/path matches need no invented source line number. Sort by filename, relative path, match count, file size or deterministic relevance, with a stable path tie-breaker. Explain ranking simply, using exact symbol/name/declaration matches and matched-term coverage, not AI scores.

**Selection actions:** add chosen/matching files, replace selection with the chosen result set, remove matches, toggle a file and add all filtered matching files. Use labels that name the result scope/count. “All filtered results” includes offscreen result rows, not only rendered rows. Default full-result bulk operations wait for the relevant search to finish. If an explicit “Add currently found N” action is exposed during search, it must state its partial scope. Never label a capped result set as complete or silently replace selection from partial results. Clearing/changing the query leaves accumulated selection intact.

**Coverage:** whole matching files are the default. Optional excerpt selection includes matches plus a configurable number of surrounding lines, default 20 on each side. Clip at file boundaries and merge overlapping/adjacent ranges, including ranges accumulated from multiple searches. Whole-file inclusion subsumes excerpts. Every excerpt carries its original path/range and omission markers. Stored excerpt selections are independent of transient search results. Removing a search query does not remove its previously selected files/ranges.

Store the source revision/fingerprint associated with selected excerpts. If a file changes, mark its excerpts stale and require rebuilding their ranges or explicitly switching to the whole current file before export. Do not apply old line positions to new contents. Provide a direct recovery action in the UI instead of requiring a restart.

**Symbols:** provide syntax-based Rust declaration classification, with textual identifier occurrences for possible usages. Do not call a same-spelling occurrence a resolved reference or caller unless the local analysis actually establishes it. Other languages and parse failures fall back to clearly labeled text matches. This feature needs no language server, compiler dependency graph, embeddings or cloud model.

**Responsiveness:** debounce edits modestly, cancel superseded searches and discard late events using root/catalog/query revisions. Search original source, not transformed output. Bound content caches and snippet storage; reuse validated content where useful and invalidate changed files. Do not read/cache the entire repository on the GUI thread or spawn a thread per file. Files skipped for encoding, size, permissions or cancellation are visible in search completeness/status. Large text files must be stream-searched or explicitly offered for bounded individual search; never misreport “no matches” when not searched.

### C8. Drag-and-drop input

A dropped folder loads it through the common project-loading action and starts discovery without generating output. Dropped files within the active root become explicit selected files. With no active root, use a sensible nearest common project directory for compatible files and select only the dropped files, not all siblings. Do not silently choose a drive root or mix unrelated projects. For foreign files/multiple roots, present a clear project-switch choice or rejection; retain the current project if cancelled. This is one-root behavior, not a multi-repository workspace.

### C9. Paste directory path

Make the source path field editable. Keep its draft text separate from the validated active root. Load on Enter or an explicit Load action, not each keystroke. Trim surrounding whitespace and matching quotes; accept native absolute/network paths and relative paths resolved against the unchanged process working directory. Treat input as a path, never shell syntax. Show invalid/unavailable path errors inline and preserve the previous valid project. Keep the native directory picker.

### C10. Recent directories

Persist up to 20 successfully loaded roots, most-recent-first with sensible platform-aware deduplication. Support reopen, remove and clear. Show missing/unavailable roots without silently replacing the current project or requiring costly startup validation of every network path. Store only paths/basic usage metadata, not source contents. Browsing/cancelled or invalid paths do not enter history. Opening a root must not change process CWD or relocate legacy configuration.

### C11. Duplicate detection

Enable exact-content duplicate analysis by default for the selected files; label this scope. Optional broader eligible-file analysis may be explicit. Omission is off by default. Same names, similar text or equal compressed output are not proof of identical originals. Hash candidates and verify original byte equality before omission. Invalidate results when inputs change.

Show duplicate groups and let the user choose the retained selected representative. Never omit a selected file in favor of an unselected representative. If omission is enabled, preserve every alias path and its representative in output metadata even with the global project summary disabled. Deduplicate only when delivered coverage/detail is equivalent. Identical originals with different excerpts or transformations remain separate unless equivalence is proven. Report source-file count, emitted bodies and aliases separately.

### C12. Line number annotations

Make annotations optional, default off. Numbers are original one-based physical source lines, restarting for each file, not line numbers in the generated package. Preserve mapping across CRLF/LF, excerpts and syntax reductions. Distinguish prefixes from source text. Generated omission markers are not original lines and must not receive fabricated source numbers. Path/range labels remain available for excerpts even with per-line annotations off.

### C13. Persistent generation window

Generation is an explicit action inside the application. Success, failure and cancellation leave the main window and current settings available. Preserve the active project, selections, query, template composition, overrides and destination for repeat exports during the session. Refresh retains valid explicit choices, removes/decorates missing files, discovers new ones under the current default rules, and invalidates changed content.

Keep the last successful artifact distinct from the current draft request. Editing destination or selection marks the draft as changed and does not redirect result actions. Closing without generating never writes an export. Closing during work cancels safely, cleans temporary output and shuts down workers without publishing a partial file. Full cross-restart session restoration is not required; recent roots and practical window/panel preferences are.

### C14. Generation progress and cancellation

Show actual stages such as discovering, analyzing, searching, preparing, writing, finalizing, copying and complete. Use indeterminate progress when totals are unknown, then measured counters when known. Never fabricate percentages, complete counts or artificial waits. Generation requires complete applicable discovery and valid selection; disable or explicitly wait for it rather than exporting an accidental partial catalog.

Cancel scan/search/export cooperatively. Build exports in temporary sibling files and publish only complete successful results; preserve the previous successful destination after cancellation or failure. Once publication has committed, report that success accurately even if a late cancellation cancels copying. Separate saved-file success, clipboard status and open-action status. Surface recoverable read/encoding skips and errors with their actual paths/reasons.

### C15. Open containing folder

Offer an output-folder action using the last successful resolved output path. On Windows, select the file in Explorer when available; otherwise open the parent directory. Preserve Linux support through an appropriate available file manager/open mechanism. Pass paths as arguments, with no shell interpolation. Handle deleted files/unavailable managers gracefully. Keep **Open file** a distinct action.

### C16. Copy output path

Copy the last successful output's absolute native path as plain text, without surrounding quotes. Do not copy file contents, the draft destination or a relative path. Keep Copy contents separate. Clipboard failure is visible and does not invalidate the saved artifact. Neither action regenerates output.

### C17. Virtualized file tree

Render only visible rows plus bounded overscan. Cache tree topology/visible-row projections and update them when expansion, filtering or catalog revisions change; do not rebuild a full flattened tree each frame. Store selection, keyboard focus, expansion and effective policy independently of widget lifetimes. Bulk operations affect the model, can be batched for large trees, and keep truthful pending counts. Apply bounded rendering to large search results and previews as well.

### C18. Background directory scanning

Run discovery and expensive reads/hashing/parsing off the GUI thread. Deliver bounded incremental batches and limit per-frame event processing. A root change, refresh or cancellation invalidates old jobs; their events cannot repopulate the new root or override newer state. Preserve existing selected identities across refresh. Use bounded concurrency and cancellation, not one thread per file. Progress, tree expansion, typing and window movement remain available while work runs.

### C19. Main GUI redesign

Keep one resizable native egui window with these responsibilities:

| Region | Required controls/content |
| --- | --- |
| Project toolbar | Editable source path, Load/Browse, recent roots, refresh, detected project and scan state |
| Repository search | Prominent query, mode and scope; expandable advanced options |
| Project tree | Virtualized selection tree, independent tree filter, selection totals and reasons |
| Context settings | Language/group, exclusions, summary, detail modes, duplicate and line options |
| Results/preview | Search results, read-only source, duplicate groups and assembled output preview, using tabs where needed |
| AI instructions | Ordered templates, task variables, additional text and final editable composition |
| Output/status | Destination, Preview, Generate, Generate & Copy, real progress/cancel and persistent result actions |

Use resizable/collapsible panels and a compact tabbed arrangement for smaller windows. Keep Generate/status reachable. Remember useful window/panel dimensions without restoring a window offscreen. Reuse secondary group/template management dialogs. No docking framework or renderer migration is required.

Source preview supports scrolling, original-line jumps, selected-text copying, inclusion/detail controls and practical syntax highlighting. It is read-only. File/directory context menus include Include, Exclude, Include only this, Preview, Open in default editor, Open containing folder, Copy relative/absolute path, Set detail, and Search within directory where applicable. All launch actions use safe argument passing.

Use context-sensitive keyboard actions: Ctrl+O browse, Ctrl+L path, Ctrl+F repository search, Ctrl+Shift+F advanced search, F5 refresh, Space/arrows for focused tree navigation, Ctrl+A for all eligible files only when the tree owns focus, Ctrl+Enter generate, Ctrl+Shift+Enter generate/copy, and Escape for the active dialog/search state. Preserve text-editing shortcuts and avoid triggering global commands from modal controls.

Assembled output preview uses the same frozen plan and renderer as actual generation. Clearly label stale or partial previews; a capped preview is not a shortened export. Provide bounded paging/progressive loading for large output. Post-generation display includes destination, file/body/alias/skipped counts, size, elapsed duration and clipboard status, with Open file, Open containing folder, Copy contents and Copy path.

### Defaults and compatibility boundary

| Setting | New GUI default | Existing CLI and saved profiles |
| --- | --- | --- |
| Language/selection | Auto; detected source plus relevant support | Keep required file type or explicit extensions and their current interpretation |
| Recursion | On | Keep opt-in `--recursive` and saved values |
| Smart exclusions / project ignores | On | Keep existing behavior unless a future explicit option opts in |
| Project summary | Standard | Off for existing invocations |
| Detail / annotations | Full / off | Preserve current source output |
| Duplicates | Detect selected files; omit off | No new omission |
| Search | Literal; entire eligible project; add whole files | No new search CLI surface required |
| Window / history | Persistent; 20 recent roots | Existing command dispatch and exit behavior |
| Background work / virtualization | Automatic | Synchronous CLI may call the same underlying services |

## D. Scope, non-goals and invariants

Implement C1–C19, their shared state/rendering infrastructure, focused safety fixes necessary for these flows, and user documentation. Preserve Windows and Linux support already represented in the project.

Exclude GPUI or other framework migration; mandatory AI APIs, LLMs or internet services in the app; telemetry; semantic embeddings; automatic source modification or patch application; Git diff/history product features; conversation management; full IDE functionality; advanced token budgeting; multi-root workspaces; unrelated configuration migrations; broad dependency upgrades; and speculative parser support beyond the bounded contract.

**Compatibility invariants:**

- Existing CLI commands, validation, group/preset lookup, explicit extension handling, recursive flags, basename ignores, profile roundtrips and instruction ordering remain valid.
- With new formatting disabled, retain relative native-path tags, body wrapping, footer and optional additional-instructions behavior. Do not silently convert output into a different XML/Markdown protocol. Deterministic ordering, link exclusion and rejection of unsafe existing/source destinations are intentional safety improvements shared by both adapters; document those behavior changes and preserve content/format otherwise.
- Preserve working-directory legacy settings and custom data. Never change process CWD to the selected repository. Invalid configuration and failed writes are visible without destroying originals.
- No scan, search, preview, compression, deduplication or export operation edits source. Source/output identity collision, out-of-root traversal and unsafe output publication must be prevented.
- Binary/unsupported encoding/read failures are reported; no lossy decoding silently changes source. Broad encoding conversion is not required.
- Selection is explicit and stable. Empty explicit GUI selection is not interpreted as “select all.” Disable generation with a useful empty-selection message; legacy CLI behavior remains separately characterized.
- GUI and CLI share selection/planning/rendering foundations. Do not maintain competing format implementations.
- No source leaves the app through a network service. Clipboard/export actions are user-directed local operations.

## E. Technical implementation strategy

### E1. Separate policy, state, work and rendering

Extend the shared architecture around a project catalog, selection policy, export plan and result. Introduce narrowly owned modules only when needed; planner and worker may choose names such as `project`, `selection`, `search`, `context` or `jobs`, but these are proposed additions. Keep `main.rs` dispatch small, `gui.rs` concerned with interaction, `generation.rs` as shared orchestration, and `file_ops.rs` responsible for safe reads/writes.

Represent legacy extension traversal and explicit GUI selection as distinct request policies feeding shared services. An explicit set must not be re-expanded by extension filtering at export time. Track root-relative file identity, eligibility/reason, initial recommendation, user override, coverage, effective detail, metadata and content revision without storing full contents in every tree row.

Keep draft path/settings, validated active project, discovery state, selection, search state, preview state, current export and last successful result distinct. Read from an immutable export request/plan snapshot. User edits during export apply to the next request; disable conflicting actions or label the running snapshot clearly. Only a result matching its request/root identity updates the intended result state.

### E2. Bound background work and maintain freshness

Use an appropriate small worker/channel arrangement compatible with the current synchronous Rust application. Assign root/catalog/query/preview/export revisions and cancellation tokens. Bound queue sizes, work concurrency, text caches and GUI event drains. Read metadata first; lazily read/parse source for search, preview and export. Cache by validated file identity/revision, not path alone.

Generation rereads current source rather than exporting stale UI caches. A plan records the bytes/fingerprints used for its rendered content. Detect changes during preparation and either rebuild safely or abort with an actionable refresh message. Excerpt selections require revalidation against their originating contents. Describe this honestly as coherent per-file input reads, not an atomic filesystem snapshot across arbitrary external edits.

A selected file becoming unreadable may produce a clearly recorded skip and partial-success warning where legacy semantics permit it. Missing/stale excerpt coverage, invalid destination, cancellation or structural plan errors prevent publication. The GUI requires at least one usable selected entry and must not replace a prior export with an unintended empty package. The legacy CLI adapter retains its existing no-match/all-read-skipped footer-only output and summary/exit behavior when no independent safety error applies; test this distinction explicitly rather than silently imposing the new GUI empty-selection guard on old invocations.

### E3. Safe, deterministic export and source mappings

Discover/freeze selected inputs before opening the destination for writing. Classify an existing destination **before excluding it from discovery**. If it is inside the project, reject it unless it is a verified earlier wrapper artifact; being unselected, ignored, in a pruned folder, binary or named `.txt` is not evidence that it is safe to overwrite. Verify previous-artifact status using recorded identity/content evidence or a narrowly validated legacy wrapper representation, not filename alone. Outside the root, preserve intentional existing non-input output replacement behavior. In every location, reject source identity collisions, including canonical aliases and applicable filesystem identities such as hard links; do not replace through a destination symlink. Revalidate the expected destination identity before publication. Never overwrite source because the user changed an ignore rule or because the destination path was removed from the input catalog.

Exclude the chosen output, its temporary file and known prior generated outputs from discovery/search/export. Use deterministic root-relative ordering. Write the complete package—including summary and instructions—to a temporary sibling, flush/finalize and publish using a platform-appropriate replacement that preserves the previous successful file on failure. Do not delete the old destination first. Clean up cancelled temporary artifacts; a crash may leave an identifiable temporary file, never a falsely successful final result.

Separate artifact generation from copy/open operations. Let the GUI retain artifact success and a secondary-action warning. Preserve existing CLI exit/error conventions, including errors for requested failed clipboard operations, while making diagnostics truthful that the file was saved when applicable.

Carry source byte/line spans through excerpts and transforms. Render source fragments, synthetic omission labels and package metadata distinctly. Full source must subsume excerpts; merged ranges must not duplicate lines. Preview and file output consume the same plan/render stream. Do not implement source maps by renumbering the already compressed output.

### E4. Persistence and dependency discipline

Keep `FileTypeGroup`, legacy `PresetCommand` and `RunProfile` compatibility. Store new recents/layout and rich templates in a small versioned per-user application settings location, with paths clearly identified in documentation and testable without touching real preferences. Handle load/save errors and atomic replacement there as appropriate. Preserve invalid original files and display recovery choices rather than silently resetting them.

Use existing dependencies and standard facilities first. A narrowly justified ignore matcher, regex engine, syntax parser, stable hash or platform-path helper may be added when it directly satisfies acceptance. Record why it is needed and compatible with the current toolchain. Do not build an incomplete ignore parser or unsafe language compressor merely to avoid a small justified dependency. Do not upgrade the GUI framework or pull in a new runtime without evidence that the current stack cannot meet a requirement.

## F. Detailed milestones and checkpoint tasks

Milestones are one continuous category on the M0-A branch. Each checkpoint has one assigned source writer and explicit Cargo ownership. The planner may refine file boundaries based on current code; it may not omit requirements, move central search to an unspecified future phase or create new category branches. Review high-risk contracts after M1, the integrated discovery/search path after M4, and the cumulative change at M7. Other checkpoints receive orchestrator diff inspection and focused evidence.

### M0-B — Verify the OpenCode workflow and record the implementation handoff

- **Objective:** Establish a valid specialist workflow and concise source/verification baseline after M0-A.
- **Ownership:** Orchestrator owns `docs/plans/ai-context-builder/`; planner/explorer inspect the current files named in B. No application edits.
- **Tasks:** Verify actual agent/model selection, permissions and useful child completion. Revalidate relevant source seams, dependencies and existing tests. Record chosen ownership, proposed shared types, bounded Rust syntax support, legacy adapter and validation commands. Capture existing focused test results with the single Cargo slot; retain actual pre-existing failures.
- **Behavior:** Required delegation works; the implementation order and preserved CLI behavior are concrete.
- **Edges:** Missing model/variant, failed config loading, unavailable nextest or GUI controller, dirty user files and a missing required ancestor.
- **Regression constraints:** Do not rewrite OpenCode configuration, weaken permissions or substitute orchestrator application edits. Do not import stale setup guidance.
- **Verification:** One useful actual planner/explorer report; current source inspection; selected existing `cli`, `generation`, `file_ops` and profile tests as appropriate. No broad build matrix.
- **Acceptance:** Every role needed next can run or a precise prerequisite blocker is recorded; baseline assumptions and failures are explicit; all C requirements have owners.
- **Commit boundary:** `docs: [M0-B] record context builder execution handoff` for the concise task records, then best-effort normal push.

### M1-A — Establish shared catalog, selection and request contracts

- **Objective:** Provide one shared model for explicit GUI context and legacy CLI requests.
- **Ownership:** `complex_implementer`; `generation.rs`, `file_ops.rs`, `cli.rs`, `profiles.rs`, narrowly introduced model modules and module wiring in `main.rs`.
- **Tasks:** Define root-relative identities, eligibility/reasons, full/excerpt coverage, detail overrides, result/progress/cancellation types and a legacy-policy adapter. Characterize representative legacy output/instruction ordering. Make explicit-empty selection distinct from legacy traversal.
- **Behavior:** Existing CLI/profile requests retain their meaning; explicit requests select exactly their intended files, including extensionless support files.
- **Edges:** Unicode/non-UTF-8 names, duplicate paths, empty selection, case-sensitive extensions, root-relative containment and invalid roots.
- **Regression constraints:** Preserve CLI validation, profile fields and formatting; no GUI default leaks into the adapter.
- **Verification:** Focused request/selection tests plus existing CLI/profile/generation tests affected by the new contracts.
- **Acceptance:** One shared request/plan boundary works for both policies; tests demonstrate exact explicit selection and legacy semantics.
- **Commit boundary:** `refactor: [M1-A] establish shared context selection contracts` after focused checks.

### M1-B — Make publication safe and render through one plan

- **Objective:** Prevent source overwrite, self-inclusion and partial-result publication before persistent generation is introduced.
- **Ownership:** `complex_implementer`; `file_ops.rs`, `generation.rs`, result adapters in `main.rs`/`cli.rs` and focused filesystem tests.
- **Tasks:** Freeze inputs; classify existing destinations before exclusion and add identity checks; establish deterministic rendering and temporary-sibling publication; preserve prior output on failure/cancel; separate artifact and clipboard/open results; expose a reusable render stream for later preview and metadata. Preserve the explicitly separate GUI vs legacy CLI no-usable-entry behavior.
- **Behavior:** Only complete outputs become successful results. Legacy formatting remains available, and saved-file success is not erased by a secondary failure.
- **Edges:** Output inside the root, existing unselected/ignored/pruned source used as destination, output equal/aliased/hard-linked to source, destination changed before publication, write permission/disk failures, cancellation, replacement and no usable entries under each adapter.
- **Regression constraints:** No source mutation, unsafe delete-first replace, new lossy decoding or silent CLI exit-contract change.
- **Verification:** Temporary-fixture tests for each collision/publication boundary; byte/content comparison for representative legacy output; fault injection at write/finalize/cancel boundaries.
- **Acceptance:** Previous output survives every pre-publication failure case; generated output cannot be selected as input; independent reviewer resolves material safety findings.
- **Commit boundary:** `fix: [M1-B] publish context exports safely` after the M1 review.

### M2-A — Add background catalog discovery, detection and exclusions

- **Objective:** Discover eligible projects without blocking the GUI or traversing excluded trees.
- **Ownership:** `complex_implementer` for worker/catalog interfaces, with a bounded follow-on `implementer` assignment for established detection rules; `file_ops.rs`, new catalog/ignore/detection/job modules.
- **Tasks:** Implement incremental discovery, cancellation/revisions, bounded events, C2 detection and C3 precedence. Record reasons, support-file recommendations, pruned roots and unreadable paths. Enforce link/root policy and output exclusions.
- **Behavior:** One root produces a useful metadata catalog with mixed-language recommendations and no accidental hidden-directory blanket exclusion in GUI policy.
- **Edges:** Nested ignore negations, custom overrides, protected files, misleading build-directory names, symlink cycles, network/read errors, unknown languages and root changes.
- **Regression constraints:** Legacy traversal policy stays distinct; no source contents in logs or implicit secret acknowledgement.
- **Verification:** Synthetic mixed-language and nested-ignore fixtures; excluded subtree read counters; deterministic cancellation/stale-event tests; link tests where supported.
- **Acceptance:** Detection evidence and exclusion reasons are truthful; pruned content is not read; stale root events cannot modify the current catalog.
- **Commit boundary:** `feat: [M2-A] discover projects in the background` after focused checks.

### M2-B — Replace the one-shot dialog with a persistent application

- **Objective:** Make load, select and generate actions live in one durable egui session.
- **Ownership:** `complex_implementer`; `main.rs`, `gui.rs`, app/controller state, job integration and small preferences boundary.
- **Tasks:** Replace borrowed result-return lifecycle with owned state; wire explicit Generate and Generate & Copy to M1; introduce toolbar, draft path validation, Browse/drop/recent/refresh actions; persist recent roots/layout; retain previous result and separate draft settings.
- **Behavior:** The window stays open after success/failure/cancel. Close never triggers an export. Valid loading converges on one action and preserves current state on invalid input.
- **Edges:** Quoted/relative/network paths, foreign/mixed dropped files, missing recents, load during work, shutdown cancellation, launch failure and clipboard failure.
- **Regression constraints:** Keep CLI dispatch; never change CWD; don't append selected presets repeatedly; no automatic export on load/drop/close.
- **Verification:** Controller tests for lifecycle/stale jobs/last result; preference fixtures; a native open-generate-regenerate-close interaction when the environment supports it.
- **Acceptance:** A basic explicit-selection export can run twice without restart, preserving settings and correct contents; failure remains recoverable; no export-on-close path remains.
- **Commit boundary:** `feat: [M2-B] keep project generation in a persistent window` after focused checks.

### M3-A — Integrate the interactive, virtualized selection tree

- **Objective:** Give the user precise selection over large catalogs.
- **Ownership:** `implementer`; `gui.rs`, tree projection/controller and selection modules; escalate only shared-contract changes to `complex_implementer`.
- **Tasks:** Add tri-state folder/file toggles, independent filter, expand/collapse, default recommendation reset, explicit overrides, visible reasons/counts, virtual rows and stable focus. Reconcile refresh without erasing manual choices. Integrate language/group control and management identity fixes.
- **Behavior:** Selection survives scrolling, filtering, collapsing and refreshed discovery; folder operations cover all eligible descendants.
- **Edges:** Selection before scan completion, filtered descendants, removed/renamed files, protected/excluded entries, group deletion and very large folder toggles.
- **Regression constraints:** No selection stored only in widgets; search and tree filters must remain different; no full-tree flatten every frame.
- **Verification:** Model/controller tests for mixed folder states, offscreen selection, refresh and defaults; bounded row-render counters; focused keyboard interaction.
- **Acceptance:** Selected path sets exactly match intended model operations, independent of viewport; no stale identity or focus corruption under virtualization.
- **Commit boundary:** `feat: [M3-A] add virtualized context file selection` after focused checks.

### M3-B — Add source inspection and usable panel layout

- **Objective:** Let users inspect selected context and metadata without leaving the selection workflow.
- **Ownership:** `implementer` for lazy previews/layout; `bulk_implementer` may receive a subsequent bounded context-menu/shortcut assignment. One writer at a time.
- **Tasks:** Add read-only source preview, original-line navigation, bounded loading, inclusion/detail indicators, context menus, relevant keyboard actions and resizable/tabbed regions. Surface real group/preset save failures in touched dialogs.
- **Behavior:** Clicking a file explains what it contributes; small and large windows keep essential actions reachable.
- **Edges:** Large/invalid files, failed editor/folder launch, rapidly changed preview target, modal focus and restored offscreen dimensions.
- **Regression constraints:** No editor functionality, UI-thread source reads, swallowed persistence failures or text-edit shortcut hijacking.
- **Verification:** Preview/job/focus tests; wide/narrow native layout and source navigation when supported; inspect persistence failure paths.
- **Acceptance:** Preview content belongs to the current file/revision; selection and output actions remain usable throughout; all C19 required regions have usable placement.
- **Commit boundary:** `feat: [M3-B] integrate source inspection and context controls` after focused checks.

### M4-A — Deliver repository search and explicit selection actions

- **Objective:** Make the central search → inspect → add → generate workflow operational.
- **Ownership:** `complex_implementer` for search/query/selection interfaces, then `implementer` for bounded UI integration; search modules, catalog/cache and GUI results.
- **Tasks:** Implement literal/phrase/path/name/regex/multiple-term modes, explicit filters and scopes, deterministic ranking, grouped snippets and original-line jumps. Add cancellation/revisions, bounded caching and complete/partial status. Wire add/replace/remove/toggle/all-filtered operations against model result sets.
- **Behavior:** Users find files outside their initial selection, accumulate context across queries and export exactly the chosen files. Typing/clearing search never changes selection.
- **Edges:** Invalid regex, empty queries, extensionless files, case/whole-word behavior, partial/capped results, out-of-order replies, unreadable/large files and scopes that exclude all matches.
- **Regression constraints:** Respect exclusion/protection rules; no hidden full-repository source cache or viewport-only bulk operations.
- **Verification:** Search fixtures for every mode/scope; selection accumulation and replacement tests; stale-query/root tests; one integrated UI workflow that adds matches from two queries and inspects the export.
- **Acceptance:** Every required non-symbol search mode and action works; completeness and skips are honest; full-file search additions feed the same generation plan as tree choices.
- **Commit boundary:** `feat: [M4-A] select AI context through repository search` after focused checks.

### M4-B — Add excerpts and honest symbol classification

- **Objective:** Support focused excerpts and useful syntax-aware discovery without pretending to resolve a full program.
- **Ownership:** `complex_implementer`; source-span/search/selection/render modules, bounded Rust syntax adapter and GUI coverage controls.
- **Tasks:** Implement surrounding-line excerpts and merged ranges across queries; persist originating fingerprints; detect stale selections and provide recovery. Add Rust definition classifications and labeled textual occurrences; handle unsupported languages with text fallback. Share syntax/span groundwork with M5.
- **Behavior:** Full-file inclusion supersedes excerpts; original ranges and omitted gaps remain clear; changed source never silently uses stale excerpt positions.
- **Edges:** Start/end of file, overlapping/adjacent/repeated matches, CRLF, multibyte text, raw strings/macros, parse failures and changed files after selection.
- **Regression constraints:** No compiler-resolution claims, duplicate excerpt lines, synthetic original-line numbers or automatic whole-file expansion.
- **Verification:** Range/property-oriented fixtures and exact output assertions; stale-content recovery; symbol declaration/occurrence distinctions; independent M2–M4 workflow review.
- **Acceptance:** Search, tree, excerpts and persistent generation form one verified workflow; all material review findings are resolved.
- **Commit boundary:** `feat: [M4-B] add source excerpts and symbol-aware context search` after review.

### M5-A — Implement detail transforms and original-line annotations

- **Objective:** Supply less context deliberately while preserving provenance and safe fallbacks.
- **Ownership:** `complex_implementer`; Rust transform/span modules, effective detail policy, renderer and GUI settings.
- **Tasks:** Implement five modes with the C5 support matrix; global/directory/file inheritance; safe Rust Compact, Outline and declared Public interface; source-to-output mappings, omission labels, before/after measures and optional annotations.
- **Behavior:** The exported representation always matches the effective visible mode or a clearly reported Full fallback; source remains unchanged.
- **Edges:** Malformed/unsupported syntax, nested visibility, attributes/docs/macros/raw strings, multiple declarations on a line, excerpt incompatibility and path-only entries.
- **Regression constraints:** Preserve full-source output, original coordinates and meaningful text; no regex-only body removal or generic whitespace stripping.
- **Verification:** Representative Rust syntax fixtures, exact span/line assertions, unsupported-language fallback and source-hash-before/after checks; focused render tests with annotations on/off.
- **Acceptance:** All modes are usable within the declared support matrix, cannot silently lose content through parse errors, and display actual savings/fallbacks.
- **Commit boundary:** `feat: [M5-A] add provenance-preserving context detail modes` after focused checks.

### M5-B — Add project summaries, exact duplicates and assembled preview

- **Objective:** Explain package coverage and eliminate optional redundancy without hiding missing context.
- **Ownership:** `implementer`, with `complex_implementer` for any unresolved renderer/publication contract; summary/duplicate/preview services and GUI tabs.
- **Tasks:** Implement four factual summary modes, selected-file duplicate analysis and representative selection, alias metadata, equivalent-representation omission, shared-renderer output preview and size/count reporting.
- **Behavior:** Summary and preview accurately state delivered vs omitted content. Duplicate omission is explicit and conservative. Preview settings/content revisions are visible.
- **Edges:** Pruned unknown descendant counts, unselected duplicate representative, identical originals with different excerpts/detail, changed content, disabled summary with aliases and very large output preview.
- **Regression constraints:** No invented architecture, source equivalence inferred from compressed text, absolute-path leakage by default or second formatting engine.
- **Verification:** Summary/status fixtures; byte-equality/collision-candidate verification tests; duplicate coverage conflicts; compare preview renderer bytes with actual export for the same frozen plan.
- **Acceptance:** All summary modes and duplicate controls work; aliases remain traceable; exact preview/export equivalence holds for a stable plan; large previews remain bounded.
- **Commit boundary:** `feat: [M5-B] explain and preview generated context packages` after focused checks.

### M6-A — Evolve presets into ordered task composition

- **Objective:** Make reusable AI instructions editable, composable and backward compatible.
- **Ownership:** `implementer`; `presets.rs`, small new template/preferences persistence, GUI template manager and shared instruction composition. `bulk_implementer` can add built-in text in a separate bounded assignment.
- **Tasks:** Implement C6 management, ordered selection, variables, validation, custom final-text state and all twelve built-ins; preserve legacy data and CLI resolution. Handle name changes and real persistence failures.
- **Behavior:** The user sees exactly the instructions that will be exported; presets appear once per generation in their chosen order.
- **Edges:** Literal braces in legacy text, missing variables, duplicate/renamed/deleted templates, corrupt JSON, failed writes, custom-text edits after variable changes and empty instructions.
- **Regression constraints:** Preserve custom data and old preset/profile behavior; templates never silently select files or execute repository text.
- **Verification:** Legacy roundtrip/literal-text fixtures; ordered composition and variable escape tests; twice-generated instruction equality; corrupt/write-failure preservation tests.
- **Acceptance:** All template operations and built-ins work; final composition is authoritative and stable across repeated generation; loading/migration preserves old CLI presets while deliberate legacy-preset edits still update their shared CLI data.
- **Commit boundary:** `feat: [M6-A] compose reusable AI task instructions` after focused checks.

### M6-B — Complete progress, result actions and repeated-use behavior

- **Objective:** Finish the everyday export loop with truthful status and convenient output access.
- **Ownership:** `implementer`; generation/job result state and GUI status; `bulk_implementer` for bounded text-copy/folder-launch helpers in `utils.rs`/`main.rs` as assigned sequentially.
- **Tasks:** Complete real staged progress/cancel, result counts/duration, copy contents/path, open file/folder and draft-vs-last-success presentation. Verify refreshed external source changes, missing artifacts and shutdown cleanup.
- **Behavior:** A user can generate, inspect/copy/open, edit externally, refresh and generate again without losing selection or mistaking old output for a new result.
- **Edges:** Clipboard/open failure after save, cancel immediately before/after publication, changed destination, deleted output, unavailable file manager and repeated clicks during generation.
- **Regression constraints:** No hidden regeneration from result actions; no partial final file; last successful artifact remains available after a failed newer run.
- **Verification:** Result-state and text-copy boundary tests; cancellation fault cases; actual clipboard and output-folder interaction on available platforms, recorded separately from pure tests.
- **Acceptance:** C13–C16 and all persistent-result interactions pass; statuses distinguish every meaningful outcome and refer to the correct actual artifact.
- **Commit boundary:** `feat: [M6-B] complete repeatable context export actions` after focused checks.

### M7-A — Integrated acceptance, bounded scale checks and final review

- **Objective:** Establish that the complete application satisfies C1–C19 with preserved legacy behavior.
- **Ownership:** Orchestrator coordinates the one verification slot; a suitable worker fixes identified issues; reviewer independently reads cumulative diff and evidence. `README.md` and directly relevant user help may be updated by an assigned worker.
- **Tasks:** Run H's scenarios and scale fixture; finish relevant documentation/default/capability explanations; execute final focused lint and cumulative review. Reuse unchanged prior evidence. Fix feature-related findings in small labeled remediation commits.
- **Behavior:** The complete user workflow is coherent, responsive and documented; claimed platform/GUI verification matches actual execution.
- **Edges:** Environment limitations, baseline failures, large excluded trees, changed source during export, setting combinations and legacy configuration from a prior version.
- **Regression constraints:** No optional benchmark campaign, broad warning cleanup, framework upgrade, unrelated OpenCode config rewrite or weakening of acceptance.
- **Verification:** One final first-party test pass appropriate to this cross-module change; formatting; first-party Clippy; native workflow evidence where supported; reviewer report against `baseline_sha..HEAD` and any final working diff.
- **Acceptance:** All required automated criteria pass; material review findings are resolved; native evidence or explicit environmental verification limitations are recorded; no known feature blocker is hidden.
- **Commit boundary:** `test: [M7-A] verify integrated AI context builder workflows`, or focused `fix/test/docs: [M7-A.n] ...` remediation commits as warranted. Do not rewrite earlier checkpoints.

### M7-B — Finalize records and hand off the exact tip

- **Objective:** Leave a committed, reviewable implementation with correct ancestry and a precise next-Goal base.
- **Ownership:** Orchestrator only; task ledger, Git integration and final response. Reviewer may inspect final records read-only.
- **Tasks:** Reconcile requirements/evidence/checkpoints, commit remaining task-owned completion documentation, inspect status/diff, verify baseline-parent equality and ancestor relationship, attempt final normal push and capture actual final HEAD.
- **Behavior:** The final branch contains the cumulative task work and can be reviewed without reconstructing agent sessions.
- **Edges:** Failed/denied push, preserved unrelated dirty files, a legitimate unverified native platform and records that would require embedding a commit's own hash.
- **Regression constraints:** No intermediate merge, new branch, worktree, force push, history rewrite or unrelated staging.
- **Verification:** Inspect final status, commit list, `git rev-parse HEAD`, baseline parent and `git merge-base --is-ancestor <parent_tip_sha> HEAD`; report exact push outcome.
- **Acceptance:** Final report includes `parent_branch`, `parent_tip_sha`, current branch, `baseline_sha`, checkpoint SHAs and exact `final_tip_sha`; the next Goal is instructed to branch directly from that final SHA. All task changes are committed, or the outcome is explicitly incomplete with a blocker.
- **Commit boundary:** `docs: [M7-B] finalize context builder acceptance evidence` when records changed. Capture `final_tip_sha` **after** the last commit/push. Put the exact final SHA in the final response/available queue; the committed ledger identifies the completion checkpoint and handoff procedure. Do not create an endless sequence of commits trying to embed a commit's own SHA.

### Requirement-to-checkpoint coverage

| Requirement | Main delivery checkpoints | Required evidence |
| --- | --- | --- |
| C1 Tree | M1-A, M3-A | Exact selected sets, tri-state, offscreen/filter/refresh preservation |
| C2 Detection | M2-A, M3-A | Mixed/unknown project fixtures and manual override |
| C3 Exclusions | M1-B, M2-A | Precedence, nested ignore, protected paths, no pruned reads |
| C4 Summary | M5-B | All modes and truthful coverage/unknown counts |
| C5 Compression | M4-B, M5-A | Rust syntax fixtures, mappings, fallbacks, unchanged originals |
| C6 Templates | M6-A | Legacy compatibility, ordered composition, variables, repeated generation |
| C7 Search | M4-A, M4-B | Every mode/scope, explicit actions, excerpts, stale jobs and syntax fallback |
| C8 Drop | M2-B | Folder/files/foreign-root behavior and no automatic export |
| C9 Paste path | M2-B | Draft validation, quotes/relative/native paths, retained active root |
| C10 Recents | M2-B | Persistent bounded MRU, dedup/remove/clear/unavailable roots |
| C11 Duplicates | M5-B | Exact originals, selected representative and representation conflicts |
| C12 Line annotations | M4-B, M5-A | Original coordinates through excerpts/transforms and CRLF |
| C13 Persistent window | M2-B, M6-B | Repeat/refresh/failure/close lifecycle and last artifact |
| C14 Progress | M1-B, M2-A, M6-B | Truthful stages/counters and safe cancellation/publication |
| C15 Open folder | M6-B | Correct last path and actual native outcome where available |
| C16 Copy path | M6-B | Text path distinct from file contents and draft destination |
| C17 Virtualization | M3-A, M7-A | Bounded rows, stable model state and scale observations |
| C18 Background scanning | M2-A, M2-B, M7-A | Progress during work, stale-event rejection and bounded queues |
| C19 GUI redesign | M2-B, M3-B, M5-B, M6-B | Wide/narrow workflow, keyboard focus and shared-renderer preview |

## G. Active checkpoint commit cadence

**Use the project's active checkpoint commit cadence and define the task-specific commit boundaries in the plan.** The boundaries in F are the required cadence, beginning with the separate M0-A baseline. Commit coherent verified increments on the single category branch; do not wait for one enormous final commit or create a branch per checkpoint.

The orchestrator alone stages and commits. Inspect status, the intended diff and staged diff; stage explicit task-owned paths/hunks. When user changes are already staged, use a verified scoped commit that preserves their index/worktree, or report why a safe commit is blocked; a plain commit or `--allow-empty` does not isolate task content. Never unstage user work to simplify this process, `git add .` blindly, commit unrelated work, squash or rewrite existing checkpoints. Follow checkpoint-appropriate checks and record actual evidence. Additional small remediation commits use the affected checkpoint label and a clear suffix.

Attempt one ordinary best-effort push after completed checkpoints when permitted/supported. Record local commits and failed push outcomes; safe local progress continues. No force pushes, bypasses or repeated authentication loops. All agents remain in the one checkout, with one source writer and one Cargo/native verification slot. A new distinct approved category begins only after the current branch is finalized, and branches from its exact final tip.

Maintain a concise ledger containing scope/paths, current branch, `parent_branch`, `parent_tip_sha`, `baseline_sha`, checkpoint labels/SHAs, actual child roles/results, commands/outcomes, pending checks, preserved user changes, blockers and next action. Do not collect full source contents or credentials in progress logs. Reuse prior evidence whose inputs have not changed.

## H. Verification and testing strategy

### H1. Proportionate execution budget

Inspect actual test commands and available tools. Prefer focused `cargo nextest run <validated filter>` when installed; otherwise use `cargo test <module-or-test-filter>`. Relevant existing filters include `cli::tests`, `generation::tests`, `file_ops::tests`, `profiles::tests`, `filetypes::tests` and `gui::tests`; use actual new module/test names after implementation, not imaginary targets.

Run one Cargo command at a time. The worker reports commands/output under its assigned verification slot; the reviewer reads the evidence and does not start tests. `cargo check` is useful for contract changes, but do not reflexively rebuild unchanged inputs after a successful test already compiled them. Run `cargo fmt --check` at coherent boundaries. Perform a final first-party Clippy pass, normally `cargo clippy --all-targets`, addressing feature-introduced findings without a blanket dependency or historical-warning cleanup.

This Goal affects most application modules, so one final first-party suite is justified after focused milestone checks. Do not repeat full suites or release builds at every checkpoint. Use one normal debug/native build for interactive evidence and rebuild only after relevant changes. No absent-lockfile `--locked`, custom Multi Launcher fixtures or assumed Codex Computer Use tools.

### H2. Mandatory focused behavior cases

| Boundary | Required cases |
| --- | --- |
| Legacy compatibility | Existing run/profile parsing, extension case and deduplication, explicit recursion/ignores, custom output, preset/manual ordering, old configuration, disabled-new-format output and CLI footer-only no-match behavior versus GUI empty-selection rejection |
| Selection/discovery | Manual vs recommendation precedence, extensionless support, nested ignores/negations, protected override, file-link alias to protected/Git-internal target excluded, collapsed/filtered/offscreen tri-state, deletion/refresh and incomplete scans |
| Search | Every C7 mode and scope; invalid regex/empty query; all/any terms; excluded-content override; complete vs partial results; add/replace/remove across queries; stale root/query/preview events |
| Excerpts/transforms | Clipped/merged ranges, full subsumption, changed-file stale ranges, CRLF/multibyte text, Rust strings/docs/macros/visibility, parse fallback, original lines and unchanged source hashes |
| Export safety | Self-input, existing unselected/ignored source as destination, source alias/hard link where supported, destination-identity changes, out-of-root links, prior output retention under cancel/write/finalize failures, deterministic selection, no usable entries and skip reasons |
| Summary/duplicates | Delivered status vs existence, pruned unknown counts, exact original equality, differing representation retention, selected representative and aliases when summary off |
| Persistence/instructions | Old literal preset text, corrupted/failed writes preserved, stable renamed identities, ordered variable composition, no repeated presets, recents cap/dedup/clear |
| GUI/result lifecycle | Explicit-only generation, repeat after success/failure, invalid root retains project, refreshed contents, save/copy partial success, draft destination vs last result and shutdown cancellation |

Use synthetic temporary repositories and injected cancellation/failure points. Tests should establish user-visible contracts and meaningful safety boundaries, not merely mirror helper implementations.

### H3. Native workflow acceptance

When available tools support native launch/interaction, build and launch the actual egui application. Record the build/commit/environment and capture screenshots or equivalent direct evidence at relevant states. Use actual interactions, not only static UI inspection.

1. Load a synthetic mixed project through paste, Browse, drop and recent history; verify invalid input preserves the current project.
2. Filter/collapse/scroll the tree, select offscreen descendants and confirm exact intended paths. Resize to wide and compact layouts and check text-field vs tree keyboard focus.
3. Clear selection, search an error phrase, add full files, change to a second query and add supporting files; preview a match and verify the accumulated export.
4. Add overlapping excerpts, enable line numbers and selected Rust outlines, choose task templates and compare assembled preview with the saved package.
5. Generate, exercise the four result actions, change the draft destination, confirm actions still target the last successful output, edit source externally, refresh and regenerate.
6. Cancel a larger operation and simulate/reproduce a secondary action failure. Confirm the window remains usable, source is unchanged and prior successful output remains accessible. Close without Generate and verify no output is created.

Do not make the user run intermediate commands or supply screenshots. If native automation, display access, clipboard or a second platform is unavailable, collect all feasible controller/model/build evidence and record the precise unperformed interaction/platform checks. Do not claim them as passed. Report the implementation and its verification status separately; an environmental limitation cannot excuse a known feature defect. A required criterion that cannot be established remains pending, with a concrete final manual check.

### H4. Bounded large-repository check

Use one deterministic synthetic fixture with approximately 10,000 eligible small files, nested folders, repeated search terms, duplicate groups and a large pruned dependency/build subtree. Keep total fixture size modest. Collect catalog/search duration, observed UI responsiveness, rendered row count and available memory observations on the actual environment; record hardware/runtime context rather than asserting universal timing.

Establish structural criteria: excluded descendants are not read; steady tree frames render only visible rows plus bounded overscan; no full catalog projection is rebuilt on every idle frame; queues/caches are bounded; input and cancel events are serviced while a test worker is deliberately blocked; stale jobs cannot update the new root. Verify offscreen selections and result bulk actions still cover the intended model sets. Perform one normal measurement and at most one directly justified follow-up after a fix. Do not start an open-ended benchmark/tuning project.

## I. Risks, remediation and stop conditions

| Risk | Required mitigation |
| --- | --- |
| GUI defaults accidentally change old automation | Explicit legacy adapter and old CLI/profile characterization tests |
| Stale asynchronous state selects or exports wrong files | Root/query/request revisions, immutable plans, changed-source checks and source-bound excerpts |
| Broad “smart” rules omit real source | Visible reasons, manual overrides, detection evidence and exact selection preview |
| Unsafe compression destroys context | Bounded tested syntax support, original spans, explicit omissions and Full fallback |
| Output overwrites input or an older successful export | Identity validation, output exclusions and failure-safe publication |
| Duplicate omission loses intended coverage | Original byte verification and representation-equivalence rule |
| Large repositories still freeze despite virtual rows | Off-thread IO/parsing, bounded event drains/caches and cached row projections |
| Legacy persistence loses user settings | Compatible formats, separate new metadata and visible non-destructive errors |
| OpenCode cannot execute a configured role | Verify actual supported model/variant/permissions and collect real child reports; never fake delegation |

For a concrete feature failure, allow an initial diagnosis/fix and one evidence-driven follow-up. If the same blocker remains, route one bounded escalation with exact diagnostics, prior attempts and unchanged acceptance. This is a budget against speculative retries, not permission to abandon a straightforward remaining fix. Re-run only affected checks; reuse unrelated passing evidence.

Stop for a missing/ambiguous required Git parent, an unsafe dirty transition, denied required branch/baseline creation, unavailable mandatory delegation with no permitted equivalent, or another genuine external blocker. Report the failing action, applicable instruction/approval restriction, actual diagnostics, attempted remedies, current safe state and smallest necessary decision. A denied push is nonblocking. Model/config repair may use supported session/invocation choices only within existing permissions and approved OpenAI models; do not silently rewrite protected configuration or weaken controls.

Classify unrelated existing failures separately. Do not let historical warnings, optional parser coverage, broader platform ambitions or speculative performance work expand this Goal. Do not weaken tests or hide pending criteria to claim completion.

## J. Definition of done

- C1–C19 work together as the described local egui application; search/tree/persistent export are fully integrated rather than disconnected demonstrations.
- Every required functional criterion and focused automated acceptance case passes. No known feature-related blocking defect remains.
- Existing CLI/profile/configuration behavior and legacy output remain compatible apart from the explicitly documented safety/deterministic-order improvements.
- Full source, selected excerpts, Rust detail modes, line annotations, summaries, duplicates and template composition preserve truthful coverage and provenance.
- Source is never modified; output collision/cancellation/failure boundaries are verified; application features require no AI or network service.
- Appropriate native/platform evidence is recorded honestly. Unavailable checks are explicitly pending; do not describe an unperformed interaction as verified.
- First-party formatting/lint/review findings introduced by this work are handled; unrelated baseline issues are distinguished.
- All intended changes and completion records are committed with the checkpoint cadence on the correct chained branch, with no worktree, alternate checkout or intermediate branch merge.
- `parent_branch`, `parent_tip_sha`, `baseline_sha`, checkpoint SHAs, exact final `final_tip_sha`, actual push status and remaining user changes are accurately reported. The next Goal is instructed to use this exact final tip as its required parent.

## K. Final delivery report

Provide a factual completion report with:

1. Implemented user workflows and completed milestone/checkpoint labels.
2. Important decisions: legacy-vs-GUI defaults, syntax support/fallbacks, exclusion precedence, excerpt freshness, duplicate equivalence and persistent result behavior.
3. Relevant changed files/modules and any small justified dependencies.
4. Actual tests/build/lint commands and outcomes; native UI evidence and bounded scale observations; explicit unperformed platform/interaction checks.
5. Independent reviewer outcome and any resolved findings or remaining blockers.
6. `parent_branch`, `parent_tip_sha`, active task branch, `baseline_sha`, significant checkpoint SHAs, exact `final_tip_sha`, actual push result and final working-tree status, including preserved unrelated changes.
7. The instruction: **“The next Goal must create its fresh child branch directly from this Goal's `final_tip_sha`; do not restart from main/master or merge intermediate branches.”** State that no Git worktrees, auxiliary checkouts or agent-specific clones were used.
8. Remaining limitations and concise final manual-review recommendations only where warranted by unavailable verification.

Stop after this approved Goal and its required validation/handoff. Do not begin optional extensions or integrate the cumulative branch without the separately authorized final boundary.
