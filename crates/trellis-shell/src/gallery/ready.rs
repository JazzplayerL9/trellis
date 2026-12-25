//! The widgets that come with Trellis. They are scripts like any other, run in the same cage;
//! the drawer offers those the user does not have.

/// A widget that comes with Trellis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadyMade {
    /// Its name.
    pub title: &'static str,
    /// What it is for.
    pub about: &'static str,
    /// Its script.
    pub script: &'static str,
}

/// All of them.
pub const ALL: [ReadyMade; 4] = [
    ReadyMade {
        title: "Today",
        about: "The time, the battery and a countdown to the end of work",
        script: include_str!("../../../trellis-rhai-host/examples/widgets/day.rhai"),
    },
    ReadyMade {
        title: "Focus",
        about: "A focus timer that counts your rounds",
        script: include_str!("../../../trellis-rhai-host/examples/widgets/focus.rhai"),
    },
    ReadyMade {
        title: "Machine",
        about: "Processor, memory and temperature",
        script: include_str!("../../../trellis-rhai-host/examples/widgets/machine.rhai"),
    },
    ReadyMade {
        title: "System",
        about: "Volume, battery, windows and the microphone",
        script: include_str!("../../../trellis-rhai-host/examples/widgets/system.rhai"),
    },
];
