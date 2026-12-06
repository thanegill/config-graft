# `config-graft` — three-way reconcile for app-owned JSON, plist, YAML, and TOML files

Declaratively reconcile a managed *subset* of a JSON, plist, YAML, or TOML file into a file the application also writes to, using a last-applied snapshot as the merge base — i.e. `kubectl apply`'s three-way merge, scoped to a single local file. The merge engine is format-agnostic; see §5a for the supported formats.

---

## 1. Purpose & motivation

Config files like `claude_desktop_config.json` are **co-owned**: a tool (Nix/home-manager) wants to declare some keys, while the app itself writes others (auth tokens, UI state). A plain overwrite destroys the app's keys; a plain deep-merge can never *remove* a key the declarer stopped managing. `config-graft` solves both by doing a three-way merge against a stored snapshot of "what we declared last time."

## 2. Concepts

| Term        | Role                                                | kubectl analogue            |
| ----------- | --------------------------------------------------- | --------------------------- |
| **TARGET**  | the live file on disk; read and written in place    | the live object             |
| **DESIRED** | the config we want to apply (a subset)              | the new Resource Config     |
| **BASE**    | snapshot of the DESIRED we applied last time        | `last-applied-configuration`|

The caller is responsible for persisting BASE between runs (e.g. as a file in the previous generation). The tool only reads it.

## 3. CLI interface

### Synopsis

```
config-graft <FORMAT> [OPTIONS] <TARGET> <DESIRED> [BASE]
config-graft <FORMAT> [OPTIONS] --base <BASE> <TARGET> <DESIRED>
```

`<FORMAT>` is a required subcommand: `json`, `yaml`, `toml`, `plist`, or `directory`. It selects the format for the whole run (§5a) and determines which options are available — each subcommand exposes only the options that apply to it (so an unsupported option/format pairing is a usage error, exit 2). The `directory` subcommand makes TARGET/DESIRED/BASE *directories* rather than files (§5b).

### Arguments

- `TARGET` — path to the file to reconcile, in place. Created (with parents) if absent. With the `directory` subcommand it is a directory tree (§5b).
- `DESIRED` — path to the managed config. Must be a valid JSON object / plist dictionary / YAML mapping / TOML table (or, with the `directory` subcommand, a directory).
- `BASE` — path to the previous snapshot. Optional; absent/empty/invalid ⇒ no pruning (first-run behavior). An invalid one, which is there but cannot be read as the format's mapping, is reported on stderr (see *Diagnostics*).

### Options

- `--base <PATH>` — alternative to the positional BASE. Giving both is a usage error (exit 2), even when one of them is empty.
- `--no-prune` — deep-merge only; never delete keys, array elements or keyed records (ignore BASE for removals). An element the user removed from TARGET still stays removed. In directory mode, ignoring BASE for removals covers a type change too: replacing a directory with a file or symlink is always refused, even an empty one, since the directory itself would be removed (§5b).
- `--stdout` — write the result to stdout; do not modify TARGET. With `--check` it still prints the result, and the exit code says whether TARGET would change. Byte-format subcommands only (a tree has no single byte stream, so the `directory` subcommand does not expose it).
- `--follow-symlinks` — when TARGET is a symlink, write the file it resolves to (§8). Reading always follows the link; this governs only the write. Byte-format subcommands only (directory mode has its own symlink semantics, §5b).
- `--diff` — print a human-readable, leaf-level diff of the changes; an empty object counts as a leaf in this listing (not for prune), so one added or removed shows as `{}`. Key-paths use the format's separator: `.` for JSON/YAML/TOML, `:` for plist (PlistBuddy) — same as the array conflict warning, except that `--diff` labels quote only an empty key (`""`); they never carry a selector, so a key holding `[` is shown as written.
- `--check` — exit non-zero if applying *would* change TARGET; leave TARGET untouched (CI / idempotence). A TARGET in another layout than config-graft writes, but already holding the result, is not a change (§8).
- `--indent <N|tab>` — output indentation (default: 2 spaces). **`json` subcommand only**.
- `--merge-key <[PATH=]FIELD>` — identify object-array elements by a field so keyed records are merged in place instead of matched by whole value (see §5). `FIELD` / `f1,f2` (candidate fields, first present wins) applies to any object-array; `PATH=FIELD` scopes it to the array at `PATH` — its full path from the document root, segments joined by the format separator (`.`, or `:` for plist), each key written unquoted. A scope that names no array in any input is reported (see *Diagnostics*). Repeatable. Byte-format subcommands.
- `--plist-format follow|xml|binary` — which encoding plist output is written in. `follow` (the default) keeps whatever the target already is; `xml` and `binary` force. **`plist` subcommand only**.
- `--manage-root` — also reconcile the TARGET directory's *own* attributes (mode/owner/xattrs), not just its contents. **`directory` subcommand only**. Off by default (§5b).
- `--no-owner` — don't reconcile file/directory ownership (uid/gid); leave it to the filesystem. **`directory` subcommand only**. Owner is managed by default (§5b).
- `--xattrs <all|safe|none>` — which extended attributes to reconcile: `all` (default), `safe` (a conservative allowlist that skips privileged/system namespaces — Linux `security.*`/`system.*`/`trusted.*`, macOS `com.apple.*` system attrs), or `none`. **`directory` subcommand only**. Out-of-scope xattrs are neither captured nor removed — they're left as-is (§5b).

### Exit codes

- `0` — success.
- `1` — runtime error (DESIRED unreadable/invalid, TARGET unwritable or rewritten by another process during every pass (§8), I/O). That includes `--diff` or `--stdout` output that cannot be written, such as to a closed pipe; a failed `--diff` stops the run before anything is written. Warnings and error messages that cannot reach stderr are dropped and change nothing.
- `2` — usage error (bad args; emitted by the arg parser).
- `3` — with `--check`: a change is pending (TARGET differs from the reconciled result).

`--check`'s distinct code lets activation scripts detect drift.

## 4. Algorithm

Given parsed objects `target`, `desired`, `base` (each defaulting to `{}`):

