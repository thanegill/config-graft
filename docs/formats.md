# Formats

config-graft reads and writes JSON, plist, YAML, TOML and XML. The subcommand picks the format (`config-graft json|plist|yaml|toml|xml ...`), and that one format governs TARGET, DESIRED, BASE and the output. There is no extension inference and no conversion between formats. For a directory tree, see [directory.md](directory.md).

What differs between the formats is how they write:

- **JSON** and **plist** rewrite the whole file in a canonical layout. Comments and formatting are not kept. A file whose value already matches the result is left alone in whatever layout it has (compact JSON, an Apple-written plist), so a run that changes nothing never reformats it; forcing the other plist encoding with `--plist-format` does rewrite it, and so does any change to an OpenStep plist, which is then written in the run's encoding (XML unless `--plist-format binary`).
- **YAML**, **TOML** and **XML** edit the existing text in place, so comments, blank lines and formatting survive on everything config-graft doesn't change. They refuse an edit they can't make safely, and say why and, where they can, at which key. A run that changes nothing makes no edit, so the editor never refuses it.

In every format, keys keep TARGET's order and keys new to it are appended in DESIRED's order; in TOML, `[table]` sections always follow the plain keys, so a new plain key goes before them. `--indent` is JSON-only, and passing it to another subcommand is a usage error (exit 2). The sign of a zero counts in every format, so `-0.0` and `0.0` are different values.

