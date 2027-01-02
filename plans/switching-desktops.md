# Switching between Trellis and another desktop

What of this is still open: [PUNCHLIST.md](../PUNCHLIST.md).

Goal: log out of one, into the other, and back, and nothing is lost: sign-ins, passwords, settings, default programs, autostart.

## Found 2026-12-27: Chromium browsers are signed out by a switch
Chromium and its relatives choose where the key for their cookies lives by the name of the desktop. In KDE that is KWallet, under a name they don't know (`Trellis`) the Secret Service. Each store has its own key. Cookies that can't be decrypted are **deleted**, so every switch signs the user out, in both directions.

Reproduced with an empty Brave 1.101.68 profile, one cookie, one restart:

| Written in | Then started in | Cookie |
|---|---|---|
| KDE | KDE | kept |
| Trellis | Trellis | kept |
| KDE | Trellis | gone |
| Trellis | KDE | gone |
| KDE | Trellis with `--password-store=kwallet6` | kept |
| Trellis with `--password-store=kwallet6` | KDE | kept |

The second session's environment was imitated inside KDE. A real switch from KDE to Trellis with the option kept every cookie, and KWallet opened without a question (2026-12-27), and so did the way back. Unlocking KWallet at login (`trellis-session`) is needed, but not enough: the browser has to be told to use it.

Workaround for Brave: `--password-store=kwallet6` in `~/.config/brave-flags.conf`.

## Found 2026-12-27: programs turn light after a switch from KDE
- The desktop portal is a service of the user and outlives a logout: under Trellis it still ran with KDE's environment and asked KDE's backend, which answered "light". It also undid Trellis' portal file. `trellis-session` now stops it at the start and the end of a session.
- Qt programs choose their colours by the desktop's name and got none. `trellis-session` now sets `QT_QPA_PLATFORMTHEME=kde` if that plugin is installed.
- Still to do: one switch for dark, light or by the time of day in Trellis' own settings, for GTK, Qt and the portal together, without KDE installed as well.

## Found 2026-12-27: the same loss without a switch, from a terminal
Shells kept by shpool get no `DBUS_SESSION_BUS_ADDRESS`. A Chromium browser started there (a clicked link is enough) turns D-Bus off, cannot reach the password store even with `--password-store`, and deletes every cookie it can't read. Reproduced with an empty profile. **Trellis has to pass the session's environment on to its terminals** (shpool's `forward_env`, or a config file of its own), and that comes before the setting below. Workaround: `forward_env` in `~/.config/shpool/config.toml`; it only helps new terminals.

## To build
1. One setting, "Passwords are kept in": found by itself at first start (which store already holds the browser's key), KWallet, GNOME Keyring, or another Secret Service. Never changed silently afterwards.
2. Trellis passes the choice to Chromium browsers and Electron programs, without changing other programs' files unasked. Compare: flags files (differ by distribution), the desktop entries Trellis starts, or offering the same key in both stores (needs the user's yes, it copies a secret).
3. If the store is locked or missing, say so before the browser starts: it would delete the cookies.
4. Go through everything else both desktops touch: default programs, dark mode, fonts and cursor, GTK settings, autostart running twice, display and keyboard settings, power profile, portals. Trellis keeps its settings in its own folder and never writes the other desktop's.
5. Test: the table above, with a stand-in store, in both directions. Then on a laptop: a real switch there and back.
