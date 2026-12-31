//! The repo contracts of the workflows, read as text: CI and the device tests
//! run only when dispatched; the device tests provision a fresh Simulator and
//! emulator, set the variables that gate the tests, tear the devices down
//! whatever happened, and a dispatch narrows a run to one job, one package and
//! a test filter; and CI's classifier skips the Linux and macOS jobs for a
//! change to documentation alone while their checks keep reporting. The rules
//! on permissions and pinning are in `hardening.rs`.

use std::fs;
use std::path::Path;

/// One key of a block mapping, its value on the same line, if any, and its
/// children: keys more indented beneath it, or list items.
#[derive(Debug, Default)]
struct Node {
    key: String,
    value: Option<String>,
    children: Vec<Node>,
    items: Vec<String>,
}

impl Node {
    /// The child `key`.
    fn get(&self, key: &str) -> &Node {
        self.children
            .iter()
            .find(|child| child.key == key)
            .unwrap_or_else(|| panic!("no key {key:?} under {:?}", self.key))
    }

    /// The node at `path`, keys separated by `/`.
    fn at(&self, path: &str) -> &Node {
        path.split('/').fold(self, |node, key| node.get(key))
    }

    /// The children's keys, in order.
    fn keys(&self) -> Vec<&str> {
        self.children
            .iter()
            .map(|child| child.key.as_str())
            .collect()
    }

    /// The value, unquoted.
    fn text(&self) -> &str {
        unquoted(
            self.value
                .as_deref()
                .unwrap_or_else(|| panic!("{:?} has no value", self.key)),
        )
    }
}

/// `text` without the double quotes around it, if it has them.
fn unquoted(text: &str) -> &str {
    text.strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(text)
}

/// The outline of the YAML file at `path`, relative to the repository root.
fn outline(path: &str) -> Node {
    let text = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(path),
    )
    .unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
    let mut root = Node::default();
    // The path of open keys, each with its indentation.
    let mut open: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut scalar: Option<usize> = None;
    for line in text.lines() {
        let indent = line.len() - line.trim_start().len();
        let content = line.trim();
        if let Some(at) = scalar {
            if content.is_empty() || indent > at {
                continue;
            }
            scalar = None;
        }
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        while open.last().is_some_and(|(at, _)| *at >= indent) {
            open.pop();
        }
        let parent = open
            .last()
            .map(|(_, path)| path.clone())
            .unwrap_or_default();
        let node = parent
            .iter()
            .fold(&mut root, |node, &i| &mut node.children[i]);
        if let Some(item) = content.strip_prefix("- ") {
            node.items.push(unquoted(item).to_owned());
            continue;
        }
        let Some((key, value)) = content.split_once(':') else {
            panic!("{path}: cannot outline {line:?}");
        };
        let value = value.trim();
        if value == "|" || value == ">" {
            scalar = Some(indent);
        }
        node.children.push(Node {
            key: unquoted(key.trim()).to_owned(),
            value: (!value.is_empty()).then(|| value.to_owned()),
            ..Node::default()
        });
        let mut path = parent;
        path.push(node.children.len() - 1);
        open.push((indent, path));
    }
    root
}

/// CI and the device tests run by hand alone, before a release, whose gate
/// (`scripts/require-release-ci.sh`) wants a successful CI run.
#[test]
fn ci_and_the_device_tests_run_only_when_dispatched() {
    for path in [
        ".github/workflows/ci.yml",
        ".github/workflows/device-tests.yml",
    ] {
        assert_eq!(
            outline(path).get("on").keys(),
            ["workflow_dispatch"],
            "{path}"
        );
    }
}

/// The text of the workflow at `path`, relative to the repository root.
fn read(path: &str) -> String {
    fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(path),
    )
    .unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
}

/// The steps of the job `job` in a workflow's `text`, each as its lines from
/// its `- ` at six spaces of indentation on.
fn steps(text: &str, job: &str) -> Vec<String> {
    let header = format!("  {job}:");
    let mut steps: Vec<String> = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let indent = line.len() - line.trim_start().len();
        if indent <= 2 && !line.trim().is_empty() && !line.trim_start().starts_with('#') {
            inside = line == header;
            continue;
        }
        if !inside {
            continue;
        }
        if line.starts_with("      - ") {
            steps.push(format!("{line}\n"));
        } else if let Some(step) = steps.last_mut() {
            step.push_str(line);
            step.push('\n');
        }
    }
    steps
}

