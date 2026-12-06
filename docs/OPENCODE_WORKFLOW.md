# OpenCode setup — Code File Wrapper

## Install and verify

Copy the archive contents into the repository root after backing up the existing `AGENTS.md`, `.opencode/` and `opencode.jsonc`. Merge unrelated custom configuration instead of deleting it. Do not put the root configuration inside the agents directory. Keep one active root OpenCode configuration; avoid conflicting `opencode.json` and `opencode.jsonc` settings. Existing global configuration can also affect agent behavior. This package targets current OpenCode V2 syntax (`permissions`, `shell`, `subagent`, and `provider/model#variant`), as documented at https://opencode.ai/docs/agents/ and https://opencode.ai/docs/permissions/.

Launch OpenCode from the repository root. If needed use `/connect`, choose OpenAI and the ChatGPT sign-in method appropriate for your account, then `/models`. Confirm the exact model IDs and supported reasoning variants before using all roles. The included model identifiers come from the original Multi Launcher project, not a live inspection of your account. If unavailable, replace the affected agent `model:` fields and root `model` with actual supported IDs/variants. The session model can be selected independently of the primary agent; confirm the orchestrator uses Sol Low in the new session.

Start a fresh session with `orchestrator` selected. Ask it to delegate a read-only question to `explorer` and return the child's result, then ask it to delegate to `planner`. Inspect child sessions and their actual reports. Verify model selection, read-only behavior, permissions and routing before a large implementation. Do not interpret a textual claim as proof of a child invocation. This archive has not been executed against your local OpenCode installation.

## Commands

- `/plan-milestones <request or goal path>`: produce read-only implementation handoffs.
- `/kickstart <goal and checkpoint paths>`: execute an approved goal through specialists.
- `/review-milestone <scope and evidence>`: request independent review.
- `/checkpoint <additional instructions>`: finish at a safe checkpoint and record where to resume.

For a normal small request, ask the orchestrator to implement it using the appropriate specialist. For a large goal, explicitly approve the scope and whether local commits or pushes are authorized. Use a dedicated `docs/plans/<goal>/` directory for persistent planning and progress records. The package intentionally does not prescribe a particular feature implementation goal.

## Permissions and differences from Codex

OpenCode permission rules are not a Codex workspace-write sandbox. Shell commands run with the host user's authority, and directory inference is best-effort. Review prompts before approving shell access, especially broad patterns. The orchestrator's edit tool is limited to `docs/plans/`; application edits are delegated. Read-only specialists deny the edit tool and use a restricted shell allowlist for inspection. Workers deny common Git mutation commands; the orchestrator coordinates commits. Routine Cargo checks are allowed, but the single active Cargo process and one source writer are prompt-enforced coordination rules, not process-level mutexes. No automatic push, force push, service-tier setting, native Computer Use integration or Codex-specific six-thread ceiling is assumed. Other global plugins and saved approvals may affect access. Only use approved services for proprietary source.
