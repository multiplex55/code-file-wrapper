# Advanced CLI reference

The advanced `context` command is the repeatable, headless way to create a
self-describing UTF-8 text package. It uses the shared planning and rendering
engine; it does not launch the GUI or call an AI service.

```text
code-file-wrapper context --dir "C:\Work\sample project" --output "D:\AI Exports\sample.txt"
```

Run the same command again after editing the project. `--output` is a file, not
a directory, and its parent must already exist. `ai-text`, recursive discovery,
smart exclusions, Git-ignore rules, standard summary, verified overwrite, and
no post-actions are the defaults. For the exact package grammar, see
[AI_CONTEXT_FORMAT.md](AI_CONTEXT_FORMAT.md).

## Help and read-only listings

```text
code-file-wrapper context --help
code-file-wrapper list-templates
code-file-wrapper context --list-file-types
code-file-wrapper context --list-file-types --filetypes-file "C:\Recipes\filetypes.json"
```

Help, template listing, and file-group listing do not scan a project or create
an export. `--list-file-types` accepts only its optional `--filetypes-file`;
it cannot be combined with `--config` or generation options. `list-templates`
prints stable built-in rich-template IDs and names. Advanced listings are
separate from the legacy `list-file-types` command.

## Quick start

The smallest practical recipe pins a source root and a `.txt` destination:

```bat
code-file-wrapper context ^
  --dir "C:\Work\sample project" ^
  --output "D:\AI Exports\sample.txt"
```

If the destination does not exist, this creates it on a successful complete
run. By default, selection is automatic and recursive. For a saved project
recipe, copy and edit
[`examples/cli/wrap-project.bat`](../examples/cli/wrap-project.bat). The
comprehensive flag template is
[`examples/cli/wrap-all-options.bat`](../examples/cli/wrap-all-options.bat);
the config launcher and valid annotated version-1 recipe are
[`wrap-from-config.bat`](../examples/cli/wrap-from-config.bat) and
[`context.example.toml`](../examples/cli/context.example.toml).

## Configuration, precedence, and path origins

`context --config FILE` reads a versioned UTF-8 TOML recipe. `version = 1` is
required. TOML keys are `snake_case`; enum strings use the lower-case
`kebab-case` values shown below. Unknown keys, malformed TOML, a missing or
unsupported version, wrong value types, invalid paths, and invalid combinations
are errors. The recipe is never rewritten. There is no implicit config search,
environment interpolation, include directive, command substitution, or
executable hook.

Resolution order is **built-in defaults < values explicitly present in TOML <
values explicitly supplied on the command line**. An absent command-line
switch does not cancel a TOML value. Supplying a repeatable CLI option replaces
that option's entire TOML array; repeated CLI occurrences form the replacement
array. Use `key = []` in TOML to explicitly clear a list. An empty string is not
a list-clearing convention. Boolean config values are TOML `true` or `false`;
CLI booleans use their positive/negative flags, not `--flag false`.

| Path supplied by | Relative to |
| --- | --- |
| `--config FILE` | The process launch working directory |
| A filesystem path in TOML (`dir`, `output`, stores, overview/instruction files) | The directory containing that TOML file |
| A filesystem path in CLI flags (`--dir`, `--output`, stores, overview/instruction files) | The process launch working directory |
| Root-relative keys and globs (`include_file`, `include`, `exclude`, `search_subtree`, `duplicate_prefer`, and detail-rule patterns) | The selected `dir`, regardless of config or launch location |
| Implicit `tags_output.txt` when no output is given | Config directory when using `--config`; otherwise launch working directory |
| Implicit `filetypes.json` and `presets.json` stores, when needed | Launch working directory, even when a TOML recipe is used |

Prefer explicit output destinations in reusable recipes. No command implicitly
changes the working directory or creates a missing output parent. A Windows
TOML path can use forward slashes, for example
`dir = 'C:/Work/Synthetic Project'`; literal single-quoted TOML strings also
preserve backslashes. Paths and root-relative keys must be valid UTF-8. Root
keys cannot be absolute or contain traversal.

