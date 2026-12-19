# Formats

config-graft reads and writes JSON, plist, YAML and TOML. The subcommand picks the format (`config-graft json|plist|yaml|toml ...`), and that one format governs TARGET, DESIRED, BASE and the output. There is no extension inference and no conversion between formats. For a directory tree, see [directory.md](directory.md).

What differs between the formats is how they write:

- **JSON** and **plist** rewrite the whole file in a canonical layout. Comments and formatting are not kept. A file whose value already matches the result is left alone in whatever layout it has (compact JSON, an Apple-written plist), so a run that changes nothing never reformats it; forcing the other plist encoding with `--plist-format` does rewrite it, and so does any change to an OpenStep plist, which is then written in the run's encoding (XML unless `--plist-format binary`).
- **YAML** and **TOML** edit the existing text in place, so comments, blank lines and formatting survive on everything config-graft doesn't change. They refuse an edit they can't make safely, and say why and, where they can, at which key. A run that changes nothing makes no edit, so the editor never refuses it.

In every format, keys keep TARGET's order and keys new to it are appended in DESIRED's order; in TOML, `[table]` sections always follow the plain keys, so a new plain key goes before them. `--indent` is JSON-only, and passing it to another subcommand is a usage error (exit 2). The sign of a zero counts in every format, so `-0.0` and `0.0` are different values.

