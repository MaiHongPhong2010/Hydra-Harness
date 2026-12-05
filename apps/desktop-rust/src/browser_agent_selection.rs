//! Agent logical selection follows the user-visible Agent surface without replacing a personal tab.
pub(crate) fn visible_after_select(
    current: Option<u32>,
    has_agent: bool,
    personal_selected: bool,
    target: u32,
) -> Option<u32> {
    if has_agent && personal_selected {
        current
    } else {
        Some(target)
    }
}

pub(crate) fn logical_after_close(selected: Option<u32>, closed: u32) -> Option<u32> {
    selected.filter(|selected| *selected != closed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_first_agent_tab_is_revealed_over_a_personal_tab_or_empty_inventory() {
        assert_eq!(visible_after_select(Some(1), false, true, 4), Some(4));
        assert_eq!(visible_after_select(None, false, false, 4), Some(4));
    }
    #[test]
    fn later_agent_targets_preserve_the_selected_personal_tab() {
        for target in [4, 5, 6] {
            assert_eq!(visible_after_select(Some(1), true, true, target), Some(1));
        }
    }
    #[test]
    fn an_agent_surface_can_follow_other_agent_targets() {
        assert_eq!(visible_after_select(Some(4), true, false, 5), Some(5));
        assert_eq!(visible_after_select(Some(5), true, false, 5), Some(5));
        assert_eq!(visible_after_select(None, true, false, 5), Some(5));
    }
    #[test]
    fn closing_another_tab_preserves_the_logical_agent_selection() {
        assert_eq!(logical_after_close(Some(8), 4), Some(8));
    }
    #[test]
    fn closing_the_selected_tab_or_an_empty_selection_has_no_retained_target() {
        assert_eq!(logical_after_close(Some(8), 8), None);
        assert_eq!(logical_after_close(None, 8), None);
    }
}
