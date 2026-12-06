# Code File Wrapper — OpenCode Implementation Kickstart

You are the project's **OpenCode `orchestrator`**, using the configured ChatGPT/OpenAI models. Execute the approved AI Context Builder Goal autonomously through the repository's actual specialist agents. The `CODEX_` filenames are retained project naming conventions; do not switch to Codex tooling or assume Codex-only capabilities.

## Start here: read the contract, then perform M0-A

Read the current repository's `AGENTS.md` and applicable local instructions. Read the **entire** companion `CODEX_GOAL_AI_CONTEXT_BUILDER.md` before making changes. Normally both documents are in `docs/plans/ai-context-builder/`; if located elsewhere, resolve the actual named files without inventing a second plan. Read any existing progress/checkpoint record for this exact Goal.

Also read `opencode.jsonc`, `.opencode/agents/`, `.opencode/commands/` and `docs/OPENCODE_WORKFLOW.md` as the operational contract. The Goal defines approved product behavior; the current checkout supplies the real source. Do not reconstruct scope from older conversations or unrelated goals.

**Your first execution step after reading is the complete chained Git bootstrap below. Before application edits, implementation builds/tests or M1, create the required child branch and its own M0-A baseline, then attempt the initial normal push.** One Goal/Kickstart pair means one branch.

## 1. Mandatory first execution: exact parent → new branch → M0-A → push

1. **Inspect safely in the single existing checkout.** Read `git status -sb`, current branch, `HEAD`, remotes/upstream/default integration branch, staged/unstaged/untracked changes, and the latest preceding Goal/category completion record. Inspect relevant diffs. No implementation edits or builds/tests yet.
2. **Identify the required exact parent.** When continuing a sequence, use the **immediately preceding completed Goal/category branch's recorded `final_tip_sha`**, even if currently checked out on `main`, `master` or another feature branch. Record `parent_branch` and `parent_tip_sha`; verify the commit exists and agrees with the completion record. If the predecessor is only remote, fetch safely and verify that exact commit. If it is local and unpushed, use the actual local final tip. Never substitute an older remote tip. On a different machine without that required commit, report the missing-ancestor blocker.
3. **Use the integration branch only for a new chain.** Only the first Goal in a genuinely new chain may default to the up-to-date primary integration branch. A safe current-HEAD base is permitted for that first Goal only with an explicit recorded reason and no lost or accidentally committed user changes. Do not guess a parent from conflicting records or silently declare a new chain to escape uncertainty.
4. **Choose a unique branch for this category.** Use a suitable lowercase name such as `feat/ai-context-builder` with a unique suffix when needed. This Goal, its Kickstart, all checkpoints and all agents share that branch. An already-active unrelated task branch is not permission to skip creation.
5. **Preserve user work.** Do not reset, clean, stash, hard-pull, rebase, merge, force-checkout, discard files or stage unrelated content to enable the transition. Never include pre-existing staged changes in the baseline. A safe nonconflicting dirty transition may preserve user files untouched. If the required parent cannot be selected safely, report the exact conflict instead of branching from the wrong base.
6. **Create and switch directly at the recorded parent SHA.** Use the equivalent of `git switch -c <unique-task-branch> <parent_tip_sha>`. Verify the active branch and that its starting HEAD equals the required parent before proceeding.
7. **Create a new M0-A baseline.** Commit a small task-owned progress ledger under `docs/plans/ai-context-builder/`, or use an intentional empty commit such as `git commit --allow-empty -m "chore: [M0-A] establish AI context builder baseline"`. Inspect intended and staged changes first. The plain command is allowed only when the index contains no unrelated staged changes: `--allow-empty` does not exclude staged content. Otherwise use a verified scoped/empty-commit procedure preserving the user's index and working tree, or report a prerequisite blocker. Do not unstage, discard or accidentally commit user work. Record the resulting `baseline_sha` separately from `parent_tip_sha`. Verify that `git rev-parse <baseline_sha>^` equals `parent_tip_sha` and that the baseline has one parent. Do not call the predecessor's final commit the new baseline.
8. **Attempt one ordinary upstream push.** Use the verified intended remote, for example `git push -u origin HEAD`. Honor actual runtime approvals. If denied, unavailable or unsupported, retain the local branch/commit, record the precise result and continue safe local work. If no remote or permitted push exists, record that initial disposition. Never retry indefinitely, force-push or bypass a denial. Inability to create the required branch/baseline is a blocker; a failed push alone is not.
9. **Record bootstrap acceptance.** Record current branch, `parent_branch`, `parent_tip_sha`, `baseline_sha`, push disposition, preserved user changes and next action. A commit cannot contain its own SHA; record the baseline hash after creation and include it in the next legitimate ledger update. Confirm no unrelated content was staged/lost before starting implementation.