/// The one step of `steps` holding every text of `wanted`.
#[track_caller]
fn step_with<'a>(steps: &'a [String], wanted: &[&str]) -> &'a str {
    let found: Vec<&String> = steps
        .iter()
        .filter(|step| wanted.iter().all(|text| step.contains(text)))
        .collect();
    assert_eq!(found.len(), 1, "one step holds {wanted:?}: {found:#?}");
    found[0]
}

#[test]
fn the_device_tests_run_on_fresh_devices_with_their_gates_set() {
    let workflow = outline(".github/workflows/device-tests.yml");
    // A second run waits for the first.
    assert_eq!(
        workflow.at("concurrency/cancel-in-progress").text(),
        "false"
    );
    // A shared runner is not the host the tests' millisecond bounds were set
    // for: both jobs record those measurements without judging them.
    assert_eq!(workflow.at("env/MOBIPILOT_HOST_GATES").text(), "off");

    // One job per device. The Simulator's tests boot devices of their own, one
    // per test binary that needs a first boot, each taking minutes on the
    // runner, so its job is bounded at 150 minutes, the emulator's at 90.
    let jobs = workflow.get("jobs");
    assert_eq!(jobs.keys(), ["simulator", "emulator"]);
    for (job, runner, bound) in [
        ("simulator", "xcode-27", "150"),
        ("emulator", "ubuntu-latest", "90"),
    ] {
        assert_eq!(jobs.at(&format!("{job}/runs-on")).text(), runner, "{job}");
        assert_eq!(
            jobs.at(&format!("{job}/timeout-minutes")).text(),
            bound,
            "{job}"
        );
    }

    let text = read(".github/workflows/device-tests.yml");
    for job in ["simulator", "emulator"] {
        let steps = steps(&text, job);
        // The tests the dispatch asks for, every test of the workspace on a
        // schedule, past a failure.
        step_with(
            &steps,
            &["cargo test $TEST_SCOPE --no-fail-fast -- $TEST_FILTER"],
        );
        // The counts per crate in the summary, whatever happened.
        step_with(
            &steps,
            &[
                "if: always()",
                "scripts/test-summary.sh",
                "$GITHUB_STEP_SUMMARY",
            ],
        );
    }

    // The Simulator: created for the run, its UDID the gate, both
    // fixtures installed, and deleted whatever happened.
    let simulator = steps(&text, "simulator");
    let created = step_with(&simulator, &["xcrun simctl create"]);
    assert!(created.contains("\"iPhone 17\""), "{created}");
    assert!(
        created.contains("MOBIPILOT_SIM_UDID=") && created.contains("$GITHUB_ENV"),
        "{created}"
    );
    for fixture in ["$MOBIPILOT_SWIFTUI_APP", "$MOBIPILOT_EXPO_APP"] {
        assert!(
            created.contains(&format!(
                "xcrun simctl install \"$MOBIPILOT_SIM_UDID\" \"{fixture}\""
            )),
            "{created}"
        );
    }
    step_with(
        &simulator,
        &[
            "if: always()",
            "xcrun simctl delete \"$MOBIPILOT_SIM_UDID\"",
        ],
    );

    // The emulator: booted by the pinned runner with its controller
    // on, on a Pixel 8, its serial the gate, both fixtures
    // installed, and shut down whatever happened.
    let emulator = steps(&text, "emulator");
    let booted = step_with(
        &emulator,
        &["uses: reactivecircus/android-emulator-runner@"],
    );
    assert!(booted.contains("-grpc 8554 -grpc-use-token"), "{booted}");
    // The measured AVD's display, 1080x2400 at 420 dpi, which the Android
    // driver's tests assume.
    assert!(booted.contains("profile: pixel_8\n"), "{booted}");
    for apk in ["$COMPOSE_APK", "$EXPO_APK"] {
        assert!(
            booted.contains(&format!("adb -s emulator-5554 install -r \"{apk}\"")),
            "{booted}"
        );
    }
    assert_eq!(
        jobs.at("emulator/env/MOBIPILOT_ANDROID_SERIAL").text(),
        "emulator-5554"
    );
    // The runner's step stops the emulator when its script ends, and adb can
    // still list emulator-5554 once the console `emu kill` talks to has
    // closed: the teardown kills only an emulator whose console on port 5554
    // answers, and a kill that fails because the console closed in between
    // passes.
    let teardown = step_with(&emulator, &["if: always()", "emu kill"]);
    assert!(
        teardown.contains("(exec 3<> /dev/tcp/127.0.0.1/5554)"),
        "{teardown}"
    );
    assert!(teardown.contains("if ! console; then"), "{teardown}");
    assert!(
        teardown.contains(
            "elif ! \"$ANDROID_HOME/platform-tools/adb\" -s emulator-5554 emu kill && console; then"
        ),
        "{teardown}"
    );
    assert!(teardown.contains("exit 1\n"), "{teardown}");
    assert!(!teardown.contains(" devices "), "{teardown}");
}

