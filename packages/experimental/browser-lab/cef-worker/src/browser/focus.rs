//! Native keyboard focus belongs to the displayed user tab, never to navigation.

use super::STATE;
use cef::*;

wrap_focus_handler! {
    pub(super) struct Handler;
    impl FocusHandler {
        fn on_set_focus(&self, browser: Option<&mut Browser>, source: FocusSource) -> i32 {
            let allow = source == FocusSource::SYSTEM && browser.is_some_and(|browser| {
                // A reentrant request cannot read partially updated tab ownership.
                STATE.with(|state| state.try_borrow().is_ok_and(|state| {
                    state.visible_user_tab(browser.identifier()).is_some()
                }))
            });
            i32::from(!allow)
        }
    }
}
