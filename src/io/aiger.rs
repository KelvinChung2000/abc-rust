//! Binary AIGER with the XAIG extension sections that Yosys `abc9` exchanges with ABC.
//!
//! The layout follows Yosys 0.68 `backends/aiger/xaiger.cc` (writer) and
//! `frontends/aiger/aigerparse.cc` (reader of the mapped result); the meaning of each section
//! follows Gia_AigerReadFromMemory and Gia_AigerWrite (giaAiger.c).

use thiserror::Error;

use crate::aig::dup::{copy_lit, start_values};
use crate::aig::strash::strash_and_cleanup;
use crate::aig::{Aig, Lit, Node, Var};
use crate::design::{ClockDomain, Design, DesignError, FlopInit, ObjIdMap, SpecLit};
use crate::io::BoxLibrary;
use crate::map::{Lut, LutMapping};
use crate::tim::{TIM_ETERNITY, TimError, TimingManager};

#[derive(Clone, Debug)]
pub struct Xaig {
    /// The AIG as stored, not strashed, with the timing manager of `h`, `i` and `o`, the box
    /// AIG of `a` and the flop data of `r` and `s`.
    pub design: Design,
    pub mapping: Option<LutMapping>,
    pub model_name: Option<String>,
    /// The `y` section, rows `0..=M` on the AIGER vars and row `M + 1 + k` on CO `k`.
    pub obj_id_map: Option<ObjIdMap>,
    /// The literal of each AIGER var of the file in `design`'s AIG.
    pub file_lits: Vec<Lit>,
}

