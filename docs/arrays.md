# Arrays

Objects merge key by key. A scalar in DESIRED replaces TARGET's, unless the two are already equal, in which case TARGET's spelling is kept. `null` is an ordinary value, not a delete marker: only the BASE-to-DESIRED diff removes keys. An object left empty by a prune is removed, but one DESIRED declares, or one the app had already emptied, is kept.

Arrays are always merged three-way against BASE, in every file format alike. The merge keeps what either side added, prunes what DESIRED dropped, and preserves reordering on either side.

There is no way to own a list wholesale: an element the app adds is kept, and a managed element the app deletes stays deleted.

The merge applies only when both sides hold an array at that key; otherwise DESIRED's value replaces TARGET's. A managed array that you drop from DESIRED entirely is pruned as one value, and only if TARGET still holds what BASE had.

The exact rules are in [SPEC §5](../SPEC.md#5-merge--type-semantics).

## How the merge works

For each element, by value:

- an element is kept if TARGET or DESIRED has it and neither side deleted it since BASE;
- an element in BASE that DESIRED dropped is pruned (unless `--no-prune`, or a `--keep` naming the array, a key above it, or anything inside it), and one the user deleted from TARGET stays deleted;
- a reordering on either side is preserved, including a move on each side.

With no BASE, every element counts as new, so the result holds every element of both sides and nothing is pruned. An element only DESIRED has goes where DESIRED puts it, not at the end, and two elements TARGET and DESIRED hold in different orders are a conflict, since without BASE nothing says which side moved them.

## Lists that repeat a value

A list may hold one value more than once, as a colour does. When only one side changed such a list since BASE, that side's list is taken exactly as it stands. With `[0, 0, 0]` in BASE:

- nobody changed it: it stays `[0, 0, 0]`, on every run;
- you change it to `[0, 0, 1]`: the file gets `[0, 0, 1]`;
- the app changes it to `[255, 0, 0]`: that stays. Only a change that leaves the first of each value and nothing else, here `[0]`, is undone, because earlier versions of config-graft cut lists that way;
- both change it, the app to `[0, 0, 0, 5]` and you to `[0, 0, 1]`: the two are merged, each value is kept once (`[0, 5, 1]`), and config-graft warns on stderr about the repeats it dropped.

A list that isn't in the file yet, or is empty there on a run with no BASE, is written as you declared it.

**A list the app already has.** On a run with no BASE, a list already in the file counts as one the app made, so yours is merged into it rather than replacing it: `[255, 0, 0]` in the file and `[0, 0, 0]` declared give `[255, 0]`, with a warning. Later runs leave that alone, since you haven't changed the list since. To get a fixed-length list as you declared it, delete its key from the file once, and the next run writes it whole. Don't leave an empty list there: with a BASE, that says the app removed every element. In XML a list with no elements and no list are the same thing, so delete its elements before the first run, or delete them and then run once without BASE.

If TARGET and DESIRED reorder elements in ways no single order can satisfy, that is a conflict. config-graft still produces a deterministic result, preferring TARGET's order where nothing else decides, and prints a warning naming the array and every element placed against one side's order: a record by its key (`name="b"`), a plain value as it is, and anything else by its place (`` `l[0]` in TARGET``). Reorders elsewhere in the array still land. The exit code is unchanged.

## Keyed lists: `--merge-key`

By default the merge matches elements by their whole value, which breaks down for a list of records. Say the app owns a `servers` list and has added a `status` field to `web`, and you manage each server's `replicas` and want to bump `web` from 2 to 3:

```jsonc
// TARGET
{ "servers": [ { "name": "web", "replicas": 2, "status": "healthy" } ] }
// DESIRED
{ "servers": [ { "name": "web", "replicas": 3 } ] }
```

Without a key, the edited `web` reads as a deletion plus an insertion, and you get two `web` entries:

```json
{ "servers": [
  { "name": "web", "replicas": 2, "status": "healthy" },
  { "name": "web", "replicas": 3 }
] }
```

With `--merge-key name`, `web` is matched by its `name` and its fields merge three-way like any object: the managed `replicas` updates, the app's `status` survives, and there is one entry:

```json
{ "servers": [ { "name": "web", "replicas": 3, "status": "healthy" } ] }
```

Forms of `--merge-key`, which can be repeated:

- `--merge-key name` applies to every array of objects.
- `--merge-key name,id` gives candidate fields; the first one present wins.
- `--merge-key metadata.name` names a field nested inside each record, its keys joined as a path's are: `.`, `:` for plist, `/` for XML. Every other form takes one too, as in `--merge-key items=metadata.name,id`.
- `--merge-key servers=name` applies only to the array at that path. The path runs from the document root (or, inside a matched record, from that record), with segments joined by `.` (`:` for plist, `/` for XML), so `--merge-key spec.containers=name` and `--merge-key spec.template.containers=name` can differ. A scoped key whose path names no array in any input is reported on stderr, and so is one whose field no element of the array carries.

A nested field is for records whose identity sits below their top level. Here the app adds its own `id` and `label` to each entry, and only `app.bundle` says which one it is:

```jsonc
// TARGET
{ "entries": [ { "id": 7, "app": { "bundle": "org.mail", "label": "Mail" } } ] }
// DESIRED
{ "entries": [ { "app": { "bundle": "org.mail" }, "pinned": true } ] }
```

With `--merge-key entries=app.bundle` the two are one record:

```json
{ "entries": [ { "id": 7, "app": { "bundle": "org.mail", "label": "Mail" }, "pinned": true } ] }
```

The field is followed through objects only. A record where a step is missing, or is a list or a plain value, doesn't carry it, and the next candidate is tried.

A key that holds the separator is written in double quotes, as is one that is empty, starts with a quote, has leading or trailing spaces, or holds `=` or (in a field) `,`. What is in the quotes is a JSON string and names exactly that key. The shell takes quotes of its own away, so wrap the whole spec in single quotes:

```sh
config-graft json --merge-key '"my.servers"=name' config.json desired.json
config-graft json --merge-key 'items=metadata.labels."app.kubernetes.io/name"' config.json desired.json
```

Warnings and `--diff` print a key path the same way, so one without a `[...]` selector or index can be copied into the flag as it is.

A `--merge-key` that names no field (`servers=`), whose path is empty, or with an empty key without quotes in its path or a field (`.=name` and `servers=name.`, or `:=name` for plist), is a usage error (exit 2), and so is a quote that is never closed, one around something that isn't valid JSON, or text after the closing one.

Keying engages only when a key resolves and every element on both sides is an object carrying it; otherwise the merge falls back to matching by value. When no element of an array your DESIRED holds carries the field you named for it with `PATH=FIELD`, which is usually a typo, config-graft warns; it says nothing when only some elements lack it, or for a `--merge-key FIELD` that applies everywhere. A key you declare once is one record: if the file holds more under it, such as the two `web` entries above from a run without the key, the first is kept and merged and the rest are dropped, with a warning.

You can also declare several records under one key, such as two `ssh` forwards. Since the key doesn't say which is which, they are matched by whole value, as in a list without a key, and what the app wrote in one never ends up in another. That has two effects to know about:

- If the app changes one of them, or deletes one, that stands while your declaration is unchanged. The exception is when only one record is left under the key: the others are then added again, because earlier versions of config-graft cut them.
- If you change one after the app added a field to it, or it has such a field before the first run, the app's version stays beside yours, with a warning. Delete the one you don't want by hand. Without a BASE every run is a first run, so give such a list one, or it can grow each time.

A record you drop from DESIRED is pruned as one value, and only if TARGET's copy still equals BASE's. If the app has changed or added a field in it since, the whole record is kept, your fields included.

A warning about an array inside a matched record names it with a selector, such as `servers[name="web"].tags`, or `items[metadata.name="web"].tags` for a nested field.
