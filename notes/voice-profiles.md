# voice-profiles: handoff

## NOW: finished, ready to merge
- Merge branch **voice-profiles-clean** (tip 016256b, contains dev a210121). The older `voice-profiles`
  (online as wip/voice-profiles) is WIP history only.
- Commits: aa5ce63 proto, 115920d voices + settings window, **47216cf tone (needs the independent
  security review, with its merge resolution in fb30323: claude.rs, gemini.rs)**, merges fb30323 and
  9d5998f, 016256b names SampleEnded in the chat panel's resident.rs.
- verify.sh passed in full on 016256b (turn11.log, verify.log).
- Open: security review, merge, listening (nobody has listened), choice of lab computer A/B/C
  (samples/, variants.txt), trellis-desktop-git PKGBUILD lacks trellis-settings and voice-setup.
- Everything below is history; "BLOCKED", "None" and "Next step" there no longer hold.

## Earlier: (second agent, worktree agent-a5e9ecac88a92b11a, branch voice-profiles)
WIP commits on the branch hold everything: trellis-speak (profile, built_in, cast, voices, store,
command, files, effect, pitch, relay in share.rs), trellis-proto (settings_field, sample requests in
speech), crate trellis-settings (page, controls, look, voice/), docs, systemd/trellis-settings.desktop.
Next: compile (c.sh LOG CMD = through the queue), fix, prove breaks, look at shots, then the "way of
talking" (style) in a commit of its own (trellis-ai prompt), then verify.sh.
Style notes and limits: lab/src/profiles.rs. The lab files are otherwise superseded by the branch.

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
- Easy by default: one click on a voice = chosen, saved and heard. No Save button for it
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

## Files
- samples/*.mp3: 9 profiles + 3 lab-computer variants (A is what profiles.rs has now; B and C are
  in variants.txt).
- lab/src/{pitch,effect,profiles}.rs: to be moved into crates/trellis-speak/src. main.rs: render tool.
- voice-lab: built render tool (without target/). run.sh = build+render+measure, render.sh = without
  building, encode.sh = MP3s, check.py / quality.py = measurements, tests.sh = tests + breaks.
- for-repo/scripts/trellis-voice-setup: listening and speaking download in one script.

## Proved
- All samples 5.3 to 7.9 s, -20.4 to -20.8 LUFS, true peak below -2 dBFS, no clipped runs.
- Every word recognised by whisper base.en (CrispNarrator: numbers come back as digits).
- Pitch spread of the lab computer 0.09 to 0.36 semitones; the others 1.9 to 3.7.
- Effect: 0.2 to 0.5 s for 7 to 8 s of speech on the busy laptop; no clicks; not rougher than without.
- 4 effect tests passed; breaks caught: no flattening, level forgotten, no loudness match, octaves.
- Download script with a stand-in curl: bad checksum, good, second run, --have, usage.

## Not proved
- Nobody has listened. Numbers cannot say whether a voice is pleasant.
- Breaks "off still runs" and "no limiter" were NOT caught. Louder test cases were written for both
  but not compiled or run: `trellis-heavy tests.sh`.
- The code passed default clippy plus unwrap/expect/panic/indexing, not the workspace's lints.
- Real downloads were not made. Nothing of settings store, CLI, page, docs, verify.sh exists yet.

## Next step
1. Listener picks the lab variant and corrects voices -> profiles.rs.
2. An agent whose worktree really is TrellisDesktop (dev, branch voice-profiles) moves the three
   files, reruns the tests and breaks, then: store (voices.toml, say.conf = "My voice", undo),
   request carrying a whole profile (Test box), CLI, trellis-settings, docs, verify.sh.
style-ai.patch: AI half of the tone part (style.rs, trellis-ai, workbench names); apply after the base is green. voices.rs/built_in.rs/page half still to write.
style_apply.py: other half of the tone part (run after style-ai.patch). turn.sh = clippy+tests in one turn; breaks.py = deliberate breaks.
History rewritten (tip a0e5eec): sample word in trellis-speak's tests is "Fern", no name in added lines or messages. The old word is still in dev: trellis-ai/src/memory/secrets.rs:429, trellis-shell/src/chat/sentences.rs:342 (not touched, not this branch's), and in dev's own history.
Status: first test run 72 of 73 passed; the one failure was the test's quiet signal, fixed, not rerun yet.
turn1: clippy clean but for small warnings (fixed), proto 178, speak 73+1, settings 10+7 passed; one window test aimed past the slider (fixed). Page fixed for narrow windows. turn2 (queued) = next.sh: turn.sh + e2e.py (real model, stub players) + breaks.py. DON'T edit or commit the worktree while breaks.py runs.
turn2 (19:00): speak/proto green; e2e with the real model green (renders/*.wav; say.conf voice identical to the installed version); all 22 breaks caught, except that "saved while moving" must be repeated (its tests were already red).
Open: window test "a_value_is_dragged": the slider ends on 1 at 60 % and on 2 at 80 %; traced in turn3 (TRACE lines; remove the trace afterwards). Tone part is applied and committed on its own (style-ai.patch and style_apply.py are now used up). turn3 = settings, clippy, speak, ai, workbench.
Then: check that a workspace build does not link ONNX Runtime into trellis-ai/trellis-settings (feature unification), merge dev, squash into clean commits (tone separate), verify.sh.
turn4 (19:50): all window tests, ai lib + providers_e2e, workbench, clippy green. TMPDIR below ~/.cache breaks the workshop-folder tests (hidden folder): use /tmp for those. "an_interrupted_swap..." (trellis-ai conversations, not this branch) failed once in 7 runs.
Slider: on the layout of 31eade0 the Speed slider never gets the drag (deterministic), on today's it does. tests/sliders.rs drags all sliders in 24 window sizes and says who took the pointer; turn5 runs it on both.
Branch wip/voice-profiles is online: no more rewriting; dev merged (tip after eaaf88e). Slider mystery solved: the test's finder took text runs. turn6 = tests, breaks2.py (tone), sizes, then verify.sh (verify.log).
turn7: verify.sh again after lint/wording fixes and second dev merge.
Clean branch voice-profiles-clean (3 commits + merge of dev with web lookups) replaces the WIP branch; turn8 checks its middle commit, the tone breaks and verify.sh. Then: delete target/, report.
turn9: after merging dev a210121 (quiet-talk): two chat panel tests repeated (they failed once in turn8; trellis-shell is the same as in dev), then verify.sh.
turn9: blocked: trellis-shell/src/chat/resident.rs needs 'Some(SpeechEvent::SampleEnded { .. }) => {}' (dev's quiet-talk matches all events). The chat panel is off limits for this task: asked the coordinator. verify.sh was green at 5a3b0b3 only.
Coordinator allowed the one line in resident.rs; committed. turn10 = verify.sh (and, if red, the two panel tests here and on dev a210121).
