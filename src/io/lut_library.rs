//! LUT library text read by ABC's `read_lut` (`If_LibLutReadString` in `map/if/ifLibLut.c`).

use thiserror::Error;

use crate::map::MAX_CUT_SIZE;

#[derive(Clone, PartialEq, Debug)]
pub enum PinDelays {
    Uniform(f32),
    /// One delay per pin, non-decreasing, so pin 0 is the fastest.
    PerPin(Vec<f32>),
}

#[derive(Clone, PartialEq, Debug)]
pub struct LutEntry {
    pub area: f32,
    pub pin_delays: PinDelays,
}

/// Dual-output fracturable cell: two LUTs of at most `max_leaves` inputs share one cell
/// when their leaf union has at most `max_union` signals; each then costs `paired_area`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct PairRule {
    pub max_leaves: usize,
    pub max_union: usize,
    pub paired_area: f32,
}

/// Entries for LUT sizes `1..=max_lut_size`.
#[derive(Clone, PartialEq, Debug)]
pub struct LutLibrary {
    entries: Vec<LutEntry>,
    pairing: Option<PairRule>,
}

/// Errors from the LUT and box library readers; `line` is 1-based.
#[derive(Error, Clone, PartialEq, Debug)]
pub enum LibraryError {
    #[error("line {line}: the LUT library defines no LUT sizes")]
    EmptyLutLibrary { line: usize },
    #[error(
        "line {line}: LUT size `{found}` should be {expected}; sizes must be consecutive from 1"
    )]
    SizeOutOfOrder {
        line: usize,
        found: String,
        expected: usize,
    },
    #[error("line {line}: LUT size {size} exceeds {max}, the largest cut abc-rust stores")]
    SizeAboveCutCapacity {
        line: usize,
        size: usize,
        max: usize,
    },
    #[error("line {line}: expected {what}, found `{found}`")]
    InvalidNumber {
        line: usize,
        what: &'static str,
        found: String,
    },
    #[error("line {line}: missing {what}")]
    MissingField { line: usize, what: &'static str },
    #[error(
        "line {line}: LUT size {size} lists {count} delays; give 1 (uniform) or {size} (one per pin)"
    )]
    DelayCount {
        line: usize,
        size: usize,
        count: usize,
    },
    #[error(
        "line {line}: pin {pin} of LUT size {size} has delay {delay}; pin delays must be positive"
    )]
    NonPositiveDelay {
        line: usize,
        size: usize,
        pin: usize,
        delay: f32,
    },
    #[error(
        "line {line}: pin {pin} of LUT size {size} has delay {delay}, below pin {previous_pin}'s {previous}; pin delays must be non-decreasing"
    )]
    DecreasingDelay {
        line: usize,
        size: usize,
        pin: usize,
        delay: f32,
        previous_pin: usize,
        previous: f32,
    },
    #[error("line {line}: box `{name}` white-box flag is `{found}`; it must be 0 or 1")]
    InvalidBoxFlag {
        line: usize,
        name: String,
        found: String,
    },
    #[error(
        "line {line}: box `{name}` needs {expected} delay entries (inputs x outputs) but the file ends after {found}"
    )]
    BoxDelaysTruncated {
        line: usize,
        name: String,
        expected: usize,
        found: usize,
    },
}

impl LibraryError {
    pub fn line(&self) -> usize {
        match *self {
            LibraryError::EmptyLutLibrary { line }
            | LibraryError::SizeOutOfOrder { line, .. }
            | LibraryError::SizeAboveCutCapacity { line, .. }
            | LibraryError::InvalidNumber { line, .. }
            | LibraryError::MissingField { line, .. }
            | LibraryError::DelayCount { line, .. }
            | LibraryError::NonPositiveDelay { line, .. }
            | LibraryError::DecreasingDelay { line, .. }
            | LibraryError::InvalidBoxFlag { line, .. }
            | LibraryError::BoxDelaysTruncated { line, .. } => line,
        }
    }
}

pub(crate) fn parse_number<T: std::str::FromStr>(
    token: &str,
    line: usize,
    what: &'static str,
) -> Result<T, LibraryError> {
    token.parse().map_err(|_| LibraryError::InvalidNumber {
        line,
        what,
        found: token.to_owned(),
    })
}

