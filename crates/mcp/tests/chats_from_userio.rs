//! Exercise the polling connector against fake UserIO and the real intake CLI.

#[test]
fn fake_userio_consent_and_restart() {
    let output = std::process::Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../deploy/tests/fake_userio_intake.py"
        ))
        .arg(env!("CARGO_BIN_EXE_exmanager-mcp"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
