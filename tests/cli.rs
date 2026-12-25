//! Command-line behavior that does not require Bluetooth hardware: argument
//! validation, exit codes, and the `version` command.

use std::process::{Command, Output};

/// An address that is valid on the platform under test, so that cases about
/// other arguments are not rejected because of it.
#[cfg(not(target_os = "macos"))]
const ADDRESS: &str = "AA:BB:CC:DD:EE:FF";
#[cfg(target_os = "macos")]
const ADDRESS: &str = "6f1c0c1e-3b0a-4f43-9d55-0a4c2f1d7e21";

fn blue_crab(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_blue-crab"))
        .args(args)
        .env_remove("RUST_LOG")
        .output()
        .expect("failed to run blue-crab")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn version_prints_name_and_version() {
    let output = blue_crab(&["version"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let stdout = String::from_utf8(output.stdout).expect("utf-8 stdout");
    assert!(stdout.starts_with("blue-crab "), "{stdout:?}");
    assert_eq!(stdout.lines().count(), 1, "{stdout:?}");
}

#[test]
fn help_exits_successfully() {
    let output = blue_crab(&["--help"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).expect("utf-8 stdout");
    for command in ["scan", "info", "read", "write", "watch", "version"] {
        assert!(
            stdout.contains(command),
            "help is missing {command}:\n{stdout}"
        );
    }
}

#[test]
fn usage_errors_exit_with_code_2() {
    let cases: &[&[&str]] = &[
        &[],
        &["frobnicate"],
        &["version", "extra"],
        &["info"],
        &["read", ADDRESS],
        &["-o", "yaml", "version"],
        &["--timeout", "soon", "version"],
        &["scan", "--duration", "10"],
        &["read", ADDRESS, "not-a-uuid"],
        &["write", ADDRESS, "2a37", "zz"],
        &["info", "not-an-address"],
    ];
    for args in cases {
        let output = blue_crab(args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "blue-crab {args:?} should be a usage error; stderr: {}",
            stderr(&output)
        );
        assert!(
            output.stdout.is_empty(),
            "usage errors must not write to stdout"
        );
    }
}

#[test]
fn invalid_uuid_error_explains_cause() {
    let output = blue_crab(&["read", ADDRESS, "zz"]);
    let stderr = stderr(&output);
    assert!(stderr.contains("parsing UUID \"zz\": "), "{stderr}");
}

#[test]
fn version_flag_matches_version_command() {
    let flag = blue_crab(&["--version"]);
    assert_eq!(flag.status.code(), Some(0), "stderr: {}", stderr(&flag));
    assert_eq!(flag.stdout, blue_crab(&["version"]).stdout);
}
