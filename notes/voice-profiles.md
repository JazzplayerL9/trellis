# voice-profiles: handoff

## Design
- Profiles, format and effect belong to `trellis-speak` (Rule #11). File: one TOML of trellis-speak
  (`~/.config/trellis/voices.toml`): `active`, own profiles, style switch. Built-ins are in the
  program and never written; changing one makes a copy. No `active` + existing say.conf = "My voice".
- Profile: name, one-line description, voice, up to 3 blends, speed, pause_scale, loudness,
  dialect, effect {flatness, metal, chorus: 0..1}, style note. Every field: description + range.
- Effect (own code, no crates): pitch tracking by normalised autocorrelation + best path, then
  pitch-synchronous overlap-add towards one level (formants stay, so it is no pitch shift), then
  optional short combs (metal) and a two-tap chorus. Off (all 0) = samples untouched.
- `trellis-settings`: egui program, page "Voice"; CLI of the same: list use show set reset sample.

- Test box: an entry with a sentence and a Test button; Enter = Test, again or Esc = stop. Filled
  with the profile's own `sample` sentence; follows the profile until the user types their own.
  Speaks with the values on the page, unsaved ones too: the page hands the whole profile to the
  voice with the request, nothing is stored for it. CLI: `sample NAME ["text"]`.
- "People are lazy" rule: one click on a voice = chosen, saved and heard. No Save button for it
  (undo instead). Plain names: Speed, Pauses, Volume, Accent, "Mix in", "Robot effect",
  "Way of talking". Missing voice files: one button that downloads and checks them (cadenzia's
  `download` feature; only after the click, size shown), instead of an error.
- Steps to count for the hand-back: change the voice; make it slower/faster; try own sentence.

- `trellis-settings` pages are data, so later ones can be generated from the existing configuration
  schema: a page = list of fields {key, plain name, description, kind/range, default}, reset per
  value. "Voice" is built on the same field type. Other pages are NOT built now.
- Voice files: extend scripts/trellis-voice-setup into the one shared, checksummed download script
  (listening + speaking, chosen by argument); the page's button runs it. No second downloader.

## State
- BLOCKED for repository work: this agent's worktree was made from the *cadenzia* repository, not
  TrellisDesktop, and git outside its own worktree is refused. No clone or other way around it.
- Milestone 1 (samples) is built in `lab/`, a stand-alone crate whose `effect.rs`, `pitch.rs` and
  `profiles.rs` are meant to be moved into crates/trellis-speak/src.

## Commits
None. Nothing can be committed: the lab is outside my (cadenzia) worktree. Work in progress is the
files in this folder, which survive the session.

## Proved / not proved
- see the end of this file once the first measurements are in.

## Next step
1. `run.sh cand.txt wav asr` -> pick voices; tune profiles.rs; render samples/ with lab variants.
2. Coordinator starts an agent in a real TrellisDesktop worktree (dev, branch voice-profiles).
3. Move pitch.rs, effect.rs, profiles.rs into crates/trellis-speak/src; then settings, CLI, page.
