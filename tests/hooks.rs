//! `--decode` and `--encode`: TARGET's bytes go through the one on the way in and
//! the document through the other on the way out, inside the run's own pass. The
//! hooks here keep a JSON document under a `#` banner line, and log each call.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

mod common;
use common::{run, Fixture};

const BANNERED: &str = "# app 1.0\n{\"app\": 1}\n";
const MERGED: &str = "{\n  \"app\": 1,\n  \"managed\": true\n}\n";

/// A fixture with DESIRED managing one key, a log of hook calls, and the banner
/// hooks: decode drops the first line, encode puts back the original's, or
/// `# new` on a first apply.
struct Hooked {
    fx: Fixture,
    decode: PathBuf,
    encode: PathBuf,
}

impl Hooked {
    fn new() -> Hooked {
        let fx = Fixture::new("json");
        fs::write(fx.desired(), "{\"managed\": true}\n").unwrap();
        let hooked = Hooked {
            decode: fx.dir().join("decode"),
            encode: fx.dir().join("encode"),
            fx,
        };
        hooked.write_decode("sed 1d");
        hooked.write_encode(
            "cat \"$CONFIG_GRAFT_ORIGINAL\" > \"$DIR/encode.original\"\n\
             if [ \"$CONFIG_GRAFT_FIRST_APPLY\" = 0 ]; then head -n 1 \"$CONFIG_GRAFT_ORIGINAL\"; \
             else echo '# new'; fi\n\
             cat",
        );
        hooked
    }

    /// Make decode run `body` after logging its call and saving its stdin, both
    /// under `$call`: `check` for a call right after an encode's, which checks what
    /// that printed, and `decode` for any other.
    fn write_decode(&self, body: &str) {
        let body = format!(
            "case $(tail -n 1 \"$DIR/calls\" 2> /dev/null) in\n\
             encode*) call=check ;;\n\
             *) call=decode ;;\n\
             esac\n\
             echo $call >> \"$DIR/calls\"\n\
             cat > \"$DIR/$call.in\"\n\
             {body} < \"$DIR/$call.in\""
        );
        self.script(&self.decode, &body);
    }

    /// Make encode run `body` after logging its call and its argument count.
    fn write_encode(&self, body: &str) {
        let body = format!("echo \"encode $#\" >> \"$DIR/calls\"\n{body}");
        self.script(&self.encode, &body);
    }