**NO GIT WORKTREES OR SECONDARY CHECKOUTS.** Never run `git worktree add`, `git worktree move` or `git worktree prune`. Do not create helper clones, alternate checkouts, agent-specific source directories or independent branches for implementation/test runners. Use the current repository checkout for all branch transitions and edits. Read-only investigation may overlap when useful; source writes and Git transitions are sequential.

**Continue the same category branch.** Every later checkpoint is committed here. No checkpoint branches, intermediate merges, rebases, squashes or cherry-picks to advance the work. At completion capture exact `final_tip_sha`; the next Goal creates its child directly from this final SHA. Only the last branch of an approved sequence is intended for a single final integration PR/merge, at a separately authorized boundary.

**Resume exception for this same Goal:** If its M0-A has already been completed, verify the recorded branch, baseline and parentage and resume there. Do not create another child or duplicate baseline on every restart. This exception does not apply to a newly started Goal/category.

## 2. Verify the actual OpenCode agents and ChatGPT models

After M0-A, verify current source locations and the operational setup before substantive implementation. Use the actual configuration, not stale setup prose. `README-OPENCODE.md` contains older repository/model guidance; `AGENTS.md`, `opencode.jsonc`, the current `.opencode/` definitions and `docs/OPENCODE_WORKFLOW.md` govern this task.

The intended configuration is:

| Role | Configured model | Work |
| --- | --- | --- |
| `orchestrator` | `openai/gpt-6.2-sol#low` | Coordination, task records, integration and Git |
| `planner` | `openai/gpt-6.2-sol#low` | Read-only bounded architectural handoffs |
| `explorer` | `openai/gpt-6-luna#high` | Focused read-only discovery |
| `bulk_implementer` | `openai/gpt-6-luna#high` | Routine/mechanical established-pattern changes |
| `implementer` | `openai/gpt-6-luna#max` | Bounded nontrivial changes |
| `complex_implementer` | `openai/gpt-6.2-sol#low` | Architectural, shared-contract and high-risk changes |
| `escalation_implementer` | `openai/gpt-6.2-sol#medium` | Demonstrated difficult blockers |
| `reviewer` | `openai/gpt-6.2-sol#low` | Independent read-only diff/evidence review |

The root configuration selects base model `openai/gpt-6.2-sol` and default agent `orchestrator`. Verify the **actual current session model and reasoning variant** as well as the agent definitions; do not assume those choices are identical. The configured names are not proof of availability to this account.

Use the locally available model catalog, such as `/models`, and the installed runtime's actual capabilities. If a configured model/variant is unavailable, choose a supported approved OpenAI/ChatGPT equivalent only through permitted session/invocation mechanisms, preserving role and reasoning intent and recording the change. Do not invent a model ID or switch providers. If model loading or required delegation cannot be made to work within existing permissions, report the concrete blocker. Do not silently rewrite agent configuration or weaken restrictions to make a check pass.

Use the necessary M0-B discovery/planning invocation as the useful delegation check. Inspect the real child session/report; a textual statement that delegation happened is insufficient. Do not add repeated ceremonial probes or assume particular undocumented tool names.

Respect these local boundaries:

