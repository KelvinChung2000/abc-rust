//! Box library text read by ABC's `read_box` (`If_LibBoxRead` in `map/if/ifLibBox.c`).

use crate::io::lut_library::{LibraryError, parse_number};

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BoxType {
    pub name: String,
    pub id: u32,
    pub whitebox: bool,
    pub input_count: usize,
    pub output_count: usize,
    /// Row-major `[output][input]`; `None` where the file has `-` (no path).
    pub delays: Vec<Option<u32>>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct BoxLibrary {
    pub boxes: Vec<BoxType>,
}

impl BoxLibrary {
    /// A header `name id whitebox input_count output_count` is followed by
    /// `input_count * output_count` delay tokens read across lines; `#` comments run to end of line.
    pub fn parse(text: &str) -> Result<BoxLibrary, LibraryError> {
        let mut tokens = text.lines().enumerate().flat_map(|(index, raw)| {
            raw.split('#')
                .next()
                .unwrap_or("")
                .split_ascii_whitespace()
                .map(move |token| (index + 1, token))
        });
        let last_line = text.lines().count().max(1);
        let mut boxes = Vec::new();
        while let Some((line, name)) = tokens.next() {
            let mut field = |what: &'static str| {
                tokens.next().ok_or(LibraryError::MissingField {
                    line: last_line,
                    what,
                })
            };
            let (line_id, id) = field("the box id")?;
            let id: u32 = parse_number(id, line_id, "a box id")?;
            let (line_flag, flag) = field("the box white-box flag")?;
            let whitebox = match flag {
                "0" => false,
                "1" => true,
                other => {
                    return Err(LibraryError::InvalidBoxFlag {
                        line: line_flag,
                        name: name.to_owned(),
                        found: other.to_owned(),
                    });
                }
            };
            let (line_in, inputs) = field("the box input count")?;
            let input_count: usize = parse_number(inputs, line_in, "a box input count")?;
            let (line_out, outputs) = field("the box output count")?;
            let output_count: usize = parse_number(outputs, line_out, "a box output count")?;
            let expected = input_count * output_count;
            let mut delays = Vec::with_capacity(expected);
            for found in 0..expected {
                let (line_delay, token) =
                    tokens
                        .next()
                        .ok_or_else(|| LibraryError::BoxDelaysTruncated {
                            line,
                            name: name.to_owned(),
                            expected,
                            found,
                        })?;
                delays.push(match token {
                    "-" => None,
                    _ => Some(parse_number(token, line_delay, "a box delay or `-`")?),
                });
            }
            boxes.push(BoxType {
                name: name.to_owned(),
                id,
                whitebox,
                input_count,
                output_count,
                delays,
            });
        }
        Ok(BoxLibrary { boxes })
    }
}
