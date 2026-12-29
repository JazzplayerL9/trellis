# How the pieces run: one loop that never waits

Written 2026-12-29. Model: the real-time loop and model flow of NI VeriStand (behaviour only). Not built; first compare with today's code.

- **The loop** is the compositor's: read input, publish values, start what is due, draw. Nothing outside it may delay a frame (16.7 ms at 60 Hz).
- **Pieces** are layouts, bar items, widgets, routines, the AI. They exchange data with the loop only through **named values**, and only
  between two ticks, so that nobody sees half a change. Each value carries the time at which it was made.
- Each piece has a rate (clock 1 Hz, animation every frame, most only when a value they read has changed) and one of three flows:

| Flow | The loop | Delay | For |
|---|---|---|---|
| In the tick | waits for it | none | built-in layouts, dragging an edge; only code of the base, measured |
| Parallel | takes the result at the next tick | one tick | short scripts: layouts, bar items |
| Async | never expects it at a certain time; uses the last finished result | any | the AI, network, printers, anything slow by nature |

- **Late** has a meaning only for the first two. It is counted per piece and can be seen. Late again and again: the piece is moved to async;
  if that makes no sense for it, it is switched off and the user is told. A layout falls back to a built-in one.
- **Old results:** each async value has an age after which it is shown as old. A layout computed for windows that have changed since
  is thrown away, not applied; until the new one arrives a built-in layout places the new window.
- An idle desktop stays idle: no tick without a reason, or the battery pays for it.

This replaces "call the script in the loop with a time limit" (Hyprland's 50 ms) in `best-of.md`, row 2.
