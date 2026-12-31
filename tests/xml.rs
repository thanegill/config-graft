//! XML CLI integration tests.

use std::fs;

mod common;
use common::{applies_then_settles, run, stderr_of, Fixture};

/// Reconcile `desired` over `target` with `base` and `flags`, and return what
/// TARGET holds afterwards.
fn reconciled(target: &str, desired: &str, base: Option<&str>, flags: &[&str]) -> String {
    let fx = Fixture::new("xml");
    let (target_path, desired_path, base_path) = (fx.target(), fx.desired(), fx.base());
    fs::write(&target_path, target).unwrap();
    fs::write(&desired_path, desired).unwrap();
    let mut args = vec!["xml"];
    args.extend_from_slice(flags);
    args.extend([
        target_path.to_str().unwrap(),
        desired_path.to_str().unwrap(),
    ]);
    if let Some(base) = base {
        fs::write(&base_path, base).unwrap();
        args.push(base_path.to_str().unwrap());
    }
    let out = run(&args);
    assert!(out.status.success(), "{out:?}");
    fs::read_to_string(&target_path).unwrap()
}

#[test]
fn an_edit_keeps_comments_layout_and_the_apps_own_elements() {
    let target = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                  <!-- Maven user settings -->\n\
                  <settings xmlns=\"http://maven.apache.org/SETTINGS/1.0.0\">\n    \
                  <!-- where artifacts land -->\n    \
                  <localRepository>/srv/m2</localRepository>\n    \
                  <servers>\n        \
                  <server>\n            \
                  <id>app</id>\n            \
                  <password>p</password> <!-- keep -->\n        \
                  </server>\n    \
                  </servers>\n\
                  </settings>\n";
    let written = applies_then_settles(
        "xml",
        target.as_bytes(),
        b"<settings><offline>true</offline><servers><server><id>mine</id></server></servers>\
          </settings>",
        &["--merge-key", "settings/servers/server=id"],
        "+ settings/offline = \"true\"\n~ settings/servers/server: \
         [{\"id\":\"app\",\"password\":\"p\"}] => \
         [{\"id\":\"app\",\"password\":\"p\"},{\"id\":\"mine\"}]\n",
    );
    assert_eq!(
        String::from_utf8(written).unwrap(),
        target
            .replace(
                "        </server>\n    </servers>",
                "        </server>\n        <server>\n            <id>mine</id>\n        \
                 </server>\n    </servers>",
            )
            .replace(
                "    </servers>\n</settings>",
                "    </servers>\n    <offline>true</offline>\n</settings>",
            )
    );
}

/// Handing an attribute, an element's text and a whole element to the app: DESIRED
/// drops them all, BASE still holds them, and only what is not named is pruned.
#[test]
fn a_kept_attribute_text_or_element_stays_while_the_rest_is_pruned() {
    let held = "<r>\n  <a>1</a>\n  <gui theme=\"dark\" size=\"2\"/>\n  \
                <name lang=\"en\">mine</name>\n  <dirs><dir>x</dir></dirs>\n  \
                <drop>1</drop>\n</r>\n";
    assert_eq!(
        reconciled(
            held,
            "<r><a>1</a></r>",
            Some(held),
            &[
                "--keep",
                "r/gui/@theme",
                "--keep",
                "r/name/#text",
                "--keep",
                "r/dirs",
                "--keep",
                "r/missing",
            ],
        ),
        "<r>\n  <a>1</a>\n  <gui theme=\"dark\"/>\n  <name>mine</name>\n  \
         <dirs><dir>x</dir></dirs>\n</r>\n"
    );
}

/// A kept list loses none of its elements, one-item lists and keyed records
/// included, though DESIRED still holds the list.
#[test]
fn a_kept_list_keeps_the_elements_desired_dropped() {
    let held = "<r>\n  <d id=\"a\"/>\n  <d id=\"b\"/>\n  <e id=\"a\"/>\n  <e id=\"b\"/>\n</r>\n";
    let desired = "<r><d id=\"a\"/><e id=\"a\"/></r>";
    for flags in [
        ["--list", "r/d", "--list", "r/e"],
        ["--merge-key", "r/d=@id", "--merge-key", "r/e=@id"],
    ] {
        let flags = [&flags[..], &["--keep", "r/d"]].concat();
        assert_eq!(
            reconciled(held, desired, Some(held), &flags),
            "<r>\n  <d id=\"a\"/>\n  <d id=\"b\"/>\n  <e id=\"a\"/>\n</r>\n",
            "{flags:?}"
        );
    }
}

/// The app repeats the element that holds a kept key, so it is a list now. Where
/// DESIRED holds the list, the element BASE held would be pruned whole, the kept key
/// with it; a list DESIRED dropped stays anyway, since the app changed it.
#[test]
fn a_kept_key_survives_the_app_repeating_its_element() {
    let base = "<r><a><k>1</k><x>1</x></a></r>";
    let target = "<r>\n  <a><k>1</k><x>1</x></a>\n  <a><x>9</x></a>\n</r>\n";
    let desired = "<r><b>1</b></r>";
    let kept = "<r>\n  <a><k>1</k><x>1</x></a>\n  <a><x>9</x></a>\n  <b>1</b>\n</r>\n";
    for (desired, stopped) in [(desired, false), ("<r><a><x>9</x></a><b>1</b></r>", true)] {
        let (code, _, stderr, written) = nil_run(target, desired, Some(base), &["--keep", "r/a/k"]);
        assert_eq!((code, written.as_str()), (Some(0), kept), "{desired:?}");
        assert_eq!(
            stderr.contains("--keep `r/a/k` runs into the array `r/a`"),
            stopped,
            "{stderr}"
        );
    }
}

/// `--keep` protects a key from the prune, not from what DESIRED writes: DESIRED's
/// content still clears TARGET's nil.
#[test]
fn a_kept_nil_is_still_settled_against_desireds_content() {
    let nil = "<r xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n  \
               <a xsi:nil=\"true\"/>\n</r>\n";
    assert_eq!(
        reconciled(nil, "<r><a>1</a></r>", None, &["--keep", "r/a/@xsi:nil"]),
        nil.replace("<a xsi:nil=\"true\"/>", "<a>1</a>")
    );
}

#[test]
fn first_apply_writes_a_declared_document_and_settles() {
    let written = applies_then_settles(
        "xml",
        b"",
        b"<settings><gui enabled=\"true\"><port>8384</port></gui></settings>",
        &[],
        "+ settings/gui/@enabled = \"true\"\n+ settings/gui/port = \"8384\"\n",
    );
    assert_eq!(
        String::from_utf8(written).unwrap(),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<settings>\n  <gui enabled=\"true\">\n    \
         <port>8384</port>\n  </gui>\n</settings>\n"
    );
}

#[test]
fn diff_paths_join_names_with_a_slash() {
    applies_then_settles(
        "xml",
        b"<cfg><gui enabled=\"false\"/><keep>1</keep></cfg>",
        b"<cfg><gui enabled=\"true\"/><new>x</new></cfg>",
        &[],
        "~ cfg/gui/@enabled: \"false\" => \"true\"\n+ cfg/new = \"x\"\n",
    );
}

#[test]
fn keyed_records_merge_in_place_and_the_apps_own_are_kept() {
    let target = "<configuration version=\"37\">\n\
                  <folder id=\"a\" path=\"/a\" rescan=\"60\"><device id=\"d1\"/></folder>\n\
                  <folder id=\"app\" path=\"/app\"/>\n\
                  </configuration>\n";
    let desired = "<configuration><folder id=\"a\" path=\"/a2\"/></configuration>";
    let base = "<configuration><folder id=\"a\" path=\"/a\"/></configuration>";
    let result = reconciled(
        target,
        desired,
        Some(base),
        &["--merge-key", "configuration/folder=@id"],
    );
    assert_eq!(
        result,
        "<configuration version=\"37\">\n<folder id=\"a\" path=\"/a2\" rescan=\"60\">\
         <device id=\"d1\"/></folder>\n<folder id=\"app\" path=\"/app\"/>\n</configuration>\n"
    );
}

#[test]
fn a_single_record_is_still_a_list_under_a_scoped_merge_key() {
    // Without the scope, the one `server` each side holds would merge field by
    // field, giving the app's server DESIRED's id.
    let target = "<settings><servers><server><id>app</id><password>p</password></server>\
                  </servers></settings>";
    let desired = "<settings><servers><server><id>mine</id></server></servers></settings>";
    let result = reconciled(
        target,
        desired,
        None,
        &["--merge-key", "settings/servers/server=id"],
    );
    assert_eq!(
        result,
        "<settings><servers><server><id>app</id><password>p</password></server>\
         <server><id>mine</id></server></servers></settings>"
    );
}

#[test]
fn list_makes_a_single_unkeyed_element_a_list() {
    let target = "<o><listenAddress>default</listenAddress></o>";
    let desired = "<o><listenAddress>tcp://0.0.0.0:22000</listenAddress></o>";
    assert_eq!(
        reconciled(target, desired, None, &[]),
        "<o><listenAddress>tcp://0.0.0.0:22000</listenAddress></o>"
    );
    assert_eq!(
        reconciled(target, desired, None, &["--list", "o/listenAddress"]),
        "<o><listenAddress>default</listenAddress>\
         <listenAddress>tcp://0.0.0.0:22000</listenAddress></o>"
    );
}

#[test]
fn text_set_on_an_element_with_attributes_keeps_them() {
    assert_eq!(
        reconciled(
            "<o><minDiskFree unit=\"%\">1</minDiskFree></o>",
            "<o><minDiskFree>2</minDiskFree></o>",
            None,
            &[],
        ),
        "<o><minDiskFree unit=\"%\">2</minDiskFree></o>"
    );
}

#[test]
fn a_managed_attribute_is_pruned_only_while_unchanged() {
    let desired = "<cfg/>";
    let base = "<cfg mode=\"dark\"><size>1</size></cfg>";
    assert_eq!(
        reconciled(
            "<cfg mode=\"dark\" app=\"1\"><size>2</size></cfg>",
            desired,
            Some(base),
            &[]
        ),
        "<cfg app=\"1\"><size>2</size></cfg>"
    );
}

#[test]
fn a_root_declared_with_nothing_in_it_removes_what_was_applied() {
    let base = "<!DOCTYPE cfg SYSTEM \"cfg.dtd\"><cfg a=\"1\"><b>1</b><l>1</l><l>2</l></cfg>";
    for (target, expected) in [
        (base, "<cfg/>"),
        (
            "<!-- k -->\n<!DOCTYPE cfg SYSTEM \"cfg.dtd\">\n\
             <cfg a=\"1\" app=\"2\"><b>edited</b><c/><l>1</l><l>2</l></cfg>\n",
            "<!-- k -->\n<cfg app=\"2\"><b>edited</b><c/></cfg>\n",
        ),
    ] {
        assert_eq!(reconciled(target, "<cfg/>", Some(base), &[]), expected);
    }
}

