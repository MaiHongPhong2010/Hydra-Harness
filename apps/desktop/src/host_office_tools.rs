//! Office tool arguments, configurable render limits and immutable model results.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeSet, io};

pub(super) const NAMESPACE: &str = "tool-document";
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const OUTPUT_FORMATS: [&str; 9] = [
    "pdf", "docx", "odt", "txt", "xlsx", "ods", "csv", "pptx", "odp",
];

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Config {
    pub activation_skills: Vec<String>,
    pub max_images: usize,
    pub max_image_pixels: u64,
    pub max_image_dimension: u64,
    pub max_image_bytes: u64,
}

impl Config {
    pub fn defaults() -> Value {
        json!({"activationSkills":["office"],"maxImages":20,"maxImagePixels":8_388_608,
            "maxImageDimension":8192,"maxImageBytes":33_554_432})
    }

    /// Settings fields. The namespace owner wraps this dictionary as an object schema.
    pub fn schema() -> Value {
        json!({"activationSkills":{"type":"array","inner":{"type":"string"}},
            "maxImages":{"type":"number"},"maxImagePixels":{"type":"number"},
            "maxImageDimension":{"type":"number"},"maxImageBytes":{"type":"number"}})
    }

    pub fn parse(value: &Value) -> io::Result<Self> {
        let error = || {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid document tool settings",
            )
        };
        let fields = value.as_object().ok_or_else(error)?;
        let mut merged = Self::defaults();
        let defaults = merged.as_object_mut().unwrap();
        if fields.keys().any(|key| !defaults.contains_key(key)) {
            return Err(error());
        }
        defaults.extend(fields.clone());
        let parsed: Self = serde_json::from_value(merged).map_err(|_| error())?;
        if parsed.activation_skills.is_empty()
            || parsed
                .activation_skills
                .iter()
                .any(|name| !valid_skill_name(name))
            || !(1..=10_000).contains(&parsed.max_images)
            || !(1..=16_777_216).contains(&parsed.max_image_pixels)
            || !(1..=16_777_216).contains(&parsed.max_image_dimension)
            || !(1..=MAX_SAFE_INTEGER).contains(&parsed.max_image_bytes)
        {
            return Err(error());
        }
        Ok(parsed)
    }
}

fn valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Operation {
    Render,
    Convert,
    Recalculate,
}

impl Operation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Render => "render",
            Self::Convert => "convert",
            Self::Recalculate => "recalculate",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Tool {
    Render,
    Convert,
    Recalculate,
}

impl Tool {
    pub const ALL: [Self; 3] = [Self::Render, Self::Convert, Self::Recalculate];