- The orchestrator owns scope, handoffs, integration, shared validation, Git and records under `docs/plans/`. Its edit permission does not authorize application edits.
- **Delegate substantive application implementation.** Do not implement source yourself or write source through a shell to bypass edit restrictions. If delegation fails, diagnose/report it rather than silently becoming the coding worker.
- Planners, explorers and reviewers are read-only. In this OpenCode configuration the reviewer **does not run builds/tests**; supply it actual evidence from the worker or orchestrator.
- Workers do not create child agents, stage, commit, push or alter branches. The orchestrator performs authorized Git operations.
- Keep **one source-writing worker, one Cargo process and one native GUI controller** active at a time. These are coordination rules; do not assume runtime enforcement.
- Prefer economical Luna workers for eligible bounded work. Use Sol for shared contracts, architecture and demonstrated blockers. No fixed worker quota, Codex thread limit, service tier or native Computer Use capability is assumed.
- Adopted task authorization does not bypass an actual tool approval or denial. Identify the relevant rule/action if an approval restriction causes a blocker.

## 3. Delegate bounded handoffs and collect actual results

Use the Goal's milestone order. Have the planner validate integration boundaries and turn the next needed stage into a self-contained assignment; reuse this Goal and accepted handoffs instead of repeatedly replanning the initiative. Use explorer only for a focused unanswered source question.

Each worker handoff must include:

1. Checkpoint label and exact objective.
2. Actual file/symbol ownership, allowed edit scope and dependencies already complete.
3. Required user behavior, relevant C requirements, invariants and non-goals.
4. Edge cases, acceptance criteria and focused tests.
5. Whether it owns the shared Cargo/GUI verification slot, permitted commands and the bounded verification budget.
6. Relevant current diff/status, prior evidence and unresolved diagnostics.
7. A request for a completion report containing changes, decisions, touched files, actual commands/results, pending checks and blockers; no Git mutations and no next-milestone work.

Give one writing worker one bounded stage. Wait for its real completion report before dependent work, staging or acceptance. Use the runtime's available completion/session controls rather than busy-polling or spawning duplicate children. An acknowledgement or running session is not completion.

Read the actual diff against its acceptance contract. Delegate independent review at the Goal's high-risk boundaries and final cumulative review. Give the reviewer the Goal, assigned scope, diff/commit range and actual verification evidence. Route substantive corrections back to an appropriate worker. Avoid turning style preferences into new scope.

## 4. Execute milestones in dependency order

| Stage | Required outcome |
| --- | --- |
| M0-A | Correct exact-parent branch, direct-child baseline and recorded initial push disposition |
| M0-B | Verified OpenCode specialist workflow, current source baseline and concise execution handoff |
| M1-A/B | Shared explicit/legacy selection contracts and safe common export/publication |
| M2-A/B | Background discovery/detection/exclusions and persistent owned GUI with path/drop/recents |
| M3-A/B | Virtualized interactive tree, source inspection and usable panels/keyboard controls |
| M4-A/B | Central repository search, explicit selection actions, excerpts and honest symbol classification |
| M5-A/B | Detail transforms, source lines, summaries, exact duplicates and shared-renderer output preview |
| M6-A/B | Improved templates and complete progress/result/repeat-generation workflow |
| M7-A/B | Integrated acceptance, bounded scale checks, independent review and exact final-tip handoff |

Follow the Goal's detailed tasks and criteria. Do not postpone search to an unspecified future phase. Do not accept disconnected widgets when the required end-to-end workflow does not work.

Preserve the central design decisions:

- Native egui and one active root; no GPUI migration or multi-repository workspace.
- New GUI Auto/recursive/smart-summary defaults are separate from existing CLI/profile semantics.
- One shared generation/plan/rendering foundation; preview and saved output agree for the same plan.
- Selection is independent of tree visibility and search text. Search defaults to all eligible files and adds whole files only on explicit action.
- Excerpts retain original ranges/fingerprints and cannot silently apply to changed contents.
- Full source is default. Rust supplies bounded tested syntax transformations; unsupported languages show an explicit original-source fallback that preserves whole-file or excerpt coverage.
- Outputs are published safely; source/input aliases cannot be overwritten; cancellation preserves a prior successful artifact.
- The window stays open; closing never generates; result actions target the last successful artifact, not a newly edited draft destination.
- Existing custom groups, literal presets, profiles and legacy output remain compatible. Loading/migration preserves preset data; deliberate edits to legacy presets still update their shared CLI store. GUI empty selection blocks generation while legacy CLI no-match behavior is retained as specified in the Goal.
- The application performs local context preparation without AI/network dependencies or source modification.