All four refuse (exit 1, file untouched) a TARGET that exists but does not parse or isn't a mapping, rather than treating it as empty and writing DESIRED over the app's keys. An empty or missing TARGET is a first apply (but see the retry case below). The exact rules are in [SPEC §5a](../SPEC.md#5a-formats) and [§7](../SPEC.md#7-file-handling--robustness).

A JSON, plist, YAML or TOML write replaces TARGET with a new file (written beside it, then renamed over it), with the owner, group and permission bits [SPEC §8](../SPEC.md#8-atomicity--formatting) describes. Anything else attached to the old file is not carried over: its own extended attributes and ACLs are dropped, and another hardlink to it keeps the old content. A run that changes nothing leaves the file alone.

A TARGET that is a symlink is read through the link, but writing to it is refused (exit 1), since replacing the link would leave the file it points at unchanged. Pass `--follow-symlinks` to write the file the link resolves to instead. The refusal comes only when there is something to write: an unchanged result exits 0, `--check` refuses (exit 1, not 3) when a change is pending, and `--stdout` never refuses, even with `--check`, which then prints the result and exits 3 when a change is pending. With the flag, a dangling link whose directory doesn't exist exits 1 rather than creating it. See [SPEC §8](../SPEC.md#8-atomicity--formatting).

If the app writes TARGET while a run is working, the run notices. Just before the rename, config-graft reads the file it is about to replace again, and if that differs from what it reconciled, it discards its result and starts over from the new contents, warning each time (and, under `--diff`, printing each pass's diff), for up to three passes. If the file changed on every pass, the run refuses (exit 1) and leaves the file as the app wrote it. A run that writes nothing (`--check`, `--stdout`, an unchanged result) never reads TARGET a second time. This narrows the race but can't close it: a write that lands between the last comparison and the rename is still lost ([SPEC §10](../SPEC.md#10-known-trade-offs)). Directory mode doesn't do this.

On a retry, a later pass that finds TARGET missing or empty, after an earlier pass saw it hold something, is an app caught between truncating and refilling its file, so that pass writes nothing and counts as another change; in practice the run then refuses rather than waits. A first read that itself catches such a save empty is still a first apply, and can write DESIRED alone.

## A file in a wrapper: --decode and --encode

Some apps wrap a document that is otherwise plain JSON, plist, YAML or TOML in something the format's parser can't read: compression, a comment banner, a version header. `--decode` and `--encode` name two programs that unwrap and rewrap it, so the reconcile works on the document inside. Both are optional and independent, and each is run directly, not through a shell, with no arguments, with config-graft's environment and working directory, and with no timeout.

- `--decode PROG` gets TARGET's bytes on stdin and prints the document on stdout. It runs once per pass, right after TARGET is read, and not at all when TARGET is missing or holds only whitespace, which is a first apply. Everything else in the run works on what it printed: parsing, the reconcile, `--diff`, the change check, and YAML's and TOML's in-place edit, which edits the decoded text.
- `--encode PROG` gets the reconciled document on stdin and prints the bytes to write. It runs only for bytes that are written, or printed by `--stdout`: never under `--check` alone, and never for a run with nothing to change, so a run that changes nothing calls decode alone.

Both programs find the run in their environment:

- `CONFIG_GRAFT_HOOK` is `decode` or `encode`, and `CONFIG_GRAFT_FORMAT` the subcommand, such as `json`.
- `CONFIG_GRAFT_TARGET` is TARGET as given, and `CONFIG_GRAFT_TARGET_RESOLVED` the file the write lands on: the same path, or under `--follow-symlinks` the file a symlinked TARGET points to.
- `CONFIG_GRAFT_FIRST_APPLY` is `1` when TARGET is missing or holds only whitespace, which the run reconciles as a first apply, and `0` otherwise.
- `CONFIG_GRAFT_ORIGINAL` names a private copy of TARGET's bytes as read, so encode can put back what decode set aside. On a first apply it is empty, or holds TARGET's whitespace.

DESIRED and BASE are plain documents; only TARGET goes through the programs. The write itself is unchanged: just before the rename, config-graft compares the file with the bytes it read, before decoding, and if the app wrote it meanwhile, the next pass reads and decodes it again.

A program that exits non-zero, or that prints nothing (or only whitespace) for input that holds something, refuses the run (exit 1) and leaves the file untouched. The message names the program and its exit status, and quotes what it printed on stderr; a program that succeeds has its stderr passed on. Encode may print nothing only for an empty document. Nothing checks that decode and encode undo each other, so a pair that loses something loses it from the file: they should split and rejoin the file's own bytes, not re-serialize them.

A gzipped JSON file, with two scripts holding `gzip -dc` and `gzip -cn`:

```
config-graft json --decode ./gunzip.sh --encode ./gzip.sh config.json.gz desired.json base.json
```

## JSON

- Numbers keep their spelling: `1e1`, `1E2`, `2.50` and `1e400` reach disk exactly as the file wrote them. A high-precision decimal, an integer larger than `u64`, or an exponent past `f64`'s range round-trips unchanged instead of being shortened, turned into `1.2345e29`, or making the file unreadable.
- Numbers compare by value: `10`, `10.0` and `1e1` are the same number. A value the app rewrote in another spelling still prunes, and a DESIRED spelled differently from TARGET leaves the file alone.
- The cost of comparing by value: a DESIRED of `8080` cannot rewrite a TARGET's `8080.0`. That matters when the consumer is strict about integers, such as a Go `json.Unmarshal` into an `int` or a `"type": "integer"` schema.
- Output is pretty-printed with `--indent` (a number of spaces, or `tab`; default 2 spaces). A file whose value doesn't change is left in its own layout, so changing `--indent` alone reformats nothing.
- JSONC and JSON5 are not supported.
- A document nested deeper than 512 containers is refused.

## plist

### Encoding

Reads accept XML and binary plists. By default (`--plist-format follow`) the output keeps the encoding the target already has: binary stays binary, XML stays XML, and a target that is absent, empty or neither is written as XML. `--plist-format xml` or `--plist-format binary` forces one. An existing binary Preferences file therefore stays binary, and none of the XML limits below apply to it.

`Date`, `Data` and `Uid` values round-trip unchanged, except for the XML date floor below. The XML writer config-graft uses has no way to write a `Uid` (NSKeyedArchiver data is where one turns up), so an XML run holding one is refused (exit 1) and names the key; `--plist-format binary` keeps it. plist has no `null`.

### Dates in an XML run

CFPropertyList's XML parser rejects a fractional-second `<date>`, and a date read out of a binary plist (which is what `defaults export` produces) almost always has one. So an XML run:

- floors every `Date` to a whole second, on all three inputs, so TARGET still compares equal to BASE and a managed date key can still be pruned;
- reports each floored date on stderr (TARGET and DESIRED only);
- warns, and writes anyway, when flooring merges two dates less than a second apart and the merge keeps only one. An array config-graft doesn't manage is copied through untouched and never warns. The check looks at whole elements, so two dicts in an array that differed only in a sub-second date are reported, and so are two `--merge-key` records whose keys the floor made equal.

### XML-illegal characters

XML 1.0 cannot carry a C0 control character other than tab, newline and carriage return, such as the ESC (`0x1B`) separators in `NSUserKeyEquivalents`, or the non-characters U+FFFE and U+FFFF. macOS's own parser tolerates them, so a file holding one loads on macOS but nowhere else. In an XML run:

- a value this run would *introduce* with such a character is refused (exit 1, target untouched);
- a value the XML target already holds is passed through with a warning, so a run that changes nothing never fails on a file macOS wrote;
- rewriting a binary target as XML (only possible with `--plist-format xml`) writes every value afresh, so nothing carries over and such a value is refused. The error says whether the target was binary or not recognized as XML. A target in neither encoding is refused the same way, unless the run changes nothing and is not a `--stdout` run, in which case it emits nothing and the value passes through with a warning;
- a carriage return is written as `&#13;` and survives.

A target counts as XML however its prologue opens: comments and processing instructions ahead of `<?xml` are read the way every plist parser reads them.

### Other limits

A date outside the years 0 to 9999 is refused in an XML run. A binary write has none of the XML limits on this page.

A document nested deeper than 512 containers is refused, in either encoding. So is a binary plist whose shared objects, copied into every place that refers to them, would add more than 256 MiB: a 134-byte file can otherwise reach gigabytes. Only the copies count, and a copied string or number counts only its own bytes, so a large file that shares nothing is never refused, and a record file is not refused for the keys it repeats.

An XML plist that ends before its closing `</plist>`, as a file cut off mid-save does, is refused, as macOS refuses it, even when every value is there.

## YAML

YAML 1.2, parsed with [saphyr](https://github.com/saphyr-rs/saphyr).

- Edits in place: comments, blank lines, quoting and indentation are kept on every part of the file config-graft doesn't change. Only an empty or first-apply target is written from scratch. Lines it adds or re-renders end in CRLF when most of the file's lines do, LF otherwise.
- A key added to a flow mapping that closes on the line its last entry ends on, such as `x: {a: 1}` or minified JSON, goes inside the braces in flow form, spaced like the mapping's last entry and double-quoted if its key is: `x: {a: 1, b: 2}`, `{"a":1,"b":2}`. A value changed in any flow mapping is written in that form too, in place of the old value: `x: {a: [1, 2]}`. So is a flow sequence or mapping changed in a block mapping, in its own style, keeping its anchor and the comment after it (`x: &a [1, 2]  # c`), unless it is an empty one that gains entries. A key added to a flow mapping closed on a later line goes on a line of its own after the last entry, in flow form. A key removed from a flow mapping takes one comma with it (`x: {a: 1}`), or its whole line when it has one to itself.
- A key that is an integer, float or bool is read as a string (`200` as `"200"`, `0x10` as `"16"`), as kubectl reads one, so DESIRED's `"200"` manages a target's `200:`, which keeps its spelling. A changed sequence or other value written again keeps the spelling of the keys it carries over, a record's `200:` included. A key config-graft adds is written plain when every key already beside it is an integer (or every one a float, or a bool) and its own spelling is that kind's canonical one, so adding `"500"` to an OpenAPI file's `responses:` holding `200:` and `404:` writes `500:`. Beside string keys, mixed keys or none at all, and on a first apply, it is written as a string (`"500":`).
- Custom tags, multi-document streams, null or collection keys, a number key YAML 1.1 reads as another key (`0o17`, `1e3`), a key written twice in two spellings that are not both strings (`200:` and `"200":`, `1:` and `1.0:`), and a non-mapping root are refused (exit 1, file untouched), and so is an edit that would change what an alias resolves to, or editing inside an alias to a non-empty mapping or sequence. An alias itself can be replaced or pruned whatever it refers to.
- Anchors and aliases are otherwise kept as written, except in an entry config-graft re-renders (a changed block sequence, a scalar turned into a collection), which is written expanded. In a flow mapping, and for a flow value in a block mapping other than an empty one that gains entries, only the changed value is rewritten, and an anchor written before any tag on it is kept.
- Every write, a first apply included, is checked to read back as the intended result before it lands.
- A target holding only comments, or a bare `---`, counts as an empty mapping. Its text is kept and the managed keys are appended. A prune that removes the last key writes `{}` on a line of its own, after any comments or bare `---` the file keeps (but before a document-end `...`).
- A string config-graft writes is double-quoted when a YAML 1.2 or 1.1 reader could take its plain form for something else: `"yes"`, `"oFf"`, `"y"`, `"0o644"`, `"+.inf"`, `"1_000"`, `"2001-01-01"`. Control characters and U+0085, U+2028, U+2029 and U+FEFF are written as `\uXXXX` escapes.
- A key config-graft writes that runs past 1024 characters, quotes included, is written as an explicit `? key`, since a YAML block mapping allows no longer implicit key, and PyYAML and Psych refuse one in a flow mapping too. That holds in JSON read as YAML too, which stops being JSON there.
- A float config-graft writes takes its shortest form (`1.0`, `1.0e+300`, `.inf`). DESIRED's spelling is not kept, and a sequence that changes is rewritten whole.
- An integer outside the 64-bit range is refused, naming its key, rather than rounded to a float.
- Comments are not moved when their key moves. A block mapping the result empties, and an empty `{}` or `[]` it fills, is re-rendered whole, which drops its comments, including the one on its key line. In a flow mapping, and for any other flow value in a block mapping, only the value is rewritten, so the rest of the line keeps its comment, but a changed flow sequence or mapping is written on one line, without any comment inside it.
- A document nested deeper than 512 containers is refused, with an alias counted as deep as the node it names. So is one whose anchors and aliases would make more than an estimated 256 MiB of copies (about a million copied values): each alias is replaced by a copy of the node it names, and each anchored node is held twice while the file is read. A file without anchors, aliases or custom tags is never refused for its size.

## TOML

Parsed and edited with [toml_edit](https://github.com/toml-rs/toml).

- Edits in place, like YAML: comments, blank lines and formatting are kept on everything config-graft doesn't change. A file keeps its CRLF or LF line endings; one that mixes them is written with the ending most of its lines have. A first apply is written with ordinary `[section]` tables.
- Every write, a first apply included, is checked to read back as the intended result, and an edit that can't be made safely is refused (exit 1, file untouched).
- Date-times round-trip unchanged. TOML has no `null`.
- Comments are not moved when their key moves. A dotted or implicit table that the result empties is rewritten as an explicit `[table]` header.

## Warnings

Whenever a run changes something beyond the managed edits, or a flag applies to nothing, config-graft prints a `config-graft: warning:` line on stderr, usually naming the path (`.`-separated, or `:` for plist), which can step into an array element or a keyed record, as in `servers[name="web"].tags`. Warnings never change the exit code, and `--check` and `--stdout` print them too, except two that name the file instead of a key path (a dropped setuid, setgid or sticky bit, and a TARGET that changed, or was found emptied, before the write), which only a run that writes reports. A BASE that is there but cannot be used is reported too, naming the file, in every mode: the run then prunes nothing. See [SPEC §5 Diagnostics](../SPEC.md#diagnostics) for the full list.
