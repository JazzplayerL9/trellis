//! Boot-level A/B safety, Reboot Continuation Checkpoints, and bounded `pstore` forensics
//! for **Trellis Desktop**.
//!
//! # Architecture
//!
//! - [`bootloader`]: Detects `systemd-boot` vs. GRUB under an injectable boot root, parses
//!   and transforms UAPI.1 `+tries-done` boot-counting entry filenames, and builds shell-free
//!   GRUB one-shot fallback plans (`grub-reboot`).
//! - [`checkpoint`]: Atomically saves, loads (with strict size caps), validates, and clears
//!   `pending_reboot.json` checkpoints—explicitly **excluding** any Tier-2 elevated grants so
//!   privileges never persist across reboots.
//! - [`durable`]: Crash-durable atomic replacement (temp file `fsync`, `rename`, parent
//!   directory `fsync`) used for checkpoints and staged boot entries.
//! - [`forensics`]: Scans injectable `pstore`/`ramoops` directories without following symlinks
//!   and within strict per-file, total-byte, and file-count budgets.
//! - [`assess`]: Evaluates post-boot health assertions against a pending checkpoint and exposes
//!   the swappable [`assess::BootGuardBackend`] trait alongside [`assess::FsSystemdBootBackend`].

pub mod assess;
pub mod bootloader;
pub mod checkpoint;
pub mod durable;
pub mod error;
pub mod forensics;
pub mod rescue;
