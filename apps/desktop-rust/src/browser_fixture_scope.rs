//! Only named hidden Browser fixtures may declare a second owned loopback origin.

pub(crate) fn secondary_origin(smoke: bool, phase: &str, popup_fixture: bool) -> bool {
    smoke && (phase == "agent-history" || phase == "agent" && popup_fixture)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_history_and_explicit_popup_fixtures_admit_their_second_origin() {
        assert!(secondary_origin(true, "agent-history", false));
        assert!(secondary_origin(true, "agent-history", true));
        assert!(secondary_origin(true, "agent", true));
    }

    #[test]
    fn normal_apps_other_phases_and_unmarked_agent_runs_refuse_second_origins() {
        for phase in ["agent", "agent-history", "agent-network", ""] {
            assert!(!secondary_origin(false, phase, true));
            assert!(!secondary_origin(false, phase, false));
        }
        assert!(!secondary_origin(true, "agent", false));
        assert!(!secondary_origin(true, "agent-network", true));
        assert!(!secondary_origin(true, "", true));
    }
}
