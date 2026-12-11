//! Prebuilt build eligibility, independent of UI preferences.
use super::Refusal;

#[derive(Clone, Debug, PartialEq)]
pub enum Route {
    /// Made for the build the instance plays.
    Prebuilt,
    /// Made for another build, and fits this one: the line saying so
    /// ("Made for nightly-2026-11-10. Fits this game (nightly-2026-11-13).").
    Fits {
        line: String,
    },
    /// The build can't use it (it doesn't fit, or works on its own build only): what the player
    /// reads, the headline, why, and what to do.
    Unfit {
        headline: String,
        line: String,
        actions: String,
        pending_actions: String,
    },
    Invalid {
        reason: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Routes {
    pub mods: Vec<(String, Route)>,
    pub unavailable: Option<Refusal>,
}

/// Text in the route card, selected without depending on UI state.
pub enum Reason<'a> {
    Route(&'a Route, bool),
    Sdk(&'a Refusal),
    DidNotBuild { name: &'a str, pending: bool },
}

pub fn reason_text(reason: Reason<'_>) -> String {
    match reason {
        Reason::Route(Route::Prebuilt, _) => crate::i18n::tr(
            "This mod uses the game as it ships, so Horizon can start without building when every enabled mod is like this.",
        )
        .to_owned(),
        Reason::Route(Route::Fits { line }, _) => line.clone(),
        Reason::Route(Route::Unfit { line, actions, pending_actions, .. }, pending) => {
            let actions = if pending { pending_actions } else { actions };
            format!("{line}\n{actions}")
        }
        Reason::Route(Route::Invalid { reason }, _) => reason.clone(),
        Reason::Sdk(refusal) => refusal.plain(),
        Reason::DidNotBuild { name, pending } => {
            if pending {
                super::fit::did_not_build_pending(name)
            } else {
                super::fit::did_not_build_last(name)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_reason_selects_verdict_sdk_and_build_failure() {
        let route = Route::Unfit {
            headline: "Not compatible".into(),
            line: "Made for a different build".into(),
            actions: "Ask for an update".into(),
            pending_actions: "Back up the world first".into(),
        };
        assert_eq!(
            reason_text(Reason::Route(&route, false)),
            "Made for a different build\nAsk for an update"
        );
        assert_eq!(
            reason_text(Reason::Route(&route, true)),
            "Made for a different build\nBack up the world first"
        );
        let invalid = Route::Invalid { reason: "Cannot check".into() };
        assert_eq!(reason_text(Reason::Route(&invalid, false)), "Cannot check");
        let sdk = Refusal::Sdk(super::super::sdk_cache::Refusal::NoSdk { build: "example".into() });
        assert_eq!(reason_text(Reason::Sdk(&sdk)), sdk.plain());
        assert_eq!(
            reason_text(Reason::DidNotBuild { name: "example", pending: false }),
            super::super::fit::did_not_build_last("example")
        );
    }

    #[test]
    fn every_unfit_verdict_reaches_the_route_reason() {
        use super::super::fit::{self, Age, Verdict};
        let verdicts = [
            Verdict::Exact { made_for: "old".into(), why: "internals", age: Age::Unknown },
            Verdict::NoList { made_for: "old".into(), why: None, age: Age::Unknown },
            Verdict::DoesNotFit { made_for: "old".into(), misfits: Vec::new(), age: Age::Unknown },
        ];
        for verdict in verdicts {
            let line = fit::line("example", &verdict, "new");
            let route = fit::unfit_route("example", &verdict, "new");
            assert!(reason_text(Reason::Route(&route, false)).starts_with(&line));
        }
    }
}
