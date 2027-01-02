# Plan: shortcuts and the main key

State: wanted (2026-12-26), one table, the list of shortcuts, and own shortcuts for layouts and scenes exist. Open: [PUNCHLIST.md](../PUNCHLIST.md). Belongs to steps 15, 16 and 25 of plans/easy-audit.md.

## Today (dev cab265e)
The built-in shortcuts are fixed in the code (`trellis-comp/src/actions.rs`), nearly all with Super. Nothing can be changed, and
without a Super key Trellis can hardly be used. Only the nested test mode can use Alt instead (`--nested-mod`).
`input.xkb_layout` is accepted but does nothing.

## Wanted
1. **One table** of all shortcuts: name, group, keys. The compositor, the key sheet, the settings program, the AI and the docs
   read the same table. Nothing says "Super" in a text; it says the main key that is set.
2. **The main key is one setting** and moves every shortcut and mouse drag with it: Super (default), Alt, Caps Lock or Ctrl+Alt.
   - Alt takes keys from programs (Alt+F, Alt+Tab, Alt+drag): the setting says so and suggests Caps Lock.
   - Caps Lock as main key: Shift+Caps Lock still locks capitals.
   - Ctrl+Alt: shortcuts that already contain Ctrl need another default, and Ctrl+Alt+F1 to F12 stay with the consoles.
3. **Each shortcut on its own:** click it, press the new keys, done. A clash names the other shortcut and offers to swap. Empty is
   allowed. Reset one or all. Own shortcuts can start a program.
4. **Finding out:** the first start asks for one press of the Super key; if none comes, it offers the other choices. Keyboards
   can't be trusted to report whether they have one. Inside a virtual machine or remote window, where the host keeps Super, the same.
5. **Keyboard layouts.** See below.

## Keyboard layouts
Many people use several: languages, Dvorak or Colemak beside QWERTY, two people on one login. Two layouts must be effortless,
six must still work.
- **List:** a page in the settings program: add (searchable, with a picture and a box to try it), order, remove. The first is the
  default. Taken from the system (`localectl`) at the first start. Stored as XKB layout and variant (`us`, `us(dvorak)`);
  `input.xkb_layout` made to work and to accept several.
- **Switching:** one shortcut, or a click on a small badge in the bar ("DV", "US"). The badge shows only with two or more
  layouts; right click lists them and opens the page. The new layout's name appears for a moment. It counts at once, for all
  windows, X11 too, and stays after a reload and a new login. The same for all windows by default; "remember per window" is a choice.
- **More than two:** a tap of the shortcut goes back to the one used last, like Alt+Tab; holding the main key shows the list, each
  further tap moves on. Each layout can have a shortcut of its own. The badge has the short name, which can be changed; two
  variants of one language never get the same.
- **Any number:** one XKB keymap holds four layouts at most. Beyond that Trellis swaps the keymap itself, unnoticed.
- **Languages that need an input method** (Chinese, Japanese, Korean, and others): fcitx5 and ibus through the standard protocols
  (`input-method-v2`, `text-input-v3`), shown in the same list and the same badge. A step of its own, after the layouts.
- **Accents without another layout:** a Compose key can be chosen (off by default). Usual XKB options, such as Caps Lock as Ctrl,
  are in the same page; one that takes the main key is refused with the reason.
- **Lock screen:** shows the badge, click or shortcut switches there too, since a password typed in the wrong layout just fails.
  Also a warning when Caps Lock is on. The login screen belongs to another program (greetd, SDDM): the page says how it is set.
- **Shortcuts follow the letters** of the layout in use: Super+F is the key that types F. The other choice, "same keys in every
  layout", keeps the positions. Digits for tags always follow the position. Layouts without Latin letters use the first one that
  has them. Today everything follows US QWERTY positions (`evdev_to_key_symbol`), so in Dvorak the labels are wrong.
- **Separate accounts** each have their own list; nothing to do. **A second keyboard with its own layout:** second step;
  common with external keyboards that do Dvorak in their own firmware.
- Rust side: smithay takes an `XkbConfig` with several layouts and can switch the active one; one keymap, no reload of programs.

## Never lose the way in
- The power key, Ctrl+Alt+F1 to F12, unlocking and media keys cannot be changed. The key for Privacy Blackout can be moved, not
  removed.
- A new main key must be pressed once within 15 seconds, or the old one returns, as with a new screen resolution.
- A broken table means the defaults, with a message. The mouse reaches the settings without any shortcut.
- The AI may propose a change; the usual card, undo and reset apply. It never sends keys to itself or to a card.

## Checks
Every shortcut under each main key; clashes; held keys while the setting changes; lock screen; X11 programs; AZERTY, QWERTZ, Dvorak.