All five refuse (exit 1, file untouched) a TARGET that exists but does not parse or isn't a mapping, rather than treating it as empty and writing DESIRED over the app's keys. An empty or missing TARGET is a first apply (but see the retry case below). The exact rules are in [SPEC §5a](../SPEC.md#5a-formats) and [§7](../SPEC.md#7-file-handling--robustness).

A JSON, plist, YAML, TOML or XML write replaces TARGET with a new file (written beside it, then renamed over it), with the owner, group and permission bits [SPEC §8](../SPEC.md#8-atomicity--formatting) describes. Anything else attached to the old file is not carried over: its own extended attributes and ACLs are dropped, and another hardlink to it keeps the old content. A run that changes nothing leaves the file alone.

A run that is killed leaves TARGET whole, but can leave the new file beside it, named `.config-graft-tmp.` and six random characters, and with `--decode` or `--encode` a private copy of TARGET under such a name in the temporary directory. Nothing cleans them up; delete them once no run is under way.

A TARGET that is a symlink is read through the link, but writing to it is refused (exit 1), since replacing the link would leave the file it points at unchanged. Pass `--follow-symlinks` to write the file the link resolves to instead. The refusal comes only when there is something to write: an unchanged result exits 0, `--check` refuses (exit 1, not 3) when a change is pending, and `--stdout` never refuses, even with `--check`, which then prints the result and exits 3 when a change is pending. With the flag, a dangling link whose directory doesn't exist exits 1 rather than creating it. See [SPEC §8](../SPEC.md#8-atomicity--formatting).

If the app writes TARGET while a run is working, the run notices. Just before the rename, config-graft reads the file it is about to replace again, and if that differs from what it reconciled, it discards its result and starts over from the new contents, warning each time (and, under `--diff`, printing each pass's diff), for up to three passes. If the file changed on every pass, the run refuses (exit 1) and leaves the file as the app wrote it. A run that writes nothing (`--check`, `--stdout`, an unchanged result) never reads TARGET a second time. This narrows the race but can't close it: a write that lands between the last comparison and the rename is still lost ([SPEC §10](../SPEC.md#10-known-trade-offs)). Directory mode doesn't do this.

On a retry, a later pass that finds TARGET missing or empty, after an earlier pass saw it hold something, is an app caught between truncating and refilling its file, so that pass writes nothing and counts as another change; in practice the run then refuses rather than waits. A first read that itself catches such a save empty is still a first apply, and can write DESIRED alone.

## Handing a key to the app: --keep

A key you drop from DESIRED is pruned while TARGET still holds the value applied last. To stop managing a key and leave it as it is, drop it from DESIRED and name it:

```sh
config-graft json --keep ui.theme config.json desired.json base.json
```

`ui.theme` keeps the value it has, along with anything under it, and every other key DESIRED dropped is pruned as usual. `--keep` protects a key from being removed, not from being overwritten: a value DESIRED still holds for it is written on every run. The flag is needed only while BASE still holds the key. The path runs from the document root with its keys joined by `.` (`:` for plist, `/` for XML), each exactly as written. A key that is empty, starts with a quote or holds the separator is written in double quotes, as a JSON string: `--keep '"editor.fontSize"'`, in single quotes for the shell. That is how `--diff` and warnings print it, so a path without a `[...]` selector or index can be copied from either. It can't name anything inside an array either: a path that runs into one keeps the whole array, elements and keyed records alike, and prints a warning naming both when that keeps something the run would have pruned. An XML element becomes an array when the app repeats it. In XML the path starts at the root element and can end in an attribute (`configuration/gui/@theme`) or in the text of an element that also has attributes (`configuration/name/#text`; a text-only element is the value at its own path). One that names no key is no error; an empty path, or one with an empty key that isn't quoted or a malformed quoted one, is a usage error (exit 2). It can be repeated.

## A file in a wrapper: --decode and --encode

Some apps wrap a document that is otherwise plain JSON, plist, YAML, TOML or XML in something the format's parser can't read: compression, a comment banner, a version header. `--decode` and `--encode` name two programs that unwrap and rewrap it, so the reconcile works on the document inside. Both are optional, but `--decode` needs `--encode` (a usage error otherwise, with `--check` or `--stdout` too): without it, a write would replace the wrapped file with the bare document. If that is what you want, pass `--encode cat --no-encode-check`. Each is run directly, not through a shell, with no arguments, with config-graft's environment and working directory, and with no timeout.

- `--decode PROG` gets TARGET's bytes on stdin and prints the document on stdout. It runs right after TARGET is read, and not at all when TARGET is missing or holds only whitespace (after a UTF-8 byte-order mark or not), which is a first apply. Everything else in the run works on what it printed: parsing, the reconcile, `--diff`, the change check, and the in-place edit of YAML, TOML and XML, which edits the decoded text.
- `--encode PROG` gets the reconciled document on stdin and prints the bytes to write. It runs only for bytes that are written, or printed by `--stdout`: never under `--check` alone, and never for a run with nothing to change, so a run that changes nothing calls decode alone.
- Decode then runs once more, on what encode printed, to [check it](#the-encode-check).

Both programs find the run in their environment:

- `CONFIG_GRAFT_HOOK` is `decode` or `encode`, and `CONFIG_GRAFT_FORMAT` the subcommand, such as `json`.
- `CONFIG_GRAFT_TARGET` is TARGET as given, and `CONFIG_GRAFT_TARGET_RESOLVED` the file the write lands on: the same path, or under `--follow-symlinks` the file a symlinked TARGET points to.
- `CONFIG_GRAFT_FIRST_APPLY` is `1` when TARGET is missing or holds only whitespace, which the run reconciles as a first apply, and `0` otherwise.
- `CONFIG_GRAFT_ORIGINAL` names a private copy of TARGET's bytes as read, so encode can put back what decode set aside. On a first apply it is empty, or holds TARGET's whitespace.

DESIRED and BASE are plain documents; only TARGET goes through the programs. The write itself is unchanged: just before the rename, config-graft compares the file with the bytes it read, before decoding, and if the app wrote it meanwhile, the next pass reads and decodes it again.

A program that exits non-zero, or that prints nothing (or only whitespace) for input that holds something, refuses the run (exit 1) and leaves the file untouched. The message names the program and its exit status, and quotes what it printed on stderr; a program that succeeds has its stderr passed on. Encode may print nothing only for an empty document.

### The encode check

Before config-graft writes or prints what encode printed, it runs decode on those bytes and refuses the run (exit 1), leaving the file untouched, unless that gives back the reconciled document. A bug in an encode then costs an error message, not the app's file. The comparison is of values, as the format reads them, so encode may change the document's layout, but not a value in it. It can't see what only decode drops, such as a comment or a header: encode has to put that back from `CONFIG_GRAFT_ORIGINAL`.

For this decode, `CONFIG_GRAFT_ORIGINAL` names the encoded bytes, which are also on its stdin, and `CONFIG_GRAFT_FIRST_APPLY` is `0`, as on the next run. The file at `CONFIG_GRAFT_TARGET` still holds the old bytes, so a decode must read its input, never TARGET itself.

`--no-encode-check` (which needs `--decode`) skips the check, for a pair that is not meant to undo each other, such as `--encode cat` to unwrap the file for good. That happens once a run writes the file: one with nothing to change leaves it wrapped. Drop `--decode` after the run that wrote it, since the next would decode the bare document.

A gzipped JSON file, with two scripts holding `gzip -dc` and `gzip -cn`:

```
config-graft json --decode ./gunzip.sh --encode ./gzip.sh config.json.gz desired.json base.json
```

## JSON

- Numbers keep their spelling: `1e1`, `1E2`, `2.50` and `1e400` reach disk exactly as the file wrote them. A high-precision decimal, an integer larger than `u64`, or an exponent past `f64`'s range round-trips unchanged instead of being shortened, turned into `1.2345e29`, or making the file unreadable.
- Numbers compare by value: `10`, `10.0` and `1e1` are the same number. A value the app rewrote in another spelling still prunes, and a DESIRED spelled differently from TARGET leaves the file alone.
- The cost of comparing by value: a DESIRED of `8080` cannot rewrite a TARGET's `8080.0`. That matters when the consumer is strict about integers, such as a Go `json.Unmarshal` into an `int` or a `"type": "integer"` schema.
- Output is pretty-printed with `--indent` (a number of spaces up to 255, or `tab`; default 2 spaces). A file whose value doesn't change is left in its own layout, so changing `--indent` alone reformats nothing.
- A file that opens with a UTF-8 byte-order mark, as .NET programs write one, is read and keeps the mark.
- JSONC and JSON5 are not supported.
- A string holding half of a surrogate pair (`"\ud83d"`), as JavaScript writes when it cuts an emoji in two, is refused (exit 1, file untouched): it is no Unicode text, and config-graft would have to write another character in its place.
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
- a carriage return is written as `&#13;` and survives. A line break written as CRLF inside a string is read as both characters, as macOS reads it, though a strict XML parser reads only the line feed until config-graft rewrites the file.

A target counts as XML however its prologue opens: comments and processing instructions ahead of `<?xml` are read the way every plist parser reads them.

### Other limits

A date outside the years 0 to 9999 is refused in an XML run. A binary write has none of the XML limits on this page.

A document nested deeper than 128 containers is refused, in either encoding. So is a binary plist whose shared objects, copied into every place that refers to them, would add more than 256 MiB: a 134-byte file can otherwise reach gigabytes. Only the copies count, and a copied string or number counts only its own bytes, so a large file that shares nothing is never refused, and a record file is not refused for the keys it repeats.

Text in a CDATA section in a string or a key (`<string><![CDATA[a && b]]></string>`) is read like any other text and written escaped (`a &amp;&amp; b`). A CDATA section anywhere else, such as in a number or a date, is refused, and so is a reference to an entity other than XML's own five, such as `&nbsp;`.

An old-style (OpenStep) plist, `{ a = x; }`, is read too, and written as XML once a value changes. Every value but a dictionary or an array is a string there, as macOS reads it: `Port = 80;` holds `"80"`. A file that breaks the format, such as JSON or a list missing a comma, is refused. One holding binary data (`<0fbd77>`) is refused, since its reader takes data for text: convert it to XML or binary first, on macOS with `plutil -convert xml1 FILE`.

An XML plist that ends before its closing `</plist>`, as a file cut off mid-save does, is refused, as macOS refuses it, even when every value is there.

## YAML

YAML 1.2, parsed with [saphyr](https://github.com/saphyr-rs/saphyr).

- Edits in place: comments, blank lines, quoting and indentation are kept on every part of the file config-graft doesn't change. Only an empty or first-apply target is written from scratch. Lines it adds or re-renders end in CRLF when most of the file's lines do, LF otherwise.
- Values and keys without quotes are typed by YAML 1.2's core schema, so `True`, `FALSE` and `Null` are a boolean or null like their lower-case forms, while `yes` and `on` are strings.
- A comment belongs to the key or list element on its line, or to the one above that it is indented deeper than, and stays, goes or moves with it. A comment at the level of a mapping's keys or a list's elements stays where it is, even when the mapping or list is emptied. When DESIRED orders a mapping's keys otherwise, neither the keys nor their comments move.
- A list that changes keeps the text of its unchanged elements, their comments, anchors and aliases included, and a record merged by its `--merge-key` keeps its other keys as they were. Without `--merge-key` a changed element is a new one, which replaces the old one and its comments. A dropped element goes with its lines, a new one is written after the element before it, and one that moves is moved as it is. An alias in such a list whose anchor goes or changes in the same run is written as its value.
- A key added to a flow mapping that closes on the line its last entry ends on, such as `x: {a: 1}` or minified JSON, goes inside the braces in flow form, spaced like the mapping's last entry and double-quoted if its key is: `x: {a: 1, b: 2}`, `{"a":1,"b":2}`. A value changed in any flow mapping is written in that form too, in place of the old value: `x: {a: [1, 2]}`. So is a flow sequence or mapping changed in a block mapping, in its own style, keeping its anchor and the comment after it (`x: &a [1, 2]  # c`), unless it is an empty one that gains entries. A key added to a flow mapping closed on a later line goes on a line of its own after the last entry, in flow form. A key removed from a flow mapping takes one comma with it (`x: {a: 1}`), and the comment that follows it on its line.
- A key that is an integer, float or bool is read as a string (`200` as `"200"`, `0x10` as `"16"`), as kubectl reads one, so DESIRED's `"200"` manages a target's `200:`, which keeps its spelling. A new record in a list writes such a key as the other records do. A key config-graft adds is written plain when every key already beside it is an integer (or every one a float, or a bool) and its own spelling is that kind's canonical one, so adding `"500"` to an OpenAPI file's `responses:` holding `200:` and `404:` writes `500:`. Beside string keys, mixed keys or none at all, and on a first apply, it is written as a string (`"500":`).
- Custom tags, multi-document streams, null or collection keys, a number key YAML 1.1 reads as another key (`0o17`, `1e3`), a key written twice in two spellings that are not both strings (`200:` and `"200":`, `1:` and `1.0:`), an alias inside the value it names, and a non-mapping root are refused (exit 1, file untouched), and so is an edit that would change what an alias resolves to, or, outside a list, editing inside an alias to a non-empty mapping. An alias itself can be replaced or pruned whatever it refers to.
- Anchors and aliases are otherwise kept as written, except in an entry config-graft re-renders (a scalar turned into a collection), which is written expanded. In a flow mapping, and for a flow value in a block mapping other than an empty one that gains entries, only the changed value is rewritten, and an anchor written before any tag on it is kept.
- Every write, a first apply included, is checked to read back as the intended result before it lands.
- A target holding only comments, or a bare `---`, counts as an empty mapping. Its text is kept and the managed keys are appended. A prune that removes the last key writes `{}` on a line of its own, after any comments or bare `---` the file keeps (but before a document-end `...`).
- A string config-graft writes is double-quoted when a YAML 1.2 or 1.1 reader could take its plain form for something else: `"yes"`, `"oFf"`, `"y"`, `"0o644"`, `"+.inf"`, `"1_000"`, `"2001-01-01"`. Control characters and U+0085, U+2028, U+2029 and U+FEFF are written as `\uXXXX` escapes.
- A key config-graft writes that runs past 1024 characters, quotes included, is written as an explicit `? key`, since a YAML block mapping allows no longer implicit key, and PyYAML and Psych refuse one in a flow mapping too. That holds in JSON read as YAML too, which stops being JSON there.
- A float config-graft writes takes its shortest form (`1.0`, `1.0e+300`, `.inf`). DESIRED's spelling is not kept.
- An integer outside the 64-bit range is refused, naming its key, rather than rounded to a float.
- A document nested deeper than 512 containers is refused, with an alias counted as deep as the node it names, and so is one with more than 255 flow collections (`[...]`, `{...}`) one inside another. So is one whose anchors and aliases would make more than an estimated 256 MiB of copies (about a million copied values): each alias is replaced by a copy of the node it names, and each anchored node is held twice while the file is read. A file without anchors, aliases or custom tags is never refused for its size.

## TOML

Parsed and edited with [toml_edit](https://github.com/toml-rs/toml).

- Edits in place, like YAML: comments, blank lines and formatting are kept on everything config-graft doesn't change. A file keeps its CRLF or LF line endings; one that mixes them is written with the ending most of its lines have. A first apply is written with ordinary `[section]` tables.
- A list of tables (`[[server]]`) is edited record by record: an unchanged record keeps its text and comments, one merged by its `--merge-key` is edited key by key, a new one is added as another `[[server]]`, and a removed one goes with its comments. Without `--merge-key`, or under a key DESIRED holds several records of, a changed record is a new one, which replaces the old one and its comments. A list written inline (`ports = [80, 443]`) stays inline, and its elements keep their lines and comments in the same way.
- A removed key, `[table]` or `[[table]]` takes the comments directly above it with it. A comment that a blank line sets apart from it, such as the file's header, stays.
- Every write, a first apply included, is checked to read back as the intended result, and an edit that can't be made safely is refused (exit 1, file untouched).
- Date-times round-trip unchanged. `Z` and `+00:00` are the same value, and the target keeps its spelling. TOML has no `null`.
- Comments are not moved when their key moves. A dotted or implicit table that the result empties is rewritten as an explicit `[table]` header.

## XML

Parsed with [roxmltree](https://github.com/RazrFalcon/roxmltree). A document maps onto keys and values the way `xmltodict` and nixpkgs' `pkgs.formats.xml` write it:

```xml
<configuration version="37">
  <folder id="a" path="/sync"/>
  <folder id="b" path="/photos"/>
  <options><minDiskFree unit="%">1</minDiskFree><relays>true</relays></options>
</configuration>
```

is `configuration` holding `@version`, a list of two `folder` elements each holding `@id` and `@path`, and `options`, which holds `minDiskFree` (`@unit` and `#text`) and `relays` (the value `"true"`).

- The root element is the document's one key, beside `!DOCTYPE` when it has a DOCTYPE. TARGET's and DESIRED's root elements must have the same name, or the run is refused (exit 1).
- A DOCTYPE is the key `!DOCTYPE` beside the root, holding the declaration's name and literals one space apart, each in double quotes unless it holds one (`fontconfig SYSTEM "urn:fontconfig:fonts.dtd"`), however the file spaces or quotes them, breaks lines in a literal, or spaces a public identifier. Its name is not checked against the root's. DESIRED's is written in place of TARGET's, or after the XML declaration (first, without one); one DESIRED drops is pruned when BASE held it, and one only the app's file holds is kept.
- An attribute is a key named `@` and its name, and an element's text is `#text` beside its attributes. A text-only element is a plain value, and an empty one (`<a/>` or `<a></a>`) is the empty string. Every value is a string: `8080` and `08080` differ.
- Where one input gives an element attributes or children and another only text, the text is read as `#text`, so a DESIRED `<minDiskFree>2</minDiskFree>` changes the text and keeps the app's `unit`. An element written empty across two lines (`<plugins>` and `</plugins>`, or Syncthing's `<folder id="a">` and `</folder>`) holds nothing: whitespace spanning lines where any input has attributes or children at that path is layout rather than text, in every input. So the element takes children, a record written that way equals one written `<folder id="a"/>`, and a DESIRED `<plugins/>` cannot empty one the app filled either. Whitespace on one line (`<sep> </sep>`) is text.
- A name repeated among siblings is a list. One input repeating it makes it a list in all three, so a TARGET with two `device` elements and a DESIRED with one merge as lists rather than one replacing the other. `--list PATH` makes the element at PATH a list even where every input holds it once (the path starts with the root element's name, and one that names nothing is reported). So does a `--merge-key`, at every path below the root where every element TARGET and DESIRED hold carries its field (a scoped one at its own path, a global one elsewhere), so a single record is not merged field by field into another. An element on the way to the nested field a list is matched by, such as `t` in `r/f=t/id`, stays a single element. `r/f=t/#text` matches by the text of `t`, whether or not `t` has attributes. A path where some element lacks the field, in any record, is not keyed, as for JSON, and stays merged field by field; `--list` makes such a path a list outright. Records are usually keyed by an attribute or a child element: `--merge-key @id`, `--merge-key configuration/folder=@id`, `--merge-key settings/servers/server=id`, or by one further in, `--merge-key r/f=t/@id`.
- Paths join names with `/`, as in `configuration/options/minDiskFree/#text`, and keep a name's prefix as written (`x:Key`). A namespace declaration is an attribute like any other, and names are not resolved to their namespace.
- Edits in place: comments, the prolog, indentation, attribute order and quoting, and the order of differently named siblings are kept on everything config-graft doesn't change. A changed value is written where it was, in its own quotes; a new element goes on its own line after its siblings, indented and ended as the document indents and ends its lines (tabs and CRLF included), and an empty one is closed the way the document closes one (`<a/>`, `<a />`, `<a></a>`). A document on one line stays on one line. Only an empty or first-apply target is written from scratch, two spaces a level.
- A comment is lost only with the element it is in, when that is removed. In a list without `--merge-key`, or under a key DESIRED holds several of, a changed element is a new one, which replaces the old one and its comments. One in an element whose text changes, that the result empties, or that changes between text and child elements stays in it. Elements of one name that the result reorders are written together where the first was, each with its own text; a record pruned while another is added is not a reorder. A comment that closes an element's line stays with it, and keeps its line when the element is removed. Comments are not moved when their element moves.
- An element holds text or child elements, never both, so where TARGET holds one and DESIRED the other, DESIRED's wins, as a value of another type does in JSON: DESIRED's child elements replace TARGET's text, and DESIRED's text replaces TARGET's child elements, **deleting the app's children**, with or without BASE, under `--no-prune`, and inside a keyed record. Whitespace on one line (`<sep> </sep>`) counts as text; whitespace across lines lays out an empty element and replaces nothing.
- An element that is `xsi:nil` (the XML Schema instance attribute, under any prefix bound to its namespace) holds no content, so a DESIRED that gives TARGET's nil element content removes its `xsi:nil`, and a DESIRED that makes an element nil removes TARGET's text or child elements, each with a warning and shown by `--diff`; an element TARGET already holds nil (spelled any way) keeps its children. A DESIRED element both nil and holding content is refused. `--no-prune` removes neither a nil nor text, and warns that the element holds both; it still removes child elements, as text over them does (above). All of this holds in a keyed record too; inside an element of a list matched by whole value, which the merge takes whole, `xsi:nil` is an attribute like any other.
- CDATA is read as text and written escaped. Comments and processing instructions are not values, and in an element with no child elements neither is whitespace that only lays one out: whitespace spanning lines before the text, and any whitespace after the text's last character. `<r>\n  <!--c-->\nt  </r>`, as `pkgs.formats.xml` writes a `#comment` beside `#text`, holds `t`, and `<r>\n  <!--c-->\n</r>` holds the empty string: it is managed as empty, as `<r/>` is, so a DESIRED `<r/>` leaves it and its comment as written. Leading whitespace on one line (`<r><!--c--> t</r>` holds ` t`, `<r> <!--c--> </r>` two spaces) and whitespace between two runs of text stay part of the value, and an element without a comment keeps all its whitespace.
- XML 1.0 and 1.1 are both read, each by its own rules. A document whose declaration says `version="1.1"` reads a NEL (U+0085) or U+2028 as a line end, in text, in an attribute value and between attributes, and a CR followed by a NEL as one; it may hold a character reference to a control character 1.0 forbids (`&#x1;`). It is refused (exit 1, file untouched) for a C1 control other than NEL (U+007F to U+009F) written as itself, which 1.1 allows only as a reference, and for a NEL or U+2028 inside its XML declaration, which 1.1 forbids there. Any other `1.x` is read as 1.0, as an XML 1.0 processor reads it. A control character only 1.1 allows is written as a reference: a first apply that holds one declares `version="1.1"`, and an edit that would put one in a 1.0 document is refused.
- Refused (exit 1, file untouched): a namespace prefix the document never declares (the parser requires namespace well-formedness), text beside child elements (mixed content), an internal DTD subset (`<!DOCTYPE x [...]>`, the only place an entity can be declared), a declared encoding other than UTF-8, and a plist, which the `plist` subcommand reconciles. A DOCTYPE that names only an external DTD, as fontconfig's does, is a value (above) whose DTD is never fetched, and a reference to any entity but XML's own five is refused as invalid XML, as is a character reference to a surrogate (`&#xd800;`) or past U+10FFFF, which names no character. So is what XML and its namespaces forbid but the parser accepts: an XML declaration with its settings out of order or out of range (`standalone="YES"`), a character reference written other than as decimal digits or `x` and hex digits (`&#+65;`), a processing instruction whose target is `xml` in any case or holds a colon, a public identifier holding a character one cannot, a name with a stray colon (`<:a/>`), a declaration of the `xmlns` prefix, and an empty prefix declaration (`xmlns:p=""`) in XML 1.0, or a name using a prefix XML 1.1 undeclared that way.
- An empty DESIRED is refused (exit 1, file untouched), since an XML document needs a root element. To remove everything you applied, declare the root element with nothing in it, such as `<configuration/>`: with BASE given, what it holds is pruned, and the app's own attributes and elements stay. A root that holds only text is emptied.
- Elements nested deeper than 256 are refused, each counting as two of the 512 containers JSON and YAML allow, since it may sit in a list. So is an element with more than 1024 attributes: the parser's check for a repeated one takes time quadratic in their number.
- Every write is checked to read back as the intended result before it lands.

## Warnings

Whenever a run changes something beyond the managed edits, or a flag applies to nothing, config-graft prints a `config-graft: warning:` line on stderr, usually naming the path (`.`-separated, `:` for plist, `/` for XML), which can step into an array element or a keyed record, as in `servers[name="web"].tags`. Warnings never change the exit code, and `--check` and `--stdout` print them too, except two that name the file instead of a key path (a dropped setuid, setgid or sticky bit, and a TARGET that changed, or was found emptied, before the write), which only a run that writes reports. A BASE that is there but cannot be used is reported too, naming the file, in every mode: the run then prunes nothing. See [SPEC §5 Diagnostics](../SPEC.md#diagnostics) for the full list.