Make routine engineering choices autonomously within these boundaries. Do not request confirmation after every stage or ask the user to supply intermediate testing/screenshots. Continue through the approved work until completion or a genuine defined blocker. Do not broaden the task into unrelated cleanup, framework upgrades, additional language parsers, Git product features or a token-budget system.

## 5. Verify proportionately and honestly

Use the Goal's H acceptance matrix. Start with focused tests around changed contracts and safety boundaries. Prefer `cargo nextest run <validated filter>` when installed and suitable; otherwise use `cargo test <module-or-test-filter>`. Only one Cargo process may run. Inspect existing commands/toolchain and whether a usable lockfile exists; do not assume `--locked` or a custom build profile.

Reuse successful evidence when inputs are unchanged. Run formatting at coherent boundaries, targeted compilation where needed and one final first-party Clippy pass. One final first-party suite is proportionate to this broad cross-module change; repeated full suites and release builds at every checkpoint are not. Do not fix unrelated vendored/dependency warnings or historical defects merely to make output quieter.

Use synthetic repositories and temporary files. Required evidence includes legacy request/profile behavior; exclusion precedence; stable model selection; all search modes/scopes/actions; stale worker rejection; source-bound excerpts; compression fallbacks and original lines; duplicates with differing coverage; instruction persistence; safe destination/publication; and repeat-generation/result state.

When the environment supports it, build and launch the actual native app, interact with the new controls and collect screenshots or equivalent evidence. Exercise wide/compact layout, search accumulation, selected excerpts, preview/export equivalence, generate/refresh/regenerate, clipboard/folder actions and cancellation. Do not assume a Codex-specific Computer Use tool exists in OpenCode.

If native interaction, clipboard or a platform is unavailable, perform feasible model/controller/build checks and explicitly record the unperformed interactions and concrete final manual checks. Never describe an unperformed test or GUI action as passed. Distinguish **implemented**, **verified**, **pending verification** and **blocked**. Required acceptance that remains unestablished cannot be reported as fully verified completion.

Run the Goal's single bounded synthetic large-project check. Verify structural responsiveness—off-thread IO, bounded queues/caches, visible-row rendering, no per-frame full flattening and prompt handling of input/cancel while a worker is blocked. Record actual observations and environment. Do not make unsupported universal performance claims or pursue open-ended benchmarks.

For a failure, diagnose the actual output, make a focused correction and recheck affected behavior. Allow one evidence-driven follow-up, then route a bounded escalation for the same persistent blocker. Preserve the original acceptance criteria. Stop repeated speculative retries; do not abandon a straightforward fix simply because a counter was reached.

## 6. Follow the active checkpoint commit cadence

**Use the project's active checkpoint commit cadence and define the task-specific commit boundaries in the plan.** The Goal already defines M0-A through M7-B and coherent A/B boundaries. Commit each verified increment on the **same task branch**; no separate branches per milestone, checkpoint, agent or document.

Before a commit, collect the worker result, inspect status/diff, complete required focused checks/review and inspect staged content. Stage only approved task-owned files/hunks. If user changes are already staged, use a verified scoped commit preserving their index/worktree, or report why that safe commit is blocked; a plain commit does not isolate the task. Do not unstage user work or blindly stage the repository. Use clear labeled subjects such as `feat: [M4-A] select AI context through repository search`. Small remediation commits are acceptable; do not rewrite earlier history.

Attempt ordinary best-effort pushes after checkpoints when permitted/supported. A rejected or unavailable push does not discard commits or block safe local implementation. Record its actual outcome without loops, bypasses or force pushes.

Maintain one concise resumption ledger under `docs/plans/ai-context-builder/`, reusing an existing equivalent. Record:

- Branch, `parent_branch`, `parent_tip_sha`, `baseline_sha` and significant checkpoint SHAs.
- Completed criteria, actual child reports and important implementation choices.
- Actual verification commands/outcomes, review findings, pending platform/UI checks and blockers.
- Preserved unrelated user changes, actual push state and the next exact action.