The CLI reads only stores actually needed. If an implicit legacy store is
absent, built-in defaults are used without creating it; a present but invalid
store is an error, not a silent fallback. A named store must exist and be
valid when group/preset resolution uses it. Legacy `filetypes.json` and
`presets.json` are read-only in advanced mode; this command does not initialize,
repair, or save them. Explicitly read TOML, store, overview, and instruction
files are protected inputs: output cannot alias them, and they are excluded
from source frames. All text inputs are reread on each invocation.

## Complete advanced option and TOML-key inventory

The `--config` path and immediate help/list controls are command-line controls,
not persistent TOML settings. Every other generation setting has the
corresponding TOML key in this table. `[]` means an empty list; `none` means
there is no value by default. “Needs a search” means at least one nonblank
`search` query must also be present. A supplied group or extension filter
requires `select = 'extensions'` (or no explicit `select`, in which case
filters infer `extensions`).

The recipe version is the one required config-only field: `version = 1`.
There is no `--version` recipe override. `--config FILE`, `--list-file-types`,
`list-templates`, `--help`, and `-h` are immediate command controls; list/help
are not TOML keys.

### Paths and selection

| CLI option | TOML key | Default | Behavior and constraints |
| --- | --- | --- | --- |
| none (config-only) | `version` | Required `1` | Set exactly `version = 1`; this is the only supported recipe version. |
| `--dir PATH` | `dir` | Required after merge | Source project root. |
| `--output PATH` | `output` | `tags_output.txt` in the default location above | Destination file. Parent must exist; `.txt` is recommended. `--open` requires a `.txt` extension. |
| `--filetypes-file PATH` | `filetypes_file` | No explicit path | Read-only group store. Used only when resolving `--file-type` or listing groups; if omitted, the launch-CWD `filetypes.json` is used if present, otherwise built-in groups. |
| `--presets-file PATH` | `presets_file` | No explicit path | Read-only legacy preset store. Used only with `--preset`; if omitted, the launch-CWD `presets.json` is used if present, otherwise built-in legacy presets. |
| `--select auto\|all\|none\|extensions` | `select` | `auto` | `auto` uses catalog recommendations; `all` selects eligible admitted text candidates; `none` starts with an empty baseline; `extensions` selects by the union of groups and extensions. Include rules and search can add/replace selection as configured. |
| `--file-type NAME` (repeatable) | `file_type` | `[]` | Exact group name, case-insensitive. Multiple groups are unioned. Unknown or ambiguous stores/groups fail; use `context --list-file-types`. Requires extension selection. |
| `--ext EXT` (repeatable) | `ext` | `[]` | Adds extensions to the selected groups; matching is case-insensitive and a leading dot is accepted. Extensionless files use `--include-file` or `--include`. Requires extension selection. |
| `--include-file ROOT_KEY` (repeatable) | `include_file` | `[]` | Add one exact root-relative file. A missing, non-file, nonrecursive, excluded, protected, or unsafe key is an actionable error; it does not bypass safety. |
| `--include ROOT_GLOB` (repeatable) | `include` | `[]` | Add admitted matches using `/` separators; `**/` can match any depth. Unmatched globs are reported. Maximum 1,024 include globs. |
| `--exclude ROOT_GLOB` (repeatable) | `exclude` | `[]` | Root-relative glob; exclusions take precedence over include additions and search. Negation (`!`) and traversal are rejected. |
| `--recursive` / `--no-recursive` | `recursive` | `true` | Recursion is on by default. With recursion off, descendants are not traversed or searched; explicit nested includes fail. |
| `--smart-exclusions` / `--no-smart-exclusions` | `smart_exclusions` | `true` | Enables ordinary catalog recommendations/exclusions. Disabling it never disables safety or protected-name checks. |
| `--respect-gitignore` / `--no-respect-gitignore` | `respect_gitignore` | `true` | Applies project `.gitignore` rules. Disabling this does not disable safety or other protected paths. |

Filters and include patterns select only paths admitted by guarded discovery.
They cannot traverse pruned directories or override protected filenames,
links/reparse points, invalid/binary content, output artifacts, or auxiliary
inputs. The checks for likely sensitive filenames are safeguards, not a
secret-content scanner or a compliance guarantee. Choose a narrower approved
root or adjust ordinary exclusion rules rather than looking for an unsafe
override switch.

### Search

