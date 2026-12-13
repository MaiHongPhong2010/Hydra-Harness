//! Bundled Office instructions and Agent-lifetime document tool activation.

use serde_json::Value;

pub(super) const NAME: &str = "office";
pub(super) const DESCRIPTION: &str = "Create, read, edit and validate Word, PowerPoint and Excel files. Render Office documents and PDFs, convert formats or recalculate workbook formulas. Load this skill to enable document_render, document_convert and document_recalculate.";
pub(super) const TOOLS: [&str; 3] = [
    "document_render",
    "document_convert",
    "document_recalculate",
];
const LEGACY_TOOLS: [&str; 3] = ["office_render", "office_convert", "office_recalculate"];

/// Document tools remain selected while the Agent lives. A resumed Agent restores direct
/// declarations from its latest request header. A PTC-only header requires a new skill load.
#[derive(Clone, Copy, Default)]
pub(super) struct Activation(bool);

impl Activation {
    pub fn restore(header: Option<&Value>) -> Self {
        Self(
            header
                .and_then(|header| header["tools"].as_array())
                .is_some_and(|tools| {
                    tools.iter().any(|tool| {
                        tool["name"].as_str().is_some_and(|name| {
                            TOOLS.contains(&name) || LEGACY_TOOLS.contains(&name)
                        })
                    })
                }),
        )
    }

    /// Call after a committed successful load whose name matches the configured activation skills.
    pub fn activate(&mut self) {
        self.0 = true;
    }

    pub fn active(self) -> bool {
        self.0
    }
}

pub(super) fn instructions(bundled_python: bool) -> String {
    let python = if bundled_python {
        "Follow the user's and applicable AGENTS.md requirements for a Python environment. Otherwise call `load_workspace_dependencies` and run scripts with the returned Python executable and library directories. If that tool is unavailable, use an already configured environment and report a missing dependency when it prevents the requested operation."
    } else {
        "Follow the user's and applicable AGENTS.md requirements for a Python environment. Otherwise use the project's or user's existing Python. Before the first script, check that this interpreter can import the required libraries. Report a missing interpreter or library and the packages the workflow needs. Obtain the user's agreement before installing packages into a global environment."
    };
    format!(
        "# Office tasks\n\nLoading `office` makes `document_render`, `document_convert` and `document_recalculate` available on the next step. Load it again if those tools are missing from a later Agent's catalog.\n\nUse python-docx for Word, python-pptx for PowerPoint, openpyxl for Excel and pypdf for existing PDFs when the selected Python provides them. Convert legacy `.doc`, `.ppt` and `.xls` inputs with `document_convert` before using those Python libraries.\n\nPreserve Word run formatting when editing text. Set a `w:eastAsia` font for Chinese, Japanese and Korean text. Render changed PowerPoint slides to inspect overflow and overlaps. Recalculate workbooks when formula results must be visible. Preserve existing sheets, formulas and formatting when writing tabular data. Keep source files unless the user requests replacement.\n\n## Python environment\n\n{python}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn activation_is_retained_by_the_agent_until_its_owner_is_replaced() {
        let mut activation = Activation::default();
        assert!(!activation.active());
        activation.activate();
        activation.activate();
        assert!(activation.active());
    }

    #[test]
    fn direct_header_declarations_restore_and_ptc_only_headers_require_another_load() {
        for name in TOOLS.into_iter().chain(LEGACY_TOOLS) {
            let header = json!({"tools":[{"name":name}]});
            assert!(Activation::restore(Some(&header)).active());
        }
        for header in [
            json!({"tools":[{"name":"run_code"}]}),
            json!({"tools":null}),
            json!({}),
            json!({"tools":[{}, null, {"name":3}]}),
        ] {
            assert!(!Activation::restore(Some(&header)).active());
        }
        assert!(!Activation::restore(None).active());
    }
}
