//! The device drivers behind the daemon's driver contract: the Simulator
//! driver of `crates/simulator`, the physical iPhone driver of `crates/ios`
//! and the Android driver of `crates/android`, each put behind the mirror's
//! backend traits (`mirror::backend`) with the app control, screenshots and
//! status the contract adds.
//!
//! - [`simulator`]: booted Simulators; the tree through the driver's
//!   spawned reader, frames from the display surface as the change signal,
//!   input through the host's transport, launches with a launch
//!   environment, and doctor's Xcode compatibility table.
//! - [`ios`]: iPhones attached over USB or Wi-Fi in their readiness states, opt-in;
//!   the tree through the resident runner, frames from screenshots polled
//!   at the device's rate, input through `dtuhidd` from the host, text
//!   through the runner, launches with a launch environment, and the
//!   device's rows of doctor's compatibility table.
//! - [`android`]: adb targets in every state; the resident agent deployed,
//!   reused or replaced and its session, the emulator's controller when it
//!   answers and the daemon does not leave it unused, launches by package
//!   with string extras, and the agent stopped when the target is detached.
//!
//! Each driver is behind the cargo feature of its name (`simulator`, `ios`,
//! `android`; all on by default). A daemon built without one has no module
//! for it, and a request for it fails with [`NotBuilt`].

#[cfg(feature = "android")]
pub(crate) mod android;
#[cfg(feature = "ios")]
pub(crate) mod ios;
#[cfg(feature = "simulator")]
pub(crate) mod simulator;
#[cfg(feature = "simulator")]
mod simulator_settings;
#[cfg(any(feature = "ios", feature = "simulator"))]
mod tree;

use std::fmt;
use std::path::Path;
use std::sync::Arc;
#[cfg(any(feature = "ios", feature = "fake-driver", test))]
use std::time::Duration;

use crate::driver::{Driver, EmulatorController, Platform};

/// The screenshots a second a physical iPhone serves over the two
/// connections the frames poll: 19.0 and 19.2 on the iPhone SE (3rd
/// generation) with iOS 26.6.2 in task 3.5, 19.4 at most from four pollers
/// in spike S11 (design D23). Here, not in the iPhone driver's module,
/// because fake iPhones pace their frames the same way in every build.
#[cfg(any(feature = "ios", feature = "fake-driver", test))]
pub(crate) const CAPTURES_A_SECOND: u32 = 19;

/// The time between two of those captures: 52.6 ms.
#[cfg(any(feature = "ios", feature = "fake-driver", test))]
pub(crate) const CAPTURE_INTERVAL: Duration =
    Duration::from_nanos(1_000_000_000 / CAPTURES_A_SECOND as u64);

/// The device drivers this host runs by default and this daemon was built
/// with, in registration order: the Simulator driver needs macOS.
pub(crate) const DEFAULT: &[&str] = &[
    #[cfg(all(feature = "simulator", target_os = "macos"))]
    "simulator",
    #[cfg(feature = "android")]
    "android",
];

/// The device drivers this host runs, and this daemon was built with, only
/// when `MOBIPILOT_DRIVERS` names them: the physical iPhone driver, on
/// macOS. Its listing asks the keychain for the runner's signing identity,
/// about 45 ms on every listing with no phone attached, and lockdown for
/// each phone, which a phone that does not answer holds for 10 s, while the
/// target registry waits on it.
pub(crate) const OPT_IN: &[&str] = &[
    #[cfg(all(feature = "ios", target_os = "macos"))]
    "ios",
];

/// The device drivers this daemon was built without, by driver name, which
/// is the name of the cargo feature that builds it.
pub(crate) fn not_built() -> Vec<&'static str> {
    [
        ("simulator", cfg!(feature = "simulator")),
        ("ios", cfg!(feature = "ios")),
        ("android", cfg!(feature = "android")),
    ]
    .into_iter()
    .filter(|&(_, built)| !built)
    .map(|(name, _)| name)
    .collect()
}

/// What a request for `platform` fails with when this daemon was built
/// without every driver of it: Android's, or both the Simulator's and the
/// physical iPhone's.
pub(crate) fn platform_not_built(platform: Platform) -> Option<NotBuilt> {
    match platform {
        Platform::Android => cfg!(not(feature = "android")).then_some(NotBuilt("android")),
        Platform::Ios => {
            cfg!(not(any(feature = "simulator", feature = "ios"))).then_some(NotBuilt("simulator"))
        }
    }
}

/// A device driver the daemon was built without: the field is the driver's
/// name and the cargo feature that builds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NotBuilt(pub(crate) &'static str);

impl fmt::Display for NotBuilt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = self.0;
        write!(
            f,
            "the {name} driver is not built in: this daemon was built without the {name} \
             platform; rebuild it with `cargo build -p mobipilot-daemon --features {name}` \
             (a build with the default features has every platform)"
        )
    }
}

/// The device driver `name` (as [`DEFAULT`] and [`OPT_IN`] list them),
/// keeping what outlives the daemon under `state_dir`; `controller` says
/// whether the Android driver uses emulators' controllers.
pub(crate) fn driver(
    name: &str,
    state_dir: &Path,
    controller: EmulatorController,
) -> Result<Arc<dyn Driver>, String> {
    let _ = (state_dir, controller);
    match name {
        #[cfg(feature = "simulator")]
        simulator::NAME => Ok(Arc::new(simulator::SimulatorDevices::new())),
        #[cfg(feature = "ios")]
        ios::NAME => Ok(Arc::new(ios::IosDevices::new())),
        #[cfg(feature = "android")]
        android::NAME => Ok(Arc::new(android::AndroidDevices::new(
            state_dir, controller,
        ))),
        other => Err(
            match not_built().into_iter().find(|&absent| absent == other) {
                Some(absent) => NotBuilt(absent).to_string(),
                None => format!("{other:?} is not a device driver"),
            },
        ),
    }
}
