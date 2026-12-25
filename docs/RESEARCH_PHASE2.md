# Phase 2 Research Survey: Boot Safety, Sleep-Lock & Daily-Driver Plumbing

> **Rule #5 (Research First):** Before writing Phase 2 system-plumbing crates, this document surveys how mature GNU/Linux desktops and boot subsystems (**systemd**, **GRUB**, **Linux `pstore`**, **GNOME**, **KDE Plasma**, **COSMIC**, **Hyprland**, and **PipeWire**) solve boot-level safety, zero-flash suspend locking, and audio/power telemetry.
>
> All mechanisms implemented in Trellis are clean-room MIT Rust implementations built around public specifications (UAPI.1, FreeDesktop D-Bus, Wayland protocols) with explicit provenance recorded in [`ATTRIBUTION.md`](../ATTRIBUTION.md).

---

> **Status:** notes from November 2026, kept as background. The sleep lock, the audio and power
> bridges and the login session are implemented. `trellis-boot-guard` is built and tested, but not
> connected to booting. See [`STATUS.md`](../STATUS.md).

## 1. Boot-Level A/B Fallback & Automatic Boot Assessment

### 1.1 `systemd-boot` (UAPI.1 Automatic Boot Assessment Specification)
The UAPI Group's Boot Loader Specification defines a stateless, atomic filename-based boot-counting state machine stored directly inside the EFI System Partition (`$BOOT/loader/entries/`):

- **Staging a candidate:** Append `+N` (where `N` is the number of allowed attempts, e.g., `+2` or `+3`) before `.conf`, e.g. `trellis-candidate+2.conf`.
- **On each boot attempt:** `systemd-boot` atomically renames the entry on the FAT32 ESP to decrement the remaining tries and increment the failed attempts:
  - `trellis-candidate+2.conf` → `trellis-candidate+1-1.conf` (1 try left, 1 done)
  - `trellis-candidate+1-1.conf` → `trellis-candidate+0-2.conf` (0 tries left, 2 done)
- **Automatic fallback:** When `tries_left == 0`, `systemd-boot` sorts that entry *behind* all non-exhausted entries, automatically booting the preserved Last-Known-Good (LKG) entry (`trellis-lkg.conf`) with zero human intervention.
- **Blessing on healthy boot:** `systemd-boot` exports the selected entry path in EFI variable `LoaderBootCountPath-4a67b082-0a4c-41cf-b6c7-440b29bb8c4f`. Once the OS reaches `boot-complete.target`, `systemd-bless-boot` renames `trellis-candidate+1-1.conf` → `trellis-candidate.conf` (stripping the `+tries-done` suffix permanently).

**Trellis Design Choice (`trellis-boot-guard`):**
- Pure, deterministic UAPI.1 parser/formatter (`parse_boot_entry_name`, `stage_candidate_name`, `record_boot_attempt`, `bless_entry_name`, `is_exhausted_entry`) that validates strict filename invariants (rejects path traversal, null bytes, empty stems, `tries == 0` when staging) and can be verified 100% in `/tmp` without touching `/boot`.
- Never overwrite the LKG kernel/initramfs/entry; always stage new kernel/initramfs updates as a counted candidate (`+2` default) until Trellis's post-boot health assertions succeed and trigger blessing.

### 1.2 GNU GRUB One-Shot Fallback (`grub-reboot`)
Systems using GRUB instead of `systemd-boot` lack native filename boot counting, so they rely on `/boot/grub/grubenv` (`GRUB_DEFAULT=saved`):

- **`grub-set-default <lkg>`** pins the permanent default to the LKG entry.
- **`grub-reboot <candidate>`** writes `next_entry=<candidate>` into `grubenv`. On the very next boot, GRUB consumes and clears `next_entry` before transferring control to the kernel.
- If the candidate panics, hangs, or fails to reach healthy login, the next reboot (manual or via `kernel.panic=10`) automatically boots the untouched `saved_entry` (LKG).
- Only after post-boot health checks pass does `trellis-boot-guard` promote the candidate via `grub-set-default <candidate>`.

