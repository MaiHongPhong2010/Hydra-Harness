//! Browser key selection and the observation retained across native callback dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    New,
    Close,
    Address,
    Cycle { backwards: bool },
    SelectIndex(usize),
    Bookmark,
    Find,
    DeveloperTools,
    ZoomIn,
    ZoomOut,
    ZoomReset,
}

pub(crate) fn action(
    key: u32,
    control: bool,
    shift: bool,
    alt: bool,
    meta: bool,
) -> Option<Action> {
    if key == 0x7b && !control && !shift && !alt && !meta {
        return Some(Action::DeveloperTools);
    }
    if !control || alt || meta {
        return None;
    }
    Some(match key {
        0x09 => Action::Cycle { backwards: shift },
        0x54 if !shift => Action::New,
        0x57 if !shift => Action::Close,
        0x4c if !shift => Action::Address,
        0x44 if !shift => Action::Bookmark,
        0x46 if !shift => Action::Find,
        0xbb | 0x6b => Action::ZoomIn,
        0xbd | 0x6d if !shift => Action::ZoomOut,
        0x30 | 0x60 if !shift => Action::ZoomReset,
        0x31..=0x39 if !shift => Action::SelectIndex((key - 0x31) as usize),
        0x61..=0x69 if !shift => Action::SelectIndex((key - 0x61) as usize),
        _ => return None,
    })
}

impl Action {
    pub(crate) fn allowed(self, manual: bool, personal: bool) -> bool {
        manual && (self != Self::DeveloperTools || personal)
    }

    pub(crate) fn repeatable(self) -> bool {
        matches!(self, Self::ZoomIn | Self::ZoomOut | Self::ZoomReset)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub tab: u32,
    pub document: u32,
    pub session: Option<String>,
}

impl Target {
    pub(crate) fn current(&self, other: &Self, visible: bool, manual: bool) -> bool {
        visible && manual && self == other
    }
}

pub(crate) fn cycle(ids: &[u32], current: u32, backwards: bool) -> Option<u32> {
    let index = ids.iter().position(|id| *id == current)?;
    let next = if backwards {
        (index + ids.len() - 1) % ids.len()
    } else {
        (index + 1) % ids.len()
    };
    Some(ids[next])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn browser_keys_match_the_electron_personal_tab_actions() {
        for (key, shift, expected) in [
            (0x54, false, Action::New),
            (0x57, false, Action::Close),
            (0x4c, false, Action::Address),
            (0x44, false, Action::Bookmark),
            (0x09, false, Action::Cycle { backwards: false }),
            (0x09, true, Action::Cycle { backwards: true }),
            (0x31, false, Action::SelectIndex(0)),
            (0x39, false, Action::SelectIndex(8)),
            (0x61, false, Action::SelectIndex(0)),
            (0x69, false, Action::SelectIndex(8)),
            (0x46, false, Action::Find),
            (0xbb, true, Action::ZoomIn),
            (0x6b, false, Action::ZoomIn),
            (0xbd, false, Action::ZoomOut),
            (0x6d, false, Action::ZoomOut),
            (0x30, false, Action::ZoomReset),
            (0x60, false, Action::ZoomReset),
        ] {
            assert_eq!(action(key, true, shift, false, false), Some(expected));
            assert_eq!(action(key, false, shift, false, false), None);
            assert_eq!(action(key, true, shift, true, false), None);
            assert_eq!(action(key, true, shift, false, true), None);
            assert_eq!(
                expected.repeatable(),
                matches!(
                    expected,
                    Action::ZoomIn | Action::ZoomOut | Action::ZoomReset
                )
            );
        }
        for key in [0x54, 0x57, 0x4c, 0x44, 0x46, 0xbd, 0x30, 0x31, 0x69] {
            assert_eq!(action(key, true, true, false, false), None);
        }
        assert_eq!(action(0x41, true, false, false, false), None);
    }

    #[test]
    fn bare_f12_opens_personal_developer_tools_without_repeating() {
        assert_eq!(action(0x7b, false, false, false, false), Some(Action::DeveloperTools));
        assert!(!Action::DeveloperTools.repeatable());
        for modifiers in [(true, false, false, false), (false, true, false, false),
            (false, false, true, false), (false, false, false, true)] {
            assert_eq!(action(0x7b, modifiers.0, modifiers.1, modifiers.2, modifiers.3), None);
        }
    }

    #[test]
    fn developer_tools_reject_both_live_and_taken_over_agent_tabs() {
        assert!(Action::DeveloperTools.allowed(true, true));
        assert!(!Action::DeveloperTools.allowed(false, false));
        assert!(!Action::DeveloperTools.allowed(true, false));
        assert!(!Action::DeveloperTools.allowed(false, true));
        assert!(Action::Close.allowed(true, false));
    }
    #[test]
    fn queued_keys_expire_after_document_tab_session_visibility_or_control_changes() {
        let observed = Target {
            tab: 4,
            document: 7,
            session: Some("first".into()),
        };
        assert!(observed.current(&observed, true, true));
        for other in [
            Target {
                tab: 5,
                ..observed.clone()
            },
            Target {
                document: 8,
                ..observed.clone()
            },
            Target {
                session: Some("second".into()),
                ..observed.clone()
            },
            Target {
                session: None,
                ..observed.clone()
            },
        ] {
            assert!(!observed.current(&other, true, true));
        }
        assert!(!observed.current(&observed, false, true));
        assert!(!observed.current(&observed, true, false));
    }
    #[test]
    fn tab_cycle_wraps_only_the_visible_inventory() {
        assert_eq!(cycle(&[4, 7, 9], 9, false), Some(4));
        assert_eq!(cycle(&[4, 7, 9], 4, true), Some(9));
        assert_eq!(cycle(&[4], 4, true), Some(4));
        assert_eq!(cycle(&[4, 9], 7, false), None);
        assert_eq!(cycle(&[], 4, true), None);
    }
}