    pub fn name(self) -> &'static str {
        match self {
            Self::Render => "document_render",
            Self::Convert => "document_convert",
            Self::Recalculate => "document_recalculate",
        }
    }

    fn parameters(self) -> &'static [&'static str] {
        match self {
            Self::Render => &["input", "pages", "sheet", "range", "dpi", "renderer"],
            Self::Convert => &["input", "format", "sheet"],
            Self::Recalculate => &["input", "format"],
        }
    }

    pub fn schema(self) -> Value {
        let (description, properties, required) = match self {
            Self::Render => (
                "Render document pages, slides, or worksheet areas as images you can view.",
                json!({
                    "input":{"type":"string","description":"Path to doc, docx, odt, xls, xlsx, ods, ppt, pptx, odp, or pdf. The input is preserved."},
                    "pages":{"type":"array","items":{"type":"integer"},"description":"Distinct one-based pages or slides. Omit for all. Spreadsheets use sheet and range."},
                    "sheet":{"type":"string","description":"Exact worksheet name. Omit for every visible sheet."},
                    "range":{"type":"string","description":"A1 range such as A1:H40. Requires sheet. Omit for the used area."},
                    "dpi":{"type":"integer","description":"Resolution from 24 to 600. Default 144."},
                    "renderer":{"type":"string","enum":["libreoffice","poppler"],"description":"Select one backend. Omit for the first available. poppler renders pdf only."}
                }),
                vec!["input"],
            ),
            Self::Convert => (
                "Convert a document to another format and return a temporary file to copy to its destination with the shell.",
                json!({
                    "input":{"type":"string","description":"Path to doc, docx, odt, xls, xlsx, ods, ppt, pptx, or odp. The input is preserved."},
                    "format":{"type":"string","enum":OUTPUT_FORMATS,"description":"Word accepts pdf, docx, odt, txt. Excel accepts pdf, xlsx, ods, csv. PowerPoint accepts pdf, pptx, odp."},
                    "sheet":{"type":"string","description":"Exact worksheet name for CSV only. Required for a workbook with several sheets."}
                }),
                vec!["input", "format"],
            ),
            Self::Recalculate => (
                "Recalculate spreadsheet formulas and return a temporary workbook to copy to its destination with the shell.",
                json!({
                    "input":{"type":"string","description":"Path to an xls, xlsx, or ods workbook. The input is preserved."},
                    "format":{"type":"string","enum":["xlsx","ods"],"description":"Output workbook format."}
                }),
                vec!["input", "format"],
            ),
        };
        json!({"name":self.name(),"description":description,"parameters":{
            "type":"object","properties":properties,"required":required,"additionalProperties":false}})
    }

    pub fn parse(self, arguments: &str) -> Result<Request, Error> {
        let raw: Value = serde_json::from_str(arguments)
            .map_err(|_| Error::invalid("Office arguments must be a JSON object"))?;
        let fields = raw
            .as_object()
            .ok_or_else(|| Error::invalid("Office arguments must be a JSON object"))?;
        for (name, value) in fields {
            if !self.parameters().contains(&name.as_str()) {
                let owners = Self::ALL
                    .into_iter()
                    .filter(|tool| tool.parameters().contains(&name.as_str()))
                    .map(Self::name)
                    .collect::<Vec<_>>();
                return Err(Error::invalid(if owners.is_empty() {
                    format!("{} does not accept {name}", self.name())
                } else {
                    format!("{name} applies only to {}", owners.join(" or "))
                }));
            }
            if value.is_null() {
                return Err(Error::invalid(format!("{name} has an invalid value")));
            }
        }
        let invalid =
            |_| Error::invalid(format!("{} received invalid parameter types", self.name()));
        let request = match self {
            Self::Render => Request::Render(serde_json::from_value(raw).map_err(invalid)?),
            Self::Convert => Request::Convert(serde_json::from_value(raw).map_err(invalid)?),
            Self::Recalculate => {
                Request::Recalculate(serde_json::from_value(raw).map_err(invalid)?)
            }
        };
        request.validate()?;
        Ok(request)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Format {
    Pdf,
    Docx,
    Odt,
    Txt,
    Xlsx,
    Ods,
    Csv,
    Pptx,
    Odp,
}

impl Format {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Docx => "docx",
            Self::Odt => "odt",
            Self::Txt => "txt",
            Self::Xlsx => "xlsx",
            Self::Ods => "ods",
            Self::Csv => "csv",
            Self::Pptx => "pptx",
            Self::Odp => "odp",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Renderer {
    Libreoffice,
    Poppler,
}

impl Renderer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Libreoffice => "libreoffice",
            Self::Poppler => "poppler",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Family {
    Text,
    Spreadsheet,
    Presentation,
    Pdf,
}

pub(super) fn extension_of(path: &str) -> &str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[dot + 1..],
        _ => "",
    }
}