1. **Compute managed leaf paths** of `base` and `desired`. A *leaf path* descends **only through objects**; arrays and scalars are atomic leaves (see §5).
2. **Determine removals**: leaf paths in `base` not in `desired`.
3. **Prune** each removal from `target` **iff** `target`'s value at that path still equals `base`'s value at that path (don't clobber a value the user/app changed).
4. **Deep-merge** `desired` into the pruned target; on a leaf conflict, `desired` wins. Objects merge recursively; non-objects replace.
5. **Collapse empties**: delete any object left empty solely by step 3 (cascading to parents). An object DESIRED itself declares is kept, so a declared `{}` survives the prune that emptied it. An object TARGET already held empty is kept as well, since step 3 removed nothing from it.
6. Serialize and write atomically (§8).

Keys in `target` that were never in `base` or `desired` are always preserved.

## 5. Merge & type semantics

- **Objects** — merged recursively (the only container that merges).
- **Arrays** — always merged *three-way* against BASE (there is no other array behavior). Ordering builds on the generalized topological sort (GTS) of Schwagerl, Uhrig & Westfechtel, *Sci. Comput. Program.* 113 (2015), [doi:10.1016/j.scico.2015.02.010](https://doi.org/10.1016/j.scico.2015.02.010).
    - **Membership.** An element survives iff it is present in TARGET or DESIRED and was deleted on **neither** branch relative to BASE: a BASE element dropped from DESIRED is pruned (unless `--no-prune`), a BASE element the user removed from TARGET stays removed, and an insertion on either side is kept. Membership is by deep equality and duplicate values collapse, so it is an ordered set, not a bag: a side that holds one value twice loses the repeat, and is **warned** about on stderr (see *Diagnostics* below).
    - **Ordering.** Survivors are ordered *move-aware*. TARGET and DESIRED each ask for every pair of survivors they hold to keep their order, except a pair BASE held in that order and the other branch reversed, which is the other branch's move. This is GTS's edge rule, applied to every pair rather than only to neighbours (where the paper's version loses order once both sides move something), and dropping a branch's order only when the other branch reversed the pair, not when it merely lacks one of the two. So when each side moves a different element both moves land, and an order BASE and a branch agree on is kept unless the other branch moved that pair. Every non-deterministic choice takes a fixed tie-break (earliest position in TARGET, then DESIRED, then insertion order), so output is deterministic and idempotent.
    - **Conflicts.** When the orders asked for form a cycle, the array has a **conflict**: for example each side moved an element across one the other side moved, or one side inserted an element between two the other swapped, or, with no BASE to tell which side moved, the two hold a pair in different orders. The result is still produced deterministically, preferring TARGET's order where nothing else decides: the sort starts from TARGET's order and compares a pair the two sides hold in different orders, with no BASE to tell which moved, TARGET's way, which settles it unless the rest of a cycle forces otherwise. The rest of the array is ordered as if the cycle were not there, so a move elsewhere in it still lands. A warning naming the array's path (format-separated: `.`, or `:` for plist) and every element placed against one of the orders asked for is printed to stderr, so the reorder isn't dropped silently. Conflicts are diagnostic only; they do **not** change the exit code.
    - **No BASE.** Every element is an insertion, so membership is the union of both sides (by deep equality, duplicates collapsed) and nothing is pruned. An element only DESIRED holds goes where DESIRED puts it among the others rather than at the end, and a pair TARGET and DESIRED hold in different orders is a conflict, since nothing says which side moved it.
    - **Value matching.** Elements are matched by whole value by default (well-defined for uniquely-valued elements).
    - **Keyed matching.** `--merge-key` instead identifies object-array elements by a field, so a record whose non-key field changes is *merged in place* (its fields reconciled three-way, like top-level object keys) rather than seen as a delete+insert (a duplicate).
      - `FIELD` (or `f1,f2`: candidates, first present wins) applies to any object-array. `PATH=FIELD` scopes it to the array whose full path from the document root equals `PATH` (segments joined by the format separator: `.`, or `:` for plist), so same-named arrays at different depths (`spec.containers` vs `spec.template.containers`) can take different rules.
      - Because arrays are atomic in this path model, a scope path addresses within one array-free subtree. A matched keyed record is reconciled as its own subtree, so a path is anchored at the document root or the nearest enclosing keyed record.
      - Keying engages only when a key resolves and **every** element of both sides is an object carrying one; otherwise value matching. Membership (prune/keep) and move-aware ordering then run on the keys, except that a record DESIRED dropped is pruned as one value, only while TARGET's record still deep-equals BASE's (§6): a record the app edited is kept whole. Duplicate keys within one side collapse (first wins), warned about on stderr like a duplicate value.
      - A conflict *inside* a merged record (a conflicting reorder of one of its nested arrays) is surfaced too: its path carries a `[field=value]` element selector attached to the array key, e.g. `servers[name="web"].tags` (`servers[name="web"]:tags` for plist).
    - Objects in an array with no key are matched by whole value. An element the app edited is a new value, so where DESIRED changed the same element (or there is no BASE yet) the app's copy and DESIRED's are both kept; where only the app edited it, BASE's copy counts as deleted on TARGET's side and only the app's remains.

  The merge applies only when **both** sides are arrays; an array-vs-non-array always replaces. **Pruning is always atomic**: a managed array dropped wholesale from DESIRED is removed or kept as one leaf (the merge reconciles only *within* an array still present on both sides).
- **Scalars** — DESIRED replaces, *unless the two compare equal*: a value already equal to DESIRED's is left exactly as TARGET has it, so a difference in spelling alone (a JSON `2.5` against a `2.50`) is not a change and `--diff`, `--check` and the write all agree. The sign of a floating-point zero (and of any JSON zero, since JSON has one number type) is part of the value, not of its spelling: `-0.0` and `0.0` are different values, so a declared `-0.0` replaces a `0.0`, the two are separate members of an array, and a managed `-0.0` the app rewrote as `0.0` is no longer the value BASE recorded, so it is not pruned.
- **`null`** — a normal value, not a delete sentinel. Removal is driven by BASE↔DESIRED diffing, not by RFC 7386 null. (JSON/YAML have null; plist/TOML don't.)
- **Type changes** (e.g. object→array at a key) — DESIRED's value replaces wholesale.

### Diagnostics

config-graft is a pass-through for every value it does not manage, so anywhere it changes one anyway, or has to start a write over, it says so on stderr, prefixed `config-graft: warning: ` and naming the key path (format-separated: `.`, or `:` for plist, `/` for a tree). Warnings are **diagnostic only**: they never change the exit code, and they are printed in `--check` and `--stdout` runs too, since those report what a write would do.

Key paths in warnings and refusals:

- a path can point past an array, where nothing is managed: a value in an input's element by its position (`checks[0]:when`, never `checks:when`, a key the file does not have), and a keyed record by its key (`servers[name="web"]`);
- a key that holds a `[` or opens with `"` is shown JSON-quoted (`x."[b]"`), so it cannot read as an element selector and a quoted key cannot be forged;
- an empty key is shown as `""` (`l.""`, as `--diff` shows it), never as nothing between separators;
- a selector field that holds a `[` or `]`, or opens with `"`, is JSON-quoted the same way (`["a]b"=1]`);
- a plain key, a selector field and a `--diff` label are escaped as Rust's `escape_debug` does, so nothing in them can act on the terminal: a control, format, unassigned or private-use character, or a space other than U+0020, shows as `\u{1b}`, and `"`, `\`, `'`, tab, newline and carriage return as `\"`, `\\`, `\'`, `\t`, `\n` and `\r`. A parser's message in a refusal is escaped the same way. A quoted key or selector field, and a selector's value, are JSON tokens, so there JSON's own escaping stands and only what it leaves raw is escaped, JSON-style (`\u0085`).

`--merge-key PATH`, by contrast, takes such a key as written (`x.[b]`), not quoted.

The warnings:

- an array with a **contradictory reorder**, resolved deterministically rather than agreed (see §5);
- an input array holding **the same identity twice** — by value, or by `--merge-key` field — where membership is a set and only the first occurrence can survive (see §5). Counted from what the file held, not from what the reconcile sees: where normalization is what made two elements equal, the loss is reported as a collapse (§5a) rather than as a repeat the file never had;
- a **scoped `--merge-key` whose PATH names no array** in TARGET, DESIRED or BASE, so it applies to nothing: most often a key copied in the quoted form a warning prints. A scope counts as used if it names an array from the document root, or from a record of an array some merge key could match, where the merge starts scopes again. A scope whose array is absent from every input on this run is reported too; that is the accepted cost of catching typos and stale paths. An unscoped `--merge-key FIELD` is never reported;
- a **value the output encoding cannot render**, rewritten on the way to disk: today only a plist `Date` written as XML, floored to a whole second (§5a);
- a byte-format **rewrite that drops one of TARGET's setuid, setgid or sticky bits** (§8). This one names the file rather than a key path, and only a run that writes reports it: `--check`, `--stdout` and an unchanged result leave the file's mode alone;
- a **BASE that is there but cannot be used**: it does not parse, its root is not the format's mapping, or it cannot be read; in directory mode, also a BASE that is not a directory or holds an entry a read refuses (§5b). The run reconciles without it, so nothing is pruned. This one names the file (or the entry in a BASE tree) rather than a key path;
- a byte-format TARGET that **changed between the read and the write**, or was found emptied after an earlier pass read content, so that pass wrote nothing and the run starts over from the new contents (§8). This one names the file too, and likewise only a run that writes can report it.

## 5a. Formats

The engine runs on an internal value model; each format has a codec that maps its native value type ⇄ that model. Reconciliation is **homogeneous** — one format governs TARGET, DESIRED, BASE, and output — so a run is never a cross-format conversion. The format is selected by the subcommand (`config-graft json|plist|yaml|toml|directory ...`); there is no extension inference.

- **JSON** — objects, arrays, strings, numbers, booleans, `null`. Output is pretty-printed per `--indent`, key order preserved (§8).
  - **Spelling.** A number that is **not an exact 64-bit integer** is held as its **source literal** and re-emitted verbatim, so a high-precision decimal, an integer past `u64`, and an exponent beyond `f64`'s range all round-trip unchanged. (An `f64` would shorten the first, turn the second into `1.2345e29`, and reject the third outright, refusing the whole run.) Every spelling reaches disk as written, an exponent's included: `1e1`, `1E2` and `1e400` round-trip byte for byte, because the parser stores a number lexically rather than through an `f64`.
  - **Comparison.** Numbers compare by the **value** their literal denotes, not its spelling, so `0.10`, `0.1` and `1e-1` are one number: a DESIRED spelled differently from TARGET is not a change, and pruning still recognizes an untouched value. A negative zero (`-0`, `-0.0`, `-0e5`) is a different number from `0` or `0.0`.
  - **The cost.** Value comparison has a price: an integer and a float literal denoting the same value are also one number, so a DESIRED of `8080` cannot rewrite a TARGET's `8080.0`. JSON has a single number type, but many consumers do not (a Go `json.Unmarshal` into an `int`, or a `"type": "integer"` schema, rejects `8080.0`), and config-graft has no way to write the integer spelling for them. Distinguishing the two would mean a value the app respelled no longer prunes, which is the more common case by far.
  - **Nesting** is capped at **512** containers. A deeper document is **refused** (exit 1, file untouched), unreadable in the same way a syntax error is (§7), because the recursion needed to reconcile it would overflow the stack and abort the process. The cap sits an order of magnitude below the depth at which the deepest path in a run (nested arrays through the array merge) actually runs out of stack.
- **plist** — dictionaries, arrays, strings, integers, reals, booleans, and the plist-only scalars **`Date`**, **`Data`**, and **`Uid`**. plist has no `null`. The engine treats every non-dictionary value as an atomic leaf, so these exotic scalars **round-trip losslessly** without the engine understanding them (the one exception is date precision on the XML write path, below).
  - **Encoding.** Reads accept **both XML and binary** plist. Output **keeps the encoding the target already has** (`--plist-format follow`, the default): binary stays binary, XML stays XML, and a target that is absent, empty, or neither is written as canonical XML. Re-encoding a whole file is the least minimal write there is, and on macOS it is the one that loses data: Preferences are binary, so rewriting one as XML floors every date the app owns and puts its own bytes out of reach. `--plist-format xml` and `--plist-format binary` force an encoding, overriding what the target is.
  - **Binary-only values.** Some values cannot be expressed in XML at all, such as a string containing a character illegal in XML 1.0 (e.g. the ESC `0x1B` separators in `NSUserKeyEquivalents`). config-graft reads them from either encoding, but only a **binary** write can introduce one (in the sense below), which `follow` already gives a binary target. An XML target that already holds one passes it through with a warning (see *XML-illegal characters* below).
  - **An XML run carries dates at one-second resolution.**
    - CFPropertyList's XML parser accepts only `YYYY-MM-DDTHH:MM:SSZ`, so a `Date` is floored to a whole second, and each floored date is reported on stderr (see *Diagnostics*). A sub-second component is the norm for a date read out of a **binary** plist (where dates are `f64` seconds since 2001, as `defaults export` produces), so passing such a date through unchanged would emit XML that `plutil`/`defaults import` reject.
    - The floor is applied **on read, to all three inputs** (TARGET, DESIRED, BASE), not just to the bytes leaving the writer. Pruning removes a managed key only while TARGET still equals BASE, so flooring one side alone would strand every managed date key permanently, and `--diff` would report a change that `--check` refuses to make.
    - A floor that conflates values an input distinguished, where the reconcile then keeps fewer of them, is **reported on stderr**: two instants under a second apart become one value, and array membership is a set, so one is dropped. It is a warning rather than a refusal because the same normalization is what keeps TARGET comparable to BASE. It is judged against the result, so an array absent from DESIRED says nothing; one both inputs hold does, whether the two instants sat in one input or one each.
    - It is judged over the array's **elements**, by what the reconcile matched them by: a date anywhere inside an element counts, so two dicts in an array of dicts (what `defaults export` produces most often) that differed only in a sub-second date are reported as one, while two elements that still differ elsewhere are not.
    - Under `--merge-key` an element is matched by its key, so two records whose keys the floor made equal are reported as a collapse too (the merge folds them into one record), naming the key they now share (`held 2 keys that normalizing made [id=<date ...>]`). The check follows the merge into each record both sides hold, so a collapse in an array inside one is reported at `servers[name="web"]:tags`.
    - An array inside an element is never combined with anything, so nothing is judged there, and a path the result no longer holds is a prune rather than a collapse.
    - The check compares how many distinct values the inputs held with how many copies the result keeps, without BASE, so it can over-report where a prune would have dropped some of the conflated elements anyway, and under `set`, which keeps TARGET's own repeats, it can miss a DESIRED value lost to them.
    - A repeat the file genuinely held is still reported as one (*Diagnostics*), counted as the most times any one original value occurs, since the floor's own share of the equalities is the collapse.
    - A date outside the years an XML plist can render (0 to 9999) is **refused** (exit 1) when read for an XML run: the writer panics rather than erroring on one, so it is caught before anything tries to render it.
  - **XML-illegal characters.** An XML run **refuses** (exit 1, target untouched) a string or key **this run would introduce** holding a character an XML plist cannot carry at all: a C0 control other than tab, newline or carriage return (e.g. the ESC `0x1B` separators in `NSUserKeyEquivalents`), or one of the non-characters U+FFFE and U+FFFF. macOS's own parser tolerates those characters, so emitting them would produce a file that loads there and is invalid to every conforming parser.
    - The check is against what the target already holds, so a value the app itself wrote is **passed through, not refused**; otherwise a run that changes nothing would fail on a file macOS produced, and `--check` could not report on it either. Writing one through does leave a file no conforming parser accepts, so each is **reported on stderr** (see *Diagnostics*).
    - Pre-existence is judged by *position*: a value still at the place the file had it is one this run did not put there. Licensing is then by value, so moving such a value to another key introduces nothing. But if the target's own copy is pruned, nothing carries over and the byte becomes this run's alone, which is refused.
    - The pass-through applies only when the target is **already XML**. Rewriting a binary plist as XML emits every byte anew, so nothing in it counts as already written and an unrepresentable value there is refused.
    - A target counts as XML when, after an optional byte-order mark, it opens with `<?xml`, `<!DOCTYPE` or `<plist`, with any number of XML comments and processing instructions allowed ahead of that, since both are well formed and every plist parser reads them. An unterminated comment, and anything else, counts as not-XML and carries nothing.
    - The refusal names the key with the offending byte escaped, and says when the target was in no position to license the value: that it is a binary plist, or that it was not recognized as XML. The two are distinguished because only one of them is fixed by dropping `--plist-format xml`.
    - A **carriage return** is written as the character reference `&#13;`, which is exempt from the literal-CR-to-line-feed normalization XML 1.0 §2.11 requires, so it round-trips.
  - **Binary writes.** A binary write disables the floor and carries every case above, including an out-of-range date, unchanged.
  - **Truncation.** An XML plist that opens a `<plist>` element and ends before its `</plist>`, as a file cut off mid-save does, is **refused** (exit 1, file untouched) even when every value is there, as macOS's parser refuses it. After `</plist>` only whitespace, comments and processing instructions may follow. A document with no `<plist>` element (a bare `<dict>`) has none to close.
  - **Nesting** is capped at **512** containers, as for JSON, and a deeper document is **refused** (exit 1, file untouched) in either encoding. Binary carries its nesting in the object table rather than in delimiters, so the depth is measured on the parsed document, which is then taken apart without recursing.
- **YAML** (1.2, via `saphyr`) — mappings, sequences, strings, integers, floats, booleans, `null`.
  - **In-place edits.** Unlike JSON/plist, an existing target is *not* normalized: config-graft edits the original file text in place, so **comments, blank lines, quoting, and indentation are preserved** on every region it doesn't change. Lines it adds or re-renders end in CRLF when most of the file's lines do, LF otherwise. A leading UTF-8 byte-order mark is not part of the document and is kept. Only an empty/first-apply target is written canonically.
  - **Scalar values** are replaced in place, keeping the key line's comment and an anchor on the value; a tag on the value is dropped, since it could retype the new one (`!!str`). A block scalar (`|`, `>`) is replaced from its header through its last line of content, keeping a comment after the header and any blank lines after it. An empty value (`k:`, `k: &a`, `k: !!str`, `k: |`) takes the new value after its `:`, in place of any anchor, tag or header there; an explicit `? key` with no `:` gets a `: value` line below the key. A block scalar whose header is not on its `:`'s line is refused.
  - **Flow mappings.** A key added to a flow mapping (`{a: 1}`, or JSON read as YAML) whose closing `}` is on the line its last entry ends on is written inside the braces, after that entry and before any trailing comma, in flow form: a mapping or sequence value as `{...}` or `[...]`. It follows the mapping's own style: the colon is copied from the last entry and the comma from the separator before it (`: ` and `, ` where there is nothing to copy, or `,` beside a colon with nothing after it, as in minified JSON), and when the last key is double-quoted, every new key and string is too, with `null` for a null. A `:` with nothing after it is copied only after a double-quoted key, since after a plain key it would read as part of the key. A value changed in a flow mapping, on one line or several, is written in that style too, in flow form in place of the old value, so JSON read as YAML stays JSON: a scalar, a sequence that gains or loses elements, a sequence or mapping emptied or filled, or a value of another type. Only the old value's text is replaced, from its first tag on the value's line, if it has one, through its end, so the rest of its line is kept, and so is an anchor written before any tag, as on a scalar; the old sequence or mapping itself is rewritten whole, on one line, and any comment inside it is lost, as for a changed block sequence. A flow mapping closed on a later line, or one whose closing line a removed entry takes, gets the key on a line of its own after its last entry, as a block mapping does; in the first case that is refused unless the entry ends in a trailing comma.
  - **Strings.** A string config-graft writes, as a key or a value, is double-quoted whenever its plain form could read back as anything but that string, under YAML 1.2 or YAML 1.1 (PyYAML, go-yaml v2, Psych): a bool or null word in any letter case (`yes`, `oFf`, `y`, `null`, `~`), a number or date shape (`0o644`, `+.inf`, `0b101`, `1_000`, `0_x1f`, `1:30`, `2001-01-01`), or one holding a character YAML only allows escaped, that YAML 1.1 reads as a line break (U+0085, U+2028, U+2029), or a U+FEFF, which a reader drops as a byte-order mark at the start of the file. Inside the quotes such a character is a `\uXXXX` escape, which JSON shares. A first apply is checked to read back as the intended result too, so a string that still came back retyped is refused rather than written.
  - **Floats.** A float is written with the shortest digits that read back as the same float, with a `.` in the mantissa and, when there is an exponent, an explicit sign on it (`1.0`, `1.0e+300`), or as `.inf`, `-.inf` or `.nan`. DESIRED's own spelling of it is not kept, and neither is TARGET's in an entry config-graft rewrites (a sequence that changes is rewritten whole); an entry it leaves alone keeps TARGET's text.
  - **Refusals.** To guarantee in-place editing is safe, config-graft edits only the well-behaved subset and **refuses (exit 1, file untouched) rather than risk corruption** on custom tags, multi-document streams, non-string keys, or a non-mapping root. Every write is verified to round-trip back to the reconciled result before it lands. A refused write says why and, where it can, at which key path: for a write that would not round-trip, the first key at which the written text reads back differently.
  - **Anchors and aliases** in TARGET are kept as written wherever config-graft does not re-render the entry. An entry it re-renders (a changed sequence, a scalar turned into a collection) is written expanded: its anchors are dropped and its aliases replaced by their values. A value changed in a flow mapping is written expanded too, except that an anchor on the value itself is kept, as on a scalar. An alias can be replaced or pruned whatever it refers to, but an alias to a non-empty mapping or sequence cannot be edited inside. An anchored node can be edited while no alias left in the file refers to it. An edit that would change what a remaining alias resolves to, including changing or removing the anchored node, is refused (exit 1, file untouched); nothing detects anchors up front, so it is the write's round-trip and edit-range checks that catch it. DESIRED and BASE are read with aliases resolved, so what they contribute is written expanded.
  - **Empty-looking targets.** A target holding nothing but comments, or a bare `---` document marker, is an empty mapping rather than a refusal: its text is kept and the managed keys are appended after it. An explicit `null` (or `~`) root is still not a mapping, and neither is a `---` closed by an explicit `...`.
  - **Integers** are 64-bit. An integer literal outside that range (`9223372036854775808`, `0x8000000000000000`) is **refused** (exit 1, file untouched) with its key path named, rather than read as the nearest float or, in hex or octal, as a string. Quoted, it is a string as usual.
  - **Nesting** is capped at **512** containers, as for JSON, with an alias counted as deep as the node it names; a deeper document is **refused** (exit 1, file untouched).
  - `--indent` does not apply.
- **TOML** (via `toml_edit`) — tables, arrays, strings, integers, floats, booleans, and date-times (treated as atomic leaves, round-tripping losslessly). TOML has no `null`.
  - **In-place edits.** Like YAML, an existing target is *not* normalized: config-graft mutates the original document in place, so **comments, blank lines, and formatting are preserved** on every region it doesn't change. A write keeps the line endings of a file that is all CRLF or all LF. A file that mixes them is written with the ending most of its lines have (LF on a tie), because the TOML editor normalizes every line ending; a CRLF inside a multi-line string is kept as written, and any other line break there takes that majority ending. A run that changes nothing leaves any target byte-identical, and a leading UTF-8 byte-order mark is kept. Only an empty/first-apply target is written canonically (idiomatic `[section]` tables).
  - **Refusals.** Every write is verified to round-trip back to the reconciled result, and config-graft **refuses (exit 1, file untouched) rather than risk corruption** on an edit it can't make safely. The refusal says why and, for a write that would not round-trip, the first key at which it reads back differently.
  - A TOML document's root is always a table, so a desired TOML file that parses is always a valid mapping.
  - **Nesting** is bounded by the TOML parser rather than by config-graft: a value nested 80 arrays or inline tables deep below its key is **refused** (exit 1, file untouched) as not valid TOML.
  - `--indent` does not apply.

## 5b. Directory mode (the `directory` subcommand)

Instead of a single file, TARGET / DESIRED / BASE are **directory trees**, and config-graft reconciles *which files exist and their contents* — the same three-way merge, one filesystem level up. It is opt-in (you request it with the `directory` subcommand). The tree maps onto the same value model as every other format:

- a **directory** is the map/object shape (the container that merges). It also carries its **own metadata** (mode/owner/xattrs), reconciled the same way a file's is.
  - The **root** directory (the target you point at) is the exception: by default its own attributes are left alone, so config-graft never chmod/chown's the directory you aim it at, only what lives inside.
  - `--manage-root` reconciles the root too. That is useful when you own the whole tree; note that a DESIRED tree owned by another user (e.g. a Nix store path) then needs privilege to apply.
- a **regular file** is an atomic leaf carrying its whole contents **and its metadata** (see below). config-graft never merges *within* a file, and a metadata-only change counts as a change.
- a **symlink** is an atomic leaf carrying its target. It is **never followed** (a symlink to a directory is a leaf, not a directory), and dangling links are fine. Symlinks carry no metadata.

**Contents.** A file's contents are held as a **content handle** (length + SHA-256 digest + source path), not loaded into memory, so the tree costs O(number of files), and bytes stream straight from the source to the destination on write. A TARGET file is opened only when DESIRED has an entry at its path, or BASE does and pruning is on (BASE's contents decide only what is pruned): any other file is the app's, which the reconcile passes through untouched, so its contents are never read. An app file the caller can't read (a `0000` lock file, a root-owned file left by `sudo`) therefore doesn't stop a run, while an unreadable managed file refuses it (exit 1, nothing written).

**Metadata** is a generic, filesystem-agnostic map of `name → value`, so new attribute kinds need no type change.

- Tracked by default: **mode** (permission bits, incl. setuid/setgid/sticky), **owner** (`uid`/`gid`), and every **extended attribute** the OS reports.
- All of it is part of the file's identity: two files are equal only if content *and* every tracked attribute match. A metadata-only change is therefore a change and shows up in `--diff`: the attribute summary is rendered per file and per directory, so mode/owner/xattr drift is visible, not just content. An extended attribute appears as `name=` plus the first 8 hex digits of its value's SHA-256.
- The default is **manage everything, opt out**: `--no-owner` drops uid/gid from both read and apply, and `--xattrs <all|safe|none>` narrows which extended attributes are in scope (`all` is the default; `safe` skips privileged/system namespaces; `none` ignores xattrs entirely). Attributes outside the active scope are left exactly as they are: neither captured into the tree nor removed on apply.
- Reading extended attributes is best-effort: a filesystem that doesn't support them contributes none.
- **Applying** metadata is strict. A file's attributes are set on its temp file *before* the atomic rename, and any failure (e.g. no privilege to `chown`, or a filesystem that can't store an xattr) **refuses the run** (exit 1) rather than leaving a partially-attributed file; that file is left as it was. A directory's own attributes are set in place, so a directory whose attributes fail can keep the ones set before the failure (§8). Either way, entries the run wrote before it stay written: the apply is not one transaction (§10), and a re-run completes it once the cause is fixed. A setuid, setgid or sticky bit the system drops without an error refuses the run too, as `chmod` drops setgid when the entry's group is one the caller isn't in: the entry would differ from DESIRED on every run. Only a run that writes notices the drop; `--check` reports the entry as changed on every run. A byte-format rewrite writes the file without the bit and warns instead (§8), since there the mode is carried over from TARGET rather than managed.
- In-scope xattrs present on the target but absent from DESIRED are removed, so xattrs converge.
- A `chown` to the caller's own uid/gid is skipped (it would be a no-op), which avoids a gratuitous privilege requirement in the common case. A DESIRED tree owned by a *different* user (e.g. a Nix store path owned by root) still needs privilege to apply: run as that owner, keep ownership matching the target, or pass `--no-owner`.

**Reads** do not follow symlinks inside the tree, and they **refuse (exit 1, nothing written)** on:

- a FIFO/socket/device;
- a non-UTF-8 filename;
- a tree nested past an internal depth limit (a stack-overflow guard);
- a managed TARGET file (see **Contents**) that can't be read.

A TARGET that exists but is not a directory is a hard error, unlike the single-file coerce-to-empty rule: config-graft won't silently treat a plain file as an empty tree and delete it. Entries whose names use config-graft's reserved temp-file prefix (`.config-graft-tmp.`) are ignored on read, so a leftover temp file from an interrupted apply is never ingested, diffed, or pruned.

**Names TARGET would store as one file.** Engine keys are exact strings, but a filesystem may store two of them as one file: `Foo` and `foo` on a case-insensitive filesystem (the macOS APFS/HFS+ default), or two Unicode normalizations of one name on APFS and HFS+. A run holding such a pair never converges: it rewrites the file every time, is never `--check`-clean, and a case-only rename in DESIRED writes the new spelling and then prunes the old one, deleting the file it just wrote. config-graft asks the filesystem itself, never a guess about how it folds names:

- **A name already on disk.** Before anything is written, a wanted name not already listed in TARGET's directory is looked up there. If it resolves to an entry listed under another name (same device and inode), the run **refuses (exit 1, nothing written)**, whatever the filesystem folds: case, Unicode normalization, or both. `--diff` still prints the change first, and `--check` refuses too. This covers DESIRED `Foo` over TARGET `foo` and a case-only rename.
- **Two new names.** Two wanted names that are both absent from TARGET can't be looked up before either exists, so they are caught only while writing. Before each new entry is created, its path is looked up; if it resolves to an entry this run already created under another name, the run **refuses (exit 1)** at that point. `--check` and `--diff` don't report such a pair, and the first name is already written when the run stops (directory mode is not one transaction, §10). Where the filesystem keeps the names apart, both are written like any other two names.
- **Recovery.** To recover from a refusal, rename the entry on disk to DESIRED's spelling, or drop one of the two names from DESIRED. A pair config-graft cannot see is left in place rather than refused: a BASE `Foo` that TARGET holds as `foo` is not the same key, so dropping `Foo` from DESIRED leaves `foo` behind; remove it by hand.

**Type changes.** Replacing a **directory with a file/symlink** is refused (exit 1) when the on-disk directory holds entries that were never under management (absent from BASE and DESIRED). Deleting it would destroy app-created content, so config-graft stops rather than guess; remove the directory by hand to proceed. The check runs on the tree as read, before anything is written, so the refusal leaves TARGET as it was; `--diff` still prints the change first, and `--check` refuses too. A directory holding only managed entries is replaced normally. Under `--no-prune` BASE is ignored here too, so nothing counts as managed, not even the directory's own attributes, and every such replacement is refused rather than deleted, an empty directory included.

**Writes** are **minimal and in place** (like YAML/TOML, not like JSON's canonical rewrite): config-graft diffs the reconciled tree against the current one and only creates/updates/deletes what changed, so **app-owned files keep their inode and mtime**.

- Each individual file write is atomic (temp-in-same-dir + `fsync` + set attributes + `rename`).
- Each directory is then `fsync`ed once, after its entry changes settle, so those renames are crash-durable. This is best-effort: a filesystem that can't `fsync` a directory doesn't fail the apply.
- A managed directory with a read-only mode is updated the same way: owner-write is lifted only while its entries or its own attributes change, then put back (§8).
- See §8 and §10 for the cross-file-atomicity trade-off.

**Flags.** The `directory` subcommand accepts only `--manage-root` / `--no-owner` / `--xattrs` (which shape the metadata reconcile above) plus the common flags. The byte-format flags don't exist on it: passing `--stdout`, `--follow-symlinks`, `--indent`, `--plist-format`, or `--merge-key` is a clap usage error (exit 2), since a tree has no single byte stream and no arrays.

## 6. Pruning / user-edit preservation (the three-way bit)

A managed key is removed **only** when:

- it was in BASE, **and**
- it is absent from DESIRED, **and**
- TARGET still holds exactly the BASE value (deep-equal).

If the user/app changed the value, it is left intact. With no BASE, nothing is ever pruned.

A `--merge-key` record dropped from an array is held to the same condition, but as one value, as an element matched by value is, not leaf by leaf: it is removed only while TARGET's record deep-equals BASE's, so one the app added or changed a field in is kept whole, managed fields included (§5).

## 7. File handling & robustness

- **Missing (or empty) TARGET** ⇒ treated as `{}` (TARGET becomes a copy of DESIRED, structurally); that is the first apply.
  - Exception: a non-empty YAML or TOML target that can't be edited safely is **refused**, not overwritten (§5a).
  - In directory mode a *missing* TARGET is likewise treated as empty, but a TARGET that exists and is **not** a directory is **refused**, not coerced (§5b).
- **Unreadable TARGET** ⇒ refused. A TARGET that **exists but cannot be read** (it does not parse, or it parses into something that is not a JSON object / plist dictionary / YAML mapping / TOML table) is **refused** (exit 1, file untouched) rather than treated as empty: reconciling it as `{}` would write DESIRED over every key the app owns. An unreadable BASE still just disables pruning, with a warning, since BASE is never written.
- **Empty documents.** An *empty* file is still a first apply. For a format whose empty document is a valid empty mapping (TOML), an empty DESIRED prunes every managed key rather than failing.
  - A YAML file that holds only comments, or a bare `---`, is likewise an empty mapping in every role (§5a). As TARGET its comments are kept. As DESIRED it prunes every managed key. A prune that removes TARGET's last key writes `{}` on a line of its own, after any comments or bare `---` the file keeps but before a document-end `...`, as JSON leaves `{}`: most YAML loaders read a file with no node as null, not as an empty mapping. A TARGET that already holds no node and has nothing pruned is left as it is, and a later run that adds keys to the `{}` replaces it with them.
  - A YAML file of whitespace alone is still absent.
- **Missing/empty/unparseable/non-object BASE** ⇒ pruning disabled (first run). An unparseable, non-object or unreadable one is reported on stderr, since it otherwise looks exactly like a first run and a key dropped from DESIRED is silently never pruned.
- **Invalid DESIRED** ⇒ hard error (exit 1); TARGET untouched.
- Parent directories of TARGET created as needed.
- Files are parsed as the resolved format (§5a); a TARGET that doesn't parse as that format is refused, as above.

## 8. Atomicity & formatting

- Write to a temp file in TARGET's directory, `fsync`, then `rename(2)` over TARGET (atomic; no torn writes), then `fsync` TARGET's directory so the new entry is durable across a crash.
- **Owner and group:**
  - A privileged run (its temp file is created as root) preserves TARGET's owner and group: the temp file is chowned to them before its mode is set, and a chown that fails refuses the write (exit 1, TARGET untouched).
  - An unprivileged run writes the file as itself. **Known limitation:** the rewritten file therefore takes the writer's group as a new file would -- on Linux its primary group (or a setgid directory's), on macOS the directory's -- even when TARGET had another group the writer belongs to, and as a new owner loses setuid and setgid (below).
- **Mode:** preserve TARGET's permission bits, and of its setuid/setgid/sticky bits what an in-place write by this user would keep on this platform. Default `0644` for new files.
  - A rewrite that leaves the file with a different owner (uid or gid), which only an unprivileged run can, clears setuid and setgid.
  - Otherwise a privileged run (euid 0) keeps all three, and an unprivileged one clears setuid, clears setgid (on Linux only when group-exec is set; on macOS always), and keeps sticky.
  - A mode the system will not set (a sandbox refusing setuid/setgid, or chmod silently dropping setgid for a group the writer is not in) is written without those bits rather than failing.
  - Whenever a special bit is dropped, a warning names the file, its old and new mode, and each bit dropped with why: the writer's rule, or the system refusing it.
- **A symlinked TARGET** (its last path component is a link; ancestors are not checked) is read through the link. A write is refused (exit 1) unless `--follow-symlinks` is given, since renaming over the link would replace it with a regular file and leave the file it points at unchanged.
  - The refusal applies only when there is something to write: an unchanged result exits 0, `--check` exits 1 with the refusal when a change is pending, `--stdout` never refuses (with `--check` too, which then exits 3 when a change is pending), and `--diff` prints before the refusal.
  - With `--follow-symlinks` the chain is followed hop by hop: a relative link resolves against its own directory, and a chain longer than 40 links exits 1 as a loop (or sooner, at the read, where the OS's own limit is lower: 32 on macOS). The write lands atomically on the resolved file, with the temp file in that file's directory and the owner and mode rules above applied to that file.
  - A dangling link creates the resolved file only if its directory already exists, so a link into an unmounted volume cannot create a stray directory tree; otherwise exit 1, naming the link and the missing directory.
  - A resolved file that cannot be written fails (exit 1), naming both the link and the resolved path.
- **A write another process made after the read is not overwritten, as far as a rename allows** (byte formats). A run works from one read of TARGET, through the link when TARGET is a symlink: the encoding `--plist-format follow` picks, the reconcile, the comment-preserving edit and the change check all use the bytes it parsed.
  - After the temp file is written, fsynced and given its owner and mode, immediately before the rename, the file the write lands on (the resolved file under `--follow-symlinks`) is read again and compared with those bytes. A missing TARGET is a state of its own: a file appearing where there was none is a change, even an empty one. The comparison is of bytes, not of size, mtime or inode: a same-size rewrite within the mtime granularity is a change, and a file replaced by one holding identical bytes is not.
  - If they differ, the temp file is discarded and the whole run starts over from the new contents, up to 3 passes in all. Each pass that found TARGET changed is reported on stderr, and each prints its own `--diff` and warnings. If TARGET changed during every pass, the run refuses (exit 1) naming the file, and leaves it as the other process wrote it.
  - A later pass that finds TARGET missing or holding only whitespace, after an earlier pass saw it hold something, writes nothing and counts as another change: that is an app caught between truncating its file and refilling it, and reconciling it as a first apply would write DESIRED alone over every key the app owns. Such a pass does no work, so the next one follows at once and usually finds the file still empty: in practice the run refuses rather than waits for the save to finish.
  - A run that writes nothing (`--check`, `--stdout`, an unchanged result) never reads TARGET a second time.
  - This **narrows the window but cannot close it**: `rename(2)` has no compare-and-swap, and apps don't take advisory locks on their config files, so a write that lands between the final comparison and the rename is still lost (§10). Directory mode does not do this (§10).
- Deterministic output: stable key ordering (TARGET order, new keys appended in DESIRED's order; in TOML, `[table]` sections always follow the plain keys, so a new plain key goes before them), fixed indentation, single trailing newline. Running twice with the same inputs is a no-op (idempotent) and `--check`-clean; an unchanged result skips the write entirely.
- **Unchanged is decided by value, not by bytes.** A TARGET whose value, as read, already equals the result is left exactly as it is, in whatever layout it has: compact or differently indented JSON, an Apple plist that shares objects or spells a real `1.0`, duplicate keys in a JSON object or plist dictionary (read last-wins, as most readers do; a reader that rejects them is left with a file config-graft did not make worse). `--check` exits 0 for it and `--diff` prints nothing. Its layout changes only when a value does and config-graft rewrites the file in its own.
  - "As read" is before the XML date floor (§5a): a date the floor would change is a change to the value, so a TARGET holding a sub-second date is rewritten, floored.
  - An explicit `--plist-format xml` or `binary` naming the encoding TARGET is not in (binary for an XML file, XML for a binary one) **is** a change, even for an equal value: it asks for exactly that rewrite. `--check` then exits 3 although `--diff`, which lists values, prints nothing. `follow`, the default, never is a change, and nor is a TARGET in neither encoding (an OpenStep plist, or XML without a recognized prologue, §5a), which is rewritten, in the run's encoding (XML unless `--plist-format binary`), only once a value changes. `--indent` is layout, so it applies only to a file config-graft writes for another reason.
  - `--stdout` always prints the result in config-graft's own layout, even where an apply would leave TARGET's layout alone.
  - A TARGET that is absent or holds only whitespace has no value to compare, so it is written whenever the output differs from its bytes (a first apply).
- **Directory mode (§5b):**
  - Each file/symlink is written atomically the same way, with its reconciled metadata set on the temp file *before* the rename (§5b), so an attribute failure refuses with that entry untouched; entries written before it stay written (§10).
  - A newly-created directory is made with the process umask and then reconciled to DESIRED's mode/owner/xattrs. The per-directory attribute apply is a small sequence of `chmod`/`chown`/`setxattr`, not itself atomic: a crash between them leaves the directory with some attributes applied, which a re-run completes.
  - A directory's own attributes are applied *after* its entries. A managed directory whose mode lacks owner-write (e.g. `0555`, as a Nix store `source` has) gets owner-write lifted only while config-graft creates, replaces or removes one of its entries or changes its own attributes; its mode is then put back, or set to DESIRED's, so a read-only directory can be updated on every run, not just the first. That includes a directory DESIRED dropped that stays because it still holds app-created entries.
  - A directory whose entries and attributes don't change is never `chmod`ed, and one the caller may not `chmod` (another user's) is left to its group and other bits, as before. The root without `--manage-root` is never `chmod`ed, so a read-only unmanaged root still refuses with `EACCES`.
  - If the walk fails while owner-write is lifted, the mode is put back best-effort; a crash in that window leaves owner-write on, which the next run corrects as mode drift. On Linux and macOS a non-root `chmod` clears a directory's setgid bit when the caller isn't in its group, so the lift can drop that bit from such a directory. Putting the mode back then finds the bit gone and refuses the run (exit 1, §5b), rather than leave the directory changed without a word.
  - The *whole-tree* apply is **not one transaction**: a crash mid-apply leaves a partial (though per-file consistent) tree, which a re-run completes idempotently (§10).

## 9. Non-goals

- Not a general diff/patch tool (use `jd`).
- Not RFC 7386 (no null-deletes) or RFC 6902.
- No comment/formatting preservation for **JSON** (canonical pretty-print) or **plist** (canonical XML) once a value changes; JSONC/JSON5 out of scope. (**YAML** and **TOML** do preserve comments/formatting on untouched regions — see §5a.)
- **No cross-format conversion** (e.g. JSON in / plist out) — a run is homogeneous.
- **YAML:** no editing of custom tags, multi-document streams, or non-string keys, nor of a node an alias left in the file refers to, nor inside an alias to a non-empty mapping or sequence (refused, not converted); comments are preserved but not relocated when their key moves, and a mapping the result empties or fills is re-rendered whole, so every comment from its key line through the line its last entry ends on (the key line alone, for an empty `{}`) is lost.
- **TOML:** comments are preserved but not relocated when their key moves; an edit the in-place editor can't make so it round-trips is refused, not forced; a dotted or implicit table the result empties is rewritten as an explicit `[table]` header.
- Does not manage the BASE snapshot lifecycle — the caller stores/rotates it.

## 10. Known trade-offs

- Because removal is snapshot-driven (not null-sentinel), the tool **cannot set a managed key to `null`-meaning-delete**; `null` is a real value. This is intentional and the inverse of RFC 7386's limitation.
- Without `--merge-key`, an array element is matched by its whole value, so when the app edits an element that DESIRED also changes (or there is no BASE yet), the app's copy and DESIRED's are both kept.
- There is no way to own a list wholesale: an element the app adds is kept, and a managed element the app deletes is not restored.
- The sign of a zero is part of a value, so a managed `-0.0` in a file whose app writes it back without the sign (a JavaScript app re-serializing JSON, since `JSON.stringify(-0)` is `"0"`, or Apple's XML plist writer) is rewritten on every run.
- **plist:** an XML run floors dates to whole seconds on read (§5a) — the sub-second component of a date read out of a binary plist is dropped. XML that keeps it is not loadable by CFPropertyList, so this is a lossy read rather than a broken file. A binary target is not an XML run by default, so this is only reachable by forcing `--plist-format xml`.
- **Byte formats: a concurrent write can still be lost**, in a narrower window than the whole run (§8). TARGET is compared with what the run read just before the rename, and the run starts over if it changed, but nothing makes the rename itself conditional: a write that lands between that comparison and the rename is replaced. An app that keeps writing TARGET throughout gets the run refused rather than raced indefinitely. The guard against a file caught empty mid-save covers only retries: a first read that itself catches an app's truncate-then-refill save empty is reconciled as a first apply and can write DESIRED alone, and a partial save that still parses is reconciled as whatever it holds.
- **Directory mode (§5b):**
  - The multi-file apply is best-effort, not transactional (§8): a crash, or a refusal partway through the walk (an attribute that can't be set, two new names stored as one file), leaves the entries written before it in place. Re-run to complete a partial apply.
  - An **empty declared directory** is created *and* is prunable. A directory carries its own attributes as a reserved-key leaf, so even an empty one has a managed leaf path and is removed when dropped from DESIRED (unlike a JSON key whose value is `{}`, which has no leaf path and can't be pruned).
  - For the same reason a directory the app emptied is removed too, once DESIRED drops it and its attributes still match BASE, where an app-emptied JSON `{}` is kept (§4 step 5).
  - Further trade-offs, all intentional. The hardlink, mid-walk I/O and one-file-pair ones are locked by characterization tests (`hardlink_is_broken_on_rewrite`, `eacces_mid_walk_refuses_whole_run`, `new_names_stored_as_one_file_are_refused_while_writing`) so they can't regress silently; TOCTOU and the trust in ancestor path components are documented here with no characterization test:
    - **Hardlinks are not preserved.** A changed file is rewritten via a fresh temp file and `rename`, giving it a new inode; any other name hardlinked to the old inode keeps the old content. config-graft treats each path independently and does not detect or re-link shared inodes.
    - **Read/apply is a two-step, so it's subject to TOCTOU.** The tree is read, reconciled, then applied; a concurrent writer that changes a file between the read and the overwrite can have its change clobbered. One that, after the read, adds an entry to a directory DESIRED replaces with a file or symlink makes the run fail when it removes that directory (exit 1): the new entry stays, but the managed entries beside it are already gone. Point config-graft at a tree no other process is mutating.
    - **An I/O error mid-walk aborts the whole run** (fail-closed): if a directory can't be read (e.g. `EACCES`), config-graft refuses rather than reconcile a partial view of the tree that would look like the unreadable entries were deleted. That holds for a directory the app owns too; only a file's contents are skipped when it is unmanaged (§5b).
    - **Ancestor path components are trusted.** The refusal to follow symlinks applies to entries *inside* the tree; the path you point config-graft at (and its parents) is used as given. Don't aim it through an attacker-controlled symlinked parent.
    - **Whether a pair of names is refused depends on TARGET's filesystem** (§5b). A DESIRED tree holding `Foo` and `foo`, valid on a Linux (case-sensitive) TARGET, is refused on a default macOS one, where the two would be one file, and only once the first of them is written.

## 11. Examples

```sh
# First apply (no base): TARGET gets DESIRED's keys, app keys preserved.
config-graft json config.json desired.json

# Subsequent apply with snapshot: prunes keys we dropped, keeps user edits.
config-graft json config.json desired.json .state/last-applied.json

# Dry-run drift check in CI:
config-graft json --check config.json desired.json .state/last-applied.json || echo "would change"
```

Reconcile example (`a` dropped from DESIRED, `b` user-edited, `appOnly` untouched):

```
TARGET  {"a":1,"b":5,"appOnly":true}
DESIRED {"c":3}
BASE    {"a":1,"b":2}
RESULT  {"b":5,"appOnly":true,"c":3}   # a pruned (==base); b kept; appOnly kept; c added
```

## 12. Test matrix (must-pass)

- **Merge and prune:** Deep-merge wins; target-only keys survive; deeply nested merge; type changes (object↔scalar) replace; prune dropped leaf; prune empties parent; prune keeps an object DESIRED declares empty; prune keeps an object the app already emptied; keep user-edited scalar; a declared `-0.0` replaces `0.0`, and an array keeps both; `null` is a value not a delete.
- **Arrays:** prune dropped list (atomic, no index-shift); prune list empties parent; keep user-edited list; arrays merge three-way in every format (prune BASE element dropped from DESIRED, keep unmanaged TARGET element, append DESIRED insertion, respect user deletion, dedupe, no-BASE union, an unkeyed record edited on both sides kept twice and one only the app edited kept once); arrays merge move-aware (preserve a TARGET move, preserve a DESIRED move, a move on each side both land, an order all three inputs hold kept, combine move + insert, idempotent under moves, GTS worked example, and over random arrays of up to five elements: every order the inputs ask for kept, or else a conflict naming each element placed against one); merge conflict on contradictory reorder (warns on stderr, names the path, exit unchanged; a clean merge doesn't warn); keyed merge (`--merge-key`: match object-array records by field, merge their fields, keep app-added, prune dropped, candidate fallthrough, scoped by object key, fall back to value matching when not all keyed, a scope that names no array warns); the merge applies only when both are arrays.
- **Inputs, CLI and output:** missing/empty TARGET treated as empty; unparseable or non-object TARGET refused (exit 1); missing/invalid BASE (no prune; an invalid one warned); usage error exit 2; the removed `--array-strategy` exit 2; `--check` idempotence; `--stdout` leaves TARGET untouched; key order (TARGET's, new keys appended); `--indent` output; `--diff` add/remove/change lines; file mode preserved; special mode bits kept per §8 and warned on when dropped; a symlinked TARGET refused unless `--follow-symlinks` (exit 1, predicted by `--check`, never by `--stdout`, even with `--check`), and with it the resolved file written through a chain with the link kept, a dangling link into a missing directory and a loop refused; a TARGET or DESIRED nested past the depth cap refused (exit 1), not aborted; a TARGET changed between the read and the rename reconciled again from its new contents (through a followed link too), refused (exit 1, left as the other process wrote it) when still changing after 3 passes, and not counted as changed when replaced by a file holding the same bytes; a retry that finds TARGET emptied after an earlier pass saw content writes nothing (refused after 3 passes, not reconciled as a first apply).
- **Directory mode (§5b):** first-apply creates the tree; app-owned file preserved (inode kept); prune dropped file on unchanged; keep user-edited file on prune; prune collapses empty parent; prune removes a directory the app emptied; `--no-prune` keeps dropped file; file↔dir type change both ways; symlink create/update/dangling; symlink-to-dir not followed; refuse special file (exit 1); non-directory TARGET refused (exit 1); `--check` pending exit 3 (tree untouched); `--diff` with `/`-joined paths; mode set on create and on mode-only change; empty declared dir created; re-apply idempotent; file owner/xattrs tracked and round-tripped; directory mode reconciled with drift corrected; root attributes unmanaged by default and managed with `--manage-root`; `--manage-root` rejected for non-directory formats (usage error, exit 2); names TARGET stores as one file refused (exit 1), a case-only rename never deleting the file; a file over an app-populated directory refused before any write (exit 1, `--check` too).

## 13. Implementation

Implemented in **Rust** (this repo):

- `src/value.rs` — the internal value model: a `Leaf` trait and a `Node<L>` generic over it. Each format supplies **its own** leaf type (no single enum mixing every format's value space), so the encoders are total — a JSON node can't hold a plist `Date`, by construction. `Node::Map` carries no side payload, so `Node` derives everything but `Hash`, which is hand-written to hash a map order-independently; a format that needs per-directory metadata (directory mode) stores it as an ordinary leaf under a reserved key rather than on the map itself.
- `src/reconcile.rs` — the pure algorithm (no I/O), generic over `<L: Leaf>`, unit-tested against §12. What it manages is addressed by a `ManagedPath`, a newtype over object keys only: management stops at an array, so this path does too. `src/reconcile/arrays.rs` holds the three-way array merge.
- `src/number.rs` — what makes two JSON number literals the same number (§5a), so comparison sees through spelling.
- `src/render.rs` — the `--diff` listing, the compact value tokens it is built from, and the key paths that warnings and refusals name.
- `src/warning.rs` — the run diagnostics (§5, *Diagnostics*), printed on stderr, and the `DiagnosticPath` they point at: typed steps that can go where a `ManagedPath` cannot, to an array element by position (`[0]`) or into a keyed record (`[field=value]`), so a key is only ever a key.
- `src/format/directory.rs` — the `directory` subcommand backend (§5b): an `FsLeaf` leaf that stores each file as a **content handle** (length + SHA-256 digest + source path + a generic attribute map of mode/owner/xattrs) or a symlink; a recursive `read_tree` (streaming the digest, never buffering the bytes); `read_target_tree`, which opens only the TARGET files DESIRED or BASE has an entry for; and a minimal-diff `apply_tree` that streams bytes source→dest and applies attributes atomically, refusing on failure. A directory's own attributes are a `FsLeaf::DirectoryAttributes` leaf under a reserved empty-string key in its map (the write path applies it to the directory rather than creating a file); the root is unmanaged unless `--manage-root`. Not a `Format` (a tree has no byte stream); it plugs into the shared reconcile-run driver via a `Backend` impl, reusing the reconcile engine and diff renderer. Uses the `sha2` and `xattr` crates.
- `src/format/` — one module per format (`json`/`plist`/`yaml`/`toml`), each defining its leaf enum, its native ⇄ `Node` `decode`/`encode`, and its `Format` impl (parse/serialize). `mod.rs` holds that trait, the `FormatKind` tag, `Indent`, and `read_file`.
- `src/backend.rs` — the shared run: read the three inputs, reconcile, then `--diff`/`--check`/`--stdout`/write. The node type varies per format, so dispatch is **static** through the `Backend` trait's provided `run`: `main` matches the clap subcommand, builds a `RunArgs` from its flags, and calls `ByteBackend::<F>::run` (or `Directory::run` for a tree, §5b).
- `src/format/yaml_edit.rs` — the comment-preserving YAML writer: a structural diff of the original vs reconciled `Node<YamlLeaf>` trees drives minimal byte-span edits against the original text (spans from `saphyr`'s `MarkedYaml`), with a round-trip backstop that refuses any write that wouldn't reproduce the reconciled result.
- `src/format/toml_edit_apply.rs` — the comment-preserving TOML writer: mutates `toml_edit`'s format-preserving `DocumentMut` in place (touching only the keys that changed), with the same round-trip backstop that refuses any write that wouldn't reproduce the reconciled result.
- `src/write.rs` — the atomic in-place write that lands TARGET (temp file, owner and mode, the re-read guard, rename), and the directory helpers (`dest_dir`, `fsync_dir`) that the tree writer and symlink resolution share with it.
- `src/symlink.rs` — where a byte-format write lands when TARGET is a symlink: refused, or the chain followed to the resolved file (§8).
- `src/error.rs` — a typed `Error` enum (format-specific DESIRED errors) and an `Outcome`, which converts into the process `ExitCode` that `main` returns (an `Error` exits 1).
- `src/lib.rs` — CLI (clap, per-format subcommands) and its `main`; `src/bin/config-graft.rs` only calls that `main`. The library target exists so `xtask` can reach the clap command tree.
- `xtask/` — `cargo xtask man <dir>`: renders the section 1 man pages from `config_graft::command()` with `clap_mangen`, which only this crate depends on. The Nix package runs it at build time.
- `tests/{json,plist,yaml,toml,directory}.rs` (+ `tests/common`) — per-format integration tests; `tests/symlink.rs` covers a symlinked TARGET exercising exit codes and file behavior. `tests/stdout_failure.rs` holds the tests that need a test binary to themselves (output to a closed pipe). `tests/corpus.rs` runs JSON, YAML and TOML over their standard conformance suites and SchemaStore's real-world configs, pinned by `tests/corpus.nix`, and plist over documents it builds, including every truncation of the rich document in both encodings, asserting that no input crashes the process, an unparseable file is never treated as empty, and a no-op run writes nothing; it is `#[ignore]`d in `cargo test` and run by the `corpus` flake check.
- Map nodes use `indexmap`, and the JSON codec reads objects as an ordered list of entries, so TARGET key order is kept and new keys are appended.

A `jq` + shell implementation of the same core (minus `--check`/`--diff` and atomic rename) also exists as `sync-json` in the author's nixos-config; this Rust binary is the hardened generalization.
