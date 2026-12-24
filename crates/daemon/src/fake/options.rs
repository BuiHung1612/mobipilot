//! Command-line and environment configuration, linked only in a fixture build.

use std::ffi::OsString;
use std::time::Duration;

use super::{FakeDriver, Typing};
use crate::driver::EmulatorController;
use crate::parse_duration;

/// Raw CLI overrides. Environment values must only be parsed if the corresponding
/// flag was absent: a valid flag overrides even a malformed environment value.
#[derive(Default)]
pub(crate) struct Args {
    targets: Option<String>,
    latency: Option<String>,
    frame_delay: Option<String>,
    splash: Option<String>,
    activation: Option<String>,
    stop: Option<String>,
    fling: bool,
    typing: Option<String>,
}

impl Args {
    /// Consume a recognized fixture option, or leave the iterator untouched.
    pub(crate) fn take(
        &mut self,
        name: &str,
        inline: bool,
        value: &mut impl FnMut() -> Result<OsString, String>,
    ) -> Result<bool, String> {
        let slot = match name {
            "--fake" => &mut self.targets,
            "--fake-latency" => &mut self.latency,
            "--fake-frame-delay" => &mut self.frame_delay,
            "--fake-splash" => &mut self.splash,
            "--fake-activation" => &mut self.activation,
            "--fake-stop" => &mut self.stop,
            "--fake-typing" => &mut self.typing,
            "--fake-fling" if !inline => {
                self.fling = true;
                return Ok(true);
            }
            _ => return Ok(false),
        };
        *slot = Some(value()?.to_string_lossy().into_owned());
        Ok(true)
    }

    pub(crate) fn finish(self, env: impl Fn(&str) -> Option<String>) -> Result<Options, String> {
        let time = |flag: Option<String>, key: &str, what: &str| {
            flag.or_else(|| env(key))
                .map_or(Ok(Duration::ZERO), |text| {
                    parse_duration(&text).map_err(|e| format!("{what} {text:?}: {e}"))
                })
        };
        Ok(Options {
            targets: self.targets.or_else(|| env("MOBIPILOT_FAKE_TARGETS")),
            latency: time(self.latency, "MOBIPILOT_FAKE_LATENCY_MS", "fake latency")?,
            frame_delay: time(
                self.frame_delay,
                "MOBIPILOT_FAKE_FRAME_DELAY_MS",
                "fake frame delay",
            )?,
            splash: time(self.splash, "MOBIPILOT_FAKE_SPLASH_MS", "fake splash")?,
            activation: time(
                self.activation,
                "MOBIPILOT_FAKE_ACTIVATION_MS",
                "fake activation",
            )?,
            stop: time(self.stop, "MOBIPILOT_FAKE_STOP_MS", "fake stop")?,
            quiet: time(None, "MOBIPILOT_FAKE_QUIET_MS", "fake quiet window")?,
            fling: self.fling
                || env("MOBIPILOT_FAKE_FLING").is_some_and(|text| {
                    matches!(
                        text.trim().to_ascii_lowercase().as_str(),
                        "1" | "true" | "yes" | "on"
                    )
                }),
            typing: self
                .typing
                .or_else(|| env("MOBIPILOT_FAKE_TYPING"))
                .map_or(Ok(Typing::Whole), |text| Typing::parse(&text))?,
        })
    }
}

/// Scripted devices and behavior configured at daemon startup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub targets: Option<String>,
    pub latency: Duration,
    pub frame_delay: Duration,
    pub splash: Duration,
    pub activation: Duration,
    pub stop: Duration,
    pub quiet: Duration,
    pub fling: bool,
    pub typing: Typing,
}

impl Options {
    pub(crate) fn driver(
        &self,
        controller: EmulatorController,
    ) -> Result<Option<FakeDriver>, String> {
        let Some(spec) = self.targets.as_deref().filter(|s| !s.trim().is_empty()) else {
            return Ok(None);
        };
        Ok(Some(
            FakeDriver::parse(spec)?
                .with_latency(self.latency)
                .with_frame_delay(self.frame_delay)
                .with_splash(self.splash)
                .with_activation(self.activation)
                .with_stop(self.stop)
                .with_quiet(self.quiet)
                .with_fling(self.fling)
                .with_typing(self.typing)
                .with_emulator_controller(controller),
        ))
    }
}