#[derive(Error, Clone, PartialEq, Eq, Debug)]
pub enum AigerError {
    #[error("byte {offset}: file ends while reading {expected}")]
    UnexpectedEof {
        offset: usize,
        expected: &'static str,
    },
    #[error(
        "byte {offset}: header `{found}` is not `aig M I L O A`; only binary AIGER is supported"
    )]
    InvalidHeader { offset: usize, found: String },
    #[error(
        "byte {offset}: header declares L = {latches} latches but abc-rust accepts only L = 0; XAIG flops are Tim PIs and POs described by the `r` and `s` sections"
    )]
    Latches { offset: usize, latches: u32 },
    #[error(
        "byte {offset}: header M = {max_var} does not equal I + A = {inputs} + {ands}; binary AIGER numbers ANDs right after the inputs"
    )]
    MaxVarMismatch {
        offset: usize,
        max_var: u32,
        inputs: u32,
        ands: u32,
    },
    #[error("byte {offset}: expected a decimal {expected}, found `{found}`")]
    InvalidNumber {
        offset: usize,
        expected: &'static str,
        found: String,
    },
    #[error("byte {offset}: CO literal {literal} exceeds the largest literal {max} allowed by M")]
    CoLiteralOutOfRange {
        offset: usize,
        literal: u32,
        max: u32,
    },
    #[error(
        "byte {offset}: AND with lhs {lhs} has delta0 = {delta0}, delta1 = {delta1}, which do not give lhs > rhs0 >= rhs1 >= 0"
    )]
    InvalidAndDelta {
        offset: usize,
        lhs: u32,
        delta0: u32,
        delta1: u32,
    },
    #[error("byte {offset}: AND delta varint is longer than 5 bytes")]
    VarintOverflow { offset: usize },
    #[error(
        "byte {offset}: expected the `c` byte that starts the extension sections, found {found:#04x}"
    )]
    MissingComment { offset: usize, found: u8 },
    #[error(
        "byte {offset}: section `{section}` declares {length} payload bytes but only {available} remain"
    )]
    SectionTruncated {
        offset: usize,
        section: char,
        length: u32,
        available: usize,
    },
    #[error("byte {offset}: `y` section length is {length} bytes but 4 * (M + 1 + O) = {expected}")]
    ObjIdMapLength {
        offset: usize,
        length: u32,
        expected: u64,
    },
    #[error("byte {offset}: section `{section}` appears twice")]
    DuplicateSection { offset: usize, section: char },
    #[error("byte {offset}: `h` section version is {version}; only version 1 is defined")]
    HierarchyVersion { offset: usize, version: u32 },
    #[error(
        "byte {offset}: `h` section length is {length} bytes, room for boxNum = {fits}; boxNum = {box_num} needs {expected}"
    )]
    HierarchyLength {
        offset: usize,
        length: u32,
        fits: u32,
        box_num: u32,
        expected: u64,
    },
    #[error("byte {offset}: `h` section {field} = {value} disagrees with {reference} = {expected}")]
    HierarchyCount {
        offset: usize,
        field: &'static str,
        value: u32,
        reference: &'static str,
        expected: u32,
    },
    #[error(
        "byte {offset}: `i` section length is {length} bytes but 4 * piNum = 4 * {pi_num} = {expected}"
    )]
    ArrivalLength {
        offset: usize,
        length: u32,
        pi_num: u32,
        expected: u64,
    },
    #[error("byte {offset}: `h` section: {source}")]
    Hierarchy {
        offset: usize,
        #[source]
        source: TimError,
    },
    #[error(
        "byte {offset}: `o` section length is {length} bytes but 4 * poNum = 4 * {po_num} = {expected}"
    )]
    RequiredLength {
        offset: usize,
        length: u32,
        po_num: u32,
        expected: u64,
    },
    #[error(
        "byte {offset}: `{section}` section length is {length} bytes but {count} entries need {expected}"
    )]
    RegisterLength {
        offset: usize,
        section: char,
        length: u32,
        count: u32,
        expected: u64,
    },
    #[error("byte {offset}: `s` section gives flop {flop} the init {value}; only 0, 1 and 2 exist")]
    InvalidFlopInit {
        offset: usize,
        flop: usize,
        value: u32,
    },
    #[error("byte {offset}: `a` section: {source}")]
    BoxAig {
        offset: usize,
        #[source]
        source: Box<AigerError>,
    },
    #[error(
        "{boxes} boxes have one input and one output but `s` has {inits} inits; ABC reads one init per such box"
    )]
    InitFlipBoxes { boxes: usize, inits: usize },
    #[error("{0}")]
    Design(#[from] DesignError),
    #[error(
        "byte {offset}: `m` section declares {length} bytes but its LUT records occupy {consumed}"
    )]
    MappingLength {
        offset: usize,
        length: u32,
        consumed: usize,
    },
    #[error("byte {offset}: `m` section names var {var}, which exceeds M = {max_var}")]
    MappingVarOutOfRange {
        offset: usize,
        var: u32,
        max_var: u32,
    },
    #[error("byte {offset}: `n` section model name is not valid UTF-8")]
    InvalidModelName { offset: usize },
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn byte(&mut self, expected: &'static str) -> Result<u8, AigerError> {
        let b = self.peek().ok_or(AigerError::UnexpectedEof {
            offset: self.pos,
            expected,
        })?;
        self.pos += 1;
        Ok(b)
    }

    fn take(&mut self, n: usize, expected: &'static str) -> Result<&'a [u8], AigerError> {
        if self.bytes.len() - self.pos < n {
            return Err(AigerError::UnexpectedEof {
                offset: self.bytes.len(),
                expected,
            });
        }
        let slice = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn line(&mut self, expected: &'static str) -> Result<&'a [u8], AigerError> {
        let rest = &self.bytes[self.pos..];
        let end = rest
            .iter()
            .position(|&b| b == b'\n')
            .ok_or(AigerError::UnexpectedEof {
                offset: self.bytes.len(),
                expected,
            })?;
        self.pos += end + 1;
        Ok(&rest[..end])
    }

    fn be_u32(&mut self, expected: &'static str) -> Result<u32, AigerError> {
        let b = self.take(4, expected)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn varint(&mut self) -> Result<u32, AigerError> {
        let start = self.pos;
        let mut value: u64 = 0;
        for shift in (0..35).step_by(7) {
            let b = self.byte("an AND delta")?;
            value |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return u32::try_from(value)
                    .map_err(|_| AigerError::VarintOverflow { offset: start });
            }
        }
        Err(AigerError::VarintOverflow { offset: start })
    }
}

fn parse_decimal(text: &[u8], offset: usize, expected: &'static str) -> Result<u32, AigerError> {
    std::str::from_utf8(text)
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(|| AigerError::InvalidNumber {
            offset,
            expected,
            found: String::from_utf8_lossy(text).into_owned(),
        })
}

struct Header {
    max_var: u32,
    inputs: u32,
    outputs: u32,
    ands: u32,
}

fn read_header(cur: &mut Cursor) -> Result<Header, AigerError> {
    let offset = cur.pos;
    let line = cur.line("the header line")?;
    let text = String::from_utf8_lossy(line).into_owned();
    let fields: Vec<&str> = text.split_ascii_whitespace().collect();
    if fields.len() != 6 || fields[0] != "aig" {
        return Err(AigerError::InvalidHeader {
            offset,
            found: text.clone(),
        });
    }
    let numbers: Vec<u32> = fields[1..]
        .iter()
        .map(|f| {
            f.parse::<u32>().map_err(|_| AigerError::InvalidHeader {
                offset,
                found: text.clone(),
            })
        })
        .collect::<Result<_, _>>()?;
    let [max_var, inputs, latches, outputs, ands] = numbers[..] else {
        unreachable!("header has five numbers")
    };
    if latches > 0 {
        return Err(AigerError::Latches { offset, latches });
    }
    if u64::from(max_var) != u64::from(inputs) + u64::from(ands) {
        return Err(AigerError::MaxVarMismatch {
            offset,
            max_var,
            inputs,
            ands,
        });
    }
    Ok(Header {
        max_var,
        inputs,
        outputs,
        ands,
    })
}

/// The Tim PI and PO counts of an `h` section.
#[derive(Clone, Copy)]
struct HierarchyCounts {
    pi_num: u32,
    po_num: u32,
}

/// Checks the `h` fields that the AIGER header fixes and the payload length that boxNum fixes;
/// Tim_ManLoad reads the rest.
fn check_hierarchy(
    payload: &[u8],
    offset: usize,
    length: u32,
    header: &Header,
) -> Result<HierarchyCounts, AigerError> {
    let mut cur = Cursor {
        bytes: payload,
        pos: 0,
    };
    let version = cur.be_u32("`h` version")?;
    if version != 1 {
        return Err(AigerError::HierarchyVersion { offset, version });
    }
    let ci_num = cur.be_u32("`h` ciNum")?;
    let co_num = cur.be_u32("`h` coNum")?;
    let pi_num = cur.be_u32("`h` piNum")?;
    let po_num = cur.be_u32("`h` poNum")?;
    let box_num = cur.be_u32("`h` boxNum")?;
    let expected = 24 + 16 * u64::from(box_num);
    if u64::from(length) != expected {
        return Err(AigerError::HierarchyLength {
            offset,
            length,
            fits: (length - 24) / 16,
            box_num,
            expected,
        });
    }
    let checks = [
        ("ciNum", ci_num, "header I", header.inputs),
        ("coNum", co_num, "header O", header.outputs),
    ];
    for (field, value, reference, expected) in checks {
        if value != expected {
            return Err(AigerError::HierarchyCount {
                offset,
                field,
                value,
                reference,
                expected,
            });
        }
    }
    Ok(HierarchyCounts { pi_num, po_num })
}

/// The native-endian floats of an `i` or `o` payload, as ABC's `memcpy` reads them.
fn read_floats(payload: &[u8]) -> Vec<f32> {
    payload
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

/// The entries of an `r` or `s` payload: a count followed by that many words.
fn read_register_words(
    payload: &[u8],
    offset: usize,
    section: char,
    length: u32,
) -> Result<Vec<u32>, AigerError> {
    let mut cur = Cursor {
        bytes: payload,
        pos: 0,
    };
    let count = cur.be_u32("a register count")?;
    let expected = 4 * (u64::from(count) + 1);
    if u64::from(length) != expected {
        return Err(AigerError::RegisterLength {
            offset,
            section,
            length,
            count,
            expected,
        });
    }
    (0..count).map(|_| cur.be_u32("a register entry")).collect()
}

/// The init-1 transformation of Gia_AigerReadFromMemory (giaAiger.c). Every box with one input
/// and one output counts as the next register box; when its init is 1, its output CI is
/// complemented in every fanin that reads it and its input CO is complemented. All inits
/// become 0.
fn flip_init_one(
    aig: &Aig,
    timing: &TimingManager,
    inits: &mut [FlopInit],
) -> Result<(Aig, Vec<Lit>), AigerError> {
    let reg_boxes: Vec<_> = timing
        .boxes()
        .iter()
        .filter(|b| b.inputs == 1 && b.outputs == 1)
        .collect();
    if reg_boxes.len() > inits.len() {
        return Err(AigerError::InitFlipBoxes {
            boxes: reg_boxes.len(),
            inits: inits.len(),
        });
    }
    let mut flip_ci = vec![false; aig.cis().len()];
    let mut flip_co = vec![false; aig.cos().len()];
    for (b, &init) in reg_boxes.iter().zip(inits.iter()) {
        if init == FlopInit::One {
            flip_ci[b.output_first] = true;
            flip_co[b.input_first] = true;
        }
    }
    let mut values = start_values(aig.num_vars());
    let mut flipped = Aig::new();
    for (&ci, &flip) in aig.cis().iter().zip(&flip_ci) {
        values[ci.index()] = Some(flipped.add_ci().not_cond(flip));
    }
    for var in aig.and_vars() {
        let Node::And { fanin0, fanin1 } = aig.node(var) else {
            unreachable!("and_vars yields AND nodes")
        };
        let lit = flipped.add_and(copy_lit(&values, fanin0), copy_lit(&values, fanin1));
        values[var.index()] = Some(lit);
    }
    for (&co, &flip) in aig.cos().iter().zip(&flip_co) {
        flipped.add_co(copy_lit(&values, co).not_cond(flip));
    }
    inits.fill(FlopInit::Zero);
    let file_lits = values
        .into_iter()
        .map(|value| value.expect("every var is copied"))
        .collect();
    Ok((flipped, file_lits))
}

fn read_mapping(
    payload: &[u8],
    offset: usize,
    length: u32,
    max_var: u32,
) -> Result<LutMapping, AigerError> {
    let mut cur = Cursor {
        bytes: payload,
        pos: 0,
    };
    let var = |cur: &mut Cursor, what: &'static str| -> Result<Var, AigerError> {
        let at = offset + 5 + cur.pos;
        let v = cur.be_u32(what)?;
        if v > max_var {
            return Err(AigerError::MappingVarOutOfRange {
                offset: at,
                var: v,
                max_var,
            });
        }
        Ok(Var::from_index(v as usize))
    };
    let lut_num = cur.be_u32("`m` lutNum")?;
    let _lut_size = cur.be_u32("`m` lutSize")?;
    let mut luts = Vec::with_capacity(lut_num as usize);
    for _ in 0..lut_num {
        let root = var(&mut cur, "`m` LUT root")?;
        let count = cur.be_u32("`m` leaf count")?;
        let mut leaves = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let leaf = var(&mut cur, "`m` LUT leaf")?;
            // A leaf of 0 is a constant input; Yosys drops it too (aigerparse.cc, nodeID == 0).
            if leaf != Var::CONST {
                leaves.push(leaf);
            }
        }
        luts.push(Lut { root, leaves });
    }
    if cur.pos != payload.len() {
        return Err(AigerError::MappingLength {
            offset,
            length,
            consumed: cur.pos,
        });
    }
    Ok(LutMapping { luts })
}

fn read_obj_id_map(
    payload: &[u8],
    offset: usize,
    length: u32,
    header: &Header,
) -> Result<ObjIdMap, AigerError> {
    let num_vars = header.max_var as usize + 1;
    let expected = 4 * (num_vars as u64 + u64::from(header.outputs));
    if u64::from(length) != expected {
        return Err(AigerError::ObjIdMapLength {
            offset,
            length,
            expected,
        });
    }
    let mut rows: Vec<Option<SpecLit>> = payload
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&word| SpecLit::from_raw(u32::from_ne_bytes(word)))
        .collect();
    let cos = rows.split_off(num_vars);
    Ok(ObjIdMap { vars: rows, cos })
}

