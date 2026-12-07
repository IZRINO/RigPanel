//! Selection requests at the boundary between a controlled widget and its owner.

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arrows {
    /// Move to and select a preference.
    Select,
    /// Browse device choices. Only explicit activation can request a write.
    Focus,
}

#[derive(Clone, Copy)]
pub(super) struct SingleSelection {
    len: usize,
    selected: usize,
}

impl SingleSelection {
    /// There is no radio group until its owner supplies a confirmed, available choice.
    pub(super) fn new(len: usize, selected: Option<usize>) -> Option<Self> {
        let selected = selected.filter(|&index| index < len)?;
        Some(Self { len, selected })
    }

    pub(super) fn selected(self) -> usize {
        self.selected
    }

    pub(super) fn activate(self, target: usize) -> Option<usize> {
        (target < self.len && target != self.selected).then_some(target)
    }

    pub(super) fn arrow(self, focused: usize, step: isize, mode: Arrows) -> (usize, Option<usize>) {
        let target = (focused as isize + step).rem_euclid(self.len as isize) as usize;
        let request = self.activate(target).filter(|_| mode == Arrows::Select);
        (target, request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_wrap_without_writing_a_device_but_select_a_theme() {
        let choices = SingleSelection::new(3, Some(0)).unwrap();
        assert_eq!(choices.arrow(0, -1, Arrows::Focus), (2, None));
        assert_eq!(choices.arrow(2, 1, Arrows::Focus), (0, None));
        assert_eq!(choices.arrow(0, 1, Arrows::Select), (1, Some(1)));
        assert_eq!(choices.arrow(2, 1, Arrows::Select), (0, None));
    }

    #[test]
    fn activating_the_current_item_keeps_one_selection_and_requests_no_write() {
        let choices = SingleSelection::new(3, Some(1)).unwrap();
        assert_eq!(choices.selected(), 1);
        assert_eq!(choices.activate(1), None);
        assert_eq!(choices.activate(2), Some(2));
        assert!(SingleSelection::new(3, None).is_none());
        assert!(SingleSelection::new(0, Some(0)).is_none());
        assert!(SingleSelection::new(2, Some(2)).is_none());
    }
}
