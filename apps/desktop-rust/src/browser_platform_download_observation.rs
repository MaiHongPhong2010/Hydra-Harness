//! Bounded download evidence retained for one page's latest download attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Denied,
    Cancelled,
    Published,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Attempt {
    document: u32,
    sequence: u64,
}

#[derive(Default)]
pub(crate) struct Observation {
    attempt: Option<Attempt>,
    sequence: u64,
    outcome: Option<Outcome>,
}

impl Observation {
    pub(crate) fn begin(&mut self, document: u32) -> Attempt {
        self.sequence = self.sequence.wrapping_add(1);
        let attempt = Attempt {
            document,
            sequence: self.sequence,
        };
        self.attempt = Some(attempt);
        self.outcome = None;
        attempt
    }

    pub(crate) fn finish(&mut self, attempt: Attempt, outcome: Outcome) {
        if self.attempt == Some(attempt) && self.outcome.is_none() {
            self.outcome = Some(outcome);
        }
    }

    pub(crate) fn message(&self, document: u32) -> Option<&'static str> {
        if self.attempt?.document != document {
            return None;
        }
        match self.outcome? {
            Outcome::Denied => {
                Some("BROWSER_POLICY_DENIED: Download was not approved. No file was published.")
            }
            Outcome::Cancelled => {
                Some("Download was cancelled before publication. No file was published.")
            }
            Outcome::Published => None,
        }
    }
}

pub(crate) fn footer(dialog: Option<String>, download: Option<&str>) -> String {
    match (dialog, download) {
        (Some(dialog), Some(download)) => format!("{dialog}\n{download}"),
        (Some(dialog), None) => dialog,
        (None, Some(download)) => download.into(),
        (None, None) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejection_is_bounded_and_visible_only_in_its_document() {
        let mut notice = Observation::default();
        let attempt = notice.begin(11);
        notice.finish(attempt, Outcome::Denied);
        let text = notice.message(11).unwrap();
        assert!(text.starts_with("BROWSER_POLICY_DENIED:"));
        assert!(text.len() <= 128);
        assert_eq!(notice.message(12), None);
        assert_eq!(notice.message(10), None);
    }

    #[test]
    fn late_callbacks_cannot_replace_the_latest_attempt() {
        let mut notice = Observation::default();
        let old = notice.begin(11);
        let current = notice.begin(11);
        notice.finish(old, Outcome::Denied);
        assert_eq!(notice.message(11), None);
        notice.finish(current, Outcome::Cancelled);
        notice.finish(old, Outcome::Published);
        assert!(notice.message(11).unwrap().contains("cancelled"));
    }

    #[test]
    fn a_confirmed_publication_clears_old_denial_and_rejects_late_cancellation() {
        let mut notice = Observation::default();
        let denied = notice.begin(11);
        notice.finish(denied, Outcome::Denied);
        let completed = notice.begin(11);
        assert_eq!(notice.message(11), None);
        notice.finish(completed, Outcome::Published);
        notice.finish(completed, Outcome::Cancelled);
        assert_eq!(notice.message(11), None);
    }

    #[test]
    fn different_page_slots_and_replacement_slots_do_not_share_evidence() {
        let mut first = Observation::default();
        let other = Observation::default();
        let attempt = first.begin(11);
        first.finish(attempt, Outcome::Denied);
        assert_eq!(other.message(11), None);
        assert_eq!(Observation::default().message(11), None);
    }

    #[test]
    fn download_evidence_preserves_javascript_dialog_evidence() {
        let mut notice = Observation::default();
        let attempt = notice.begin(11);
        notice.finish(attempt, Outcome::Cancelled);
        let message = notice.message(11);
        assert_eq!(footer(Some("JavaScript confirm: Continue?".into()), message),
            "JavaScript confirm: Continue?\nDownload was cancelled before publication. No file was published.");
        assert_eq!(footer(None, message), message.unwrap());
        assert_eq!(footer(Some("Dialog".into()), None), "Dialog");
        assert!(footer(None, None).is_empty());
    }
}
