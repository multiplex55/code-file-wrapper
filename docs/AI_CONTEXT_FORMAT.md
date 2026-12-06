# AI Context v2 wire format

The advanced `context` command defaults to AI text. The GUI offers an opt-in under Output and uses the same renderer for assembled preview and export; project overview files are CLI-only. Tagged output retains its existing grammar and default for the GUI and legacy callers. The filename need not have an extension; `.txt` is recommended.

## Canonical byte stream

- UTF-8, no leading BOM. Start with the exact `ai_text::GUIDE` bytes (first line `[Code File Wrapper AI Context v2]`). Structural newlines are LF.
- Zero or more `Project overview` blocks, in configured file order. Each is one explicit user-authored input; no input filenames are disclosed. An explicitly supplied empty file produces an empty block.
- One or more source frames, in native `RelativeKey` order. Header: `[Source: <JSON string> <N>]\n`. The JSON string is the native UTF-8 root-relative path (Serde JSON escaping, including control characters and Windows backslashes). Then exactly `N` UTF-8 bytes of rendered source and the literal `\n[End Source]\n`. The framing LF is not part of the body. Non-UTF-8 keys are rejected rather than relabeled.
- Optional `Project summary` block containing the existing v1 summary as factual inventory, not authoritative delivery data. Disabled mode omits this block even with aliases.
- Mandatory `[Delivery]\n`, one compact JSON object line, then one compact JSON object line per selected key in native `RelativeKey` order, then `[End Delivery]\n`. The first object has `selected`, `frames`, `path_only`, `aliases`, `skips`, `original_line_numbers`, `plan_complete`, `complete`, `manifest_evidence_capped`, and `incomplete_manifests`. `frames` includes path-only records; these do not supply implementation. `plan_complete` describes discovery/search; `complete` additionally requires no selected skips and no incomplete/capped manifest evidence.
- Optional `Task instructions` block containing the final composed text, exactly once.
- Exact `ai_text::END`: `[End Code File Wrapper AI Context v2]\n`, then EOF.

Each named block is `[<name>: <N>]\n`, exactly `N` bytes of UTF-8, then `\n[End <name>]\n`. `N` is canonical unsigned decimal with no leading zero except `0`; lengths count **bytes**, not characters or lines. CRLF and embedded marker lines in payloads are data and remain unchanged unless a requested source transform changes the representation.

### Source frames with Rust syntax cuts

When actual detail is Compact, Outline, or Public interface and `omitted_bytes` is nonzero, the source body uses the following records. Public interface retains its fixed introductory note before the first record.

- `[Retained: F L N]\n`, exactly `N` UTF-8 bytes, then `\n[End Retained]\n`. `F` and `L` are first and last original physical line coordinates. The payload is the unchanged original slice, plus an exact `[L<line>] ` prefix on each included physical line (including partial lines) if annotations are enabled. Prefixes and framing are not source bytes.
- `[Omitted: F L N lf|partial reason]\n` describes a syntax cut with `N` omitted source bytes and the inclusive original coordinates `F L`. Use `lf` when that cut ended with LF, otherwise `partial`, including an unterminated final line. `reason` is the exact renderer reason allowed for that detail mode. No cut payload follows.
- With excerpts, each selected range is `[Excerpt: F L]\n`, its retained/cut records, then `[End Excerpt]\n`; every nonempty gap outside selected ranges is `[Outside excerpts: F L]\n`. Whole-file selection has no excerpt wrappers or outside-range records.

Within each selected span, the next record starts on the preceding record's last line if it ended midline, or the following line if it ended with LF. A retained payload can contain literal record headers and terminators; only its length establishes its boundary. Delivery totals count retained raw bytes and distinct retained original lines, and sum the cut byte counts; outside-excerpt gaps do not count as cuts. Source bodies without syntax cuts keep their existing framing.

Compact cuts contain only whole blank lines between parsed Rust items. A whole-file Compact view with cuts starts and ends with a retained record, and two Compact cuts cannot be adjacent within a selected span. An excerpt may consist solely of one Compact cut.

Delivery rows are exactly one of:

- Frame: `path`, `requested`, `actual` (exact `Detail::label()` values), `fallback` (null or shared transform reason), `excerpt_ranges` (null for full selection, otherwise ordered inclusive `[first,last]` original coordinates), `source_bytes`, `source_lines`, `omitted_bytes`. Byte/line counts exclude framing and generated annotations. `omitted_bytes` applies only within selected coverage; it does not count content outside excerpts. In-frame omission labels describe transform cuts. Original-line annotations are optional and are not source.
- Alias: `path`, `alias` (target path of an emitted equivalent representation; no alias chains).
- Skip: `path`, `skip` (renderer skip reason).

JSON is compact `serde_json` output with lexicographically ordered object keys. See `tests/fixtures/ai-context-v2.txt` for a complete mixed Rust/JavaScript package with a summary, Unicode, marker collisions, an alias and a path-only omission. A separate disabled-summary test covers CRLF and skips.

## Recognition and publication requirements

Verified replacement consumes the full grammar against bounded input (64 MiB for AI text). The recognizer requires the exact guide, canonical lengths and JSON (no duplicate or unknown fields), UTF-8 boundaries, section ordering and cardinalities, and exact end with EOF. It round-trips native `RelativeKey` spelling, checks ordered unique frame and delivery keys, requires direct aliases to emitted frames and checks delivery totals and completeness. Summary uses the v1 metadata grammar and must agree with Delivery; it never overrides it. Length framing allows payloads to contain marker-like text and does not use a search for the ending label.

For exclusion only, catalog and guarded reads treat the exact first marker line at byte zero as an artifact signature even if the rest is malformed or too large to inspect. The marker alone never authorizes verified replacement. Canonical shape recognition is not cryptographic authentication, and cannot independently confirm what was in omitted source. Preview uses existing bounded work and retention limits; its retained pages are a prefix of export bytes.

## Instruction inputs

Headless composition uses listed built-in rich template IDs (exact) or unambiguous names (ASCII case-insensitive). Literal legacy presets precede rich templates, each in supplied order. File text precedes inline text within a field, separated by two LF bytes; unused nonblank fields append in the shared composer’s labeled order. Rich placeholders expand once, never recursively. `\{{NAME}}` in a rich definition emits literal `{{NAME}}`; unknown or incomplete placeholders fail composition. Presets, overview and supplied field values are literal. Nothing is executed, and no instructions are adopted from source automatically. Inputs are snapshotted afresh each invocation using existing config-relative/launch-relative rules and input guards.