Search controls other than the query require at least one `--search`. If
several queries are supplied, their hits are unioned against the same frozen
baseline before the selected action is applied. Search is bounded; it does not
prove that unreturned matches or omitted files do not exist.

| CLI option | TOML key | Default | Behavior and constraints |
| --- | --- | --- | --- |
| `--search TEXT` (repeatable) | `search` | `[]` | Search query, at most 64 queries. A normal query is literal text. |
| `--search-mode MODE` | `search_mode` | `content` | `content`, `phrase`, `filename`, `path`, `regex`, `symbol`, `all-terms`, or `any-term`. `symbol` is bounded Rust syntax/declaration and identifier-text search, not compiler resolution. |
| `--search-action ACTION` | `search_action` | `add` | `add`, `replace`, or `intersect` the baseline selection with query hits. |
| `--search-scope SCOPE` | `search_scope` | `project` | Search `project`, baseline `selected`, or baseline `unselected` candidates. |
| `--search-subtree ROOT_DIR` | `search_subtree` | none | Restrict recursive `project`-scope search to a root-relative subtree. Requires recursion and project scope. |
| `--search-ext EXT` (repeatable) | `search_ext` | `[]` | Restrict search candidates by extension; accepts a leading dot. |
| `--case-sensitive` / `--ignore-case` | `case_sensitive` | `false` | Case-insensitive matching by default. Mutually exclusive. |
| `--whole-word` / `--no-whole-word` | `whole_word` | `false` | Whole-word matching. Mutually exclusive; not valid with regex or symbol mode. |
| `--search-coverage full\|excerpts` | `search_coverage` | `full` | Whole-file match coverage or fingerprinted source excerpts. Filename/path modes and Outline/Public-interface detail cannot use excerpts. |
| `--excerpt-radius N` | `excerpt_radius` | `20` | Context lines around excerpt matches, 0–200. Set `search_coverage = 'excerpts'`; explicitly setting a radius with full coverage is an error. |

Search bounds are implementation limits, not performance promises: at most
50,000 candidates, 2,000 matching files, and 128 MiB read across the search
batch; default content reads are bounded to 256 KiB per file. The shared
search engine has an explicit single-file retry path up to 8 MiB, but `context`
does not expose a separate retry flag. The engine limits each query to 4,096
bytes and 16 distinct terms, keeps up to 24 occurrence snippets per file, and
skips regex lines over 8 KiB. Repeated queries share the batch candidate,
byte, and result caps. Incomplete discovery/search, caps, and skipped inputs
are reported honestly; use `--allow-partial` only when ordinary incompleteness
is acceptable.

### Representation and format

| CLI option | TOML key | Default | Behavior and constraints |
| --- | --- | --- | --- |
| `--detail MODE` | `detail` | `full` | `full`, `compact`, `outline`, `public-interface`, or `path-only`. Syntax-aware transforms apply to supported Rust; unsupported or malformed input visibly falls back to full text where possible. |
| `--detail-rule GLOB=MODE` (repeatable) | `detail_rule` | `[]` | Root-relative glob overrides detail for a selected file; last matching rule wins. In TOML each item is a string such as `'src/**/*.rs=compact'`. The last `=` separates mode from pattern. |
| `--summary MODE` | `summary` | `standard` | `disabled`, `compact`, `standard`, or `detailed`. Summary is bounded local inventory/declaration evidence, including supported Cargo/npm manifest declarations; it is not a semantic explanation or resolved dependency graph. Mandatory delivery records remain in AI text. |
| `--line-numbers` / `--no-line-numbers` | `line_numbers` | `false` | Prefix retained source lines with original source coordinates. These prefixes are annotations, not source bytes. |
| `--duplicates MODE` | `duplicates` | `detect` | `off`, `detect`, or `omit`. Omission is opt-in; alias mappings remain visible. |
| `--duplicate-prefer ROOT_KEY` (repeatable) | `duplicate_prefer` | `[]` | Preferred representative for `duplicates = 'omit'`; must be selected and representation-equivalent. Supplying it with another duplicate mode is an error. |
| `--format ai-text\|tagged` | `format` | `ai-text` | `ai-text` is the versioned, self-describing text format. `tagged` uses the advanced selection with the established tagged renderer; it is not the legacy `run` selection contract. |