### 1.3 Post-Crash Forensics (`pstore` / `ramoops` & `journalctl -b -1`)
When a candidate kernel panics or deadlocks before mounting root or starting `systemd-journald`, normal logs are lost. Linux's persistent storage (`pstore`) preserves kernel oops/panic buffers across warm reboots in EFI NVRAM or reserved RAM (`ramoops`):

- **`/sys/fs/pstore/`**: Kernel exposes raw crash artifacts (`dmesg-ramoops-*`, `console-ramoops-*`, `dmesg-efi-*`).
- **`/var/lib/pstore/`**: On systemd distros, `systemd-pstore.service` copies artifacts out of `/sys/fs/pstore/` into `/var/lib/pstore/<timestamp>/` and frees NVRAM space so future crashes aren't silently dropped.
- **Auto-reboot on panic:** Setting `kernel.panic=10` (and optionally `kernel.panic_on_oops=1` on candidate boots) prevents a headless or hung machine from sitting frozen at a kernel panic forever; it reboots after 10 seconds straight into the LKG entry.

**Trellis Design Choice:**
- `trellis-boot-guard` scans both configurable `pstore` directories with a strict per-file and total byte cap (`max_bytes_per_file`, `max_total_bytes`) so a corrupt or oversized crash dump can never OOM the supervisor or rescue TUI.
- If a `RebootCheckpoint` (`pending_reboot.json`) exists on startup and the booted kernel/entry does **not** match `expected_boot_entry` (or a candidate entry is exhausted), `trellis-boot-guard` emits `BootAssessment::FellBackToLkg` with collected `ForensicReport` snippets so the user and AI know immediately why the candidate failed.
- **Security invariant:** `RebootCheckpoint` records task goal, expected boot entry, health assertions, and optional workspace restore hints—it **never** persists Tier-2 elevated capability grants across a reboot boundary.

---

## 2. Zero-Flash Suspend & Session Lock (`systemd-logind` + `ext-session-lock-v1`)

### How Desktop Environments Prevent the "Unlock Frame Flash"
A classic Wayland security bug occurs when a laptop wakes from suspend and briefly displays unlocked desktop windows for 1–3 frames before the lock screen paints. Mature desktops prevent this using a synchronized 5-step handshake with `systemd-logind`:

| Desktop | Mechanism | Key Takeaway for Trellis |
| :--- | :--- | :--- |
| **GNOME** (`gnome-shell` + `gsd-power`) | Holds a persistent `Inhibit("sleep", ..., "delay")` file descriptor (`org.freedesktop.login1.Manager`). On `PrepareForSleep(true)`, GNOME renders the lock shield, confirms frame presentation, and *then* closes the inhibitor FD so the kernel may suspend. On `PrepareForSleep(false)`, it re-acquires a fresh delay inhibitor immediately while remaining locked. | Delay inhibitor FD lifetime **must** gate suspend until the compositor confirms the lock surface is active and painted. |
| **KDE Plasma** (`PowerDevil` + `kscreenlocker` + `KWin`) | `PowerDevil` listens for `PrepareForSleep(true)` and triggers `kscreenlocker`. KWin activates `ext-session-lock-v1` (which blanks all outputs until the lock client commits a frame) and signals lock readiness before releasing the logind delay inhibitor. | Separate the *policy trigger* (`logind` / idle) from the *compositor security barrier* (`ext-session-lock-v1`). |
| **COSMIC** (`cosmic-comp` + `cosmic-idle`) | Uses `ext-session-lock-v1` directly in Smithay + `ext-idle-notify-v1` for idle timers. | Smithay natively supports `ext-session-lock-v1` output blanking when locked, even if the lock client crashes (fail-closed!). |
| **Hyprland** (`hypridle` + `hyprlock`) | `hypridle` holds the `logind` sleep delay inhibitor (`inhibit_sleep = 3` mode waits until `hyprlock` reports locked via D-Bus / `ext-session-lock-v1` before dropping the FD). Note `systemd-logind` caps delay inhibitors with `InhibitDelayMaxSec` (default **5 seconds**). | Because `InhibitDelayMaxSec` defaults to 5s, lock activation + Privacy Blackout engagement must be fast (< 200ms) and **fail closed** if a timeout occurs before the locker renders. |