impl LutLibrary {
    pub fn parse(text: &str) -> Result<LutLibrary, LibraryError> {
        let mut entries = Vec::new();
        let mut last_line = 1;
        for (index, raw) in text.lines().enumerate() {
            let line = index + 1;
            last_line = line;
            let content = raw.split('#').next().unwrap_or("");
            let mut tokens = content.split_ascii_whitespace();
            let Some(size_token) = tokens.next() else {
                continue;
            };
            let expected = entries.len() + 1;
            if size_token.parse::<usize>().ok() != Some(expected) {
                return Err(LibraryError::SizeOutOfOrder {
                    line,
                    found: size_token.to_owned(),
                    expected,
                });
            }
            let size = expected;
            if size > MAX_CUT_SIZE {
                return Err(LibraryError::SizeAboveCutCapacity {
                    line,
                    size,
                    max: MAX_CUT_SIZE,
                });
            }
            let area: f32 = parse_number(
                tokens.next().ok_or(LibraryError::MissingField {
                    line,
                    what: "the LUT area",
                })?,
                line,
                "a LUT area",
            )?;
            let delays: Vec<f32> = tokens
                .map(|t| parse_number(t, line, "a pin delay"))
                .collect::<Result<_, _>>()?;
            let pin_delays = match delays.len() {
                1 => PinDelays::Uniform(delays[0]),
                count if count == size => {
                    for (pin, &delay) in delays.iter().enumerate() {
                        if delay <= 0.0 {
                            return Err(LibraryError::NonPositiveDelay {
                                line,
                                size,
                                pin,
                                delay,
                            });
                        }
                        if pin > 0 && delays[pin - 1] > delay {
                            return Err(LibraryError::DecreasingDelay {
                                line,
                                size,
                                pin,
                                delay,
                                previous_pin: pin - 1,
                                previous: delays[pin - 1],
                            });
                        }
                    }
                    PinDelays::PerPin(delays)
                }
                count => return Err(LibraryError::DelayCount { line, size, count }),
            };
            entries.push(LutEntry { area, pin_delays });
        }
        if entries.is_empty() {
            return Err(LibraryError::EmptyLutLibrary { line: last_line });
        }
        Ok(LutLibrary {
            entries,
            pairing: None,
        })
    }

    /// Builds a LUT library programmatically from entries for sizes `1..=entries.len()`.
    pub fn from_entries(entries: Vec<LutEntry>) -> Result<LutLibrary, LibraryError> {
        if entries.is_empty() {
            return Err(LibraryError::EmptyLutLibrary { line: 1 });
        }
        if entries.len() > MAX_CUT_SIZE {
            return Err(LibraryError::SizeAboveCutCapacity {
                line: entries.len(),
                size: entries.len(),
                max: MAX_CUT_SIZE,
            });
        }
        for (idx, entry) in entries.iter().enumerate() {
            let size = idx + 1;
            let line = size;
            match &entry.pin_delays {
                PinDelays::Uniform(d) => {
                    if *d <= 0.0 {
                        return Err(LibraryError::NonPositiveDelay {
                            line,
                            size,
                            pin: 0,
                            delay: *d,
                        });
                    }
                }
                PinDelays::PerPin(delays) => {
                    if delays.len() != size {
                        return Err(LibraryError::DelayCount {
                            line,
                            size,
                            count: delays.len(),
                        });
                    }
                    for (pin, &delay) in delays.iter().enumerate() {
                        if delay <= 0.0 {
                            return Err(LibraryError::NonPositiveDelay {
                                line,
                                size,
                                pin,
                                delay,
                            });
                        }
                        if pin > 0 && delays[pin - 1] > delay {
                            return Err(LibraryError::DecreasingDelay {
                                line,
                                size,
                                pin,
                                delay,
                                previous_pin: pin - 1,
                                previous: delays[pin - 1],
                            });
                        }
                    }
                }
            }
        }
        Ok(LutLibrary {
            entries,
            pairing: None,
        })
    }

    /// Unit-area, unit-delay library for standard K-LUTs of sizes `1..=max_lut_size`.
    pub fn uniform(max_lut_size: usize) -> Result<LutLibrary, LibraryError> {
        let entries = (0..max_lut_size)
            .map(|_| LutEntry {
                area: 1.0,
                pin_delays: PinDelays::Uniform(1.0),
            })
            .collect();
        LutLibrary::from_entries(entries)
    }

    /// Library for a fracturable LUT of size `max_lut_size` that can fracture into
    /// sub-LUTs of at most `sub_lut_size` inputs with relative area `sub_lut_area`.
    pub fn fracturable(
        max_lut_size: usize,
        sub_lut_size: usize,
        sub_lut_area: f32,
    ) -> Result<LutLibrary, LibraryError> {
        let entries = (1..=max_lut_size)
            .map(|size| LutEntry {
                area: if size <= sub_lut_size {
                    sub_lut_area
                } else {
                    1.0
                },
                pin_delays: PinDelays::Uniform(1.0),
            })
            .collect();
        LutLibrary::from_entries(entries)
    }

