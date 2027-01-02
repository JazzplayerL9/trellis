//! What a Linux machine is busy with.
//!
//! - [`processes`]: every process with its name, age, state and memory, and which programs keep
//!   the processor busiest;
//! - [`pressure`]: how long programs had to wait for the processor, memory and disk;
//! - [`ending`]: ending one process, and certainly that one.
//!
//! It never reads what a process was started with, its environment or its open files: those can
//! hold passwords and say what somebody works on.
//!
//! Everything takes the folder of `/proc`, so tests use a made-up one. Nothing here waits, apart
//! from [`ending::Held::wait`], which says how long.

pub mod ending;
pub mod pressure;
pub mod processes;
