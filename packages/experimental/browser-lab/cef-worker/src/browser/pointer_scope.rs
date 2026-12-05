//! Validates a native indicator against its owned document, viewport and latest input.

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Scope {
    pub tab: i32,
    pub document: u64,
    pub view: u64,
    pub epoch: u64,
    pub parent: usize,
    pub width: i32,
    pub height: i32,
    pub dpi: u32,
    pub zoom: f64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Ticket {
    pub scope: Scope,
    pub sequence: u64,
    pub x: f64,
    pub y: f64,
}

impl Ticket {
    pub fn current(&self, scope: Option<Scope>, sequence: u64) -> bool {
        scope == Some(self.scope) && sequence == self.sequence
    }

    pub fn position(&self, width: f64, height: f64, scale: f64) -> Option<(i32, i32)> {
        let multiplier = self.scope.zoom * f64::from(self.scope.dpi) / 96.0;
        if ![self.x, self.y, width, height, scale, multiplier]
            .iter()
            .all(|value| value.is_finite())
            || (scale - 1.0).abs() > 0.000_001
            || multiplier <= 0.0
            || multiplier > 32.0
            || width <= 0.0
            || height <= 0.0
            || self.scope.parent == 0
            || !(0.0..width).contains(&self.x)
            || !(0.0..height).contains(&self.y)
        {
            return None;
        }
        // The native client also contains Chromium's scrollbars; other viewport changes are rejected.
        let allowance = 32.0 * f64::from(self.scope.dpi) / 96.0;
        for (native, css) in [(self.scope.width, width), (self.scope.height, height)] {
            let difference = f64::from(native) - css * multiplier;
            if !(-2.0..=allowance).contains(&difference) {
                return None;
            }
        }
        let x = (self.x * multiplier).round() as i32;
        let y = (self.y * multiplier).round() as i32;
        ((0..self.scope.width).contains(&x) && (0..self.scope.height).contains(&y))
            .then_some((x, y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket() -> Ticket {
        Ticket {
            scope: Scope {
                tab: 1,
                document: 2,
                view: 3,
                epoch: 4,
                parent: 5,
                width: 600,
                height: 400,
                dpi: 144,
                zoom: 1.25,
            },
            sequence: 9,
            x: 40.0,
            y: 80.0,
        }
    }

    #[test]
    fn rejects_late_input_after_ownership_document_selection_or_geometry_changes() {
        let input = ticket();
        assert!(input.current(Some(input.scope), 9));
        assert!(!input.current(None, 9));
        assert!(!input.current(Some(input.scope), 10));
        for changed in [
            Scope {
                tab: 8,
                ..input.scope
            },
            Scope {
                document: 8,
                ..input.scope
            },
            Scope {
                view: 8,
                ..input.scope
            },
            Scope {
                epoch: 8,
                ..input.scope
            },
            Scope {
                parent: 8,
                ..input.scope
            },
            Scope {
                width: 800,
                ..input.scope
            },
            Scope {
                dpi: 192,
                ..input.scope
            },
            Scope {
                zoom: 1.5,
                ..input.scope
            },
        ] {
            assert!(!input.current(Some(changed), 9));
        }
    }

    #[test]
    fn maps_css_input_to_native_pixels_and_refuses_unproved_viewports() {
        let input = ticket();
        assert_eq!(input.position(320.0, 400.0 / 1.875, 1.0), Some((75, 150)));
        assert_eq!(input.position(160.0, 200.0, 1.0), None);
        assert_eq!(input.position(320.0, 400.0 / 1.875, 1.2), None);
        assert_eq!(
            Ticket {
                x: f64::NAN,
                ..input
            }
            .position(320.0, 214.0, 1.0),
            None
        );
        assert_eq!(
            Ticket { x: -1.0, ..input }.position(320.0, 214.0, 1.0),
            None
        );
    }
}