Both formats are UTF-8 text and publication is bounded to 64 MiB so output can
be checked on repeat runs. No output extension is required for compatibility;
`.txt` is recommended.

### Overview and instructions

All file inputs are reread and validated as UTF-8. Each path is relative to the
TOML directory when in TOML, or launch working directory when supplied as a
CLI flag. Per-file input limit is 1 MiB; aggregate text input limit is 8 MiB
across at most 128 recipe, store, overview, and instruction files. Inputs
containing NUL, invalid UTF-8, unsafe links, or changing during the read are
rejected. They are never executed.

| CLI option | TOML key | Default | Behavior and constraints |
| --- | --- | --- | --- |
| `--overview-file PATH` (repeatable) | `overview_file` | `[]` | User-authored project background, included as separate overview blocks in `ai-text`; not verified runtime behavior. Not supported with `format = 'tagged'`. |
| `--template ID_OR_NAME` (repeatable) | `template` | `[]` | Compose built-in rich template by stable ID or unambiguous case-insensitive name. `list-templates` gives actual IDs. Rich placeholders expand once; unknown/incomplete placeholders are errors. |
| `--preset NAME` (repeatable) | `preset` | `[]` | Select a legacy preset from the read-only preset store. Its text remains literal; values are composed in supplied order before rich templates. |
| `--task TEXT` / `--task-file PATH` | `task` / `task_file` | none | User task. File text is joined before inline text for the field, separated by two LF bytes. |
| `--constraints TEXT` / `--constraints-file PATH` | `constraints` / `constraints_file` | none | User constraints; file precedes inline text. |
| `--response-requirements TEXT` / `--response-requirements-file PATH` | `response_requirements` / `response_requirements_file` | none | Requested response format; file precedes inline text. |
| `--acceptance TEXT` / `--acceptance-file PATH` | `acceptance` / `acceptance_file` | none | User acceptance criteria; file precedes inline text. |
| `--project-instructions-file PATH` | `project_instructions_file` | none | Explicit standing instructions, separate from the overview and task. |
| `--additional-file PATH` (repeatable) / `--additional TEXT` | `additional_file` / `additional` | `[]` / none | Additional instruction text; files precede inline text. |

For each field, a file's contents precede its inline value and are separated by
two LF bytes. Legacy presets are composed in supplied order, followed by rich
templates in supplied order. Values used by rich placeholders are not appended
a second time; other nonblank instruction fields are appended by the shared
composer. Overview is data/background, not an instruction or template.
No project instructions are automatically adopted from source files. Rich
built-ins and names are:

| Stable ID | Name |
| --- | --- |
| `builtin-feature-implementation` | Feature implementation |
| `builtin-bug-diagnosis` | Bug diagnosis |
| `builtin-code-review` | Code review |
| `builtin-refactoring` | Refactoring |
| `builtin-performance-analysis` | Performance analysis |
| `builtin-test-generation` | Test generation |
| `builtin-explanation` | Explanation |
| `builtin-documentation` | Documentation |
| `builtin-feature-discovery` | Feature discovery |
| `builtin-security-review` | Security review |
| `builtin-architecture-analysis` | Architecture analysis |
| `builtin-compilation-errors` | Compilation errors |

## Automation, reports, and exit codes

| CLI option | TOML key | Default | Behavior and constraints |
| --- | --- | --- | --- |
| `--dry-run` | `dry_run` | `false` | Validate and discover, build a plan, check destination policy, and report selection/warnings without publishing. It still reads inputs and source as needed for planning. It does not create the output, temporary export, stores, or config; it never runs post-actions. |
| `--report text\|json` | `report` | `text` | Human report or one versioned JSON result on stdout. JSON diagnostics/progress stay on stderr; report contains paths/counts/status, never source or instruction text. |
| `--quiet` | `quiet` | `false` | Suppress routine progress; mutually exclusive with `--verbose`. |
| `--verbose` | `verbose` | `false` | Report resolved choices/reasons without printing source or instruction contents; mutually exclusive with `--quiet`. |
| `--allow-partial` | `allow_partial` | `false` | Accept ordinary incomplete discovery/search/render outcomes with explicit warnings and code 3. It cannot bypass unsafe paths, protected content, invalid input, output checks, or malformed configuration. |
| `--overwrite verified\|never\|external` | `overwrite` | `verified` | `verified` replaces only a complete recognized wrapper, inside or outside root. `never` rejects any existing destination. `external` permits an ordinary existing destination only outside the project; it never authorizes an unverified in-project replacement. No force mode exists. |
| `--copy` / `--no-copy` | `copy` | `false` | Optional guarded clipboard action after publication. Mutually exclusive. |
| `--open` / `--no-open` | `open` | `false` | Optional guarded open action after publication; requires `.txt`. Mutually exclusive. |
| `--reveal` / `--no-reveal` | `reveal` | `false` | Optional guarded reveal action after publication. Mutually exclusive. |

