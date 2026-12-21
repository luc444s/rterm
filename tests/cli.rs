use std::process::Command;

fn rterm() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rterm"))
}

#[test]
fn help_and_version_exit_zero() {
    let help = rterm().arg("--help").output().expect("run rterm --help");
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("USAGE"));
    assert!(stdout.contains("--backend"));
    assert!(stdout.contains("-e CMD"));

    let version = rterm().arg("--version").output().expect("run --version");
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).trim(),
        "rterm 0.1.0"
    );
}

#[test]
fn missing_command_and_unsupported_backend_fail() {
    let missing = rterm().output().expect("run without args");
    assert!(!missing.status.success());
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("missing command"), "stderr: {stderr}");

    let unsupported = rterm()
        .args(["--backend=fbdev", "-e", "/bin/true"])
        .output()
        .expect("run fbdev");
    assert!(!unsupported.status.success());
    let stderr = String::from_utf8_lossy(&unsupported.stderr);
    assert!(stderr.contains("unsupported backend"), "stderr: {stderr}");
}