/// An empty DESIRED, as a failed build leaves one, would prune every element.
#[test]
fn an_empty_desired_is_refused_and_an_empty_target_or_base_is_none() {
    let fx = Fixture::new("xml");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    let paths = [&target, &desired, &base].map(|path| path.to_str().unwrap());
    let args = ["xml", paths[0], paths[1], paths[2]];
    let held = "<r><a>1</a><app/></r>";
    for empty in ["", " \n\t", "\u{feff}", "\u{feff}\r\n"] {
        fs::write(&target, held).unwrap();
        fs::write(&desired, empty).unwrap();
        fs::write(&base, "<r><a>1</a></r>").unwrap();
        let stderr = stderr_of(&args);
        assert!(
            stderr.contains("does not exist or is empty, so there is no XML to reconcile toward"),
            "{empty:?}: {stderr}"
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), held, "{empty:?}");

        fs::write(&desired, "<r><b>1</b></r>").unwrap();
        fs::write(&base, empty).unwrap();
        let out = run(&args);
        assert!(out.status.success(), "{empty:?}: {out:?}");
        assert!(out.stderr.is_empty(), "{empty:?}: {out:?}");
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "<r><a>1</a><app/><b>1</b></r>",
            "{empty:?}"
        );

        fs::write(&target, empty).unwrap();
        let out = run(&args);
        assert!(out.status.success(), "{empty:?}: {out:?}");
        let written = fs::read_to_string(&target).unwrap();
        assert!(
            written.contains("<r>\n  <b>1</b>\n</r>"),
            "{empty:?}: {written}"
        );
    }
}

