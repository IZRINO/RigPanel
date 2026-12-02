use std::process::Command;

#[test]
fn invalid_hid_arguments_fail_before_enumeration() {
    for args in [
        &["hid"][..],
        &["hid", "other"],
        &["hid", "list", "--invalid"],
        &["hid", "list", "--toml", "--toml"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_rigpanel-cli"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert_eq!(
            String::from_utf8(output.stderr).unwrap().trim_end(),
            "用法：rigpanel-cli hid list [--toml]"
        );
    }
}