#[test]
fn a_device_tests_dispatch_picks_its_runners_its_package_and_its_tests() {
    let workflow = outline(".github/workflows/device-tests.yml");
    let inputs = workflow.at("on/workflow_dispatch/inputs");
    assert_eq!(inputs.keys(), ["tests", "crate", "runner"]);
    for optional in ["tests", "crate"] {
        let input = inputs.get(optional);
        assert_eq!(input.get("type").text(), "string", "{optional}");
        assert_eq!(input.get("required").text(), "false", "{optional}");
    }
    let runner = inputs.get("runner");
    assert_eq!(runner.get("type").text(), "choice");
    assert_eq!(
        runner.get("options").items,
        ["simulator", "emulator", "both"]
    );
    assert_eq!(runner.get("default").text(), "both");

    // Each job runs unless the dispatch asks for the other one alone; a
    // scheduled run has no inputs and runs both.
    let jobs = workflow.get("jobs");
    for (job, other) in [("simulator", "emulator"), ("emulator", "simulator")] {
        assert_eq!(
            jobs.at(&format!("{job}/if")).text(),
            format!("inputs.runner != '{other}'"),
            "{job}"
        );
    }

    // The package and the filter reach the shell through the environment,
    // checked before they become its words: the package as the scope, the
    // whole workspace without one, and the filter after `--`, every test
    // without one.
    let text = read(".github/workflows/device-tests.yml");
    for job in ["simulator", "emulator"] {
        let steps = steps(&text, job);
        let resolve = step_with(&steps, &["TEST_SCOPE=", "TEST_FILTER="]);
        for wanted in [
            "CRATE: ${{ inputs.crate }}",
            "TESTS: ${{ inputs.tests }}",
            "::error::",
            "$GITHUB_ENV",
            "TEST_SCOPE=--workspace",
            "TEST_SCOPE=-p $CRATE",
        ] {
            assert!(resolve.contains(wanted), "{job}: {wanted} in {resolve}");
        }
        // The build of the test binaries, whose messages name each binary's
        // package for the summary, covers the same scope.
        step_with(&steps, &["cargo test $TEST_SCOPE --no-run"]);
        assert!(
            !steps.iter().any(|step| step.contains("--workspace --no")),
            "{job}: no step tests the whole workspace whatever the dispatch asked"
        );
    }
}