#[test]
fn a_prune_that_drops_a_prefix_still_in_use_is_refused_by_name() {
    let fx = Fixture::new("xml");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    let app = "<cfg xmlns:p=\"u\"><p:a/></cfg>";
    fs::write(&target, app).unwrap();
    fs::write(&desired, "<cfg/>").unwrap();
    fs::write(&base, "<cfg xmlns:p=\"u\"/>").unwrap();
    let stderr = stderr_of(&[
        "xml",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(
        stderr.contains("a namespace prefix whose declaration the result drops"),
        "{stderr}"
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), app);
}

#[test]
fn a_document_nested_too_deep_is_refused_in_elements() {
    let fx = Fixture::new("xml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "<a/>").unwrap();
    fs::write(
        &desired,
        format!("{}{}", "<a>".repeat(257), "</a>".repeat(257)),
    )
    .unwrap();
    let stderr = stderr_of(&["xml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        stderr.contains("nests deeper than the 256 elements config-graft reads"),
        "{stderr}"
    );
}

#[test]
fn different_root_elements_are_refused_with_target_untouched() {
    let fx = Fixture::new("xml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "<app/>").unwrap();
    fs::write(&desired, "<settings/>").unwrap();
    let stderr = stderr_of(&["xml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    let refusal = format!(
        "TARGET at {} has the root element <app> but DESIRED at {} has <settings>",
        target.display(),
        desired.display()
    );
    assert!(stderr.contains(&refusal), "{stderr}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "<app/>");
}

#[test]
fn a_target_config_graft_cannot_read_is_refused_not_overwritten() {
    let cases = [
        (
            "<r>text<k/></r>",
            "text beside child elements (mixed content)",
        ),
        (
            "<!DOCTYPE r [<!ENTITY e \"x\">]><r>&e;</r>",
            "an internal DTD subset",
        ),
        (
            "<?xml version=\"1.0\" encoding=\"UTF-16\"?><r/>",
            "an encoding other than UTF-8",
        ),
        (
            "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict/></plist>",
            "a plist (use the plist subcommand)",
        ),
        ("<r>&undeclared;</r>", "is not valid XML"),
        ("<r><k></r>", "is not valid XML"),
    ];
    for (contents, reason) in cases {
        let fx = Fixture::new("xml");
        let (target, desired) = (fx.target(), fx.desired());
        fs::write(&target, contents).unwrap();
        fs::write(&desired, "<r><k>v</k></r>").unwrap();
        let stderr = stderr_of(&["xml", target.to_str().unwrap(), desired.to_str().unwrap()]);
        assert!(stderr.contains(reason), "{contents}: {stderr}");
        assert!(stderr.contains("refusing to treat it as empty"), "{stderr}");
        assert_eq!(fs::read_to_string(&target).unwrap(), contents);
    }
}

#[test]
fn an_unreadable_desired_writes_nothing() {
    let fx = Fixture::new("xml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "<r/>").unwrap();
    fs::write(&desired, "<r>a<b/></r>").unwrap();
    let stderr = stderr_of(&["xml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(stderr.contains("nothing was written"), "{stderr}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "<r/>");
}

#[test]
fn a_write_keeps_the_declaration_doctype_and_byte_order_mark() {
    let target = "\u{feff}<?xml version=\"1.0\"?>\n<!DOCTYPE fontconfig SYSTEM \
                  \"urn:fontconfig:fonts.dtd\">\n<fontconfig><dir>a</dir></fontconfig>\n";
    assert_eq!(
        reconciled(
            target,
            "<fontconfig><cache>c</cache></fontconfig>",
            None,
            &[]
        ),
        "\u{feff}<?xml version=\"1.0\"?>\n<!DOCTYPE fontconfig SYSTEM \
         \"urn:fontconfig:fonts.dtd\">\n<fontconfig><dir>a</dir><cache>c</cache></fontconfig>\n"
    );
}

#[test]
fn a_target_already_holding_the_result_is_left_as_it_is() {
    let fx = Fixture::new("xml");
    let (target, desired) = (fx.target(), fx.desired());
    let compact = "<cfg><!-- mine --><a  x='1'>v</a><b></b></cfg>";
    fs::write(&target, compact).unwrap();
    fs::write(&desired, "<cfg><a x=\"1\">v</a><b/></cfg>").unwrap();
    let check = run(&[
        "xml",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(check.status.code(), Some(0), "{check:?}");
    assert!(
        run(&["xml", target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), compact);
}

#[test]
fn list_is_an_xml_only_flag() {
    let out = run(&["json", "--list", "a", "t.json", "d.json"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn a_list_path_with_an_empty_name_is_a_usage_error() {
    for path in ["", "r//a", "r/a/"] {
        let out = run(&["xml", "--list", path, "t.xml", "d.xml"]);
        assert_eq!(out.status.code(), Some(2), "{path:?}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("has an empty name in it"),
            "{out:?}"
        );
    }
}

#[test]
fn a_nested_merge_key_names_a_child_an_attribute_or_text_below_the_record() {
    for (key, app, mine) in [
        ("r/f=t/id", "<t><id>a</id></t>", "<t><id>b</id></t>"),
        ("r/f=t/@id", "<t id=\"a\"/>", "<t id=\"b\"/>"),
        ("r/f=t/#text", "<t k=\"1\">a</t>", "<t k=\"1\">b</t>"),
        ("r/f=x:t/@x:id", "<x:t x:id=\"a\"/>", "<x:t x:id=\"b\"/>"),
        ("t/u/@id", "<t><u id=\"a\"/></t>", "<t><u id=\"b\"/></t>"),
    ] {
        let root = |records: &str| format!("<r xmlns:x=\"urn:x\">{records}</r>");
        // A lone record on each side is still a list, and a matched one keeps what
        // the app added to it.
        assert_eq!(
            reconciled(
                &root(&format!("<f>{app}<up>1</up></f>")),
                &root(&format!("<f>{mine}</f>")),
                None,
                &["--merge-key", key],
            ),
            root(&format!("<f>{app}<up>1</up></f><f>{mine}</f>")),
            "{key}"
        );
        assert_eq!(
            reconciled(
                &root(&format!("<f>{app}<up>1</up><v>1</v></f>")),
                &root(&format!("<f>{app}<v>2</v></f>")),
                None,
                &["--merge-key", key],
            ),
            root(&format!("<f>{app}<up>1</up><v>2</v></f>")),
            "{key}"
        );
    }
}

#[test]
fn an_element_on_the_way_to_a_nested_key_that_only_base_repeats_stays_single() {
    let key = ["--merge-key", "r/f=t/id"];
    let base = "<r><f><t><id>a</id></t><t><id>old</id></t><v>1</v><w>1</w></f></r>";
    for (target, desired, merged) in [
        (
            "<r><f><t><id>z</id></t><app>1</app></f></r>",
            "<r><f><t><id>a</id></t><v>2</v></f></r>",
            "<r><f><t><id>z</id></t><app>1</app></f><f><t><id>a</id></t><v>2</v></f></r>",
        ),
        (
            "<r><f><t><id>a</id></t></f><f><t><id>z</id></t></f></r>",
            "<r><f><t><id>a</id></t><v>2</v></f></r>",
            "<r><f><t><id>a</id></t><v>2</v></f><f><t><id>z</id></t></f></r>",
        ),
        // BASE's record has no key, so it is no ancestor and nothing is pruned by it.
        (
            "<r><f><t><id>a</id></t><v>1</v><w>1</w></f></r>",
            "<r><f><t><id>a</id></t><v>2</v></f></r>",
            "<r><f><t><id>a</id></t><v>2</v><w>1</w></f></r>",
        ),
    ] {
        assert_eq!(reconciled_twice(target, desired, base, &key), merged);
        assert_eq!(reconciled_twice(merged, desired, desired, &key), merged);
    }
    // Nor does one on the way to a field that is only tried make another BASE record
    // lose it: matched by its `t/id`, it does not say the app removed DESIRED's.
    let once = "<f><t><id>o</id></t></f>";
    let twice = "<f><t><id>o</id></t><t><id>o</id></t></f>";
    for other in [once, twice] {
        assert_eq!(
            reconciled_twice(
                "<r><f id=\"3\"><t/><app/></f></r>",
                "<r><f id=\"1\"><t/></f></r>",
                &format!("<r><f id=\"1\"><t><id>a</id></t></f>{other}</r>"),
                &["--merge-key", "r/f=t/id,@id"],
            ),
            "<r><f id=\"3\"><t/><app/></f><f id=\"1\"><t/></f></r>",
            "{other}"
        );
    }
    // A field only tried leaves its steps to the other keys.
    assert_eq!(
        reconciled(
            "<r><f id=\"1\"><t k=\"a\"/><app/></f></r>",
            "<r><f id=\"1\"><t k=\"b\"/></f></r>",
            None,
            &["--merge-key", "r/f=t/id,@id", "--merge-key", "t=@k"]
        ),
        "<r><f id=\"1\"><t k=\"a\"/><t k=\"b\"/><app/></f></r>"
    );
    // A record in another list that lacks the key changes nothing.
    let doc = |records: &str, other: &str| format!("<r><g n=\"x\">{records}</g>{other}</r>");
    let other = "<g n=\"y\"><f/></g>";
    let desired = doc("<f><t><id>a</id></t><v>2</v></f>", "");
    let merged = doc(
        "<f><t><id>a</id></t><app/><v>2</v></f><f><t><id>z</id></t></f>",
        other,
    );
    let flags = ["--merge-key", "r/g=@n", "--merge-key", "f=t/id"];
    assert_eq!(
        reconciled_twice(
            &doc(
                "<f><t><id>a</id></t><app/></f><f><t><id>z</id></t></f>",
                other
            ),
            &desired,
            &doc("<f><t><id>a</id></t><t><id>old</id></t></f>", ""),
            &flags
        ),
        merged
    );
    assert_eq!(
        reconciled_twice(&merged, &desired, &desired, &flags),
        merged
    );
}

#[test]
fn a_nested_merge_key_of_three_keys_checks_and_holds_single_each_step() {
    let target = "<r><f><t><u><id>a</id></u></t><app>1</app></f></r>";
    let desired = "<r><f><t><u><id>a</id></u></t><v>2</v></f></r>";
    for other in [["--merge-key", "id"], ["--list", "r/f/t/u"]] {
        let flags = [&["--merge-key", "r/f=t/u/id"][..], &other].concat();
        assert_eq!(
            reconciled(target, desired, None, &flags),
            "<r><f><t><u><id>a</id></u></t><app>1</app><v>2</v></f></r>",
            "{other:?}"
        );
    }
}

#[test]
fn text_beside_another_inputs_attributes_keys_a_list_by_text() {
    for (key, app, mine) in [
        (
            "r/f=t/#text",
            "<f><t k=\"1\">a</t><up>1</up></f>",
            "<f><t>b</t></f>",
        ),
        ("r/f=#text", "<f k=\"1\">a</f>", "<f>b</f>"),
    ] {
        assert_eq!(
            reconciled(
                &format!("<r>{app}</r>"),
                &format!("<r>{mine}</r>"),
                None,
                &["--merge-key", key]
            ),
            format!("<r>{app}{mine}</r>"),
            "{key}"
        );
    }
    // Whitespace across lines is layout there, not text to match by, and BASE's
    // attributes alone would not key the list on the next run.
    for (target, desired, base, merged) in [
        (
            "<r><f k=\"1\">\n</f></r>",
            "<r><f>b</f></r>",
            "<r/>",
            "<r><f k=\"1\">b</f></r>",
        ),
        (
            "<r><f>a</f></r>",
            "<r><f>b</f></r>",
            "<r><f k=\"1\">a</f></r>",
            "<r><f>b</f></r>",
        ),
        (
            "<r><f>b</f><f>c</f></r>",
            "<r><f>a</f><f>b</f></r>",
            "<r><f k=\"1\">a</f></r>",
            "<r><f>a</f><f>b</f><f>c</f></r>",
        ),
        (
            "<r><f>a</f><f>c</f></r>",
            "<r><f>b</f></r>",
            "<r><f k=\"1\">a</f><f>a</f><f>b</f></r>",
            "<r><f>c</f></r>",
        ),
    ] {
        assert_eq!(
            reconciled_twice(target, desired, base, &["--merge-key", "r/f=#text"]),
            merged
        );
    }
}

#[test]
fn a_nested_text_key_does_not_depend_on_the_elements_attributes() {
    let app = "<f id=\"1\"><t>b</t><app/></f>";
    let mine = "<f id=\"1\"><t>c</t></f>";
    let doc = |records: &str| format!("<r>{records}</r>");
    for (key, target, base, merged) in [
        // Only BASE gives `t` an attribute, and the next run's BASE does not.
        (
            "r/f=t/#text,@id",
            doc(app),
            doc("<f id=\"2\"><t k=\"1\">d</t></f>"),
            doc(&format!("{app}{mine}")),
        ),
        // The run prunes the record with the last attribute `t` has.
        (
            "r/f=t/#text,@id",
            doc(&format!("<f id=\"1\"><t k=\"1\">a</t></f>{app}")),
            doc("<f id=\"1\"><t k=\"1\">a</t></f>"),
            doc(&format!("{app}{mine}")),
        ),
        // No `t` has an attribute in any input.
        ("r/f=t/#text", doc(app), doc(app), doc(mine)),
        (
            "r/f=t/#text",
            doc(app),
            doc("<f/>"),
            doc(&format!("{app}{mine}")),
        ),
    ] {
        let (desired, flags) = (doc(mine), ["--merge-key", key]);
        assert_eq!(reconciled_twice(&target, &desired, &base, &flags), merged);
        assert_eq!(
            reconciled_twice(&merged, &desired, &desired, &flags),
            merged
        );
    }
    // One record is matched by its text and another by the field tried before it.
    assert_eq!(
        reconciled_twice(
            "<r><f id=\"9\"><t>z</t></f><f><t>b</t><app/></f></r>",
            "<r><f><t>b</t><v>2</v></f></r>",
            "<r/>",
            &["--merge-key", "r/f=@id,t/#text"],
        ),
        "<r><f id=\"9\"><t>z</t></f><f><t>b</t><app/><v>2</v></f></r>"
    );
    // BASE's record is matched by its text, not by the `@id` the others fall back to,
    // so it does not say the app removed DESIRED's.
    for attribute in ["", " k=\"1\""] {
        assert_eq!(
            reconciled_twice(
                "<r><f id=\"3\"><t/><app/></f></r>",
                "<r><f id=\"1\"><t/></f></r>",
                &format!("<r><f id=\"1\"><t{attribute}>a</t></f></r>"),
                &["--merge-key", "r/f=t/#text,@id"],
            ),
            "<r><f id=\"3\"><t/><app/></f><f id=\"1\"><t/></f></r>",
            "{attribute}"
        );
    }
}

#[test]
fn a_nested_text_key_holds_in_each_list_whatever_another_lacks() {
    let app = "<f id=\"1\"><t>b</t><app/></f>";
    let mine = "<f id=\"1\"><t>c</t></f>";
    let removed = "<f id=\"1\"><t k=\"1\">a</t></f>";
    let doc = |records: &str, other: &str| format!("<r><g n=\"x\">{records}</g>{other}</r>");
    let other = "<g n=\"y\"><f/></g>";
    let flags = ["--merge-key", "r/g=@n", "--merge-key", "f=t/#text,@id"];
    let (desired, merged) = (doc(mine, ""), doc(&format!("{app}{mine}"), other));
    assert_eq!(
        reconciled_twice(
            &doc(&format!("{removed}{app}"), other),
            &desired,
            &doc(removed, ""),
            &flags
        ),
        merged
    );
    assert_eq!(
        reconciled_twice(&merged, &desired, &desired, &flags),
        merged
    );

    // One element of the list carries the text, so nothing is reported.
    let fx = Fixture::new("xml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "<r><f><t>a</t></f><f><v>1</v></f></r>").unwrap();
    fs::write(&desired, "<r><f><t>a</t></f></r>").unwrap();
    let paths = [target.to_str().unwrap(), desired.to_str().unwrap()];
    let out = run(&["xml", "--merge-key", "r/f=t/#text", paths[0], paths[1]]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
}

#[test]
fn a_nested_text_key_tried_after_the_ones_that_match_leaves_text_managed() {
    let key = ["--merge-key", "r/f=@id,t/#text"];
    let desired = "<r><f id=\"1\"><t/></f></r>";
    assert_eq!(
        reconciled("<r><f id=\"1\"><t>x</t></f></r>", desired, None, &key),
        desired
    );
    // Nor is it shaped below an element that is no list.
    let doc = |text: &str, other: &str| {
        format!("<r><g n=\"x\"><f><t>{text}</t></f></g>{other}</r>").replace("<t></t>", "<t/>")
    };
    let other = "<g n=\"y\"><f/></g>";
    assert_eq!(
        reconciled(
            &doc("x", other),
            &doc("", ""),
            None,
            &["--merge-key", "r/g=@n", "--merge-key", "f=t/#text"]
        ),
        doc("", other)
    );
    // Another element is matched by its text, so an empty `t` manages none.
    let target = "<r><f id=\"1\"><t>x</t></f><f><t>q</t></f></r>";
    assert_eq!(reconciled(target, desired, None, &key), target);
}

#[test]
fn a_nested_text_key_matches_no_empty_element_and_leaves_the_rest_as_written() {
    let key = ["--merge-key", "r/f=t/#text"];
    // An empty `t` carries no text, so nothing is keyed and one record stays one.
    let target = "<r><f><t k=\"2\">c</t><w>2</w><v>1</v><app>app0</app></f></r>";
    assert_eq!(
        reconciled(target, "<r><f><t/><v>2</v></f></r>", None, &key),
        target.replace("<v>1</v>", "<v>2</v>")
    );
    // Reading `t` as a map rewrites nothing the merge leaves alone.
    let target = "<r>\n  <f><t><!-- app --> a</t><n></n></f>\n  <f><t><![CDATA[b]]></t></f>\n</r>";
    let desired = "<r><f><t>b</t></f><f><t> a</t></f></r>";
    assert_eq!(reconciled(target, desired, None, &key), target);
}

#[test]
fn equal_elements_desired_repeats_all_stay() {
    let declared = "<r><c>0</c><c>0</c><c>0</c></r>";
    let changed = "<r><c>0</c><c>0</c><c>1</c></r>";
    let written = reconciled("", declared, None, &[]);
    assert_eq!(written.matches("<c>0</c>").count(), 3, "{written}");
    for base in [None, Some(declared)] {
        assert_eq!(reconciled(&written, declared, base, &[]), written);
    }
    let edited = reconciled(declared, changed, Some(declared), &[]);
    assert_eq!(edited, changed);
    assert_eq!(reconciled(&edited, changed, Some(declared), &[]), edited);
    // The app removed one, and its list stands.
    let shorter = "<r><c>0</c><c>0</c></r>";
    assert_eq!(reconciled(shorter, declared, Some(declared), &[]), shorter);
}

#[test]
fn a_nested_merge_key_is_named_with_a_slash() {
    let fx = Fixture::new("xml");
    let (target, desired) = (fx.target(), fx.desired());
    let record = "<f><t id=\"a\"/></f>";
    fs::write(&target, format!("<r>{record}{record}</r>")).unwrap();
    fs::write(&desired, format!("<r>{record}</r>")).unwrap();
    let paths = [target.to_str().unwrap(), desired.to_str().unwrap()];
    let out = run(&["xml", "--merge-key", "r/f=t/@id", paths[0], paths[1]]);
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "config-graft: warning: array `r/f` in TARGET holds [t/@id=\"a\"] 2 times; DESIRED \
         holds one record under that key, so the merge keeps the first and drops the rest\n"
    );
    fs::write(&target, "<r><f/></r>").unwrap();
    let out = run(&["xml", "--merge-key", "r/f=t/@id,@n", paths[0], paths[1]]);
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "config-graft: warning: --merge-key scope `r/f`: an element there carries none of \
         `t/@id,@n`, so it is not keyed and merges field by field; --list makes it a list\n"
    );
    // Where the name is a list all the same, no element of it carries the key.
    fs::write(&target, format!("<r>{record}<f/></r>")).unwrap();
    let out = run(&["xml", "--merge-key", "r/f=t/@di", paths[0], paths[1]]);
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "config-graft: warning: --merge-key scope `r/f`: no element of the array `r/f` in \
         TARGET or DESIRED carries `t/@di`, so they are matched by whole value\n"
    );
}

#[test]
fn a_record_keyed_inside_a_record_merges_in_place() {
    let target = "<r><f id=\"a\"><d id=\"1\" v=\"old\"/></f><f id=\"b\"/></r>";
    let desired = "<r><f id=\"a\"><d id=\"1\" v=\"new\"/></f></r>";
    let merged = "<r><f id=\"a\"><d id=\"1\" v=\"new\"/></f><f id=\"b\"/></r>";
    assert_eq!(
        reconciled(
            target,
            desired,
            None,
            &["--merge-key", "r/f=@id", "--merge-key", "d=@id"]
        ),
        merged
    );
    // A scope through a list from the root names nothing the merge keys, so the
    // record list beneath it is merged by value, as JSON's would be, and the
    // scope is reported.
    let fx = Fixture::new("xml");
    let (target_path, desired_path) = (fx.target(), fx.desired());
    fs::write(&target_path, target).unwrap();
    fs::write(&desired_path, desired).unwrap();
    let out = run(&[
        "xml",
        "--merge-key",
        "r/f=@id",
        "--merge-key",
        "r/f/d=@id",
        target_path.to_str().unwrap(),
        desired_path.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("--merge-key scope `r/f/d`"),
        "{out:?}"
    );
    assert!(fs::read_to_string(&target_path)
        .unwrap()
        .contains("<d id=\"1\" v=\"new\"/>"));
}

#[test]
fn a_scope_inside_a_record_starts_at_the_nearest_one() {
    let target = "<r><f id=\"a\"><g k=\"1\"><d id=\"1\" v=\"old\"/></g></f></r>";
    let desired = "<r><f id=\"a\"><g k=\"1\"><d id=\"1\" v=\"new\"/></g></f></r>";
    assert_eq!(
        reconciled(
            target,
            desired,
            None,
            &[
                "--merge-key",
                "r/f=@id",
                "--merge-key",
                "g=@k",
                "--merge-key",
                "d=@id"
            ],
        ),
        "<r><f id=\"a\"><g k=\"1\"><d id=\"1\" v=\"new\"/></g></f></r>"
    );
}

#[test]
fn a_global_merge_key_keeps_a_lone_record_on_each_side() {
    assert_eq!(
        reconciled(
            "<r id=\"root\"><folder id=\"app\" path=\"/app\"/></r>",
            "<r><folder id=\"mine\" path=\"/mine\"/></r>",
            None,
            &["--merge-key", "@id"],
        ),
        "<r id=\"root\"><folder id=\"app\" path=\"/app\"/>\
         <folder id=\"mine\" path=\"/mine\"/></r>"
    );
}

#[test]
fn keyed_records_settle() {
    applies_then_settles(
        "xml",
        b"<settings version=\"2\">\n    <setting id=\"a\" default=\"true\">1</setting>\n    \
          <setting id=\"b\">x</setting>\n</settings>\n",
        b"<settings><setting id=\"a\">2</setting></settings>",
        &["--merge-key", "@id"],
        "~ settings/setting: [{\"@id\":\"a\",\"@default\":\"true\",\"#text\":\"1\"},{\"@id\":\"b\",\
         \"#text\":\"x\"}] => [{\"@id\":\"a\",\"@default\":\"true\",\"#text\":\"2\"},{\"@id\":\"b\",\
         \"#text\":\"x\"}]\n",
    );
}

#[test]
fn a_pretty_printed_empty_element_takes_children() {
    assert_eq!(
        reconciled(
            "<r>\n  <plugins>\n  </plugins>\n</r>\n",
            "<r><plugins><p>x</p></plugins></r>",
            None,
            &[],
        ),
        "<r>\n  <plugins>\n    <p>x</p>\n  </plugins>\n</r>\n"
    );
    // The other way round, DESIRED's layout is not a value, so nothing changes.
    let unchanged = "<r><plugins><p>x</p></plugins></r>";
    assert_eq!(
        reconciled(
            unchanged,
            "<r>\n  <plugins>\n  </plugins>\n</r>\n",
            None,
            &[]
        ),
        unchanged
    );
}

#[test]
fn a_list_path_that_names_no_element_is_reported() {
    let fx = Fixture::new("xml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "<r><a/></r>").unwrap();
    fs::write(&desired, "<r><a/></r>").unwrap();
    let out = run(&[
        "xml",
        "--list",
        "a",
        "--list",
        "r/a",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "config-graft: warning: --list `a` names no element below the root element in \
         TARGET, DESIRED or BASE, so it applies to nothing; a path starts with the root \
         element's name\n"
    );
}

#[test]
fn a_record_written_empty_across_lines_settles_against_itself() {
    let config =
        "<configuration version=\"10\">\n    <folder id=\"f1\" path=\"t/\">\n    </folder>\n    \
                  <folder id=\"f2\" path=\"t/\">\n        <order>random</order>\n    </folder>\n\
                  </configuration>\n";
    assert_eq!(reconciled(config, config, None, &[]), config);
    // An edit elsewhere leaves it written as it was, which reads back as the
    // empty record the result holds.
    let edited = reconciled(
        config,
        "<configuration><options>1</options></configuration>",
        None,
        &[],
    );
    assert_eq!(
        edited,
        config.replace(
            "\n</configuration>",
            "\n    <options>1</options>\n</configuration>"
        )
    );
    let plain = "<r>\n  <p>\n  </p>\n  <p><x/></p>\n  <o>a</o>\n</r>\n";
    assert_eq!(
        reconciled(plain, "<r><o>b</o></r>", None, &[]),
        plain.replace(">a<", ">b<")
    );
}

#[test]
fn an_unknown_entity_is_refused_by_its_place() {
    let fx = Fixture::new("xml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "<r><a>red&blue;</a></r>").unwrap();
    fs::write(&desired, "<r><a>x</a></r>").unwrap();
    let out = run(&["xml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("is not valid XML (line 1, column 10: unknown entity reference)"),
        "{err}"
    );
}

#[test]
fn an_undeclared_namespace_prefix_is_refused_by_name() {
    let fx = Fixture::new("xml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(
        &target,
        "<fontconfig><const xsi:nil=\"true\"/></fontconfig>",
    )
    .unwrap();
    fs::write(&desired, "<fontconfig/>").unwrap();
    let stderr = stderr_of(&["xml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        stderr.contains("cannot reconcile a namespace prefix the document does not declare"),
        "{stderr}"
    );
}

const SURROGATES: &str = "<r><k>&#xd802;&#xdc02;</k></r>";

/// A reference to a surrogate names no character, so a write could only put
/// something else in its place: refused, with TARGET left as it was.
fn refuses_the_surrogates(target_text: &str, desired_text: &str) {
    let fx = Fixture::new("xml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, target_text).unwrap();
    fs::write(&desired, desired_text).unwrap();
    let stderr = stderr_of(&["xml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        stderr.contains("(line 1, column 7: malformed entity reference)"),
        "{stderr}"
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), target_text);
}

#[test]
fn a_target_with_a_character_reference_to_a_surrogate_is_refused() {
    refuses_the_surrogates(SURROGATES, "<r><n>1</n></r>");
}

#[test]
fn a_desired_with_a_character_reference_to_a_surrogate_is_refused() {
    refuses_the_surrogates("<r/>", SURROGATES);
}

#[test]
fn whitespace_text_another_record_has_children_beside_is_kept() {
    assert_eq!(
        reconciled(
            "<r><item name=\"a\"><sep> </sep></item><item name=\"b\"><sep><x/></sep></item>\
             <k>1</k></r>",
            "<r><k>2</k></r>",
            Some("<r><sep><x/></sep></r>"),
            &[],
        ),
        "<r><item name=\"a\"><sep> </sep></item><item name=\"b\"><sep><x/></sep></item>\
         <k>2</k></r>"
    );
}

#[test]
fn a_global_merge_key_leaves_an_element_without_the_field_merged_by_fields() {
    assert_eq!(
        reconciled(
            "<r><gui id=\"g\" port=\"1\"/></r>",
            "<r><gui port=\"2\"/></r>",
            None,
            &["--merge-key", "@id"],
        ),
        "<r><gui id=\"g\" port=\"2\"/></r>"
    );
}

#[test]
fn a_scope_whose_element_lacks_the_field_is_reported_as_unkeyed() {
    let fx = Fixture::new("xml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "<r><gui/></r>").unwrap();
    fs::write(&desired, "<r><gui name=\"b\" port=\"2\"/></r>").unwrap();
    let out = run(&[
        "xml",
        "--merge-key",
        "r/gui=@name",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "config-graft: warning: --merge-key scope `r/gui`: an element there carries none \
         of `@name`, so it is not keyed and merges field by field; --list makes it a list\n"
    );
}

#[test]
fn an_unkeyed_scope_is_reported_only_where_a_lone_element_merges_field_by_field() {
    let stderr_for = |target: &str, desired: &str, flags: &[&str]| {
        let fx = Fixture::new("xml");
        let (target_path, desired_path) = (fx.target(), fx.desired());
        fs::write(&target_path, target).unwrap();
        fs::write(&desired_path, desired).unwrap();
        let mut args = vec!["xml"];
        args.extend_from_slice(flags);
        args.extend([
            target_path.to_str().unwrap(),
            desired_path.to_str().unwrap(),
        ]);
        let out = run(&args);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let desired = "<r><gui name=\"b\" port=\"2\"/></r>";
    let scope = ["--merge-key", "r/gui=@name"];
    assert_eq!(
        stderr_for("<r><gui/><gui port=\"1\"/></r>", desired, &scope),
        ""
    );
    assert_eq!(
        stderr_for(
            "<r><gui/></r>",
            desired,
            &[scope[0], scope[1], "--list", "r/gui"]
        ),
        ""
    );
    // `t` is on the way to the key `f` is matched by, so it is never a list, whatever
    // field its own scope names.
    let record = "<r><f><t><id>a</id></t></f></r>";
    assert_eq!(
        stderr_for(
            record,
            record,
            &["--merge-key", "r/f=t/id", "--merge-key", "t=@zz"]
        ),
        "config-graft: warning: --merge-key scope `t` names no array in TARGET, DESIRED or \
         BASE, so it applies to nothing; inside a keyed record a scope starts at the record\n"
    );
    let inside_unkeyed = stderr_for(
        "<r><f><d/></f><f><d/></f></r>",
        "<r><f><d port=\"2\"/></f></r>",
        &["--merge-key", "d=@id"],
    );
    assert!(
        inside_unkeyed.contains("--merge-key scope `d` names no array"),
        "{inside_unkeyed}"
    );
}

#[test]
fn a_scoped_merge_key_makes_a_list_only_where_every_element_carries_the_field() {
    assert_eq!(
        reconciled(
            "<r><gui/></r>",
            "<r><gui name=\"b\" port=\"2\"/></r>",
            None,
            &["--merge-key", "r/gui=@name"],
        ),
        "<r><gui name=\"b\" port=\"2\"/></r>"
    );
    assert_eq!(
        reconciled(
            "<r><gui name=\"a\" x=\"1\"/></r>",
            "<r><gui name=\"b\" port=\"2\"/></r>",
            None,
            &["--merge-key", "r/gui=@name"],
        ),
        "<r><gui name=\"a\" x=\"1\"/><gui name=\"b\" port=\"2\"/></r>"
    );
}

#[test]
fn a_base_element_without_the_key_does_not_merge_two_records() {
    assert_eq!(
        reconciled(
            "<r><gui id=\"a\" x=\"app\"/></r>",
            "<r><gui id=\"b\"/></r>",
            Some("<r><gui/></r>"),
            &["--merge-key", "@id"],
        ),
        "<r><gui id=\"a\" x=\"app\"/><gui id=\"b\"/></r>"
    );
}

#[test]
fn a_list_the_merge_empties_is_written_as_no_element() {
    assert_eq!(
        reconciled(
            "<r><p><c>1</c></p><k>x</k></r>",
            "<r><p><c>2</c></p></r>",
            Some("<r><p><c>1</c><c>2</c></p></r>"),
            &[],
        ),
        "<r><p/><k>x</k></r>"
    );
    assert_eq!(
        reconciled(
            "<r><p><c id=\"a\"/></p></r>",
            "<r><p><c id=\"b\"/></p></r>",
            Some("<r><p><c id=\"a\"/><c id=\"b\"/></p></r>"),
            &["--merge-key", "@id"],
        ),
        "<r><p/></r>"
    );
}

/// Once BASE is the DESIRED just applied, a name that every input holds once is
/// a list only if `--list` or a merge key says so, as the module's `--list` for
/// a Nix list does; without one it is a value, which the next run adds back.
#[test]
fn a_list_the_merge_empties_stays_empty_on_the_next_run() {
    let fx = Fixture::new("xml");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    let paths = [
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ];
    for (initial, desired_text, base_text, flags) in [
        (
            "<r><p><c>1</c></p><k>x</k></r>",
            "<r><p><c>2</c></p></r>",
            "<r><p><c>1</c><c>2</c></p></r>",
            &["--list", "r/p/c"][..],
        ),
        (
            "<r><p><c id=\"a\"/></p></r>",
            "<r><p><c id=\"b\"/></p></r>",
            "<r><p><c id=\"a\"/><c id=\"b\"/></p></r>",
            &["--merge-key", "@id"][..],
        ),
    ] {
        fs::write(&target, initial).unwrap();
        fs::write(&desired, desired_text).unwrap();
        fs::write(&base, base_text).unwrap();
        let run_with = |extra: &[&str]| run(&[&["xml"], flags, extra, &paths[..]].concat());
        assert!(run_with(&[]).status.success());
        let written = fs::read_to_string(&target).unwrap();
        // The same three inputs again, then BASE as the module records it: the
        // DESIRED just applied.
        assert_eq!(run_with(&["--check"]).status.code(), Some(0), "{written}");
        fs::write(&base, desired_text).unwrap();
        assert_eq!(run_with(&["--check"]).status.code(), Some(0), "{written}");
        assert!(run_with(&[]).status.success());
        assert_eq!(fs::read_to_string(&target).unwrap(), written);
    }
}

#[test]
fn an_empty_list_is_read_into_target_only_where_desired_and_base_both_hold_it() {
    // A pruned element whose only other child is a list BASE held is still
    // pruned whole, not left behind empty.
    assert_eq!(
        reconciled(
            "<r><p><k>x</k></p><z/></r>",
            "<r><z/></r>",
            Some("<r><p><k>x</k><c>1</c><c>2</c></p><z/></r>"),
            &[],
        ),
        "<r><z/></r>"
    );
    assert_eq!(
        reconciled(
            "<r><f id=\"1\"><p><k>x</k></p></f><f id=\"2\"><p><c>1</c><c>2</c></p></f></r>",
            "<r><f id=\"1\"/></r>",
            Some("<r><f id=\"1\"><p><k>x</k></p></f></r>"),
            &["--merge-key", "@id"],
        ),
        "<r><f id=\"1\"/><f id=\"2\"><p><c>1</c><c>2</c></p></f></r>"
    );
    // A plain add reads as an add, not as a list the file held empty.
    applies_then_settles(
        "xml",
        b"<r><k/></r>",
        b"<r><s>1</s><s>2</s></r>",
        &[],
        "+ r/s = [\"1\",\"2\"]\n",
    );
}

#[test]
fn without_list_an_emptied_single_name_is_added_back_once_then_settles() {
    let fx = Fixture::new("xml");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    let paths = [
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ];
    let desired_text = "<r><p><c>2</c></p></r>";
    fs::write(&target, "<r><p><c>1</c></p><k>x</k></r>").unwrap();
    fs::write(&desired, desired_text).unwrap();
    fs::write(&base, "<r><p><c>1</c><c>2</c></p></r>").unwrap();
    let run_with = |extra: &[&str]| run(&[&["xml"], extra, &paths[..]].concat());
    assert!(run_with(&[]).status.success());
    assert_eq!(fs::read_to_string(&target).unwrap(), "<r><p/><k>x</k></r>");
    fs::write(&base, desired_text).unwrap();
    assert!(run_with(&[]).status.success());
    let added_back = fs::read_to_string(&target).unwrap();
    assert_eq!(added_back, "<r><p><c>2</c></p><k>x</k></r>");
    assert_eq!(run_with(&["--check"]).status.code(), Some(0));
    assert!(run_with(&[]).status.success());
    assert_eq!(fs::read_to_string(&target).unwrap(), added_back);
}

/// The run, then the same run again, which must change nothing.
fn reconciled_twice(target: &str, desired: &str, base: &str, flags: &[&str]) -> String {
    let fx = Fixture::new("xml");
    let (target_path, desired_path, base_path) = (fx.target(), fx.desired(), fx.base());
    fs::write(&target_path, target).unwrap();
    fs::write(&desired_path, desired).unwrap();
    fs::write(&base_path, base).unwrap();
    let paths = [
        target_path.to_str().unwrap(),
        desired_path.to_str().unwrap(),
        base_path.to_str().unwrap(),
    ];
    let run_with = |extra: &[&str]| run(&[&["xml"], flags, extra, &paths[..]].concat());
    assert!(run_with(&[]).status.success());
    let written = fs::read_to_string(&target_path).unwrap();
    assert_eq!(run_with(&["--check"]).status.code(), Some(0), "{written}");
    written
}

#[test]
fn an_element_with_attributes_written_empty_across_lines_is_empty() {
    // Syncthing writes a record with no children this way.
    let target = "<cfg>\n  <i k=\"1\">\n  </i>\n  <i k=\"2\">\n  </i>\n</cfg>\n";
    let desired = "<cfg><i k=\"1\"/><i k=\"2\"/></cfg>";
    assert_eq!(reconciled(target, desired, None, &[]), target);
    assert_eq!(reconciled_twice(target, desired, desired, &[]), target);
    // On one line, whitespace is still a value, so a record holding it is
    // another record.
    let spaced = "<cfg><i k=\"1\"> </i><i k=\"2\"/></cfg>";
    let written = reconciled(spaced, desired, None, &[]);
    assert_eq!(written.matches("<i ").count(), 3, "{written}");
}

#[test]
fn new_elements_of_names_target_lacks_are_written_in_desireds_order() {
    let names = ["h", "g", "f", "e", "d", "c", "b", "a"];
    let lists = |extra: bool| {
        let elements: String = names
            .iter()
            .map(|name| {
                let added = if extra {
                    format!("<{name}>3</{name}>")
                } else {
                    String::new()
                };
                format!("<{name}>1</{name}><{name}>2</{name}>{added}")
            })
            .collect();
        format!("<r>{elements}</r>")
    };
    let expected: String = names
        .iter()
        .map(|name| format!("<{name}>3</{name}>"))
        .collect();
    // The layout is the writer's; the order is what this is about.
    for _ in 0..4 {
        let written = reconciled("<r><k/></r>", &lists(true), Some(&lists(false)), &[]);
        assert_eq!(
            written.replace(['\n', ' '], ""),
            format!("<r><k/>{expected}</r>")
        );
    }
}

#[test]
fn a_record_without_a_list_its_neighbour_holds_compares_equal_to_itself() {
    let both = "<r><f n=\"1\"><c>1</c><c>2</c></f><f n=\"2\"/></r>";
    assert_eq!(
        reconciled_twice(both, both, "<r><f n=\"1\"><c>1</c><c>2</c></f></r>", &[]),
        both
    );
    let base = "<r><f id=\"1\"><c>1</c><c>2</c></f><f id=\"2\" x=\"y\"/></r>";
    let desired = "<r><f id=\"1\"><c>1</c><c>2</c></f></r>";
    for flags in [&[][..], &["--merge-key", "@id"][..]] {
        let written = reconciled_twice(base, desired, base, flags);
        assert!(!written.contains("id=\"2\""), "{flags:?}: {written}");
    }
}

#[test]
fn a_list_naming_the_root_is_reported_as_the_root() {
    let fx = Fixture::new("xml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "<r><a/></r>").unwrap();
    fs::write(&desired, "<r><b/></r>").unwrap();
    let out = run(&[
        "xml",
        "--list",
        "r",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "config-graft: warning: --list `r` names the root element, which is never a list, \
         so it applies to nothing; a path below it starts with its name\n"
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "<r><a/><b/></r>");
}

#[test]
fn an_xml_1_1_target_is_read_as_1_1_reads_it_and_edited_in_place() {
    let target = "<?xml version=\"1.1\"?>\n<r\u{85}a=\"1\">\n  <note>one\u{85}two</note>\n  \
                  <k>&#x1;</k>\n</r>\n";
    let desired = "<?xml version=\"1.1\"?><r a=\"2\"><note>one\ntwo</note></r>";
    assert_eq!(
        reconciled_twice(target, desired, desired, &[]),
        target.replace("a=\"1\"", "a=\"2\"")
    );
}

#[test]
fn a_comment_laid_out_beside_text_is_neither_written_nor_a_change() {
    // As pkgs.formats.xml writes `#comment` beside `#text`.
    let commented = "<r>\n  <!--c-->\nt</r>";
    assert_eq!(
        reconciled("", commented, None, &[]),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<r>t</r>\n"
    );
    assert_eq!(
        reconciled_twice(commented, "<r>t</r>", "<r>t</r>", &[]),
        commented
    );
}

#[test]
fn an_end_tag_indented_after_commented_text_is_layout() {
    // As pkgs.formats.xml writes `r.x = { "#text" = "t"; "#comment" = "c"; }`.
    let desired = "<r>\n  <x>\n    <!--c-->\nt  </x>\n</r>\n";
    let target = "<r><x>t</x></r>";
    assert_eq!(reconciled(target, desired, None, &[]), target);
    assert_eq!(reconciled_twice(target, desired, desired, &[]), target);
}

#[test]
fn an_element_holding_only_a_comment_beside_attributes_manages_no_text() {
    // As pkgs.formats.xml writes `{ "@a" = 1; "#comment" = "c"; }`.
    let desired = "<r a=\"1\">\n  <!--c-->\n</r>";
    let target = "<r a=\"1\">app text</r>";
    assert_eq!(reconciled_twice(target, desired, desired, &[]), target);
}

const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

/// Runs `xml` over `target` and `desired`, with `base` when given and `flags`,
/// and returns its exit code, stdout and stderr, and TARGET afterwards.
fn nil_run(
    target: &str,
    desired: &str,
    base: Option<&str>,
    flags: &[&str],
) -> (Option<i32>, String, String, String) {
    let fx = Fixture::new("xml");
    let (target_path, desired_path, base_path) = (fx.target(), fx.desired(), fx.base());
    fs::write(&target_path, target).unwrap();
    fs::write(&desired_path, desired).unwrap();
    let mut args = vec!["xml"];
    args.extend_from_slice(flags);
    args.extend([
        target_path.to_str().unwrap(),
        desired_path.to_str().unwrap(),
    ]);
    if let Some(base) = base {
        fs::write(&base_path, base).unwrap();
        args.push(base_path.to_str().unwrap());
    }
    let out = run(&args);
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        fs::read_to_string(&target_path).unwrap(),
    )
}

/// Each kind of nil warning names its first five elements and counts the rest.
#[test]
fn nil_warnings_past_the_first_five_of_a_kind_are_counted() {
    let elements = |of: &dyn Fn(usize) -> String| -> String { (0..14).map(of).collect() };
    let target = format!(
        "<r xmlns:xsi=\"{XSI}\">{}</r>\n",
        elements(&|i| match i % 2 {
            0 => format!("<e{i} xsi:nil=\"true\"/>"),
            _ => format!("<e{i}>text</e{i}>"),
        })
    );
    let desired = format!(
        "<r xmlns:xsi=\"{XSI}\">{}</r>",
        elements(&|i| match i % 2 {
            0 => format!("<e{i}>text</e{i}>"),
            _ => format!("<e{i} xsi:nil=\"true\"/>"),
        })
    );
    let (_, _, stderr, _) = nil_run(&target, &desired, None, &["--check"]);
    assert_eq!(stderr.lines().count(), 12, "{stderr}");
    for named in ["`r/e8` was xsi:nil", "DESIRED makes `r/e9` xsi:nil"] {
        assert!(stderr.contains(named), "{stderr}");
    }
    assert!(!stderr.contains("r/e10"), "{stderr}");
    assert!(
        stderr.ends_with(
            "config-graft: warning: 2 further elements were xsi:nil in TARGET and lost it to \
             the content DESIRED gives them\n\
             config-graft: warning: 2 further elements lost the content TARGET gave them \
             because DESIRED makes them xsi:nil\n"
        ),
        "{stderr}"
    );
    let (_, _, stderr, _) = nil_run(&target, &desired, None, &["--check", "--no-prune"]);
    assert!(
        stderr.ends_with(
            "config-graft: warning: 9 further elements hold both xsi:nil and content, because \
             --no-prune keeps TARGET's\n"
        ),
        "{stderr}"
    );
}

#[test]
fn desired_content_removes_targets_xsi_nil_with_a_warning() {
    let target = format!("<r xmlns:xsi=\"{XSI}\">\n  <p xsi:nil=\"true\"/>\n  <k>1</k>\n</r>\n");
    let desired = "<r><p>v</p></r>";
    let (code, diff, stderr, _) = nil_run(&target, desired, None, &["--diff", "--check"]);
    assert_eq!(code, Some(3));
    assert_eq!(diff, "+ r/p/#text = \"v\"\n- r/p/@xsi:nil = \"true\"\n");
    assert_eq!(
        stderr,
        "config-graft: warning: `r/p` was xsi:nil in TARGET, and DESIRED gives it content, \
         which a nil element cannot hold, so its xsi:nil is removed\n"
    );
    let expected = format!("<r xmlns:xsi=\"{XSI}\">\n  <p>v</p>\n  <k>1</k>\n</r>\n");
    assert_eq!(nil_run(&target, desired, None, &[]).3, expected);
    assert_eq!(nil_run(&target, desired, Some(desired), &[]).3, expected);
    assert_eq!(reconciled_twice(&expected, desired, desired, &[]), expected);
    // Under any prefix bound to the namespace, and only when it says nil.
    let spelled = target
        .replace("xmlns:xsi", "xmlns:i")
        .replace("xsi:nil", "i:nil");
    assert_eq!(
        nil_run(&spelled, desired, None, &[]).3,
        expected.replace("xmlns:xsi", "xmlns:i")
    );
    for kept in [
        target.replace("\"true\"", "\"false\""),
        target.replace(XSI, "urn:other"),
    ] {
        let (code, _, stderr, _) = nil_run(&kept, desired, None, &["--check"]);
        assert_eq!((code, stderr.as_str()), (Some(3), ""), "{kept}");
    }
    // Whitespace around the value is the schema's, not the value's.
    let padded = target.replace("\"true\"", "\" true \"");
    assert_eq!(nil_run(&padded, desired, None, &[]).3, expected);
    // DESIRED saying the element is not nil, beside content, removes TARGET's
    // nil by the merge alone.
    let not_nil = format!("<r xmlns:xsi=\"{XSI}\"><p xsi:nil=\"false\">v</p></r>");
    let (code, _, stderr, written) = nil_run(&target, &not_nil, None, &[]);
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    assert_eq!(
        written,
        format!("<r xmlns:xsi=\"{XSI}\">\n  <p xsi:nil=\"false\">v</p>\n  <k>1</k>\n</r>\n")
    );
    // --no-prune removes nothing, and says the element now holds both.
    let kept = "config-graft: warning: `r/p` holds both xsi:nil and content, which a nil element \
                cannot: DESIRED gives one, and --no-prune keeps TARGET's other\n";
    let (_, _, stderr, written) = nil_run(&target, desired, None, &["--no-prune"]);
    assert_eq!(stderr, kept);
    assert!(written.contains("<p xsi:nil=\"true\">v</p>"), "{written}");
    // An element written empty is no content.
    let (code, _, stderr, _) = nil_run(&target, "<r><p/></r>", None, &["--check"]);
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
}

#[test]
fn desired_xsi_nil_removes_targets_text_with_a_warning() {
    let target = format!("<r xmlns:xsi=\"{XSI}\">\n  <p>app</p>\n</r>\n");
    let desired = format!("<r xmlns:xsi=\"{XSI}\"><p xsi:nil=\"true\"/></r>");
    let (code, diff, stderr, _) = nil_run(&target, &desired, None, &["--diff", "--check"]);
    assert_eq!(code, Some(3));
    assert_eq!(diff, "- r/p/#text = \"app\"\n+ r/p/@xsi:nil = \"true\"\n");
    assert_eq!(
        stderr,
        "config-graft: warning: DESIRED makes `r/p` xsi:nil, which holds no content, so the \
         content TARGET gave it is removed: its text\n"
    );
    let expected = format!("<r xmlns:xsi=\"{XSI}\">\n  <p xsi:nil=\"true\"/>\n</r>\n");
    assert_eq!(nil_run(&target, &desired, None, &[]).3, expected);
    assert_eq!(
        reconciled_twice(&expected, &desired, &desired, &[]),
        expected
    );
    let kept = "config-graft: warning: `r/p` holds both xsi:nil and content, which a nil element \
                cannot: DESIRED gives one, and --no-prune keeps TARGET's other\n";
    let (_, _, stderr, written) = nil_run(&target, &desired, None, &["--no-prune"]);
    assert_eq!(stderr, kept);
    assert!(written.contains("<p xsi:nil=\"true\">app</p>"), "{written}");
}

#[test]
fn desired_xsi_nil_takes_targets_spelling() {
    // Only where TARGET's element holds a nil of its own.
    let target = format!("<r xmlns:xsi=\"{XSI}\"><p>app</p><q xsi:nil=\"true\"/></r>");
    let desired = format!("<r xmlns:i=\"{XSI}\"><p i:nil=\"1\"/><q i:nil=\"true\"/></r>");
    let written = nil_run(&target, &desired, Some(&desired), &[]).3;
    assert_eq!(
        written,
        format!(
            "<r xmlns:xsi=\"{XSI}\" xmlns:i=\"{XSI}\"><p i:nil=\"1\"/><q xsi:nil=\"true\"/></r>"
        )
    );
    assert_eq!(reconciled_twice(&written, &desired, &desired, &[]), written);
    // Not where the prune removes TARGET's, which BASE holds as TARGET does.
    let target = format!("<r xmlns:xsi=\"{XSI}\" xmlns:i=\"{XSI}\"><q xsi:nil=\"true\"/></r>");
    let base = format!("<r xmlns:xsi=\"{XSI}\"><q xsi:nil=\"true\"/></r>");
    let desired = format!("<r xmlns:i=\"{XSI}\"><q i:nil=\"true\"/></r>");
    assert_eq!(
        nil_run(&target, &desired, Some(&base), &[]).3,
        format!("<r xmlns:i=\"{XSI}\"><q i:nil=\"true\"/></r>")
    );
    // Nor to a prefix DESIRED binds to another namespace.
    let target = format!("<r xmlns:xsi=\"{XSI}\"><q xsi:nil=\"true\"/></r>");
    let desired = format!("<r xmlns:xsi=\"urn:other\" xmlns:i=\"{XSI}\"><q i:nil=\"true\"/></r>");
    let written = nil_run(&target, &desired, None, &[]).3;
    assert!(
        written.contains("<q xsi:nil=\"true\" i:nil=\"true\"/>"),
        "{written}"
    );
}

#[test]
fn xsi_nil_beside_content_in_desired_is_refused() {
    let target = "<r><p>t</p></r>";
    let desired = format!("<r xmlns:xsi=\"{XSI}\"><p xsi:nil=\"true\">v</p></r>");
    let (code, _, stderr, written) = nil_run(target, &desired, None, &[]);
    assert_eq!(
        (code, stderr.as_str()),
        (
            Some(1),
            "config-graft: DESIRED's element `r/p` is xsi:nil and holds content, which a nil \
             element cannot; drop one or the other\n"
        )
    );
    assert_eq!(written, target);
}

#[test]
fn desired_xsi_nil_replaces_targets_children_with_a_warning() {
    let target = format!(
        "<r xmlns:xsi=\"{XSI}\">\n  <p>\n    <c>1</c>\n    <d/>\n  </p>\n  <k>1</k>\n</r>\n"
    );
    let desired = format!("<r xmlns:xsi=\"{XSI}\"><p xsi:nil=\"true\"/></r>");
    let expected = format!("<r xmlns:xsi=\"{XSI}\">\n  <p xsi:nil=\"true\"/>\n  <k>1</k>\n</r>\n");
    let warning = "config-graft: warning: DESIRED makes `r/p` xsi:nil, which holds no content, \
                   so the content TARGET gave it is removed: its child elements `c`, `d`\n";
    let (code, diff, stderr, _) = nil_run(&target, &desired, None, &["--diff", "--check"]);
    assert_eq!(code, Some(3));
    assert_eq!(
        diff,
        "+ r/p/@xsi:nil = \"true\"\n- r/p/c = \"1\"\n- r/p/d = \"\"\n"
    );
    assert_eq!(stderr, warning);
    // A value of another type, not a prune: with or without BASE or --no-prune.
    for (base, flags) in [
        (None, &[][..]),
        (Some(desired.as_str()), &[][..]),
        (None, &["--no-prune"][..]),
    ] {
        let (code, _, stderr, written) = nil_run(&target, &desired, base, flags);
        assert_eq!(
            (code, stderr.as_str()),
            (Some(0), warning),
            "{base:?} {flags:?}"
        );
        assert_eq!(written, expected, "{base:?} {flags:?}");
    }
    assert_eq!(
        reconciled_twice(&expected, &desired, &desired, &[]),
        expected
    );
    // TARGET's own nil beside its children is TARGET's to keep.
    let own = target.replace("<p>", "<p xsi:nil=\"true\">");
    let (code, _, stderr, written) = nil_run(&own, "<r><k>1</k></r>", None, &[]);
    assert_eq!(
        (code, stderr.as_str(), written.as_str()),
        (Some(0), "", own.as_str())
    );
}

#[test]
fn desired_children_replace_targets_text() {
    let target = "<r>\n  <proxy>none</proxy>\n  <k>1</k>\n</r>\n";
    let desired = "<r><proxy><host>h</host></proxy></r>";
    let expected = "<r>\n  <proxy>\n    <host>h</host>\n  </proxy>\n  <k>1</k>\n</r>\n";
    for base in [None, Some("<r><proxy>none</proxy></r>")] {
        assert_eq!(reconciled(target, desired, base, &[]), expected, "{base:?}");
    }
    assert_eq!(reconciled(target, desired, None, &["--no-prune"]), expected);
    let (code, diff, _, _) = nil_run(target, desired, None, &["--diff", "--check"]);
    assert_eq!(code, Some(3));
    assert_eq!(diff, "- r/proxy/#text = \"none\"\n+ r/proxy/host = \"h\"\n");
    assert_eq!(reconciled_twice(target, desired, desired, &[]), expected);
    // Beside the element's attributes, which stay.
    assert_eq!(
        reconciled(
            &target.replace("<proxy>", "<proxy a=\"1\">"),
            desired,
            None,
            &[]
        ),
        expected.replace("<proxy>", "<proxy a=\"1\">")
    );
}

#[test]
fn desired_text_replaces_targets_children() {
    let target =
        "<r>\n  <proxy>\n    <host>h</host>\n    <port>1</port>\n  </proxy>\n  <k>1</k>\n</r>\n";
    let desired = "<r><proxy>none</proxy></r>";
    let expected = "<r>\n  <proxy>none</proxy>\n  <k>1</k>\n</r>\n";
    for base in [None, Some("<r><proxy><host>h</host></proxy></r>")] {
        assert_eq!(reconciled(target, desired, base, &[]), expected, "{base:?}");
    }
    assert_eq!(reconciled(target, desired, None, &["--no-prune"]), expected);
    let (code, diff, _, _) = nil_run(target, desired, None, &["--diff", "--check"]);
    assert_eq!(code, Some(3));
    assert_eq!(
        diff,
        "+ r/proxy/#text = \"none\"\n- r/proxy/host = \"h\"\n- r/proxy/port = \"1\"\n"
    );
    assert_eq!(reconciled_twice(target, desired, desired, &[]), expected);
    // Whitespace on one line is a value; across lines it lays out an empty
    // element, which manages nothing.
    assert_eq!(
        reconciled(target, "<r><proxy>  </proxy></r>", None, &[]),
        expected.replace(">none<", ">  <")
    );
    assert_eq!(
        reconciled(target, "<r><proxy>\n</proxy></r>", None, &[]),
        target
    );
}

#[test]
fn desired_wins_between_text_and_children_inside_a_keyed_record() {
    let text = "<r><item id=\"a\"><sep>x</sep></item><item id=\"b\"/></r>";
    let children = "<r><item id=\"a\"><sep><y/></sep></item><item id=\"b\"/></r>";
    for (target, desired) in [(text, children), (children, text)] {
        for base in [None, Some(desired)] {
            assert_eq!(
                reconciled(target, desired, base, &["--merge-key", "@id"]),
                desired,
                "{target} {base:?}"
            );
        }
        assert_eq!(
            reconciled_twice(target, desired, desired, &["--merge-key", "@id"]),
            desired
        );
    }
}

#[test]
fn desired_xsi_nil_inside_a_keyed_record_replaces_targets_children() {
    let declared = format!("xmlns:xsi=\"{XSI}\"");
    let target = format!("<r {declared}><item id=\"a\"><sep><y/></sep></item><item id=\"b\"/></r>");
    let desired =
        format!("<r {declared}><item id=\"a\"><sep xsi:nil=\"true\"/></item><item id=\"b\"/></r>");
    let (code, _, stderr, written) = nil_run(&target, &desired, None, &["--merge-key", "@id"]);
    assert_eq!(
        (code, stderr.as_str(), written.as_str()),
        (
            Some(0),
            "config-graft: warning: DESIRED makes `r/item[@id=\"a\"]/sep` xsi:nil, which holds \
             no content, so the content TARGET gave it is removed: its child elements `y`\n",
            desired.as_str()
        )
    );
}

#[test]
fn desired_xsi_nil_beside_its_own_content_is_refused_where_target_lacks_the_element() {
    let desired = format!("<r xmlns:xsi=\"{XSI}\"><a xsi:nil=\"true\"><b>1</b></a></r>");
    for target in ["<r><x/></r>", ""] {
        let (code, _, stderr, written) = nil_run(target, &desired, None, &[]);
        assert_eq!(
            (code, stderr.as_str(), written.as_str()),
            (
                Some(1),
                "config-graft: DESIRED's element `r/a` is xsi:nil and holds content, which a nil \
                 element cannot; drop one or the other\n",
                target
            )
        );
    }
    let listed = format!("<r xmlns:xsi=\"{XSI}\"><a/><a xsi:nil=\"1\">v</a></r>");
    let (code, _, stderr, _) = nil_run("<r/>", &listed, None, &[]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("`r/a[1]` is xsi:nil"), "{stderr}");
}

#[test]
fn desireds_list_of_children_replaces_targets_text_with_base_too() {
    let desired = "<r><a><b>1</b><b>2</b></a></r>";
    for base in [None, Some(desired)] {
        assert_eq!(
            reconciled("<r><a>t</a></r>", desired, base, &[]),
            desired,
            "{base:?}"
        );
    }
}

#[test]
fn a_nil_target_already_holds_keeps_its_children_however_desired_spells_it() {
    let declared = format!("xmlns:xsi=\"{XSI}\"");
    let target = format!("<r {declared}><a xsi:nil=\"true\"><b>1</b></a></r>");
    for (nil, expected) in [
        ("true", target.clone()),
        (" 1", target.replace("\"true\"", "\" 1\"")),
    ] {
        let desired = format!("<r {declared}><a xsi:nil=\"{nil}\"/></r>");
        let (code, _, stderr, written) = nil_run(&target, &desired, None, &[]);
        assert_eq!(
            (code, stderr.as_str(), written),
            (Some(0), "", expected),
            "{nil}"
        );
    }
}

#[test]
fn a_prefix_desired_binds_to_xsi_makes_its_nil_replace_targets_children() {
    let target = "<r xmlns:x=\"urn:other\"><a x:nil=\"true\"><b>1</b></a></r>";
    let desired = format!("<r xmlns:x=\"{XSI}\"><a x:nil=\"true\"/></r>");
    let (code, _, stderr, written) = nil_run(target, &desired, None, &[]);
    assert_eq!(
        (code, stderr.as_str(), written.as_str()),
        (
            Some(0),
            "config-graft: warning: DESIRED makes `r/a` xsi:nil, which holds no content, so the \
             content TARGET gave it is removed: its child elements `b`\n",
            desired.as_str()
        )
    );
}

#[test]
fn desireds_list_of_children_replaces_targets_nil_with_base_too() {
    let declared = format!("xmlns:xsi=\"{XSI}\"");
    let target = format!("<r {declared}><a xsi:nil=\"true\"/></r>");
    let desired = format!("<r {declared}><a><b>1</b><b>2</b></a></r>");
    for base in [None, Some(desired.as_str())] {
        let (code, _, _, written) = nil_run(&target, &desired, base, &[]);
        assert_eq!(
            (code, written.as_str()),
            (Some(0), desired.as_str()),
            "{base:?}"
        );
    }
}

#[test]
fn desired_xsi_nil_inside_a_keyed_record_replaces_targets_text() {
    let declared = format!("xmlns:xsi=\"{XSI}\"");
    let target = format!("<r {declared}><s id=\"1\"><a>t</a></s><s id=\"2\"/></r>");
    let desired = format!("<r {declared}><s id=\"1\"><a xsi:nil=\"true\"/></s><s id=\"2\"/></r>");
    let (code, _, stderr, written) = nil_run(&target, &desired, None, &["--merge-key", "@id"]);
    assert_eq!(
        (code, stderr.as_str(), written.as_str()),
        (
            Some(0),
            "config-graft: warning: DESIRED makes `r/s[@id=\"1\"]/a` xsi:nil, which holds no \
             content, so the content TARGET gave it is removed: its text\n",
            desired.as_str()
        )
    );
}

#[test]
fn xsi_nil_inside_a_keyed_record_is_settled_as_it_is_outside_one() {
    let declared = format!("xmlns:xsi=\"{XSI}\" xmlns:i=\"{XSI}\"");
    let record = |a: &str| format!("<r {declared}><s id=\"1\">{a}</s><s id=\"2\"/></r>");
    let keyed = ["--merge-key", "@id"];
    // DESIRED's content removes TARGET's nil, with a warning.
    let (code, _, stderr, written) = nil_run(
        &record("<a xsi:nil=\"true\"/>"),
        &record("<a>v</a>"),
        None,
        &keyed,
    );
    assert_eq!(
        (code, stderr.as_str(), written.as_str()),
        (
            Some(0),
            "config-graft: warning: `r/s[@id=\"1\"]/a` was xsi:nil in TARGET, and DESIRED gives \
             it content, which a nil element cannot hold, so its xsi:nil is removed\n",
            record("<a>v</a>").as_str()
        )
    );
    // --no-prune keeps TARGET's text beside DESIRED's nil, with a warning.
    let (code, _, stderr, written) = nil_run(
        &record("<a>t</a>"),
        &record("<a xsi:nil=\"true\"/>"),
        None,
        &[&keyed[..], &["--no-prune"]].concat(),
    );
    assert_eq!(
        (code, stderr.as_str(), written.as_str()),
        (
            Some(0),
            "config-graft: warning: `r/s[@id=\"1\"]/a` holds both xsi:nil and content, which a \
             nil element cannot: DESIRED gives one, and --no-prune keeps TARGET's other\n",
            record("<a xsi:nil=\"true\">t</a>").as_str()
        )
    );
    // DESIRED's nil takes TARGET's spelling, so the element holds it once.
    let (code, _, stderr, written) = nil_run(
        &record("<a xsi:nil=\"true\"/>"),
        &record("<a i:nil=\"1\"/>"),
        None,
        &keyed,
    );
    assert_eq!(
        (code, stderr.as_str(), written.as_str()),
        (Some(0), "", record("<a xsi:nil=\"1\"/>").as_str())
    );
}

#[test]
fn a_nil_the_result_does_not_write_as_one_removes_nothing() {
    // TARGET's own declaration on the element binds the prefix elsewhere there.
    let target = "<r><a xmlns:p=\"urn:other\"><b>1</b></a></r>";
    let desired = format!("<r xmlns:p=\"{XSI}\"><a p:nil=\"true\"/></r>");
    let (code, _, stderr, written) = nil_run(target, &desired, None, &[]);
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    assert!(written.contains("<b>1</b>"), "{written}");
}

#[test]
fn a_doctype_desired_declares_is_written_from_nothing() {
    let desired = "<!DOCTYPE fontconfig SYSTEM 'urn:fontconfig:fonts.dtd'>\n<fontconfig><a>1</a></fontconfig>";
    let expected = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                    <!DOCTYPE fontconfig SYSTEM \"urn:fontconfig:fonts.dtd\">\n\
                    <fontconfig>\n  <a>1</a>\n</fontconfig>\n";
    assert_eq!(reconciled("", desired, None, &[]), expected);
    let (code, diff, _, _) = nil_run("", desired, None, &["--diff", "--check"]);
    assert_eq!(code, Some(3));
    assert_eq!(
        diff,
        "+ !DOCTYPE = \"fontconfig SYSTEM \\\"urn:fontconfig:fonts.dtd\\\"\"\n\
         + fontconfig/a = \"1\"\n"
    );
    assert_eq!(reconciled_twice("", desired, desired, &[]), expected);
}

#[test]
fn a_doctype_is_added_after_the_declaration_or_first_in_place() {
    let desired = "<!DOCTYPE r SYSTEM \"r.dtd\"><r/>";
    for (target, expected) in [
        (
            "<?xml version=\"1.0\"?>\n<r>\n  <a>1</a>\n</r>\n",
            "<?xml version=\"1.0\"?>\n<!DOCTYPE r SYSTEM \"r.dtd\">\n<r>\n  <a>1</a>\n</r>\n",
        ),
        (
            "<!-- c -->\n<r>\n  <a>1</a>\n</r>\n",
            "<!DOCTYPE r SYSTEM \"r.dtd\">\n<!-- c -->\n<r>\n  <a>1</a>\n</r>\n",
        ),
        (
            "<?xml version=\"1.0\"?>\r\n<r/>\r\n",
            "<?xml version=\"1.0\"?>\r\n<!DOCTYPE r SYSTEM \"r.dtd\">\r\n<r/>\r\n",
        ),
        // A root on one line still takes it on a line of its own.
        (
            "<?xml version=\"1.0\"?>\n<r><a>1</a></r>\n",
            "<?xml version=\"1.0\"?>\n<!DOCTYPE r SYSTEM \"r.dtd\">\n<r><a>1</a></r>\n",
        ),
        (
            "<r><a>1</a></r>\n",
            "<!DOCTYPE r SYSTEM \"r.dtd\">\n<r><a>1</a></r>\n",
        ),
        // A document on one line keeps to it.
        (
            "<r><a>1</a></r>",
            "<!DOCTYPE r SYSTEM \"r.dtd\"><r><a>1</a></r>",
        ),
    ] {
        assert_eq!(
            reconciled(target, desired, None, &[]),
            expected,
            "{target:?}"
        );
        assert_eq!(reconciled_twice(target, desired, desired, &[]), expected);
    }
}

#[test]
fn a_doctype_desired_changes_is_replaced_in_place() {
    let target = "<?xml version=\"1.0\"?>\n<!-- c -->\n<!DOCTYPE r SYSTEM \"old.dtd\">\n<r/>\n";
    let desired = "<!DOCTYPE r PUBLIC \"-//X//Y\" \"new.dtd\"><r/>";
    let (code, diff, _, _) = nil_run(target, desired, None, &["--diff", "--check"]);
    assert_eq!(code, Some(3));
    assert_eq!(
        diff,
        "~ !DOCTYPE: \"r SYSTEM \\\"old.dtd\\\"\" => \"r PUBLIC \\\"-//X//Y\\\" \\\"new.dtd\\\"\"\n"
    );
    assert_eq!(
        reconciled(target, desired, None, &[]),
        "<?xml version=\"1.0\"?>\n<!-- c -->\n<!DOCTYPE r PUBLIC \"-//X//Y\" \"new.dtd\">\n<r/>\n"
    );
}

#[test]
fn a_doctype_spelled_another_way_is_the_same_value() {
    let target = "<!DOCTYPE  r\n  PUBLIC\t'-//X//Y'  'r.dtd' >\n<r/>\n";
    let (code, diff, _, written) = nil_run(
        target,
        "<!DOCTYPE r PUBLIC \"-//X//Y\" \"r.dtd\"><r/>",
        None,
        &["--diff", "--check"],
    );
    assert_eq!(
        (code, diff.as_str(), written.as_str()),
        (Some(0), "", target)
    );
}

#[test]
fn a_doctype_desired_drops_is_pruned_and_the_apps_own_is_kept() {
    let declared = "<!DOCTYPE r SYSTEM \"r.dtd\"><r/>";
    for (target, expected) in [
        (
            "<?xml version=\"1.0\"?>\n<!DOCTYPE r SYSTEM \"r.dtd\">\n<r/>\n",
            "<?xml version=\"1.0\"?>\n<r/>\n",
        ),
        ("<!DOCTYPE r SYSTEM \"r.dtd\"><r/>\n", "<r/>\n"),
        (
            "<!-- c --><!DOCTYPE r SYSTEM \"r.dtd\"> <r/>\n",
            "<!-- c --><r/>\n",
        ),
        (
            "<?xml version=\"1.0\"?> <!DOCTYPE r SYSTEM \"r.dtd\">\n<r/>\n",
            "<?xml version=\"1.0\"?>\n<r/>\n",
        ),
        (
            "<?xml version=\"1.0\"?>\r\n  <!DOCTYPE r SYSTEM \"r.dtd\">  \r\n<r/>\r\n",
            "<?xml version=\"1.0\"?>\r\n<r/>\r\n",
        ),
        (
            "<?xml version=\"1.1\"?>\u{85}<!DOCTYPE r SYSTEM \"r.dtd\">\u{85}<r/>\u{85}",
            "<?xml version=\"1.1\"?>\u{85}<r/>\u{85}",
        ),
    ] {
        let (code, diff, _, _) = nil_run(target, "<r/>", Some(declared), &["--diff", "--check"]);
        assert_eq!(
            (code, diff.as_str()),
            (Some(3), "- !DOCTYPE = \"r SYSTEM \\\"r.dtd\\\"\"\n")
        );
        assert_eq!(
            reconciled(target, "<r/>", Some(declared), &[]),
            expected,
            "{target:?}"
        );
        assert_eq!(
            reconciled(target, "<r/>", Some(declared), &["--no-prune"]),
            target
        );
    }
    // TARGET's alone, which BASE never held, is the app's.
    let target = "<!DOCTYPE r SYSTEM \"r.dtd\">\n<r/>\n";
    assert_eq!(
        reconciled(target, "<r><a>1</a></r>", Some("<r/>"), &[]),
        "<!DOCTYPE r SYSTEM \"r.dtd\">\n<r>\n  <a>1</a>\n</r>\n"
    );
}
