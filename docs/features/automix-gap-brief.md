# Automix gap brief against the clean-room feature brief (Todo 69, #321)

Status of this report: baseline `origin/main` at `c0c5698f`. It compares the built Automix
planner, controller, queue and Tauri surfaces with the functional list in the 2026-12-04
clean-room feature-brief triage: **a plan object, entry and exit windows, hand-over strategies
and recipes, readiness gates, and queue behaviour**. See [the automix feature notes](automix.md),
[DESIGN_PATTERNS.md](../DESIGN_PATTERNS.md) and [ADR 0001](../adr/0001-clean-room-doctrine.md).

Clean-room basis: functional ideas only. No external source code, product names, presets,
thresholds, layouts or artwork are used here (ADR 0001). The original clean-room brief is not
stored in this repo; the triage row and #321 supply the functional labels. If the brief names
additional hand-over strategies or recipes beyond the six built-in styles, confirm those
functional names before adding them.

Selection rules and thresholds remain ours and are tuned by listening (#132). This report
changes no code and invents no default tuning values. Any new margin, window width, score or
timeout below is intentionally left as a configurable experiment for the by-ear check.

> Update 2026-12-25: Briefs 1-4 (#387-#390) are implemented; [automix.md](automix.md) describes the
> current behaviour. The scorecard and briefs below record the baseline and are not updated.

## 1. Requirement scorecard

| Requirement | Status | Evidence and remaining gap |
|---|---|---|
| Plan value object: immutable, typed, deterministic transition plan | **Present** | `TransitionPlan` carries style, decks, start/end beat, incoming cue, ordered `Step`s, stem plan, tempo plan, cleanup and cancel restores (`crates/om-automix/src/plan.rs:92-119`); `Step` is a beat-addressed value (`plan.rs:20-75`); typed `PlanError` (`plan.rs:152-170`); `DefaultPlanner::plan` is pure and deterministic (`crates/om-automix/src/planner.rs:53-173`). |
| Plan is inspectable and explains choices | **Partial** | `AutomixSnapshot` exposes only enabled/state/style/plan_style/progress/next track/remaining/error (`crates/om-core/src/snapshot.rs:432-452`); no resolved windows, cue, chosen recipe, or reason is exposed. The bar view-model takes `style` from preferences, not `plan_style` (`crates/om-ui/src/automix_bar.rs:98-106`). |
| Plan handles changing conditions | **Partial** | `automix.start` replans in Armed (`crates/om-automix/src/controller/state.rs:493-515`); planner falls back to Crossfade/Cut (`planner.rs:104-111`, `state.rs:333-347`); user input steps aside or cancels (`crates/om-automix/src/controller/mod.rs:266-278`, `state.rs:457-523`). No alternate plan or automatic replan when readiness/windows change before the start. |
| Outgoing entry window (where mixing may begin) | **Partial** | A single start is chosen from `mix_out`, last outro or qualifying breakdown, else a late fallback, rounded to a bar and clamped to lead/earliest (`crates/om-automix/src/planner.rs:124,216-247`). There is no explicit window range, phrase/energy choice, or fallback reason; the choice is not shown in the UI. |
| Outgoing exit/room window (safe finish before track end) | **Partial** | Length is fitted against remaining beats and the incoming track's room; `OutgoingTooShort`, `IncomingTooShort`, `NoRoom` and `fit_length` exist (`planner.rs:113-150,205-213`). These are validation checks around one chosen start/length, not an explicit exit window with configurable margins or an alternate exit point. |
| Incoming entry window (cue/mix-in) and exit room | **Partial** | Plan cues at `inc.mix_in` or the first bar (`planner.rs:141-143`); host aligns sections/mix points to bars/phrases with `om_analysis::arrange` (`crates/openmixer/src/automix_host.rs:77-80,98-103`; `crates/om-analysis/src/arrangement.rs:32-69,180-208`); controller keeps a user-set cue and seeks to the cue (`state.rs:320-325,388-407`) with a cue grace check (`state.rs:470-472`). The phrase estimate returned by `arrange` is discarded by the host, `DeckInfo` has no phrase/window field (`crates/om-automix/src/types.rs:129-168`), and an incoming track without a grid fails planning immediately instead of waiting for pending analysis (`state.rs:312-318,333-386`; `planner.rs:61-70`). |
| Hand-over strategies: built-in styles and automatic choice | **Partial** | Six fixed styles exist: Auto, Crossfade, BassSwap, EchoOut, Cut, StemBridge (`crates/om-core/src/snapshot.rs:365-428`); moves are built per style in `build_moves` (`crates/om-automix/src/moves.rs:48-210`); `Auto` chooses from tempo gap, key compatibility, stems and echo availability (`planner.rs:81-111,176-195`). The triage expects more strategy coverage; only these six are built, and selection constants are compiled in. |
| Hand-over recipes (reusable named compositions of moves) | **Missing** | There is no recipe type, registry, serialization or config: moves are a fixed `match style` (`moves.rs:104-200`) and preferences expose only style, length, queue source, smart pick, tempo gap and autostart (`crates/om-ui/src/preferences.rs:127-148`). No `recipe` concept exists in the Automix crates or docs. |
| Readiness gates: analysis and beat-grid prerequisites | **Partial** | Queue skips unanalysed tracks with a reason and requests analysis (`crates/om-automix/src/queue.rs:34-47,138-148`; `crates/openmixer/src/automix_queue.rs:166-207`); planner rejects `NoGrid`/`InvalidBpm` (`planner.rs:61-70`); outgoing missing analysis is re-read after a TTL (`state.rs:204-235,374`). Incoming missing analysis/grid is an immediate `NoGrid` planning failure that suppresses the outgoing track's turn (`state.rs:312-318,333-386`), or a load failure when the host has no deck info (`state.rs:273-283`; default max 3 `crates/om-automix/src/controller/host.rs:100-119`), rather than a wait for pending analysis. |
| Readiness gates: pair/style gates (tempo, key, stems, FX, routing, free deck) | **Partial** | Tempo gate is applied to explicit beat-matched styles (`state.rs:420-427`; `queue.rs:179-187`); planner rejects tempo/room/cue failures (`planner.rs:98-150`) and falls back for missing stems or a busy echo unit (`planner.rs:104-111`; `moves.rs:216-235`); controller needs a free partner deck and routable crossfader sides (`mod.rs:361-371,411-460`). Gates are scattered and evaluated after a pick is consumed and loaded, not as a pre-pick readiness check; `Auto` and `Cut` have no queue tempo gate by design. |
| Readiness gates: operational/runtime gates and user-wins cancel | **Present** | Load timeout/failures (`host.rs:62-119`; `state.rs:255-283`), cue grace (`state.rs:470-472`), underrun cancel/off (`crates/om-automix/src/controller/steps.rs:31-35`), moved controls/decks/seek/sink-closed/user cancel (`crates/om-automix/src/controller/cancel.rs:32-110,199-215`). This is the strongest part of the current gate set. |
| Readiness is structured and visible | **Missing** | Gates report through a single `last_error` string (`crates/om-core/src/snapshot.rs:450-451`); queue `last_skips` exists only on the trait/implementation and tests (`queue.rs:121-124`; `automix_queue.rs:395-397`), and queue `last_error` is not sent to the bar; no readiness state, skip reason or pending-analysis reason is shown in `AutomixBar`/`AutomixPage` (`crates/om-ui-tauri/web/src/lib/header/AutomixBar.svelte:17-58`; `crates/om-ui-tauri/web/src/lib/settings/AutomixPage.svelte:51-105`). |
| Queue sources and ordering | **Present** | Whole library (empty search), playlist in order wrapping, and live browser search source (`crates/openmixer/src/automix_queue.rs:22-42,209-244,305-363`; `crates/om-ui/src/settings/automix.rs:33-42,83-93,120-131`). Smart preference applies to shuffled sources only (`queue.rs:157-169`). |
| Queue selection rules and analysis requests | **Present** | Recent/current exclusion, unanalysed skip + prep-queue submission (capped retries/submissions), smart key/tempo preference with half/double matching, recent-window relaxation and playlist cursor (`queue.rs:1-15,57-84,128-207`; `automix_queue.rs:46-53,246-261,305-363`). The numeric defaults are selection tuning owned by us, not brief requirements, and await listening (#132). |
| Queue skip/retry/failure behaviour | **Present** | Controller skips rejected/refused picks, re-picks up to limits, leaves a user cue alone, and suppresses a track after its turn (`crates/om-automix/src/controller/mod.rs:379-383`; `state.rs:140-194,348-386`). |
| Queue UX: preview, skip reasons, manual control, cursor persistence | **Partial / Missing** | The UI offers only source and smart pick (`AutomixPage.svelte:69-84`) and a single `Next: <title>` line (`AutomixBar.svelte:40-42`; `AutomixSnapshot` has no queue list in `snapshot.rs:442-447`). No upcoming list, skip-reason display, manual next/reorder/remove, or queue history; `last_skips` is unused by the host/UI; playlist cursor is in memory and resets when the source changes or the app restarts (`automix_queue.rs:65-67,129-134`). |

## 2. Gaps separated from verification debt and existing limits

### Functional gaps (what this report proposes to split)

1. **Explicit entry and exit windows.** Replace the single start/cue selection and length validation
   with window values on both tracks (earliest/preferred/latest in beats, aligned to bars/phrases,
   carrying section/energy context). Surface the phrase estimate already computed by
   `om_analysis::arrange` instead of dropping it in the host. Record the chosen window and reason
   in the plan.
2. **A recipe/strategy model.** Separate strategy selection from move construction. Keep the six
   built-in styles as recipes with declared capabilities/fallbacks, make recipes inspectable and
   composable, and move compiled selection/tuning constants into explicit, testable configuration
   without picking new values before #132.
3. **Structured readiness gates and pre-pick checks.** Model readiness as a typed report rather than
   scattered `Result`s and `last_error` strings. Check incoming/outgoing prerequisites that the
   library already knows before consuming/loading a pick; wait for pending incoming analysis
   instead of failing planning or counting it as a load failure; expose gate/skip reasons to the
   snapshot and UI.
4. **Queue visibility and control.** Make queue behaviour visible and trustworthy: upcoming
   candidates, skip reasons, pending/given-up analysis, source/order state, and a minimal manual
   next-pick control. Persist the playlist cursor so restarting does not silently reset the queue.

These four clusters map one-to-one to the briefs in section 3. The plan value object itself is
already present; exposing its windows/recipe/reasons is folded into the relevant briefs, not a
separate rewrite.

### Verification and listening debt (#132)

- Automix has headless planner/controller/queue tests and engine-level tests, but has never been
  heard on a real deck; the mock device is silent and the Tauri bar/settings are checked only from
  staged captures, not a live display ([automix.md](automix.md), line 16; [ROADMAP.md](../../ROADMAP.md), lines 61-70).
- #132 explicitly covers phase, EQ/bass swap, echo-out, cancel with real MIDI fader jitter, the
  stem-transition styles, and whether Automix stays enabled across restarts. The current
  thresholds — 6% tempo gap, 8/16/32-beat lengths, 96-beat arm point, 8% smart window, 20 plays /
  4 hours recent window, 3 plan retries, 8 pick tries, echo mix 0.5, filter target 0.6, two-beat
  bass swap — are not validated by ear (`host.rs:100-119`; `queue.rs:57-84`; `planner.rs:186-190`;
  `moves.rs:151,168,282`).
- These debts are not functional gaps. Do not tune defaults or claim by-ear acceptance until #132;
  use configurable experiments and remember by-ear sign-off when a brief changes sound or selection.

### Existing limits (by design, not gaps unless the brief explicitly changes them)

- `om-automix` is pure control-side data with no engine/audio dependency; moves are beat-driven
  values sent as `Command::Param` through a sink on the control tick, and the user always wins
  (`crates/om-automix/src/lib.rs:1-18`; [DESIGN_PATTERNS.md](../DESIGN_PATTERNS.md), lines 389-393).
- Planning requires a beat grid and valid BPM; stem styles require stems on both decks; EchoOut
  needs a free echo FX unit; a transition needs a free partner deck and routable crossfader sides;
  two playing decks mean the user is mixing and Automix stays out (`planner.rs:61-111`;
  `mod.rs:361-371,411-460`).
- The app host's loads are synchronous on the control thread (`automix_host.rs:8-9,224-227`), and
  the controller ticks at 30 Hz (`crates/openmixer/src/automix_service.rs:114-115,145-174`).
  Readiness/preview briefs must respect that contract and must not add audio-thread work.
- Settings expose the user-facing toolbox (enable, style, length, queue source, smart pick, tempo
  gap, autostart); internal controller knobs stay internal unless a brief justifies a control.
- The Tauri window is the only front end (ADR 0009); UI changes use theme tokens and Rust-owned
  controls, and need a checked screenshot per project rules ([tauri-trial.md](tauri-trial.md)).

## 3. Proposed task briefs

Ordered by expected user value and dependency, without claiming more than the current evidence.
All are headless-testable at logic level; any musical-quality or tuning acceptance waits on #132.

### Brief 1 — Automix readiness gates and pre-pick validation (P1)

- **Goal:** one typed readiness model for outgoing, incoming and pair conditions; refuse or defer
  unready pairs before a pick is consumed/loaded; wait for pending incoming analysis instead of
  treating it as a load failure; carry structured reasons to the UI.
- **Scope:** expose a readiness report (analysis/grid/BPM, remaining room/lead, tempo, key, stems,
  FX echo availability, routing/free deck, pending analysis, load/cue/underrun state); add a
  candidate pre-check in the queue/host path using metadata already in the library; make a
  user-cued incoming track with pending analysis wait/retry instead of suppressing the turn or
  counting toward `max_load_failures`; publish skip/readiness reasons (including `last_skips` and
  queue errors) in the Automix snapshot and bar/settings copy. Keep existing user-wins cancel
  behaviour.
- **Non-goals:** new analysis algorithms (bar/phrase alignment already exists on the host read
  path); Todo 63 classifier work; new score weights or tempo/timeout tuning values (experiments
  for #132); changes to the audio thread, cancel semantics, or external presets.
- **Files/modules:** `crates/om-automix/src/controller/{mod,host,state,cancel,steps}.rs`,
  `crates/om-automix/src/queue.rs`, `crates/om-automix/src/plan.rs`;
  `crates/openmixer/src/{automix_host,automix_queue,automix_service,automix_settings}.rs`;
  `crates/om-core/src/snapshot.rs`; `crates/om-ui/src/automix_bar.rs` and
  `crates/om-ui/src/settings/automix.rs`; Tauri `header.rs`, `settings.rs`, `ipc.ts`,
  `AutomixBar.svelte`, `AutomixPage.svelte`.
- **Tests:** controller unit tests with fake host/sink for pre-pick refusal, pending incoming
  analysis waiting, user-cued unanalysed track not suppressing its turn or turning Automix off,
  structured gate/skip reasons in the snapshot; `openmixer` host/queue tests; `automix_bar`
  view-model tests; a checked screenshot when the bar/settings copy is added.
- **Dependencies:** none; coordinate snapshot fields with Brief 3. By-ear acceptance of any
  timeout/tempo threshold change waits on #132.

### Brief 2 — Explicit entry and exit windows in the planner (P1)

- **Goal:** make entry and exit windows first-class values on both tracks, derived from sections,
  mix points, phrase estimate and track length; pick the start/cue/length inside them and record
  which window and reason the plan used.
- **Scope:** add window types to the plan/input model (earliest/preferred/latest beats, aligned to
  bars/phrases); pass `Arrangement.phrase` and aligned mix/section points into `DeckInfo` instead
  of dropping the phrase estimate; use windows for outgoing entry/exit room and incoming
  cue/exit room, while preserving a user-set incoming cue as the preferred point; emit typed
  reasons when a window cannot fit a transition; expose the chosen window/start/cue in the plan
  snapshot for Brief 3. Keep the plan value deterministic and pure.
- **Non-goals:** new beat tracking, embeddings, section classifier or vocal analysis (Todo 63/P2
  analysis); copying external product windows, presets or thresholds; inventing default window
  margins or phrase lengths (configurable experiments for #132); changing analysis cache format
  (alignment stays on the read path).
- **Files/modules:** `crates/om-automix/src/{plan,types,planner,moves,planner/tests}.rs`;
  `crates/openmixer/src/automix_host.rs`; `crates/om-analysis/src/arrangement.rs` only if the
  arrangement API must expose existing phrase data clearly; controller plumbing in
  `crates/om-automix/src/controller/state.rs`; snapshot/UI exposure only as agreed with Briefs 1/3.
- **Tests:** planner tests for window bounds, bar/phrase alignment, fallback order, outgoing and
  incoming room failures, user-cue override, and property checks that start/end and every step
  stay inside the window; host tests mapping `arrange` phrase/sections/mix points into `DeckInfo`;
  all existing planner/controller tests retained.
- **Dependencies:** none in code; real-music/quality evaluation and any window tuning wait on
  #132. Should land before Brief 4 so recipes consume windows.

### Brief 3 — Queue visibility and control (P2)

- **Goal:** make the queue legible and minimally controllable: show upcoming candidates, skip
  reasons, pending/given-up analysis, source/order, and let the user choose or skip the next pick;
  keep the playlist cursor across source changes/restart.
- **Scope:** add a bounded queue snapshot (source, order, cursor, next candidates, last skips,
  pending/given-up analysis) alongside the Automix snapshot; refresh it on source/settings changes
  and picks; display it in the bar/settings with theme tokens and Rust-owned controls; add a
  minimal manual next-pick selection or skip using existing control routing; persist the playlist
  cursor. Keep selection rules and smart scoring unchanged.
- **Non-goals:** new smart/selection heuristics or tuning values; full drag-and-drop queue editing
  or a new queue engine; auto-DJ cue rules; track-loader guards; external layouts, names or
  presets; any by-ear claim without #132.
- **Files/modules:** `crates/om-core/src/snapshot.rs`, `crates/om-automix/src/queue.rs` (preview
  read model only), `crates/openmixer/src/{automix_queue,automix_host,automix_service,automix_settings}.rs`,
  `crates/om-ui/src/{automix_bar,settings/automix}.rs`, `crates/om-ui-tauri/src/{header,settings}.rs`,
  `crates/om-ui-tauri/web/src/lib/{ipc.ts,header/AutomixBar.svelte,settings/AutomixPage.svelte}`
  and `crates/om-ui/src/preferences.rs` if cursor persistence is stored there.
- **Tests:** queue preview/skip-reason tests, cursor persistence tests, service/host snapshot
  tests, view-model and Tauri DTO tests; a checked screenshot for the new queue surface.
- **Dependencies:** Brief 1 for structured skip/gate reasons (the display source); Brief 2 only
  if the preview shows window/plan details. No tuning acceptance before #132.

### Brief 4 — Recipe model for hand-over strategies (P2)

- **Goal:** replace the fixed style `match` with named, composable hand-over recipes that declare
  their required capabilities, ordered moves and fallbacks; keep strategy selection separate from
  move construction and record the recipe/fallback reason in the plan.
- **Scope:** introduce recipe/move-spec types and a built-in registry; migrate the six existing
  styles as built-in recipes preserving their current behavior and numeric style codes; move
  `Auto` selection and compiled tuning constants into explicit configurable policy/experiment
  values (without changing their current defaults); expose recipe identity/plan style in the
  snapshot. Add any additional named strategy/recipe from the clean-room brief only after its
  functional name is confirmed, implemented from first principles.
- **Non-goals:** inventing named strategies, presets, layouts or thresholds; copying external
  recipes or names; changing audio-thread work, FX/stem engines or UI layouts; tuning defaults
  before #132.
- **Files/modules:** `crates/om-automix/src/{plan,planner,moves,stem_fade,types}.rs`,
  `crates/om-core/src/snapshot.rs`, `crates/om-ui/src/settings/automix.rs` and
  `crates/om-ui/src/preferences.rs` only if the style registry moves; `crates/openmixer` config
  mapping (`automix_settings.rs`); existing planner/controller/app tests.
- **Tests:** equivalence tests that every built-in recipe produces the same plan as the current
  styles over representative inputs; requirement/fallback tests per recipe; determinism and
  snapshot mapping tests; config plumbing tests.
- **Dependencies:** Brief 2 windows (recipes operate over window inputs); #132 for any selection
  or move tuning acceptance.

## 4. Filing notes

- Suggested issue titles: **“Automix: readiness gates and pre-pick validation”**, **“Automix:
  explicit entry and exit windows in the planner”**, **“Automix: queue visibility and control”**,
  **“Automix: recipe model for hand-over strategies”**.
- Keep #132 open as the listening/real-deck check and link it from each brief; do not close
  verification debt through code-only PRs.
- Clean-room reminder for every issue: functional ideas only; implement from first principles
  under ADR 0001; no external product code, names, presets, thresholds, layouts or artwork.
