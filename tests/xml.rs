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
fn pruning_every_key_keeps_the_root_element() {
    assert_eq!(
        reconciled(
            "<?xml version=\"1.0\"?>\n<cfg><a>1</a></cfg>\n",
            "",
            Some("<cfg><a>1</a></cfg>"),
            &[]
        ),
        "<?xml version=\"1.0\"?>\n<cfg/>\n"
    );
}

#[test]
fn a_root_the_prune_removes_over_its_empty_self_is_no_change() {
    let fx = Fixture::new("xml");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    fs::write(&target, "<r/>").unwrap();
    fs::write(&desired, "").unwrap();
    fs::write(&base, "<r/>").unwrap();
    let paths = [&target, &desired, &base].map(|path| path.to_str().unwrap());
    let out = run(&["xml", "--diff", "--check", paths[0], paths[1], paths[2]]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let modified = fs::metadata(&target).unwrap().modified().unwrap();
    let out = run(&["xml", paths[0], paths[1], paths[2]]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "<r/>");
    assert_eq!(fs::metadata(&target).unwrap().modified().unwrap(), modified);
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
    fs::write(&desired, "<r><a/></r>").unwrap();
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