    /// Unit-area, unit-delay library whose LUTs of at most `rule.max_leaves` inputs cost
    /// `rule.paired_area` when the mapper finds a sibling LUT that fits `rule`.
    ///
    /// # Panics
    /// If `rule` admits no pair within `max_lut_size` or `paired_area` is outside `(0, 1]`.
    pub fn dual_output(max_lut_size: usize, rule: PairRule) -> Result<LutLibrary, LibraryError> {
        assert!(
            (1..=max_lut_size).contains(&rule.max_leaves) && rule.max_union >= rule.max_leaves,
            "pair rule {rule:?} does not fit LUTs of at most {max_lut_size} inputs"
        );
        assert!(
            rule.paired_area > 0.0 && rule.paired_area <= 1.0,
            "paired area {} must lie in (0, 1]",
            rule.paired_area
        );
        let mut library = LutLibrary::uniform(max_lut_size)?;
        library.pairing = Some(rule);
        Ok(library)
    }

    pub fn pairing(&self) -> Option<PairRule> {
        self.pairing
    }

    /// Replaces the delays of every size, keeping areas and the pair rule.
    /// Fails as [`LutLibrary::from_entries`] does.
    ///
    /// # Panics
    /// If `delays` does not hold one entry per size `1..=max_lut_size()`.
    pub fn with_pin_delays(self, delays: Vec<PinDelays>) -> Result<LutLibrary, LibraryError> {
        assert_eq!(
            delays.len(),
            self.entries.len(),
            "one delay entry per LUT size"
        );
        let entries = self
            .entries
            .into_iter()
            .zip(delays)
            .map(|(entry, pin_delays)| LutEntry {
                area: entry.area,
                pin_delays,
            })
            .collect();
        let mut library = LutLibrary::from_entries(entries)?;
        library.pairing = self.pairing;
        Ok(library)
    }

    pub fn max_lut_size(&self) -> usize {
        self.entries.len()
    }

    /// # Panics
    /// If `size` is outside `1..=max_lut_size()`.
    pub fn entry(&self, size: usize) -> &LutEntry {
        assert!(
            (1..=self.max_lut_size()).contains(&size),
            "LUT size {size} is outside the library's 1..={}",
            self.max_lut_size()
        );
        &self.entries[size - 1]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case::yosys_k6(
        "1 1.00 1.00\n2 1.00 1.00\n3 1.00 1.00\n4 1.00 1.00\n5 1.00 1.00\n6 1.00 1.00\n",
        Ok(6)
    )]
    #[case::per_pin("1 1 1\n2 1 1 2\n", Ok(2))]
    #[case::gap("1 1 1\n3 1 1\n", Err(2))]
    #[case::decreasing("1 1 1\n2 1 2 1\n", Err(2))]
    #[case::wrong_count("1 1 1\n2 1 1 1 1\n", Err(2))]
    #[case::comment_and_blank("# unit\n\n1 1 1\n2 1 1\n", Ok(2))]
    fn lut_library_cases(#[case] text: &str, #[case] expected: Result<usize, usize>) {
        let result = LutLibrary::parse(text)
            .map(|lib| lib.max_lut_size())
            .map_err(|e| e.line());
        assert_eq!(result, expected);
    }

    const FLUT5: PairRule = PairRule {
        max_leaves: 4,
        max_union: 6,
        paired_area: 0.5,
    };

    #[rstest]
    #[case::flut5(4, FLUT5, true)]
    #[case::leaves_above_lut_size(4, PairRule { max_leaves: 5, ..FLUT5 }, false)]
    #[case::union_below_leaves(4, PairRule { max_union: 3, ..FLUT5 }, false)]
    #[case::zero_paired_area(4, PairRule { paired_area: 0.0, ..FLUT5 }, false)]
    #[case::paired_area_above_one(4, PairRule { paired_area: 1.5, ..FLUT5 }, false)]
    fn dual_output_rule_cases(
        #[case] max_lut_size: usize,
        #[case] rule: PairRule,
        #[case] accepted: bool,
    ) {
        let built = std::panic::catch_unwind(|| {
            LutLibrary::dual_output(max_lut_size, rule).expect("sizes are within cut capacity")
        });
        let pairing = built.ok().map(|library| library.pairing());
        assert_eq!(pairing, accepted.then_some(Some(rule)));
    }

    #[test]
    fn rejects_lut_size_above_cut_capacity() {
        let text: String = (1..=17).map(|k| format!("{k} 1 1\n")).collect();
        assert_eq!(LutLibrary::parse(&text).unwrap_err().line(), 17);
    }
}