/// Task 3.6 of `ci-benchmarks`: a change to documentation alone skips CI's
/// Linux and macOS jobs at the job level, so that their checks, which the
/// ruleset `main` requires, report skipped, which passes them, rather than
/// missing, as a workflow-level path filter would leave them. A first job
/// classifies the change; the heavy jobs run unless it answered
/// documentation alone, so that a classifier that failed runs them; Audit
/// runs on every change and holds the documentation's own checks.
#[test]
fn a_change_to_documentation_alone_skips_the_heavy_ci_jobs_and_keeps_their_checks_reporting() {
    let ci = outline(".github/workflows/ci.yml");
    let jobs = ci.get("jobs");
    assert_eq!(jobs.keys(), ["changes", "audit", "linux", "macos-26"]);
    let text = read(".github/workflows/ci.yml");

    // The classifier: quick, reading the contents alone, on a pull request's
    // merge commit and its two parents, and on a push against the commit it
    // replaced; a dispatch and a diff that cannot be had count as code.
    let changes = jobs.get("changes");
    assert_eq!(changes.get("runs-on").text(), "ubuntu-latest");
    assert_eq!(changes.get("timeout-minutes").text(), "5");
    assert_eq!(changes.at("permissions/contents").text(), "read");
    assert_eq!(
        changes.at("outputs/code").text(),
        "${{ steps.classify.outputs.code }}"
    );
    let classifier = steps(&text, "changes");
    assert_eq!(
        changes.at("outputs/artifacts").text(),
        "${{ steps.classify.outputs.artifacts }}"
    );
    let checkout = step_with(&classifier, &["uses: actions/checkout@"]);
    for wanted in [
        "if: github.event_name != 'workflow_dispatch'",
        "fetch-depth: ${{ github.event_name == 'push' && '0' || '2' }}",
    ] {
        assert!(checkout.contains(wanted), "{wanted} in {checkout}");
    }
    let classify = step_with(&classifier, &["id: classify"]);
    for wanted in [
        "EVENT: ${{ github.event_name }}",
        "BEFORE: ${{ github.event.before }}",
        "scripts/ci-changes.sh \"$base\" HEAD artifacts",
        "scripts/ci-changes.sh \"$base\" HEAD apple",
        "scripts/ci-changes.sh \"$base\" HEAD devtools",
        "scripts/ci-changes.sh \"$base\" HEAD linux",
        "scripts/ci-changes.sh \"$base\" HEAD macos",
        // A push to main checks both platforms; a pull request, those its paths touch.
        "if [ \"$EVENT\" = push ]; then linux=linux=true; macos=macos=true; fi",
        // The fallback, where the diff cannot be had, checks everything.
        "printf 'code=true\\ndevtools=true\\nartifacts=true\\napple=true\\nlinux=true\\nmacos=true\\n' >> \"$GITHUB_OUTPUT\"",
    ] {
        assert!(classify.contains(wanted), "{wanted} in {classify}");
    }

    // The required checks are the jobs' names, one job each: a job's `if` is
    // evaluated before its matrix expands, so a skipped matrix job would
    // report one check under its unexpanded name and leave the legs' checks
    // missing.
    let names: Vec<&str> = ["audit", "linux", "macos-26"]
        .iter()
        .map(|job| jobs.at(&format!("{job}/name")).text())
        .collect();
    assert_eq!(names, ["Audit", "Linux", "macOS (Xcode 26)"]);
    for job in ["changes", "audit", "linux", "macos-26"] {
        assert!(
            !jobs.get(job).keys().contains(&"strategy"),
            "{job} has no matrix"
        );
    }
    for job in ["linux", "macos-26"] {
        let heavy = jobs.get(job);
        assert_eq!(heavy.get("needs").text(), "changes", "{job}");
        let platform = if job == "linux" { "linux" } else { "macos" };
        // A pull request runs the macOS job only with the `macos` label.
        let label = if job == "linux" {
            ""
        } else {
            " && (github.event_name != 'pull_request' || contains(github.event.pull_request.labels.*.name, 'macos'))"
        };
        assert_eq!(
            heavy.get("if").text(),
            format!(
                "${{{{ !cancelled() && needs.changes.outputs.code != 'false' && needs.changes.outputs.{platform} != 'false'{label} }}}}"
            ),
            "{job}"
        );
    }

    // The macOS job runs on its image with its Xcode.
    let macos = steps(&text, "macos-26");
    assert!(macos.len() > 5, "{macos:#?}");
    let leg = jobs.get("macos-26");
    assert_eq!(leg.get("runs-on").text(), "macos-26");
    assert_eq!(leg.at("env/XCODE_MAJOR").text(), "26");
    assert_eq!(leg.get("timeout-minutes").text(), "30");
    step_with(&macos, &["just build lint fmt-check"]);
    step_with(&macos, &["just test-fast scripts-test"]);
    step_with(
        &macos,
        &[
            "just fixtures-test fixtures-build",
            "FIXTURES: expo,swiftui",
        ],
    );

    // Audit runs on every change, and with it the checks a change to the
    // documentation needs: the publish scan, the command of
    // the justfile's recipe.
    let audit = jobs.get("audit");
    for key in ["needs", "if"] {
        assert!(!audit.keys().contains(&key), "audit has no {key}");
    }
    let audit_steps = steps(&text, "audit");
    step_with(&audit_steps, &["run: scripts/check-public.sh"]);
    let justfile = read("justfile");
    assert!(
        justfile.contains("\ncheck-public:\n    scripts/check-public.sh\n"),
        "just check-public runs the script"
    );
}