pub(super) fn input_family(operation: Operation, path: &str) -> Result<Family, Error> {
    let family = match extension_of(path).to_ascii_lowercase().as_str() {
        "doc" | "docx" | "odt" => Some(Family::Text),
        "xls" | "xlsx" | "ods" => Some(Family::Spreadsheet),
        "ppt" | "pptx" | "odp" => Some(Family::Presentation),
        "pdf" => Some(Family::Pdf),
        _ => None,
    };
    if operation == Operation::Recalculate {
        return family.filter(|family| *family == Family::Spreadsheet).ok_or_else(|| Error::invalid(
            format!("cannot recalculate \"{path}\": recalculate accepts xls, xlsx, or ods workbooks")));
    }
    family
        .filter(|family| operation != Operation::Convert || *family != Family::Pdf)
        .ok_or_else(|| {
            let accepted = if operation == Operation::Render {
                "doc, docx, odt, xls, xlsx, ods, ppt, pptx, odp, or pdf"
            } else {
                "doc, docx, odt, xls, xlsx, ods, ppt, pptx, or odp"
            };
            Error::invalid(format!(
                "cannot {} \"{path}\": {} accepts {accepted} files",
                operation.as_str(),
                operation.as_str()
            ))
        })
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RenderRequest {
    pub input: String,
    pub pages: Option<Vec<u64>>,
    pub sheet: Option<String>,
    pub range: Option<String>,
    #[serde(default = "default_dpi")]
    pub dpi: u32,
    pub renderer: Option<Renderer>,
}

fn default_dpi() -> u32 {
    144
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ConvertRequest {
    pub input: String,
    pub format: Format,
    pub sheet: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RecalculateRequest {
    pub input: String,
    pub format: Format,
}

#[derive(Clone, Debug)]
pub(super) enum Request {
    Render(RenderRequest),
    Convert(ConvertRequest),
    Recalculate(RecalculateRequest),
}

impl Request {
    pub fn input(&self) -> &str {
        match self {
            Self::Render(args) => &args.input,
            Self::Convert(args) => &args.input,
            Self::Recalculate(args) => &args.input,
        }
    }

    pub fn operation(&self) -> Operation {
        match self {
            Self::Render(_) => Operation::Render,
            Self::Convert(_) => Operation::Convert,
            Self::Recalculate(_) => Operation::Recalculate,
        }
    }

    pub fn extension(&self) -> String {
        extension_of(self.input()).to_ascii_lowercase()
    }

    fn validate(&self) -> Result<(), Error> {
        let family = input_family(self.operation(), self.input())?;
        match self {
            Self::Render(args) => {
                if let Some(pages) = &args.pages {
                    if family == Family::Spreadsheet {
                        return Err(Error::invalid(
                            "pages does not apply to spreadsheets. Select sheet and range instead",
                        ));
                    }
                    if pages.is_empty()
                        || pages
                            .iter()
                            .any(|page| !(1..=MAX_SAFE_INTEGER).contains(page))
                        || pages.iter().collect::<BTreeSet<_>>().len() != pages.len()
                    {
                        return Err(Error::invalid(
                            "pages must list distinct one-based page numbers",
                        ));
                    }
                }
                if family != Family::Spreadsheet && args.sheet.is_some() {
                    return Err(Error::invalid("sheet applies only to spreadsheets"));
                }
                if args.range.is_some() && args.sheet.is_none() {
                    return Err(Error::invalid("range requires sheet"));
                }
                check_sheet(args.sheet.as_deref())?;
                if !(24..=600).contains(&args.dpi) {
                    return Err(Error::invalid("dpi must be an integer from 24 to 600"));
                }
                if args.renderer == Some(Renderer::Poppler) && family != Family::Pdf {
                    return Err(Error::invalid(
                        "renderer poppler renders only pdf. Omit renderer or choose libreoffice",
                    ));
                }
            }
            Self::Convert(args) => {
                let accepted: &[Format] = match family {
                    Family::Text => &[Format::Pdf, Format::Docx, Format::Odt, Format::Txt],
                    Family::Spreadsheet => &[Format::Pdf, Format::Xlsx, Format::Ods, Format::Csv],
                    Family::Presentation => &[Format::Pdf, Format::Pptx, Format::Odp],
                    Family::Pdf => unreachable!("conversion input excludes PDF"),
                };
                if !accepted.contains(&args.format) {
                    let formats = accepted
                        .iter()
                        .map(|format| format.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(Error::invalid(format!(
                        "cannot convert \"{}\" to {}: this file converts to {formats}",
                        args.input,
                        args.format.as_str()
                    )));
                }
                if args.sheet.is_some() && args.format != Format::Csv {
                    return Err(Error::invalid("sheet applies only to CSV conversion"));
                }
                check_sheet(args.sheet.as_deref())?;
            }
            Self::Recalculate(args) if ![Format::Xlsx, Format::Ods].contains(&args.format) => {
                return Err(Error::invalid("recalculate format must be xlsx or ods"));
            }
            Self::Recalculate(_) => {}
        }
        Ok(())
    }
}

fn check_sheet(sheet: Option<&str>) -> Result<(), Error> {
    if sheet.is_some_and(|sheet| sheet.trim().is_empty()) {
        return Err(Error::invalid("sheet must be an exact worksheet name"));
    }
    Ok(())
}

#[derive(Debug)]
pub(super) struct Error {
    pub code: &'static str,
    pub message: String,
}

impl Error {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: "INVALID_ARGS",
            message: format!("invalid arguments: {}", message.into()),
        }
    }

    pub fn office(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn info(&self) -> Value {
        json!({"name":if self.code == "INVALID_ARGS" { "ToolArgsError" } else { "OfficeToolError" },"code":self.code})
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FileValue {
    pub operation: Operation,
    pub path: String,
    pub file: String,
    pub format: Format,
    pub bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_count: Option<u64>,
    pub missing_fonts: Vec<String>,
}

impl FileValue {
    pub fn text(&self) -> String {
        let verb = if self.operation == Operation::Convert {
            "Converted"
        } else {
            "Recalculated"
        };
        let pages = self
            .page_count
            .map(|count| format!(", {count} page{}", if count == 1 { "" } else { "s" }))
            .unwrap_or_default();
        format!("{verb} {} to {} ({} bytes{pages}): {}\nCopy this temporary file to its destination with the shell now. It may be deleted after a retention period or to free space, and is deleted when this conversation ends.{}", self.path, self.format.as_str(), self.bytes, self.file, fonts_line(&self.missing_fonts))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Dimensions {
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RenderedImage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    pub attachment_id: String,
    pub media_type: String,
    pub bytes: u64,
    pub width: u32,
    pub height: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_dimensions: Option<Dimensions>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RenderValue {
    pub operation: Operation,
    pub path: String,
    pub page_count: u64,
    pub dpi: u32,
    pub images: Vec<RenderedImage>,
    pub missing_fonts: Vec<String>,
    pub renderer: Renderer,
}

impl RenderValue {
    /// Images refer to attachments already admitted and stored by the Host.
    pub fn content(&self) -> Vec<Value> {
        let count = self.images.len();
        let mut blocks = vec![json!({"type":"text","text":format!(
            "Rendered {count} image{} of {} ({} in the document) at {} DPI with {}.{}",
            if count == 1 { "" } else { "s" }, self.path, self.page_count, self.dpi,
            self.renderer.as_str(), fonts_line(&self.missing_fonts))})];
        for image in &self.images {
            let location = match (&image.page, &image.sheet, &image.range) {
                (Some(page), _, _) => format!("Page {page}"),
                (_, Some(sheet), Some(range)) => format!("Sheet \"{sheet}\" {range}"),
                (_, Some(sheet), _) => format!("Sheet \"{sheet}\""),
                _ => "Image".into(),
            };
            blocks.push(json!({"type":"text","text":format!("{location}: {}x{} px", image.width, image.height)}));
            let mut attachment = json!({"attachmentId":image.attachment_id,"mediaType":image.media_type,
                "bytes":image.bytes,"width":image.width,"height":image.height});
            if let Some(dimensions) = &image.original_dimensions {
                attachment["originalDimensions"] = json!(dimensions);
            }
            blocks.push(json!({"type":"image","attachment":attachment}));
        }
        blocks
    }
}

fn fonts_line(fonts: &[String]) -> String {
    if fonts.is_empty() {
        String::new()
    } else {
        format!(
            "\nFonts not installed and substituted: {}.",
            fonts.join(", ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_arguments_reject_misplaced_selections_and_keep_ordered_pages() {
        for args in [
            json!({"input":"book.xlsx","pages":[1]}),
            json!({"input":"pages.pdf","pages":[1,1]}),
            json!({"input":"pages.pdf","pages":[0]}),
            json!({"input":"pages.pdf","pages":[]}),
            json!({"input":"pages.pdf","pages":[9_007_199_254_740_992u64]}),
            json!({"input":"letter.docx","sheet":"Main"}),
            json!({"input":"book.xlsx","range":"A1:B2"}),
            json!({"input":"book.xlsx","sheet":"  "}),
            json!({"input":"letter.docx","renderer":"poppler"}),
            json!({"input":"pages.pdf","dpi":23}),
            json!({"input":"pages.pdf","dpi":601}),
            json!({"input":"pages.pdf","dpi":24.5}),
            json!({"input":"pages.pdf","sheet":null}),
            json!({"input":"pages.pdf","format":"png"}),
        ] {
            assert_eq!(
                Tool::Render.parse(&args.to_string()).unwrap_err().code,
                "INVALID_ARGS",
                "{args}"
            );
        }
        let Request::Render(request) = Tool::Render
            .parse(r#"{"input":"C:\\files\\pages.PDF","pages":[3,1],"renderer":"poppler"}"#)
            .unwrap()
        else {
            panic!("render request")
        };
        assert_eq!(request.pages, Some(vec![3, 1]));
        assert_eq!(request.dpi, 144);
        assert_eq!(request.renderer, Some(Renderer::Poppler));
    }

    #[test]
    fn conversion_and_recalculation_enforce_input_families() {
        for args in [
            json!({"input":"file.pdf","format":"docx"}),
            json!({"input":"letter.docx","format":"xlsx"}),
            json!({"input":"book.xlsx","format":"pdf","sheet":"Main"}),
            json!({"input":"book.xlsx","format":"csv","sheet":" "}),
        ] {
            assert!(Tool::Convert.parse(&args.to_string()).is_err(), "{args}");
        }
        assert!(Tool::Convert
            .parse(r#"{"input":"book.XLS","format":"csv","sheet":"Main"}"#)
            .is_ok());
        assert!(Tool::Convert
            .parse(r#"{"input":"slides.pptx","format":"pdf"}"#)
            .is_ok());
        assert!(Tool::Recalculate
            .parse(r#"{"input":"book.xlsx","format":"ods"}"#)
            .is_ok());
        assert!(Tool::Recalculate
            .parse(r#"{"input":"book.xlsx","format":"csv"}"#)
            .is_err());
        assert!(Tool::Recalculate
            .parse(r#"{"input":"slides.pptx","format":"xlsx"}"#)
            .is_err());
        assert!(Tool::Recalculate
            .parse(r#"{"input":"book.xlsx","format":"xlsx","sheet":"Main"}"#)
            .is_err());
    }

    #[test]
    fn config_rejects_unknown_fields_and_invalid_bounds() {
        let config = Config::parse(&json!({})).unwrap();
        assert_eq!(config.activation_skills, ["office"]);
        assert_eq!(config.max_images, 20);
        for value in [
            json!({"activationSkills":[]}),
            json!({"activationSkills":["Bad_Name"]}),
            json!({"maxImages":0}),
            json!({"maxImages":10_001}),
            json!({"maxImagePixels":16_777_217}),
            json!({"maxImageDimension":0}),
            json!({"maxImageBytes":9_007_199_254_740_992u64}),
            json!({"unexpected":true}),
        ] {
            assert!(Config::parse(&value).is_err(), "{value}");
        }
    }

    #[test]
    fn render_content_keeps_location_labels_and_stored_attachment_fields() {
        let value = RenderValue {
            operation: Operation::Render,
            path: "/workspace/book.xlsx".into(),
            page_count: 1,
            dpi: 144,
            renderer: Renderer::Libreoffice,
            missing_fonts: vec!["Absent Font".into()],
            images: vec![RenderedImage {
                page: None,
                sheet: Some("Main".into()),
                range: Some("A1:B2".into()),
                attachment_id: "sha256:stored".into(),
                media_type: "image/webp".into(),
                bytes: 32,
                width: 20,
                height: 10,
                original_dimensions: Some(Dimensions {
                    width: 40,
                    height: 20,
                }),
            }],
        };
        let serialized = serde_json::to_value(&value).unwrap();
        assert_eq!(serialized["operation"], "render");
        assert!(serialized["images"][0].get("page").is_none());
        let content = value.content();
        assert_eq!(content.len(), 3);
        assert!(content[0]["text"].as_str().unwrap().contains("Absent Font"));
        assert_eq!(content[1]["text"], "Sheet \"Main\" A1:B2: 20x10 px");
        assert_eq!(content[2]["attachment"]["attachmentId"], "sha256:stored");
        assert_eq!(
            content[2]["attachment"]["originalDimensions"],
            json!({"width":40,"height":20})
        );
    }
}