**Trellis Design Choice (`SleepLockMachine` in `trellis-proto`):**
1. **Steady State (`Unlocked`):** Supervisor holds a `logind` sleep `delay` inhibitor (`inhibitor_held = true`).
2. **Suspend Request (`PrepareForSleep(true)`):**
   - Immediately engages **`PrivacyGate::set_screen_locked(true)`** (hard Privacy Blackout: severs AI/MCP sockets, blocks screencopy/AT-SPI, masks clipboard).
   - Requests compositor `ext-session-lock-v1` lock surface activation (`LockingForSleep`).
   - Keeps the delay inhibitor held until `LockSurfaceCommitted` arrives (or `DelayTimeoutExpired` fires).
3. **Ready to Sleep (`LockSurfaceCommitted` / `DelayTimeoutExpired`):**
   - Releases the delay inhibitor (`ReleaseSleepInhibitor`) so the kernel suspends immediately. Even on timeout, `screen_locked` and Privacy Blackout remain strictly **engaged** (fail-closed).
4. **Resume (`PrepareForSleep(false)`):**
   - Immediately requests a **fresh** `delay` inhibitor (`AcquireSleepInhibitor`) for the next suspend cycle.
   - Stays strictly in `Locked` state with Privacy Blackout active — zero unlocked desktop frames can ever leak on wake!
5. **Authentication (`UnlockSucceeded` from PAM/`fprintd`):**
   - Transitions back to `Unlocked` and clears only the `screen_locked` trigger in `PrivacyGate` (preserving any independent user-hotkey Privacy Blackout and keeping post-blackout clipboard masking active until the user's next copy).

---

## 3. Audio & Power State Graph Contracts

- **Audio (`pipewire-rs`):** PipeWire exposes a live graph of audio sinks, sources, and per-application stream nodes (`Audio/Sink`, `Audio/Source`, `Stream/Output/Audio`, `Stream/Input/Audio`). Trellis models a clean, bounded `AudioState` contract in `trellis-proto` (default sink/source name, volume percentage `0..=150`, mute state, active capture stream count so Privacy Blackout can verify mic silence) before attaching the live `pipewire-rs` backend.
- **Power (`UPower` + `power-profiles-daemon` via `zbus`):** `UPower` provides battery percentage (`0..=100`), AC/charging status, and lid-switch state; `net.hadess.PowerProfiles` provides `power-saver`, `balanced`, and `performance`. Modeling `PowerState` and `SleepLockState` inside `trellis-proto` ensures `trellis-shell`, `trellis-supervisor`, and `trellis-comp` speak a single versioned contract (`0.1.x` additive evolution) and can be tested deterministically without D-Bus or physical hardware.

---

## 4. Arch Linux Packaging & Display Manager Session Lifecycle (Implemented)

To support real-machine testing on Arch Linux without polluting `/usr` manually:
- Maintain a sibling packaging directory (`../TrellisDesktop-pkgbuilds`) with clean Arch `PKGBUILD` definitions (e.g., `trellis-desktop-git` or split packages for `trellis-comp`, `trellis-supervisor`, `trellis-shell`, `trellis-boot-guard`).
- Ship a thin `trellis-session` launcher wrapper referenced by `/usr/share/wayland-sessions/trellis.desktop` that:
  1. Exports `XDG_CURRENT_DESKTOP=Trellis`, `XDG_SESSION_DESKTOP=Trellis`, `DESKTOP_SESSION=trellis`, `XDG_SESSION_TYPE=wayland` into `systemd --user` and D-Bus activation environments (`dbus-update-activation-environment --systemd`).
  2. Starts `trellis-session.target` (`trellis-supervisor`, `trellis-shell`) and `trellis-comp`.
  3. On clean compositor exit (e.g., `Super+Shift+E` / logout action), stops `trellis-session.target` cleanly and exits `0` so the display manager (`SDDM`, `GDM`, `greetd`, `Ly`, etc.) returns cleanly to the login screen without orphaned user daemons.