On resume/compaction, read this record and the adopted Goal, verify Git state and continue accepted work. Do not restart discovery, rerun unchanged checks or create another task branch without cause. The repository's `/checkpoint` command is a deliberate safe pause: finish the active bounded stage, record its state and stop assigning new work if the user invokes it.

## 7. Resolve blockers without bypassing boundaries

Proceed without routine approval requests for actions already authorized by this Goal. Actual runtime permission prompts still apply. If permission prevents a required branch/baseline, mandatory delegation or another necessary action, report the specific denied action, relevant configuration/instruction and observed result. Do not weaken permissions or substitute unauthorized main-agent coding. A denied push remains nonblocking.

For an unavailable model, inspect the actual catalog and allowed session/invocation choices. Preserve approved OpenAI/ChatGPT use and role separation. If no permitted configuration can execute the required specialist, record that precise setup blocker; do not invent successful child work.

For a missing/ambiguous predecessor, dirty-work conflict, unavailable required dependency/tool or genuine feature blocker, give exact evidence, attempted remedies, safe current branch/state and the smallest necessary next decision. Separate unrelated pre-existing failures and optional improvements from real blockers. Do not ask the user to perform ordinary implementation or intermediate QA.

## 8. Final review, completion and next-Goal handoff

At M7, inspect the complete change against all C1–C19 requirements and the Goal's Definition of Done. Obtain the independent reviewer's actual findings against the baseline-to-final diff and evidence. Delegate and verify substantive fixes. Do not mark a checkpoint accepted merely because code exists or an agent says it finished.

Commit all intended task changes and final records on the same branch. Inspect working-tree status, verify the baseline's direct parent and that the final HEAD descends from `parent_tip_sha`, then attempt the final ordinary push. Preserve unrelated dirty user files and report them accurately.

Capture the exact final HEAD **after the last commit** as `final_tip_sha`. Put it in the final response and available execution queue. The committed ledger identifies the final checkpoint and handoff procedure; do not create an endless series of commits trying to store a commit's own hash inside itself.

Your final report must include:

1. Completed milestones/checkpoints and the concrete user workflows delivered.
2. Important implementation decisions, relevant changed paths and justified dependencies.
3. Actual tests/build/lint/review results, native UI evidence and scale observations; explicit pending verification and remaining limitations.
4. Previous `parent_branch` and exact `parent_tip_sha`, current task branch, `baseline_sha`, significant checkpoint SHAs, exact `final_tip_sha`, real push disposition and final working-tree state.
5. This explicit handoff: **The following Goal must create its fresh child branch directly from this Goal's exact `final_tip_sha`, not from `main`/`master`, an older ancestor or a stale remote tip. No intermediate merge, rebase, squash or cherry-pick is needed or permitted merely to advance the chain.**
6. Confirmation that no Git worktrees, auxiliary checkouts, helper clones or agent-specific branches were created.
7. Concise final manual-review recommendations only where a genuine verification limitation remains.

Report incomplete or verification-limited status honestly if required criteria remain pending. Stop when this Goal and its required review/handoff are complete, or at a genuine documented blocker. Do not start optional enhancements, create the next Goal's branch or perform the final integration merge without its separately authorized boundary.

## Invocation using this repository's existing command

Place both documents in the recommended task directory and launch OpenCode from the repository root with `orchestrator` selected and its actual available ChatGPT/OpenAI model verified. The existing `.opencode/commands/kickstart.md` accepts the document paths:

```text
/kickstart docs/plans/ai-context-builder/CODEX_GOAL_AI_CONTEXT_BUILDER.md docs/plans/ai-context-builder/CODEX_KICKSTART_AI_CONTEXT_BUILDER.md
```

If the command is not loaded in the installed runtime, provide this Kickstart directly to the configured orchestrator with the Goal path. Do not invent a different agent or skip required delegation. The slash command's instruction to inspect the checked-out repository does **not** waive Section 1's mandatory fresh child-branch bootstrap.
