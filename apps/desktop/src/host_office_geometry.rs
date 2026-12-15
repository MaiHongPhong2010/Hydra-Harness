//! Validate native document geometry and bound raster allocations before painting.

use serde_json::Value;

use super::{Error, Limits};
use crate::office_tools::RenderRequest;

#[derive(Clone, Debug)]
pub(super) struct Region {
    pub part: i32,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub page: Option<u64>,
    pub sheet: Option<String>,
    pub range: Option<String>,
    pub rtl: bool,
}

pub(super) struct Plan {
    pub count: u64,
    pub regions: Vec<Region>,
}

fn invalid() -> Error {
    Error::new(
        "invalid-document",
        "The document engine returned invalid page geometry",
    )
}

fn integer(value: &Value, maximum: u64) -> Result<u64, Error> {
    value
        .as_u64()
        .filter(|number| *number <= maximum)
        .ok_or_else(invalid)
}

pub(super) fn plan(ready: &Value, request: &RenderRequest, limits: Limits) -> Result<Plan, Error> {
    match ready["documentType"].as_str() {
        Some("text") => {
            let mut regions = Vec::new();
            let rectangles = ready["writerRectangles"].as_str().ok_or_else(invalid)?;
            for rectangle in rectangles.split(';').filter(|text| !text.trim().is_empty()) {
                let fields = rectangle
                    .split(',')
                    .map(|field| field.trim().parse::<u64>())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| invalid())?;
                if fields.len() != 4
                    || fields.iter().any(|value| *value > i32::MAX as u64)
                    || fields[0] + fields[2] > i32::MAX as u64
                    || fields[1] + fields[3] > i32::MAX as u64
                    || (fields[2] == 0) != (fields[3] == 0)
                {
                    return Err(invalid());
                }
                if fields[2] == 0 {
                    continue;
                }
                regions.push(Region {
                    part: -1,
                    x: fields[0] as f64,
                    y: fields[1] as f64,
                    width: fields[2] as f64,
                    height: fields[3] as f64,
                    page: Some(regions.len() as u64 + 1),
                    sheet: None,
                    range: None,
                    rtl: false,
                });
            }
            select_pages(regions, request, limits)
        }
        Some("pdf" | "presentation") => {
            let pages = ready["pages"].as_array().ok_or_else(invalid)?;
            let regions = pages
                .iter()
                .enumerate()
                .map(|(part, page)| {
                    let width = integer(&page["width"], i32::MAX as u64)?;
                    let height = integer(&page["height"], i32::MAX as u64)?;
                    if width == 0 || height == 0 {
                        return Err(invalid());
                    }
                    Ok(Region {
                        part: i32::try_from(part).map_err(|_| invalid())?,
                        x: 0.0,
                        y: 0.0,
                        width: width as f64,
                        height: height as f64,
                        page: Some(part as u64 + 1),
                        sheet: None,
                        range: None,
                        rtl: false,
                    })
                })
                .collect::<Result<Vec<_>, Error>>()?;
            select_pages(regions, request, limits)
        }
        Some("spreadsheet") => sheets(ready, request, limits),
        _ => Err(invalid()),
    }
}

fn select_pages(
    regions: Vec<Region>,
    request: &RenderRequest,
    limits: Limits,
) -> Result<Plan, Error> {
    let count = regions.len();
    if count == 0 || count > 100_000 {
        return Err(invalid());
    }
    let selected = match &request.pages {
        Some(numbers) => numbers
            .iter()
            .map(|number| {
                usize::try_from(*number)
                    .ok()
                    .and_then(|number| number.checked_sub(1))
                    .and_then(|index| regions.get(index))
                    .cloned()
                    .ok_or_else(|| {
                        Error::new(
                            "invalid-document",
                            "A selected page is outside the document",
                        )
                    })
            })
            .collect::<Result<Vec<_>, Error>>()?,
        None => regions,
    };
    if selected.len() > limits.max_images {
        return Err(Error::large());
    }
    for region in &selected {
        dimensions(region, request.dpi, limits)?;
    }
    Ok(Plan {
        count: count as u64,
        regions: selected,
    })
}

