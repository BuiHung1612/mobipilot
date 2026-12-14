//! `mobipilot-daemon`: the host daemon the `mobipilot` CLI starts on
//! its first command. See the crate's README for its protocol and files.

use std::process::ExitCode;

const HELP: &str = "\
mobipilot-daemon: the host daemon behind the mobipilot CLI

Usage: mobipilot-daemon [--socket-dir <dir>] [--idle-timeout <time>] [--drivers <names>]
                           [--emulator-controller <auto|off>]
                           [--fake <targets>] [--fake-latency <time>] [--fake-frame-delay <time>]
                           [--fake-splash <time>] [--fake-activation <time>] [--fake-stop <time>]
                           [--fake-fling] [--fake-typing <mode>]

Options:
  --socket-dir <dir>      Where the socket and sidecar files live
                          (or MOBIPILOT_SOCKET_DIR; default
                          $XDG_RUNTIME_DIR/mobipilot, else ~/.mobipilot)
  --idle-timeout <time>   Exit after this long without requests: ms, or a
                          number with s, m or h; 0 never exits
                          (or MOBIPILOT_IDLE_TIMEOUT_MS; default 1h)
  --drivers <names>       Device drivers to register: simulator and ios
                          (physical iPhones), both macOS only, android, or
                          none (or MOBIPILOT_DRIVERS; default simulator
                          and android where the host runs them, none with
                          --fake; ios only when named)
  --emulator-controller <auto|off>
                          Whether taps, swipes and frames on Android
                          emulators go through the emulator's gRPC
                          controller when it answers (auto), or through the
                          agent, as on a device (off)
                          (or MOBIPILOT_EMULATOR_CONTROLLER; default auto)
  --fake <targets>        Serve fake targets, such as android,ios:FAKE-IOS-1
                          (or MOBIPILOT_FAKE_TARGETS)
  --fake-latency <time>   Show every change on fake targets this long after
                          its cause (or MOBIPILOT_FAKE_LATENCY_MS; default 0)
  --fake-frame-delay <time>
                          Start fake targets' frame streams this long after
                          the attach (or MOBIPILOT_FAKE_FRAME_DELAY_MS;
                          default 0)
  --fake-splash <time>    Show fake targets' fixture apps' launch splash this
                          long when their process starts
                          (or MOBIPILOT_FAKE_SPLASH_MS; default 0)
  --fake-activation <time>
                          Hold fake targets' input until their input session
                          has been started this long
                          (or MOBIPILOT_FAKE_ACTIVATION_MS; default 0)
  --fake-stop <time>      Take this long to detach each fake target, as
                          stopping the Android agent takes
                          (or MOBIPILOT_FAKE_STOP_MS; default 0)
  --fake-fling            Let fake targets' lists glide on after a stroke
                          whose finger lifts moving, as far and as long as
                          the platform's fling carries them, a tap on a
                          list while it glides stopping it
                          (or MOBIPILOT_FAKE_FLING=1; default off)
  --fake-typing <mode>    How fake targets' fields take text whose method
                          the target may choose: whole; keys, typed key by
                          key up to 32 characters as on a Simulator;
                          reorder, typed so from the fourth key on each
                          lands before the last character; max:<n>, whole
                          and cut to n characters
                          (or MOBIPILOT_FAKE_TYPING; default whole)
  -h, --help              Print this help
  -V, --version           Print the version

The mobipilot CLI starts this daemon on its first command.";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "-V" || a == "--version") {
        println!(
            "mobipilot-daemon {} ({})",
            daemon::paths::release(),
            daemon::paths::own_version()
        );
        return ExitCode::SUCCESS;
    }
    let options = match daemon::Options::from_args(args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("mobipilot-daemon: {error}");
            return ExitCode::from(2);
        }
    };
    let socket = daemon::paths::Paths::new(&options.socket_dir).socket();
    match daemon::run(options) {
        Ok(daemon::Exit::Stopped) => ExitCode::SUCCESS,
        Ok(daemon::Exit::AlreadyRunning { pid }) => {
            let pid = pid.map_or_else(|| "unknown".to_owned(), |pid| pid.to_string());
            eprintln!(
                "mobipilot-daemon: a daemon of this version already serves {} (pid {pid}); leaving it running",
                socket.display()
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("mobipilot-daemon: {error}");
            ExitCode::FAILURE
        }
    }
}