Dry-run cannot be combined with requested post-actions. A strict incomplete
run fails **before** publication and preserves the previous valid destination.
`--allow-partial` applies only to ordinary incomplete results; unsafe inputs
and failures remain failures. A successfully published file can remain after a
nonzero partial or post-action result.

| Exit code | Meaning |
| --- | --- |
| `0` | Complete success, successful dry-run, or successful listing. |
| `1` | Operational/pre-save failure, including strict incomplete generation. |
| `2` | Invalid arguments/configuration/selection or other validation failure. Clap parse/help errors use conventional stderr behavior, not JSON. |
| `3` | Partial outcome explicitly accepted with `--allow-partial`; a valid file may have been saved. |
| `4` | Complete file was saved, but a requested clipboard/open/reveal action failed. |

If partial output and a post-action failure coincide, code `3` takes precedence;
check the report's `published`, `complete`, and secondary-action status. A
nonzero code does not always mean no file was saved. Capture the exit code
immediately in scripts. Ctrl+C or forced process termination is not guaranteed
to be cooperative and can leave a temporary sibling; it is not permission to
claim that a package was saved.

## Legacy CLI is intentionally separate

The existing `run` and profile commands retain their own argument grammar,
defaults, output bytes, and compatibility behavior. They do not silently gain
advanced `context` settings.

| Behavior | Legacy `run` / `run-profile` | Advanced `context` |
| --- | --- | --- |
| No subcommand | Launches the GUI | Use explicit `context` |
| Selection | Requires `--file-type` or `--ext`; recursion is opt-in; `--ignore` is a folder-basename list | Auto selection and recursive traversal by default; catalog safety/exclusions |
| Output | Established tagged bytes and legacy footer | `ai-text` by default, optionally `--format tagged` |
| Config/profile | Existing profile schema and launch-CWD legacy stores | Read-only version-1 TOML plus CLI overrides; no implicit recipe |
| Overwrite | Existing legacy behavior | Explicit verified/never/external policy; verified requires a recognized wrapper |
| Search/detail/summary | Not part of the legacy run flags | Advanced selection and rendering controls listed above |

Do not replace old examples with `context` flags or interpret saved legacy
profiles as version-1 recipes.

## Windows batch recipes and CMD rules

The six `.bat` examples live in [`examples/cli/`](../examples/cli/). They use
only the bundled synthetic fixture, explicitly create a dedicated output
directory, fail if the executable or fixture is missing, quote filesystem
paths, capture the return code, and do not pause or launch an AI. The sample
project root and output directory contain spaces; the config selects a UTF-8
root-relative filename with non-ASCII characters and a space:

| File | Purpose |
| --- | --- |
| `wrap-project.bat` | Minimal everyday Auto/recursive/AI-text workflow. |
| `wrap-all-options.bat` | Editable flag-oriented controls; long lists and arbitrary text should use TOML/files. |
| `wrap-from-config.bat` + `context.example.toml` | Thin config pass-through; the full recipe owns root/output paths and all path origins. |
| `wrap-rust.bat` | Rust plus Cargo manifest, Markdown, docs, and extensionless `LICENSE`. |
| `wrap-web.bat` | Mixed HTML/CSS/JavaScript/TypeScript plus package manifest/docs; full text, no Rust compression. |
| `wrap-focused-search.bat` | Bounded query, replacement, excerpts/line numbers, bug-diagnosis template, and dry-run-by-default switch. |