pub(super) fn dimensions(region: &Region, dpi: u32, limits: Limits) -> Result<(u32, u32), Error> {
    let width = (region.width * dpi as f64 / 1440.0 - 1e-9).ceil();
    let height = (region.height * dpi as f64 / 1440.0 - 1e-9).ceil();
    if ![
        region.x,
        region.y,
        region.width,
        region.height,
        width,
        height,
    ]
    .iter()
    .all(|value| value.is_finite())
        || region.x < 0.0
        || region.y < 0.0
        || region.width <= 0.0
        || region.height <= 0.0
        || region.x + region.width > i32::MAX as f64
        || region.y + region.height > i32::MAX as f64
        || width < 1.0
        || height < 1.0
        || width > limits.max_image_dimension as f64
        || height > limits.max_image_dimension as f64
        || width * height > limits.max_image_pixels as f64
    {
        return Err(Error::large());
    }
    Ok((width as u32, height as u32))
}

#[derive(Clone, Copy)]
struct Range {
    first_column: u64,
    first_row: u64,
    last_column: u64,
    last_row: u64,
}

fn cell(value: &str) -> Result<(u64, u64), Error> {
    let value = value.replace('$', "");
    let pivot = value
        .find(|ch: char| ch.is_ascii_digit())
        .ok_or_else(invalid)?;
    let (letters, numbers) = value.split_at(pivot);
    if letters.is_empty()
        || letters.len() > 3
        || !letters.bytes().all(|byte| byte.is_ascii_alphabetic())
    {
        return Err(invalid());
    }
    let column = letters.bytes().fold(0u64, |sum, byte| {
        sum * 26 + (byte.to_ascii_uppercase() - b'A' + 1) as u64
    });
    let row = numbers.parse::<u64>().map_err(|_| invalid())?;
    if column == 0 || column > 16_384 || row == 0 || row > 1_048_576 {
        return Err(invalid());
    }
    Ok((column - 1, row - 1))
}

fn range(value: &str) -> Result<Range, Error> {
    let parts = value.split(':').collect::<Vec<_>>();
    if parts.is_empty() || parts.len() > 2 {
        return Err(invalid());
    }
    let (first_column, first_row) = cell(parts[0])?;
    let (last_column, last_row) = cell(parts.get(1).copied().unwrap_or(parts[0]))?;
    if last_column < first_column || last_row < first_row {
        return Err(invalid());
    }
    Ok(Range {
        first_column,
        first_row,
        last_column,
        last_row,
    })
}

fn column(mut index: u64) -> String {
    let mut letters = Vec::new();
    index += 1;
    while index > 0 {
        letters.push(b'A' + ((index - 1) % 26) as u8);
        index = (index - 1) / 26;
    }
    letters.reverse();
    String::from_utf8(letters).expect("ASCII column name")
}

fn spans(value: &Value, flags: bool, maximum: u64) -> Result<Vec<(u64, u64)>, Error> {
    let text = value
        .as_str()
        .filter(|text| text.len() <= 33_554_432)
        .ok_or_else(invalid)?;
    let mut result = Vec::new();
    let mut flag = 0;
    for token in text.split_whitespace() {
        let fields = token.split(':').collect::<Vec<_>>();
        let (value, end) = if flags && !result.is_empty() {
            if fields.len() != 1 {
                return Err(invalid());
            }
            flag = 1 - flag;
            (flag, fields[0].parse::<u64>().map_err(|_| invalid())?)
        } else {
            if fields.len() != 2 {
                return Err(invalid());
            }
            flag = fields[0].parse::<u64>().map_err(|_| invalid())?;
            (flag, fields[1].parse::<u64>().map_err(|_| invalid())?)
        };
        if value > if flags { 1 } else { 65_535 }
            || end > maximum
            || result.last().is_some_and(|(previous, _)| end <= *previous)
        {
            return Err(invalid());
        }
        result.push((end, value));
    }
    if result.last().map(|entry| entry.0) != Some(maximum) {
        return Err(invalid());
    }
    Ok(result)
}

fn dimension(
    data: &Value,
    first: u64,
    last: u64,
    maximum: u64,
    scale: f64,
) -> Result<(f64, f64), Error> {
    let sizes = spans(&data["sizes"], false, maximum)?;
    let hidden = spans(&data["hidden"], true, maximum)?;
    let filtered = spans(&data["filtered"], true, maximum)?;
    let (mut position, mut start, mut index, mut si, mut hi, mut fi) = (0.0, 0.0, 0, 0, 0, 0);
    while index <= last {
        let size = sizes[si];
        let hide = hidden[hi];
        let filter = filtered[fi];
        let end = size
            .0
            .min(hide.0)
            .min(filter.0)
            .min(last)
            .min(if index < first { first - 1 } else { last });
        let pixels = if hide.1 != 0 || filter.1 != 0 || size.1 == 0 {
            0.0
        } else {
            (size.1 as f64 * scale / 15.0).floor().max(1.0)
        };
        if index == first {
            start = position;
        }
        position += (end - index + 1) as f64 * pixels;
        index = end + 1;
        if index > size.0 {
            si += 1;
        }
        if index > hide.0 {
            hi += 1;
        }
        if index > filter.0 {
            fi += 1;
        }
    }
    Ok((start / scale * 15.0, (position - start) / scale * 15.0))
}

