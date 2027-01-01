//! Exercise a finished UserIO meeting against the real private intake CLI.

#[test]
fn fake_userio_call_becomes_one_pending_meeting_find() {
    let output = std::process::Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../deploy/tests/fake_userio_call.py"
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
