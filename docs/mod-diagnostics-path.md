# Mod refusal diagnostics: current paths

- Desktop planning: `native_mods::planning::classify` reads native projects, obtains the SDK
  and calls `judge_all`. `fit::Verdict::{Exact, NoList, DoesNotFit}` becomes `Route::Unfit`
  through `fit::unfit_route` and `fit::line`. `instance_mods` renders `route_chip`, whose
  `build_mode::route_facts` popover contains the reason and suggested actions. SDK index
  refusal instead becomes `Routes::unavailable`, not a per-mod verdict.
- Desktop build: `native_mods` repeats the fit check, writes refusals and individual misfits
  to the build log and returns `Failed::Mods` with `LeftOut` reasons. Compile failures may
  isolate a fitting/experimental mod as `Why::DidNotBuild`; world safeguards still apply.
  `launcher_messages` and `native_build` transfer failure text into `native_error` and failed
  mod IDs; the build UI and log show it. The experimental developer `try_other_pins` path
  deliberately attempts compilation without a signed surface verdict.
- Runtime: `horizon-mod-host::native_libraries` rejects a build identity or rustc mismatch
  with an error before loading that library; this happens in the game host, not in the
  launcher's fit planner, so it is not automatically a per-mod route in the launcher.
- Android starts `horizon_game::main`, not the native host. Its mobile launcher and package
  list are separate from the desktop native build planner; a native entry cannot be assumed
  to have loaded merely because it is enabled in a profile.
