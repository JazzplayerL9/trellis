# Switching between Trellis and another desktop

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

The second session's environment was imitated inside KDE. A real switch from KDE to Trellis with the option kept every cookie, and KWallet opened without a question (2026-12-27); the way back is still to be confirmed. Unlocking KWallet at login (`trellis-session`) is needed, but not enough: the browser has to be told to use it.

Workaround for Brave: `--password-store=kwallet6` in `~/.config/brave-flags.conf`.

## To build
1. One setting, "Passwords are kept in": found by itself at first start (which store already holds the browser's key), KWallet, GNOME Keyring, or another Secret Service. Never changed silently afterwards.
2. Trellis passes the choice to Chromium browsers and Electron programs, without changing other programs' files unasked. Compare: flags files (differ by distribution), the desktop entries Trellis starts, or offering the same key in both stores (needs the user's yes, it copies a secret).
3. If the store is locked or missing, say so before the browser starts: it would delete the cookies.
4. Go through everything else both desktops touch: default programs, dark mode, fonts and cursor, GTK settings, autostart running twice, display and keyboard settings, power profile, portals. Trellis keeps its settings in its own folder and never writes the other desktop's.
5. Test: the table above, with a stand-in store, in both directions. Then on a laptop: a real switch there and back.