    fn script(&self, path: &Path, body: &str) {
        let dir = self.fx.dir().display();
        fs::write(path, format!("#!/bin/sh\nset -e\nDIR='{dir}'\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Run `json` over the fixture with both hooks and `flags`.
    fn run(&self, flags: &[&str]) -> std::process::Output {
        self.run_format("json", flags)
    }

    /// [`Hooked::run`] with the subcommand `format`.
    fn run_format(&self, format: &str, flags: &[&str]) -> std::process::Output {
        let (target, desired) = (self.fx.target(), self.fx.desired());
        let mut args = vec![
            format,
            "--decode",
            self.decode.to_str().unwrap(),
            "--encode",
            self.encode.to_str().unwrap(),
        ];
        args.extend(flags);
        args.extend([target.to_str().unwrap(), desired.to_str().unwrap()]);
        run(&args)
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.fx.dir().join("calls")).unwrap_or_default()
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.fx.dir().join(name)).unwrap()
    }

    fn target(&self) -> String {
        fs::read_to_string(self.fx.target()).unwrap()
    }
}

/// Assert a run failed with exit 1, and return its stderr.
fn refused(out: &std::process::Output) -> String {
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn decode_reads_the_raw_bytes_and_encode_gets_the_document_and_the_original() {
    let h = Hooked::new();
    fs::write(h.fx.target(), BANNERED).unwrap();

    let out = h.run(&[]);

    assert!(out.status.success(), "{out:?}");
    assert_eq!(h.target(), format!("# app 1.0\n{MERGED}"));
    assert_eq!(h.read("decode.in"), BANNERED);
    assert_eq!(h.read("encode.original"), BANNERED);
    assert_eq!(h.calls(), "decode\nencode 0\ncheck\n");
}

/// A hook body that saves the `CONFIG_GRAFT_*` variables and the original's copy
/// under the call's own name (see [`Hooked::write_decode`]).
const DUMP_ENV: &str = "for v in HOOK FORMAT TARGET TARGET_RESOLVED FIRST_APPLY; do\n\
     eval \"echo $v=\\$CONFIG_GRAFT_$v\"\n\
     done > \"$DIR/${call:-encode}.env\"\n\
     cp \"$CONFIG_GRAFT_ORIGINAL\" \"$DIR/${call:-encode}.original\"";

#[test]
fn both_hooks_are_told_the_run_through_their_environment() {
    let h = Hooked::new();
    let real = h.fx.dir().join("real.json");
    fs::write(&real, BANNERED).unwrap();
    std::os::unix::fs::symlink(&real, h.fx.target()).unwrap();
    h.write_decode(&format!("{DUMP_ENV}\nsed 1d"));
    h.write_encode(&format!(
        "{DUMP_ENV}\nhead -n 1 \"$CONFIG_GRAFT_ORIGINAL\"\ncat"
    ));

    let out = h.run(&["--follow-symlinks"]);

    assert!(out.status.success(), "{out:?}");
    let (target, real) = (h.fx.target(), real.display().to_string());
    let target = target.display();
    let encoded = format!("# app 1.0\n{MERGED}");
    for (call, hook, original) in [
        ("decode", "decode", BANNERED),
        ("encode", "encode", BANNERED),
        ("check", "decode", &encoded),
    ] {
        assert_eq!(
            h.read(&format!("{call}.env")),
            format!(
                "HOOK={hook}\nFORMAT=json\nTARGET={target}\nTARGET_RESOLVED={real}\nFIRST_APPLY=0\n"
            )
        );
        assert_eq!(h.read(&format!("{call}.original")), original);
    }
    assert_eq!(h.read("check.in"), encoded);
    assert_eq!(h.calls(), "decode\nencode 0\ncheck\n");
    assert_eq!(fs::read_to_string(&real).unwrap(), encoded);
}

#[test]
fn a_target_not_followed_is_its_own_resolved_file() {
    let h = Hooked::new();
    fs::write(h.fx.target(), BANNERED).unwrap();
    h.write_encode(&format!("{DUMP_ENV}\necho '# app'\ncat"));

    let out = h.run(&[]);

    assert!(out.status.success(), "{out:?}");
    let target = h.fx.target().display().to_string();
    assert!(
        h.read("encode.env")
            .contains(&format!("TARGET={target}\nTARGET_RESOLVED={target}\n")),
        "{}",
        h.read("encode.env")
    );
}

#[test]
fn a_run_with_nothing_to_change_decodes_and_never_encodes() {
    let h = Hooked::new();
    let settled = format!("# app 1.0\n{MERGED}");
    fs::write(h.fx.target(), &settled).unwrap();

    let out = h.run(&[]);

    assert!(out.status.success(), "{out:?}");
    assert_eq!(h.target(), settled);
    assert_eq!(h.calls(), "decode\n");
}

#[test]
fn a_first_apply_decodes_nothing_and_encodes_against_an_empty_original() {
    let h = Hooked::new();
    h.write_decode(&format!("{DUMP_ENV}\nsed 1d"));
    h.write_encode(&format!("{DUMP_ENV}\necho '# new'\ncat"));

    let out = h.run(&[]);

    assert!(out.status.success(), "{out:?}");
    assert_eq!(h.target(), "# new\n{\n  \"managed\": true\n}\n");
    assert_eq!(h.read("encode.original"), "");
    assert!(h.read("encode.env").ends_with("FIRST_APPLY=1\n"));
    assert!(h.read("check.env").ends_with("FIRST_APPLY=0\n"));
    assert_eq!(h.calls(), "encode 0\ncheck\n");
}

#[test]
fn a_target_holding_only_whitespace_is_not_decoded() {
    let h = Hooked::new();
    fs::write(h.fx.target(), "\n").unwrap();

    let out = h.run(&[]);

    assert!(out.status.success(), "{out:?}");
    assert_eq!(h.read("encode.original"), "\n");
    assert_eq!(h.calls(), "encode 0\ncheck\n");
    // The encode is told it is a first apply: it has no banner of the app's to keep.
    assert_eq!(h.target(), "# new\n{\n  \"managed\": true\n}\n");
}

#[test]
fn what_a_program_that_succeeds_prints_on_stderr_is_passed_on() {
    let h = Hooked::new();
    fs::write(h.fx.target(), BANNERED).unwrap();
    h.write_decode("echo \"$call note\" >&2; sed 1d");
    h.write_encode("echo 'encode note' >&2; echo '# app 1.0'; cat");
    let out = h.run(&[]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "decode note\nencode note\ncheck note\n"
    );
}

#[test]
fn a_save_between_decode_and_the_rename_is_decoded_again_and_kept() {
    let h = Hooked::new();
    fs::write(h.fx.target(), BANNERED).unwrap();
    let target = h.fx.target();
    h.write_decode(&format!(
        "if [ ! -e \"$DIR/saved\" ]; then\n\
         : > \"$DIR/saved\"\n\
         printf '# app 1.1\\n{{\"app\": 2}}\\n' > '{}'\n\
         fi\n\
         sed 1d",
        target.display()
    ));

    let out = h.run(&[]);

    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        h.target(),
        "# app 1.1\n{\n  \"app\": 2,\n  \"managed\": true\n}\n"
    );
    assert_eq!(h.read("decode.in"), "# app 1.1\n{\"app\": 2}\n");
    assert_eq!(h.calls(), "decode\nencode 0\ncheck\n".repeat(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("changed"), "{stderr}");
}

#[test]
fn a_failing_decode_is_refused_with_its_status_and_stderr() {
    let h = Hooked::new();
    fs::write(h.fx.target(), BANNERED).unwrap();
    h.write_decode("echo 'not a wrapper I know' >&2\nexit 4\n:");

    let stderr = refused(&h.run(&[]));

    let decode = h.decode.display();
    assert!(
        stderr.contains(&format!("--decode {decode} failed for ")),
        "{stderr}"
    );
    assert!(stderr.contains("exit status: 4"), "{stderr}");
    assert!(stderr.contains("not a wrapper I know"), "{stderr}");
    assert_eq!(h.target(), BANNERED);
    assert_eq!(h.calls(), "decode\n");
}

#[test]
fn a_failing_encode_is_refused_and_writes_nothing() {
    let h = Hooked::new();
    fs::write(h.fx.target(), BANNERED).unwrap();
    h.write_encode("echo 'disk full' >&2\nexit 3");

    let stderr = refused(&h.run(&[]));

    let encode = h.encode.display();
    assert!(
        stderr.contains(&format!("--encode {encode} failed for ")),
        "{stderr}"
    );
    assert!(stderr.contains("exit status: 3"), "{stderr}");
    assert!(stderr.contains("disk full"), "{stderr}");
    assert_eq!(h.target(), BANNERED);
}

#[test]
fn a_decode_that_prints_nothing_for_a_file_that_holds_something_is_refused() {
    let h = Hooked::new();
    fs::write(h.fx.target(), BANNERED).unwrap();
    h.write_decode("printf '\\n' && cat > /dev/null");

    let stderr = refused(&h.run(&[]));

    assert!(stderr.contains("printed nothing"), "{stderr}");
    assert!(stderr.contains("exit status: 0"), "{stderr}");
    assert_eq!(h.target(), BANNERED);

    fs::write(h.fx.desired(), "<r/>").unwrap();
    let stderr = refused(&h.run_format("xml", &[]));
    assert!(stderr.contains("printed nothing"), "{stderr}");
    assert_eq!(h.target(), BANNERED);
}

#[test]
fn an_encode_that_prints_nothing_for_a_document_is_refused() {
    let h = Hooked::new();
    fs::write(h.fx.target(), BANNERED).unwrap();
    h.write_encode("cat > /dev/null");

    let stderr = refused(&h.run(&[]));

    assert!(stderr.contains("printed nothing"), "{stderr}");
    assert!(stderr.contains("refusing to empty the file"), "{stderr}");
    assert_eq!(h.target(), BANNERED);
}

#[test]
fn an_encode_may_print_nothing_for_an_empty_document() {
    let fx = Fixture::new("toml");
    let encode = fx.dir().join("encode");
    fs::write(&encode, "#!/bin/sh\ncat\n").unwrap();
    fs::set_permissions(&encode, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(fx.desired(), "# no keys\n").unwrap();
    let (target, desired) = (fx.target(), fx.desired());

    let out = run(&[
        "toml",
        "--stdout",
        "--encode",
        encode.to_str().unwrap(),
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);

    assert!(out.status.success(), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
}

#[test]
fn a_program_that_cannot_be_run_is_refused() {
    let h = Hooked::new();
    fs::write(h.fx.target(), BANNERED).unwrap();
    fs::remove_file(&h.decode).unwrap();

    let stderr = refused(&h.run(&[]));

    assert!(stderr.contains("could not be run"), "{stderr}");
    assert_eq!(h.target(), BANNERED);
}

#[test]
fn check_decodes_but_never_encodes() {
    let h = Hooked::new();
    fs::write(h.fx.target(), BANNERED).unwrap();

    let out = h.run(&["--check"]);

    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert_eq!(h.target(), BANNERED);
    assert_eq!(h.calls(), "decode\n");
}

#[test]
fn diff_shows_the_decoded_document_changing() {
    let h = Hooked::new();
    fs::write(h.fx.target(), BANNERED).unwrap();
    let plain = h.fx.dir().join("plain.json");
    fs::write(&plain, "{\"app\": 1}\n").unwrap();
    let desired = h.fx.desired();

    let hooked = h.run(&["--diff", "--check"]);
    let unhooked = run(&[
        "json",
        "--diff",
        "--check",
        plain.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);

    assert_eq!(hooked.status.code(), Some(3), "{hooked:?}");
    assert!(!hooked.stdout.is_empty());
    assert_eq!(hooked.stdout, unhooked.stdout);
}

/// More than a pipe holds, so the write to a program that exits without reading it
/// ends in a broken pipe: the program's own status and output decide the run.
#[test]
fn a_program_that_reads_none_of_a_large_input_is_judged_by_its_status() {
    let h = Hooked::new();
    let app = format!("{{\"app\": \"{}\"}}", "x".repeat(4 << 20));
    fs::write(h.fx.target(), format!("# app 1.0\n{app}\n")).unwrap();
    h.script(&h.decode, "echo '{\"app\": 1}'");
    h.script(&h.encode, "echo encoded");

    let out = h.run(&["--no-encode-check"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(h.target(), "encoded\n");

    fs::write(h.fx.target(), format!("# app 1.0\n{app}\n")).unwrap();
    h.script(&h.decode, "exit 4");
    assert!(refused(&h.run(&[])).contains("exit status: 4"));
}

#[test]
fn a_symlinked_target_is_refused_before_encode_runs() {
    let h = Hooked::new();
    let real = h.fx.dir().join("real.json");
    fs::write(&real, BANNERED).unwrap();
    std::os::unix::fs::symlink(&real, h.fx.target()).unwrap();

    let stderr = refused(&h.run(&[]));

    assert!(stderr.contains("--follow-symlinks"), "{stderr}");
    assert_eq!(fs::read_to_string(&real).unwrap(), BANNERED);
    assert_eq!(h.calls(), "decode\n");
}

#[test]
fn an_xml_document_is_edited_in_place_between_the_hooks() {
    let h = Hooked::new();
    let (target, desired) = (h.fx.target(), h.fx.desired());
    fs::write(
        &target,
        "# app 1.0\n<r>\n  <!-- app -->\n  <a x=\"1\">one</a>\n</r>\n",
    )
    .unwrap();
    fs::write(&desired, "<r><a x=\"2\"/></r>").unwrap();
    h.write_encode(&format!(
        "{DUMP_ENV}\nhead -n 1 \"$CONFIG_GRAFT_ORIGINAL\"\ncat"
    ));

    let out = run(&[
        "xml",
        "--decode",
        h.decode.to_str().unwrap(),
        "--encode",
        h.encode.to_str().unwrap(),
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);

    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        h.target(),
        "# app 1.0\n<r>\n  <!-- app -->\n  <a x=\"2\">one</a>\n</r>\n"
    );
    assert!(h.read("encode.env").contains("FORMAT=xml\n"));
}

#[test]
fn stdout_prints_the_encoded_bytes_and_writes_nothing() {
    let h = Hooked::new();
    fs::write(h.fx.target(), BANNERED).unwrap();

    let out = h.run(&["--stdout"]);

    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("# app 1.0\n{MERGED}")
    );
    assert_eq!(h.target(), BANNERED);
    assert_eq!(h.calls(), "decode\nencode 0\ncheck\n");
}

#[test]
fn a_decode_without_an_encode_is_a_usage_error() {
    let h = Hooked::new();
    fs::write(h.fx.target(), BANNERED).unwrap();
    let (target, desired) = (h.fx.target(), h.fx.desired());

    for mode in [&[][..], &["--check"], &["--stdout"]] {
        let mut args = vec!["json", "--decode", h.decode.to_str().unwrap()];
        args.extend(mode);
        args.extend([target.to_str().unwrap(), desired.to_str().unwrap()]);

        let out = run(&args);

        assert_eq!(out.status.code(), Some(2), "{mode:?}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("--encode <PROG>"), "{mode:?}: {stderr}");
    }
    assert_eq!(h.target(), BANNERED);
    assert_eq!(h.calls(), "");
}

#[test]
fn an_encode_without_a_decode_wraps_a_plain_document() {
    let h = Hooked::new();
    let (target, desired) = (h.fx.target(), h.fx.desired());
    fs::write(&target, "{\"app\": 1}\n").unwrap();
    h.write_encode("echo '# wrapped'\ncat");

    let out = run(&[
        "json",
        "--encode",
        h.encode.to_str().unwrap(),
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);

    assert!(out.status.success(), "{out:?}");
    assert_eq!(h.target(), format!("# wrapped\n{MERGED}"));
}

#[test]
fn a_wrapped_binary_plist_stays_binary() {
    let h = Hooked::new();
    let (target, desired) = (h.fx.target(), h.fx.desired());
    let dictionary = |key: &str| {
        let mut entries = plist::Dictionary::new();
        entries.insert(key.into(), plist::Value::Boolean(true));
        plist::Value::Dictionary(entries)
    };
    let mut wrapped = b"# app 1.0\n".to_vec();
    dictionary("app").to_writer_binary(&mut wrapped).unwrap();
    fs::write(&target, wrapped).unwrap();
    dictionary("managed").to_file_xml(&desired).unwrap();
    h.write_decode("tail -n +2");

    let out = run(&[
        "plist",
        "--decode",
        h.decode.to_str().unwrap(),
        "--encode",
        h.encode.to_str().unwrap(),
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);

    assert!(out.status.success(), "{out:?}");
    let written = fs::read(&target).unwrap();
    let document = written.strip_prefix(b"# app 1.0\n").unwrap();
    assert!(document.starts_with(b"bplist00"), "{written:?}");
    let merged = plist::Value::from_reader(std::io::Cursor::new(document)).unwrap();
    assert_eq!(merged.as_dictionary().unwrap().len(), 2);
}

/// The start of the refusal of an encode whose bytes don't decode to the document.
fn encode_check_refusal(h: &Hooked) -> String {
    format!(
        "--encode {} made bytes for {} that --decode {} does not turn back into the \
         reconciled document",
        h.encode.display(),
        h.fx.target().display(),
        h.decode.display()
    )
}

#[test]
fn an_encode_that_cuts_the_file_short_is_refused_and_writes_nothing() {
    let h = Hooked::new();
    let gzipped = Command::new("sh")
        .args(["-c", "echo '{\"app\": 1}' | gzip -cn"])
        .output()
        .unwrap()
        .stdout;
    fs::write(h.fx.target(), &gzipped).unwrap();
    h.write_decode("gzip -dc");
    h.write_encode("gzip -cn | head -c 40");

    let stderr = refused(&h.run(&[]));

    assert!(
        stderr.contains(&format!(
            "{}: it failed (exit status: 1)",
            encode_check_refusal(&h)
        )),
        "{stderr}"
    );
    assert!(stderr.contains("nothing was written"), "{stderr}");
    assert!(stderr.contains("--no-encode-check"), "{stderr}");
    assert!(stderr.contains("Its stderr:\n"), "{stderr}");
    assert!(stderr.contains("unexpected end of file"), "{stderr}");
    assert_eq!(fs::read(h.fx.target()).unwrap(), gzipped);
}

/// Each way the check can find that an encode's bytes are not the document, with
/// `--stdout` refused as a write is, and `--no-encode-check` writing them anyway.
#[test]
fn an_encode_whose_bytes_do_not_decode_to_the_document_is_refused_unless_told() {
    let cases = [
        (
            "echo '# app'; echo '{\"app\": 1}'",
            "it printed another document",
        ),
        ("echo '# app'; echo '[1]'", "it printed another document"),
        (
            "echo '# app'; echo '{\"app\"'",
            "what it printed is not valid JSON (",
        ),
        ("echo '# app'", "it printed nothing (exit status: 0)"),
    ];
    for (body, why) in cases {
        let h = Hooked::new();
        fs::write(h.fx.target(), BANNERED).unwrap();
        h.write_encode(&format!("cat > /dev/null\n{body}"));

        for mode in [&[][..], &["--stdout"]] {
            let out = h.run(mode);

            let stderr = refused(&out);
            assert!(
                stderr.contains(&format!("{}: {why}", encode_check_refusal(&h))),
                "{body}: {stderr}"
            );
            assert!(out.stdout.is_empty(), "{body}: {out:?}");
            assert_eq!(h.target(), BANNERED, "{body}");
        }
        fs::remove_file(h.fx.dir().join("calls")).unwrap();

        let out = h.run(&["--no-encode-check"]);

        assert!(out.status.success(), "{body}: {out:?}");
        assert!(h.target().starts_with("# app\n"), "{body}");
        assert_eq!(h.calls(), "decode\nencode 0\n", "{body}");
    }
}

#[test]
fn a_decode_that_cannot_be_run_again_is_refused() {
    let h = Hooked::new();
    fs::write(h.fx.target(), BANNERED).unwrap();
    h.write_encode("head -n 1 \"$CONFIG_GRAFT_ORIGINAL\"\ncat\nrm \"$DIR/decode\"");

    let stderr = refused(&h.run(&[]));

    assert!(
        stderr.contains(&format!(
            "{}: it could not be run: ",
            encode_check_refusal(&h)
        )),
        "{stderr}"
    );
    assert_eq!(h.target(), BANNERED);
}

/// The check compares values, so an encode may lay the document out its own way.
#[test]
fn an_encode_that_only_reformats_the_document_is_written() {
    let head = "head -n 1 \"$CONFIG_GRAFT_ORIGINAL\"\ncat > \"$DIR/document\"\n";
    let cases = [
        (
            "json",
            "{\"n\": 10}\n",
            "{\"managed\": 1}\n",
            "{\"managed\":1.0,\"n\":1e1}",
        ),
        (
            "yaml",
            "# kept\nn: [1, 2]\n",
            "managed: 1\n",
            "{managed: 1, n: [1, 2]}",
        ),
        (
            "toml",
            "[t]\nn = 1\n",
            "[t]\nmanaged = 1\n",
            "t = { managed = 1, n = 1 }",
        ),
        (
            "xml",
            "<r>\n  <n>1</n>\n</r>\n",
            "<r><managed>1</managed></r>",
            "<r><n>1</n>\n<managed>1</managed></r>",
        ),
    ];
    for (format, app, managed, encoded) in cases {
        let h = Hooked::new();
        fs::write(h.fx.target(), format!("# app 1.0\n{app}")).unwrap();
        fs::write(h.fx.desired(), managed).unwrap();
        h.write_encode(&format!("{head}cat <<'EOF'\n{encoded}\nEOF"));

        let out = h.run_format(format, &[]);

        assert!(out.status.success(), "{format}: {out:?}");
        assert_eq!(h.target(), format!("# app 1.0\n{encoded}\n"), "{format}");
        assert_eq!(h.calls(), "decode\nencode 0\ncheck\n", "{format}");
    }
}

/// The document checked against is the one serialized, with what serializing it
/// settles: here an XML plist's whole-second dates, and `--list`'s one-item list,
/// which reads back as one element.
#[test]
fn a_document_its_format_reads_back_in_another_shape_passes_the_check() {
    let h = Hooked::new();
    let mut entries = plist::Dictionary::new();
    let fractional = std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_500);
    entries.insert("when".into(), plist::Value::Date(fractional.into()));
    plist::Value::Dictionary(entries)
        .to_file_binary(h.fx.desired())
        .unwrap();
    let out = h.run_format("plist", &[]);
    assert!(out.status.success(), "{out:?}");
    assert!(h.target().contains("1970-01-01T00:00:01Z"), "{out:?}");

    let h = Hooked::new();
    fs::write(h.fx.target(), "# app 1.0\n<r><a>1</a></r>\n").unwrap();
    fs::write(h.fx.desired(), "<r><b>1</b></r>").unwrap();
    let out = h.run_format("xml", &["--list", "r/b"]);
    assert!(out.status.success(), "{out:?}");
    assert!(h.target().contains("<b>1</b>"), "{}", h.target());
}

/// An empty document's encoding may be empty, which the next run reads as a missing
/// TARGET without decoding it, and one that is not must decode to something, since
/// the next run would refuse a file whose decode prints nothing.
#[test]
fn an_empty_document_is_checked_only_when_its_encoding_holds_something() {
    let toml = |encode: &str| {
        let h = Hooked::new();
        fs::write(h.fx.desired(), "# no keys\n").unwrap();
        h.write_encode(encode);
        let out = h.run_format("toml", &["--stdout"]);
        (h, out)
    };

    let (h, out) = toml("cat");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(h.calls(), "encode 0\n");

    let (h, out) = toml("echo '# new'");
    let stderr = refused(&out);
    assert!(
        stderr.contains(&format!(
            "{}: it printed nothing (",
            encode_check_refusal(&h)
        )),
        "{stderr}"
    );
}

#[test]
fn an_encode_check_is_only_for_a_decode() {
    let h = Hooked::new();
    let (target, desired) = (h.fx.target(), h.fx.desired());

    let out = run(&[
        "json",
        "--no-encode-check",
        "--encode",
        h.encode.to_str().unwrap(),
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--decode <PROG>"), "{stderr}");
}