/// Port of Gia_AigerReadFromMemory (giaAiger.c) for the sections an XAIG uses, without the
/// structural hashing: callers apply [`strash_and_cleanup`] as `&read` does. `library` is the
/// `read_box` library that Tim_ManCreate takes (`Abc_FrameReadLibBox`).
pub fn read_xaig(bytes: &[u8], library: Option<&BoxLibrary>) -> Result<Xaig, AigerError> {
    let mut cur = Cursor { bytes, pos: 0 };
    let header = read_header(&mut cur)?;
    let max_lit = 2 * header.max_var + 1;

    let mut aig = Aig::new();
    for _ in 0..header.inputs {
        aig.add_ci();
    }
    let mut co_lits = Vec::with_capacity(header.outputs as usize);
    for _ in 0..header.outputs {
        let offset = cur.pos;
        let literal = parse_decimal(cur.line("a CO literal")?, offset, "CO literal")?;
        if literal > max_lit {
            return Err(AigerError::CoLiteralOutOfRange {
                offset,
                literal,
                max: max_lit,
            });
        }
        co_lits.push(Lit::from_raw(literal));
    }
    for i in 0..header.ands {
        let offset = cur.pos;
        let lhs = 2 * (header.inputs + 1 + i);
        let delta0 = cur.varint()?;
        let delta1 = cur.varint()?;
        let invalid = AigerError::InvalidAndDelta {
            offset,
            lhs,
            delta0,
            delta1,
        };
        if delta0 == 0 {
            return Err(invalid);
        }
        let rhs0 = lhs.checked_sub(delta0).ok_or(invalid.clone())?;
        let rhs1 = rhs0.checked_sub(delta1).ok_or(invalid)?;
        aig.add_and(Lit::from_raw(rhs0), Lit::from_raw(rhs1));
    }
    for lit in co_lits {
        aig.add_co(lit);
    }

    while matches!(cur.peek(), Some(b'i' | b'l' | b'o' | b'b')) {
        cur.line("a symbol table line")?;
    }
    let offset = cur.pos;
    let found = cur.byte("the `c` byte")?;
    if found != b'c' {
        return Err(AigerError::MissingComment { offset, found });
    }
    if cur.peek() == Some(b'\n') {
        cur.pos += 1;
    }

    let mut hierarchy = None;
    let mut arrivals = None;
    let mut requireds = None;
    let mut box_aig = None;
    let mut reg_classes = None;
    let mut reg_inits = None;
    let mut mapping = None;
    let mut model_name = None;
    let mut obj_id_map = None;
    while let Some(letter) = cur.peek() {
        let offset = cur.pos;
        let section = char::from(letter);
        if !matches!(
            letter,
            b'a' | b'h' | b'i' | b'm' | b'n' | b'o' | b'r' | b's' | b'y'
        ) {
            // Anything else starts the free comment text that ends the file.
            break;
        }
        cur.pos += 1;
        let length = cur.be_u32("a section length")?;
        let available = bytes.len() - cur.pos;
        if length as usize > available {
            return Err(AigerError::SectionTruncated {
                offset,
                section,
                length,
                available,
            });
        }
        let payload = cur.take(length as usize, "a section payload")?;
        let duplicate = AigerError::DuplicateSection { offset, section };
        let first = match letter {
            b'a' => box_aig.is_none(),
            b'h' => hierarchy.is_none(),
            b'i' => arrivals.is_none(),
            b'm' => mapping.is_none(),
            b'n' => model_name.is_none(),
            b'o' => requireds.is_none(),
            b'r' => reg_classes.is_none(),
            b's' => reg_inits.is_none(),
            b'y' => obj_id_map.is_none(),
            _ => unreachable!("section letters are filtered above"),
        };
        if !first {
            return Err(duplicate);
        }
        match letter {
            b'a' => {
                let extra = read_xaig(payload, library).map_err(|source| AigerError::BoxAig {
                    offset,
                    source: Box::new(source),
                })?;
                box_aig = Some(strash_and_cleanup(extra.design.aig()));
            }
            b'h' => {
                let counts = check_hierarchy(payload, offset, length, &header)?;
                hierarchy = Some((payload, offset, counts));
            }
            b'i' => arrivals = Some((payload, offset, length)),
            b'm' => mapping = Some(read_mapping(payload, offset, length, header.max_var)?),
            b'n' => {
                let trimmed = payload.strip_suffix(b"\0").unwrap_or(payload);
                let name = std::str::from_utf8(trimmed)
                    .map_err(|_| AigerError::InvalidModelName { offset })?;
                model_name = Some(name.to_owned());
            }
            b'o' => requireds = Some((payload, offset, length)),
            b'r' => {
                let words = read_register_words(payload, offset, section, length)?;
                reg_classes = Some(words.into_iter().map(ClockDomain).collect::<Vec<_>>());
            }
            b's' => {
                let words = read_register_words(payload, offset, section, length)?;
                let inits = words
                    .into_iter()
                    .enumerate()
                    .map(|(flop, value)| {
                        FlopInit::from_raw(value).ok_or(AigerError::InvalidFlopInit {
                            offset,
                            flop,
                            value,
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                reg_inits = Some(inits);
            }
            b'y' => obj_id_map = Some(read_obj_id_map(payload, offset, length, &header)?),
            _ => unreachable!("section letters are filtered above"),
        }
    }

    // Without `h`, ABC frees the `i` and `o` times unused; their lengths are still checked.
    let counts = hierarchy.as_ref().map_or(
        HierarchyCounts {
            pi_num: header.inputs,
            po_num: header.outputs,
        },
        |&(_, _, counts)| counts,
    );
    let arrivals = match arrivals {
        Some((payload, offset, length)) => {
            let expected = 4 * u64::from(counts.pi_num);
            if u64::from(length) != expected {
                return Err(AigerError::ArrivalLength {
                    offset,
                    length,
                    pi_num: counts.pi_num,
                    expected,
                });
            }
            read_floats(payload)
        }
        None => Vec::new(),
    };
    let requireds = match requireds {
        Some((payload, offset, length)) => {
            let expected = 4 * u64::from(counts.po_num);
            if u64::from(length) != expected {
                return Err(AigerError::RequiredLength {
                    offset,
                    length,
                    po_num: counts.po_num,
                    expected,
                });
            }
            // The writer stores TIM_ETERNITY as -1.
            read_floats(payload)
                .into_iter()
                .map(|r| if r < 0.0 { TIM_ETERNITY } else { r })
                .collect()
        }
        None => Vec::new(),
    };
    let timing = hierarchy
        .map(|(payload, offset, _)| {
            TimingManager::load(payload, library, &arrivals, &requireds)
                .map_err(|source| AigerError::Hierarchy { offset, source })
        })
        .transpose()?;
    let mut file_lits: Vec<Lit> = (0..aig.num_vars())
        .map(|index| Lit::new(Var::from_index(index), false))
        .collect();
    let reg_box_num = reg_classes.as_ref().map_or(0, Vec::len);
    if let Some(timing) = &timing
        && let Some(inits) = reg_inits.as_mut()
        && reg_box_num > 0
        && inits.len() == reg_box_num
        && inits.contains(&FlopInit::One)
    {
        // A count mismatch, where ABC asserts, is left to Design::new.
        (aig, file_lits) = flip_init_one(&aig, timing, inits)?;
    }
    let design = Design::new(aig, timing, box_aig, reg_classes, reg_inits)?;
    Ok(Xaig {
        design,
        mapping,
        model_name,
        obj_id_map,
        file_lits,
    })
}

fn push_varint(out: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        out.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// The header, CO literals and binary ANDs of an AIG with no latches, as
/// Gia_AigerWriteIntoMemoryStr (giaAiger.c) lays them out, and the AIGER var of each AIG var.
/// CIs are renumbered to vars `1..=I` in `aig.cis()` order and ANDs follow in ascending var
/// order, so every AND satisfies `lhs > rhs0 >= rhs1`.
fn aiger_body(aig: &Aig) -> (Vec<u8>, Vec<u32>) {
    let mut renumber = vec![u32::MAX; aig.num_vars()];
    renumber[Var::CONST.index()] = 0;
    let mut next = 1u32;
    for ci in aig.cis() {
        renumber[ci.index()] = next;
        next += 1;
    }
    for var in aig.and_vars() {
        renumber[var.index()] = next;
        next += 1;
    }
    let map_lit = |lit: Lit| -> u32 {
        let var = renumber[lit.var().index()];
        debug_assert_ne!(var, u32::MAX, "every var is renumbered before use");
        2 * var + u32::from(lit.is_complemented())
    };

    let inputs = aig.cis().len() as u32;
    let ands = aig.num_ands() as u32;
    let mut out = Vec::new();
    out.extend_from_slice(
        format!(
            "aig {} {} 0 {} {}\n",
            inputs + ands,
            inputs,
            aig.cos().len(),
            ands
        )
        .as_bytes(),
    );
    for &co in aig.cos() {
        out.extend_from_slice(format!("{}\n", map_lit(co)).as_bytes());
    }
    for var in aig.and_vars() {
        let Node::And { fanin0, fanin1 } = aig.node(var) else {
            unreachable!("and_vars yields AND nodes")
        };
        let lhs = 2 * renumber[var.index()];
        let (a, b) = (map_lit(fanin0), map_lit(fanin1));
        let (rhs0, rhs1) = if a >= b { (a, b) } else { (b, a) };
        push_varint(&mut out, lhs - rhs0);
        push_varint(&mut out, rhs0 - rhs1);
    }
    (out, renumber)
}

/// Writes binary AIGER in the form Yosys `read_aiger -xaiger` accepts, with the sections of
/// Gia_AigerWriteS (giaAiger.c) in its order: the box AIG (`a`), the PI arrivals (`i`) when one
/// is non-zero, the PO required times (`o`, `TIM_ETERNITY` as -1) when one is finite, the
/// hierarchy (`h`), the mapping (`m`), the flop classes and inits (`r`, `s`) and the object ID
/// mapping (`y`).
///
/// # Panics
/// If a LUT names `Var::CONST`, which [`LutMapping::validate`] rules out, or `obj_id_map` does
/// not cover the vars and COs of the design.
pub fn write_mapped_aiger(
    design: &Design,
    mapping: &LutMapping,
    obj_id_map: Option<&ObjIdMap>,
) -> Vec<u8> {
    let (mut out, renumber) = aiger_body(design.aig());
    out.push(b'c');
    if let Some(box_aig) = design.box_aig() {
        let (mut payload, _) = aiger_body(box_aig);
        payload.extend_from_slice(b"c\n");
        push_section(&mut out, b'a', &payload);
    }
    if let Some(timing) = design.timing() {
        // Tim_ManGetArrTimes and Tim_ManGetReqTimes with no GIA registers.
        let arrivals: Vec<f32> = timing.cis()[..timing.pi_num()]
            .iter()
            .map(|obj| obj.arrival)
            .collect();
        if arrivals.iter().any(|&arrival| arrival != 0.0) {
            push_section(&mut out, b'i', &float_payload(&arrivals));
        }
        let requireds: Vec<f32> = timing.cos()[timing.co_num() - timing.po_num()..]
            .iter()
            .map(|obj| obj.required)
            .collect();
        if requireds.iter().any(|&required| required != TIM_ETERNITY) {
            let written: Vec<f32> = requireds
                .iter()
                .map(|&r| if r >= TIM_ETERNITY { -1.0 } else { r })
                .collect();
            push_section(&mut out, b'o', &float_payload(&written));
        }
        push_section(&mut out, b'h', &timing.save_hierarchy());
    }

    // Yosys's reader replaces each root's $and cell while its evaluator still indexes the
    // removed cells, so a LUT's cone must never contain an earlier-written root: descending order.
    let mut luts: Vec<&Lut> = mapping.luts.iter().collect();
    luts.sort_by_key(|lut| std::cmp::Reverse(renumber[lut.root.index()]));
    let mut payload = Vec::new();
    payload.extend_from_slice(&(mapping.luts.len() as u32).to_be_bytes());
    payload.extend_from_slice(&(mapping.max_leaves() as u32).to_be_bytes());
    for lut in luts {
        payload.extend_from_slice(&renumber[lut.root.index()].to_be_bytes());
        payload.extend_from_slice(&(lut.leaves.len() as u32).to_be_bytes());
        for leaf in &lut.leaves {
            assert_ne!(*leaf, Var::CONST, "a LUT leaf is never the constant");
            payload.extend_from_slice(&renumber[leaf.index()].to_be_bytes());
        }
    }
    push_section(&mut out, b'm', &payload);
    if let Some(classes) = design.reg_classes() {
        let words: Vec<u32> = classes.iter().map(|c| c.0).collect();
        push_section(&mut out, b'r', &register_payload(&words));
    }
    if let Some(inits) = design.reg_inits() {
        let words: Vec<u32> = inits.iter().map(|i| i.raw()).collect();
        push_section(&mut out, b's', &register_payload(&words));
    }
    if let Some(map) = obj_id_map {
        push_section(
            &mut out,
            b'y',
            &obj_id_map_payload(design.aig(), &renumber, map),
        );
    }
    out
}

fn obj_id_map_payload(aig: &Aig, renumber: &[u32], map: &ObjIdMap) -> Vec<u8> {
    assert_eq!(map.vars.len(), aig.num_vars(), "one `y` row per var");
    assert_eq!(map.cos.len(), aig.cos().len(), "one `y` row per CO");
    let mut rows = vec![SpecLit::NONE_RAW; aig.num_vars()];
    for (var, entry) in map.vars.iter().enumerate() {
        rows[renumber[var] as usize] = entry.map_or(SpecLit::NONE_RAW, SpecLit::raw);
    }
    rows.extend(
        map.cos
            .iter()
            .map(|entry| entry.map_or(SpecLit::NONE_RAW, SpecLit::raw)),
    );
    rows.into_iter().flat_map(u32::to_ne_bytes).collect()
}

fn push_section(out: &mut Vec<u8>, letter: u8, payload: &[u8]) {
    out.push(letter);
    let length = u32::try_from(payload.len()).expect("section payload exceeds u32");
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(payload);
}

/// The native-endian floats ABC's `fwrite` stores in an `i` or `o` section.
fn float_payload(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn register_payload(words: &[u32]) -> Vec<u8> {
    let count = u32::try_from(words.len()).expect("register count exceeds u32");
    std::iter::once(count)
        .chain(words.iter().copied())
        .flat_map(u32::to_be_bytes)
        .collect()
}