The scripts keep paths derived from `%~dp0` rather than hardcoding the checkout
location. If the examples are placed under a checkout path containing
non-ASCII characters, CMD expands that path at runtime; the TOML itself also
demonstrates a Unicode root-relative key without passing it through shell
parsing.

Before using a template, set `CFW_EXE`, `PROJECT_ROOT`, and destination paths
for your installation/project. The bundled defaults point to the repository's
`target\debug\code-file-wrapper.exe` and to the synthetic fixture. The config
launcher invokes a config path relative to its own `.bat`; it works when
started from another current directory. Copy the recipe and config beside the
project-specific instructions you maintain, set their `dir` and `output`, and
keep rerunning the same launcher after edits.

`wrap-from-config.bat` deliberately does not infer a root or destination, check
those paths independently, create the output directory, or print a guessed
“Wrote” path. For the bundled recipe, create its configured output parent
separately from the repository root before the first run:

```bat
if not exist "examples\cli\exports with spaces\." mkdir "examples\cli\exports with spaces"
examples\cli\wrap-from-config.bat
```

When copying the recipe, create the parent of the configured `output` beside
the TOML file (or point `output` at a parent that already exists). `context`
validates that parent and does not create it.

CMD-specific care:

- Quote the executable and every filesystem path argument. `%~dp0` anchors
  paths to the batch file, not the caller's current directory.
- Drive-letter and UNC paths can be passed as quoted path arguments when the
  filesystem supports the identity and parent checks used by the application.
  Network or unusual filesystems that cannot supply those checks can fail
  closed; quoting does not relax path-safety policy.
- These scripts use `setlocal DisableDelayedExpansion`; delayed expansion must
  remain off when paths or data can contain `!`. Do not add `EnableDelayedExpansion`.
- In a `.bat` source file a literal percent sign is written as `%%`; in an
  interactive CMD command it is `%`. Prefer config and text files instead of
  inline percent-heavy data. Do not interpolate untrusted text into a command.
- Use TOML or text input files for multiline instructions, repeated long
  lists, quotes, percent/metacharacter-heavy values, and paths that CMD cannot
  represent reliably. TOML content is parsed as data by the program, not as a
  shell command. The config file path itself still needs safe CMD quoting.
- `&`, `|`, `<`, `>`, `(`, `)`, `^`, and `"` have CMD parsing/quoting
  implications. The templates quote path arguments and use `^` only as a
  final line-continuation character; do not splice arbitrary data into their
  command lines. Put instruction text in UTF-8 files and configure it by path.
- In the tested native CMD invocation
  `cmd.exe /d /v:off /c call "<absolute .bat path>"`, a literal `^` in the
  batch file's parent directory produced `The system cannot find the path
  specified`, despite quoting. Use a caret-free directory for the copied
  recipes when launching them this way. This note is limited to that tested
  invocation.
- The CMD command-line limit is 8,191 characters. Keep the command short;
  prefer `--config` rather than building a long continued command.
- A caret (`^`) continuation must be the last character on the line; do not
  leave trailing whitespace after it and do not put a caret on the final
  argument line.
- Capture `%ERRORLEVEL%` immediately after the executable on a standalone line,
  outside parenthesized blocks. Each sample clears an inherited `ERRORLEVEL`
  environment variable inside `setlocal` first, because such a variable can
  shadow CMD's dynamic value; `setlocal` restores the caller's environment on
  return. Preserve the captured code with `exit /b %RC%`; do not treat every
  nonzero result as “nothing was written”—codes 3 and 4 can follow a successful
  publication.
- The comprehensive recipe omits its optional `--search-subtree src` when
  `RECURSIVE=0`; a subtree search requires recursive project search.
- Never use `call` to reparse a command string or run TOML/instruction text.
  The examples expand only fixed switches and quoted path variables.

## Local handling and disclosure

The tool operates locally and does not upload source or call a provider. That
does not make every selected file suitable for sharing. Review the actual
selected paths, delivery records, exclusions, skipped files, and resulting
text before sharing it with an employer-approved recipient. Filename safeguards
are not content secret scanning; a permitted `.env.example`, documentation
file, or source literal can still contain sensitive information. No token
budget, semantic explanation, compiler call graph, execution, or global
completeness guarantee is provided.
