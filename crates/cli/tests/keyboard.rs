mod support;
use support::{APP, TestEnv};

#[test]
fn keyboard_status_and_hide_do_not_submit_the_focused_form() {
    for platform in ["android", "ios"] {
        let env = TestEnv::start(platform);
        env.cli(&["open", APP]).ok();
        assert_eq!(
            env.cli(&["keyboard", "status"]).ok().stdout.trim(),
            "hidden"
        );
        env.cli(&["click", "#login-username"]).ok();
        assert_eq!(
            env.cli(&["keyboard", "status"]).ok().stdout.trim(),
            "visible"
        );
        env.cli(&["keyboard", "hide"]).ok();
        assert_eq!(
            env.cli(&["keyboard", "status"]).ok().stdout.trim(),
            "hidden"
        );
        assert!(
            env.cli(&["snapshot", "-i"])
                .ok()
                .stdout
                .contains("login-submit")
        );
        env.cli(&["keyboard", "dismiss"]).ok();
    }
}

#[test]
fn keyboard_show_and_hide_are_idempotent_and_status_only_reads() {
    for platform in ["android", "ios"] {
        let env = TestEnv::start(platform);
        env.cli(&["open", APP]).ok();
        let status = || {
            env.cli(&["keyboard", "status"])
                .ok()
                .stdout
                .trim()
                .to_owned()
        };
        // Reading never changes it, however often.
        assert_eq!((status(), status()), ("hidden".into(), "hidden".into()));
        // Hiding a hidden keyboard succeeds and leaves it hidden.
        env.cli(&["keyboard", "hide"]).ok();
        assert_eq!(status(), "hidden");
        // Showing twice leaves it up, the second tapping nothing.
        env.cli(&["keyboard", "show", "#login-username"]).ok();
        assert_eq!(status(), "visible");
        env.cli(&["keyboard", "show", "#login-username"]).ok();
        assert_eq!(status(), "visible");
        assert_eq!(status(), "visible");
        env.cli(&["keyboard", "hide"]).ok();
        env.cli(&["keyboard", "hide"]).ok();
        assert_eq!(status(), "hidden");
    }
}
