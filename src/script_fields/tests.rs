use super::*;

fn field(id: &str, kind: FieldKind, values: &[&str], defaults: &[&str]) -> ScriptField {
    let owned = |list: &[&str]| list.iter().map(|value| (*value).to_owned()).collect();
    ScriptField { id: id.into(), name: String::new(), kind, values: owned(values), defaults: owned(defaults) }
}

fn text(id: &str) -> ScriptField {
    field(id, FieldKind::Text, &[], &[])
}

fn given(values: &[(&str, &[&str])]) -> FieldValues {
    values
        .iter()
        .map(|(id, list)| ((*id).to_owned(), list.iter().map(|value| (*value).to_owned()).collect()))
        .collect()
}

/// Fills and runs a command in bash, in an empty folder that must stay empty.
#[cfg(unix)]
fn run(command: &str, fields: &[ScriptField], values: &FieldValues) -> String {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".tmp");
    std::fs::create_dir_all(&base).unwrap();
    let folder = tempfile::tempdir_in(base).unwrap();
    let script = fill(command, fields, values, Shell::Posix).unwrap().script();
    let output = std::process::Command::new("bash")
        .arg("-c")
        .arg(&script)
        .current_dir(folder.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{script}\n{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0, "a value ran as code: {script}");
    String::from_utf8(output.stdout).unwrap()
}

const HOSTILE: [&str; 16] = [
    "$(touch PWNED)",
    "`touch PWNED`",
    "'; touch PWNED; '",
    "\"; touch PWNED; \"",
    "x; touch PWNED",
    "a\\",
    "\\'$(touch PWNED)\\'",
    "*",
    "-n",
    "two  spaces",
    "$HOME ${HOME}",
    "!! {x}",
    "}) && touch PWNED",
    "EOF",
    "a[$(touch PWNED)]",
    "",
];

#[cfg(unix)]
#[test]
fn a_value_stays_literal_text_in_every_quoting() {
    let command = r#"printf '<%s>\n' {x}
printf '<%s>\n' "{x}"
printf '<%s>\n' '<{x}>'
printf '<%s>\n' $'{x}\t.'
printf '<%s>\n' "$(printf %s {x})"
printf '<%s>\n' "$(printf %s "{x}")"
printf '<%s>\n' "`printf %s {x}`"
printf '<%s>\n' "${UNSET:-{x}}"
printf '<%s>\n' "{x}:r {x}[0] {x}_"
cat <<EOF
<{x}> "{x}" '{x}' $(printf %s {x})
EOF
cat <<-END && printf '<%s>\n' {x}
	<{x}>
	END
[[ {x} == {x} ]] && echo same
# a comment keeps {x}
printf '<%s>\n' "{x}" # and {x} here"#;
    for value in HOSTILE {
        let v = value;
        let expected = format!(
            "<{v}>\n<{v}>\n<<{v}>>\n<{v}\t.>\n<{v}>\n<{v}>\n<{v}>\n<{v}>\n<{v}:r {v}[0] {v}_>\n\
             <{v}> \"{v}\" '{v}' {v}\n<{v}>\n<{v}>\nsame\n<{v}>\n"
        );
        assert_eq!(run(command, &[text("x")], &given(&[("x", &[value])])), expected, "{value:?}");
    }
}

#[cfg(unix)]
#[test]
fn only_the_ids_of_the_fields_are_replaced() {
    let fields = [text("x"), text("HOME")];
    let values = given(&[("x", &["1"]), ("HOME", &["2"])]);
    let command = r#"x=shell
{ echo "${x} ${HOME:+set}"; }
echo {other} {x,y} { x } \{x} "\{x}" '\{x}' '{xx}'
echo {x}{HOME}"#;
    assert_eq!(run(command, &fields, &values), "shell set\n{other} x y { x } {x} \\{x} \\{x} {xx}\n12\n");
    // Without fields a command is not touched.
    let plain = fill("echo {x} \"${x}\"", &[], &FieldValues::new(), Shell::Posix).unwrap();
    assert_eq!(plain.script(), "echo {x} \"${x}\"");
}

#[test]
fn the_filled_command_reads_well() {
    let fields = [field("power-mode", FieldKind::Select, &["performance", "balanced"], &[])];
    let filled = fill(
        "power-mode {power-mode}; echo \"mode: {power-mode}\"",
        &fields,
        &given(&[("power-mode", &["balanced"])]),
        Shell::Posix,
    )
    .unwrap();
    assert_eq!(filled.setup, "export af_power_mode='balanced'");
    assert_eq!(filled.command, "power-mode \"$af_power_mode\"; echo \"mode: $af_power_mode\"");
}

#[cfg(unix)]
#[test]
fn a_checkbox_gives_one_word_for_each_ticked_value() {
    let fields = [
        field("parts", FieldKind::Checkbox, &["screen", "key board", "fan"], &["fan"]),
        field("force", FieldKind::Checkbox, &[], &[]),
    ];
    let command = r#"printf '<%s>' {parts}; echo " {force} [{parts}]""#;
    // In the order of the list, not of the ticks.
    let ticked = given(&[("parts", &["fan", "key board"]), ("force", &["true"])]);
    assert_eq!(run(command, &fields, &ticked), "<key board><fan> true [key board fan]\n");
    assert_eq!(run(command, &fields, &FieldValues::new()), "<fan> false [fan]\n");
    let none = given(&[("parts", &[""])]);
    assert_eq!(run("set -- a {parts} b; echo $# '{parts}|'", &fields, &none), "2 |\n");
}

