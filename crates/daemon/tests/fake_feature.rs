//! Check the actual daemon's startup boundary, not just its Options parser.
use std::process::Command;

#[test]
fn help_only_advertises_fixture_flags_in_an_opt_in_build() {
    let run = Command::new(env!("CARGO_BIN_EXE_mobipilot-daemon"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(run.status.success());
    let help = String::from_utf8(run.stdout).unwrap();
    assert!(help.contains("--drivers"));
    assert_eq!(help.contains("--fake"), cfg!(feature = "fake-driver"));
    assert_eq!(
        help.contains("MOBIPILOT_FAKE_"),
        cfg!(feature = "fake-driver")
    );
}

#[cfg(not(feature = "fake-driver"))]
#[test]
fn the_production_daemon_refuses_fixture_flags_and_environment_before_binding() {
    for flag in [Some("--fake=android"), Some("--fake-fling"), None] {
        let dir =
            std::env::temp_dir().join(format!("mf-{}-{}", std::process::id(), flag.is_none()));
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mobipilot-daemon"));
        cmd.args(["--drivers=none", "--idle-timeout=1", "--socket-dir"])
            .arg(&dir);
        if let Some(flag) = flag {
            cmd.arg(flag);
        } else {
            cmd.env("MOBIPILOT_FAKE_TARGETS", "android");
        }
        let run = cmd.output().unwrap();
        assert_eq!(run.status.code(), Some(2), "{run:?}");
        assert!(String::from_utf8_lossy(&run.stderr).contains("--features fake-driver"));
        assert!(!dir.exists(), "startup touched the socket directory");
    }
}
