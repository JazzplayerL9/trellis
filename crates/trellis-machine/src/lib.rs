//! What a Linux machine is busy with.
//!
//! - [`figures`]: processor time, memory and uptime of the whole machine;
//! - [`processes`]: every process with its name, age, state and memory, and which programs keep
//!   the processor busiest;
//! - [`pressure`]: how long programs had to wait for the processor, memory and disk;
//! - [`stalls`]: being woken when they wait too long;
//! - [`ending`]: ending one process, and certainly that one.
//!
//! It never reads what a process was started with, its environment or its open files: those can
//! hold passwords and say what somebody works on.
//!
//! Everything takes the folder of `/proc`, so tests use a made-up one. Nothing here waits, apart
//! from [`ending::Held::wait`] and [`stalls::Alarm::wait`], which say how long.

pub mod ending;
pub mod figures;
pub mod pressure;
pub mod processes;
pub mod stalls;
