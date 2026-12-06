# AI Context v2 wire format — M3-B handoff

The shared renderer can produce this format internally. **Do not enable CLI or GUI publication until M3-B implements and verifies strict recognition.** Tagged output retains its existing grammar and default for legacy callers. The filename need not have an extension; `.txt` is recommended.

## Canonical byte stream

- UTF-8, no leading BOM. Start with the exact `ai_text::GUIDE` bytes (first line `[Code File Wrapper AI Context v2]`). Structural newlines are LF.
- Zero or more `Project overview` blocks, in configured file order. Each is one explicit user-authored input; no input filenames are disclosed. An explicitly supplied empty file produces an empty block.
- One or more source frames, in native `RelativeKey` order. Header: `[Source: <JSON string> <N>]\n`. The JSON string is the native UTF-8 root-relative path (Serde JSON escaping, including control characters and Windows backslashes). Then exactly `N` UTF-8 bytes of rendered source and the literal `\n[End Source]\n`. The framing LF is not part of the body. Non-UTF-8 keys are rejected rather than relabeled.
- Optional `Project summary` block containing the existing v1 summary as factual inventory, not authoritative delivery data. Disabled mode omits this block even with aliases.
- Mandatory `[Delivery]\n`, one compact JSON object line, then one compact JSON object line per selected key in native `RelativeKey` order, then `[End Delivery]\n`. The first object has `selected`, `frames`, `path_only`, `aliases`, `skips`, `original_line_numbers`, `plan_complete`, `complete`, `manifest_evidence_capped`, and `incomplete_manifests`. `frames` includes path-only records; these do not supply implementation. `plan_complete` describes discovery/search; `complete` additionally requires no selected skips and no incomplete/capped manifest evidence.
- Optional `Task instructions` block containing the final composed text, exactly once.
- Exact `ai_text::END`: `[End Code File Wrapper AI Context v2]\n`, then EOF.

Each named block is `[<name>: <N>]\n`, exactly `N` bytes of UTF-8, then `\n[End <name>]\n`. `N` is canonical unsigned decimal with no leading zero except `0`; lengths count **bytes**, not characters or lines. CRLF and embedded marker lines in payloads are data and remain unchanged unless a requested source transform changes the representation.

Delivery rows are exactly one of:

- Frame: `path`, `requested`, `actual` (exact `Detail::label()` values), `fallback` (null or shared transform reason), `excerpt_ranges` (null for full selection, otherwise ordered inclusive `[first,last]` original coordinates), `source_bytes`, `source_lines`, `omitted_bytes`. Byte/line counts exclude framing and generated annotations. `omitted_bytes` applies only within selected coverage; it does not count content outside excerpts. In-frame omission labels describe transform cuts. Original-line annotations are optional and are not source.
- Alias: `path`, `alias` (target path of an emitted equivalent representation; no alias chains).
- Skip: `path`, `skip` (renderer skip reason).

JSON is compact `serde_json` output with lexicographically ordered object keys. See `tests/fixtures/ai-context-v2.txt` for a complete mixed Rust/JavaScript package with a summary, Unicode, marker collisions, an alias and a path-only omission. A separate disabled-summary test covers CRLF and skips.

## Recognition and publication requirements

M3-B must consume the full grammar against bounded input before granting replacement authority. Check exact fixed text, canonical numbers/JSON (including no duplicate or unknown fields), UTF-8 boundaries, checked slice arithmetic, section ordering and cardinalities, required end and EOF. Validate native relative path spelling by round-tripping `RelativeKey`; reject traversal, aliases of spelling, duplicate/out-of-order keys and invalid or unsafe components. Match frame keys one-for-one with frame records, aliases to distinct actual frame keys, and all totals/completeness flags to records. Validate representation/range combinations and summary structural/metadata consistency (reuse v1 rules where applicable; summary never overrides Delivery). Never search for an end label inside a payload. Keep existing v1/legacy recognition unchanged.

Update first-byte, prefix/tail and bounded artifact exclusion paths in catalog, search, guarded source/manifest reads and destination handling. A bounded suspect export probe can exclude but cannot authorize overwrite. Canonical shape recognition is not cryptographic authentication. Keep prior-output preservation, identity, cancellation and replacement bounds. Remove the `publish_plan_checked` gate and headless format gate only with strict recognition integrated; adapt preview and GUI through the same renderer.

## Instruction inputs

Headless composition uses listed built-in rich template IDs (exact) or unambiguous names (ASCII case-insensitive). Literal legacy presets precede rich templates, each in supplied order. File text precedes inline text within a field, separated by two LF bytes; unused nonblank fields append in the shared composer’s labeled order. Rich placeholders expand once, never recursively. `\{{NAME}}` in a rich definition emits literal `{{NAME}}`; unknown or incomplete placeholders fail composition. Presets, overview and supplied field values are literal. Nothing is executed, and no instructions are adopted from source automatically. Inputs are snapshotted afresh each invocation using existing config-relative/launch-relative rules and input guards.