fn sheets(ready: &Value, request: &RenderRequest, limits: Limits) -> Result<Plan, Error> {
    let entries = ready["sheets"].as_array().ok_or_else(invalid)?;
    let mut count = 0;
    let mut selected = Vec::new();
    for entry in entries {
        let info: Value = serde_json::from_str(entry["info"].as_str().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        let name = info["name"].as_str().ok_or_else(invalid)?;
        let visible = integer(&info["visible"], 1)? == 1;
        let rtl = integer(&info["rtllayout"], 1)? == 1;
        let last_column = integer(&info["lastcolumn"], 16_383)?;
        let last_row = integer(&info["lastrow"], 1_048_575)?;
        count += u64::from(visible);
        if !request
            .sheet
            .as_ref()
            .map_or(visible, |requested| name == requested)
        {
            continue;
        }
        let geometry: Value = serde_json::from_str(entry["geometry"].as_str().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        let range = request
            .range
            .as_ref()
            .map(|value| range(value))
            .transpose()?
            .unwrap_or(Range {
                first_column: 0,
                first_row: 0,
                last_column,
                last_row,
            });
        let scale = request.dpi as f64 / 96.0;
        let (x, width) = dimension(
            &geometry["columns"],
            range.first_column,
            range.last_column,
            16_383,
            scale,
        )?;
        let (y, height) = dimension(
            &geometry["rows"],
            range.first_row,
            range.last_row,
            1_048_575,
            scale,
        )?;
        if width <= 0.0 || height <= 0.0 {
            return Err(Error::new(
                "invalid-document",
                "The selected worksheet range is entirely hidden or filtered",
            ));
        }
        let original = Region {
            part: integer(&entry["part"], i32::MAX as u64)? as i32,
            x,
            y,
            width,
            height,
            page: None,
            sheet: Some(name.into()),
            range: Some(format!(
                "{}{}:{}{}",
                column(range.first_column),
                range.first_row + 1,
                column(range.last_column),
                range.last_row + 1
            )),
            rtl,
        };
        split(original, request.dpi, limits, &mut selected)?;
    }
    if selected.is_empty() {
        return Err(Error::new(
            "invalid-document",
            "The worksheet name does not exist or the workbook has no visible worksheets",
        ));
    }
    Ok(Plan {
        count,
        regions: selected,
    })
}

fn split(
    original: Region,
    dpi: u32,
    limits: Limits,
    result: &mut Vec<Region>,
) -> Result<(), Error> {
    let scale = dpi as f64 / 1440.0;
    let width = (original.width * scale - 1e-9).ceil();
    let height = (original.height * scale - 1e-9).ceil();
    if !width.is_finite() || !height.is_finite() || width < 1.0 || height < 1.0 {
        return Err(invalid());
    }
    let mut tile_width = width.min(limits.max_image_dimension as f64);
    let mut tile_height = height.min(limits.max_image_dimension as f64);
    if tile_width * tile_height > limits.max_image_pixels as f64 {
        let side = (limits.max_image_pixels as f64).sqrt().floor();
        if tile_width <= side {
            tile_height = (limits.max_image_pixels as f64 / tile_width).floor();
        } else if tile_height <= side {
            tile_width = (limits.max_image_pixels as f64 / tile_height).floor();
        } else {
            tile_width = side;
            tile_height = tile_height.min((limits.max_image_pixels as f64 / tile_width).floor());
        }
    }
    let columns = (width / tile_width).ceil();
    let rows = (height / tile_height).ceil();
    if columns * rows > limits.max_images.saturating_sub(result.len()) as f64 {
        return Err(Error::large());
    }
    for row in 0..rows as u32 {
        for column in 0..columns as u32 {
            let mut region = original.clone();
            let left = column as f64 * tile_width / scale;
            let top = row as f64 * tile_height / scale;
            region.x += left;
            region.y += top;
            region.width = (tile_width / scale).min(original.width - left);
            region.height = (tile_height / scale).min(original.height - top);
            dimensions(&region, dpi, limits)?;
            result.push(region);
        }
    }
    Ok(())
}