#[cfg(unix)]
#[test]
fn a_text_value_read_as_arithmetic_must_be_a_number() {
    let commands = [
        "echo $(( {n} + 1 ))",
        "(( {n} > 0 )) && echo yes",
        "echo \"$(( (1 + 2) * {n} ))\"",
        "echo $[ {n} ]",
        "echo $(( \"{n}\" + 1 ))",
        "echo $(( $(echo {n}) + 1 ))",
        "if [[ {n} -gt 0 ]]; then echo yes; fi",
        "if [[ 0 -lt \"{n}\" ]]; then echo yes; fi",
        "cat <<EOF\n$(( {n} ))\nEOF",
    ];
    for command in commands {
        let hostile = given(&[("n", &["a[$(touch PWNED)]"])]);
        let error = fill(command, &[text("n")], &hostile, Shell::Posix).unwrap_err();
        assert!(error.contains("whole number"), "{command}: {error}");
        run(command, &[text("n")], &given(&[("n", &["2"])]));
    }
    // Brackets in a string are not arithmetic.
    let value = given(&[("n", &["abc"])]);
    let command = "echo '$((' \"{n}\"; [[ {n} == abc ]] && echo '((' \"{n} ))\"";
    assert_eq!(run(command, &[text("n")], &value), "$(( abc\n(( abc ))\n");
}

#[test]
fn a_quoted_heredoc_takes_no_field() {
    let error = fill("cat <<'EOF'\n{x}\nEOF", &[text("x")], &given(&[("x", &["1"])]), Shell::Posix).unwrap_err();
    assert!(error.contains("quoted delimiter"), "{error}");
    // After its end the values work again.
    let filled = fill("cat <<'EOF'\n$x\nEOF\necho {x}", &[text("x")], &given(&[("x", &["1"])]), Shell::Posix).unwrap();
    assert!(filled.command.ends_with("echo \"$af_x\""));
}

#[test]
fn cmd_reads_the_values_from_its_environment() {
    let value = "\" & calc & \"%PATH%!";
    let filled = fill("tool \"{x}\" C:\\{x}", &[text("x")], &given(&[("x", &[value])]), Shell::Cmd).unwrap();
    assert_eq!(filled.script(), "tool \"!af_x!\" C:\\!af_x!");
    assert_eq!(filled.env, [("af_x".to_owned(), value.to_owned())]);
}

#[test]
fn a_run_takes_only_what_its_fields_allow() {
    let fields = [
        text("name"),
        field("mode", FieldKind::Select, &["a", "b"], &["b"]),
        field("level", FieldKind::Select, &["1", "2"], &[]),
        field("force", FieldKind::Checkbox, &[], &[]),
    ];
    let resolved = resolve(&fields, &given(&[("name", &["x"]), ("level", &["2"])])).unwrap();
    assert_eq!(resolved, given(&[("name", &["x"]), ("mode", &["b"]), ("level", &["2"]), ("force", &["false"])]));
    for (values, part) in [
        (given(&[("level", &["2"])]), "“name” has no value"),
        (given(&[("name", &["x"])]), "“level” has no value"),
        (given(&[("name", &["x"]), ("level", &["3"])]), "not a value"),
        (given(&[("name", &["x\ny"]), ("level", &["2"])]), "one line"),
        (given(&[("name", &["x", "y"]), ("level", &["2"])]), "one value"),
        (given(&[("name", &["x"]), ("level", &["2"]), ("force", &["yes"])]), "true or false"),
        (given(&[("other", &["x"])]), "no field “other”"),
    ] {
        let error = resolve(&fields, &values).unwrap_err();
        assert!(error.contains(part), "{error}");
    }
    let listed = resolve(&fields, &FieldValues::new()).unwrap_err();
    assert!(listed.contains("mode: select one of a, b (default)") && listed.contains("force: checkbox true or false"), "{listed}");
}

#[test]
fn fields_are_checked_when_a_script_is_saved() {
    for (fields, part) in [
        (vec![text("1x")], "must start"),
        (vec![text("a b")], "must start"),
        (vec![text("a-b"), text("A_b")], "used twice"),
        (vec![field("t", FieldKind::Text, &["x"], &[])], "takes no values"),
        (vec![field("s", FieldKind::Select, &[], &[])], "at least one"),
        (vec![field("s", FieldKind::Select, &["a", "a"], &[])], "twice"),
        (vec![field("s", FieldKind::Select, &[""], &[])], "empty value"),
        (vec![field("s", FieldKind::Select, &["a", "b"], &["a", "b"])], "only one default"),
        (vec![field("c", FieldKind::Checkbox, &["a"], &["b"])], "not one of its values"),
    ] {
        let error = validate_fields(&fields).unwrap_err();
        assert!(error.contains(part), "{error}");
    }
    assert!(validate_fields(&[text("power-mode"), field("c", FieldKind::Checkbox, &["a", "b"], &["a", "b"])]).is_ok());
    let error = serde_json::from_str::<ScriptField>(r#"{"id":"n","type":"number"}"#).unwrap_err();
    assert!(error.to_string().contains("`text`, `select`, `checkbox`"), "{error}");
}
