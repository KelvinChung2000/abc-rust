//! Port of ABC's timing manager `Tim_Man_t` (misc/tim): the box hierarchy of an XAIG, the box
//! delay tables and the arrival and required times of its terminals.
//!
//! CIs are the PIs followed by the box outputs in box order; COs are the box inputs in box order
//! followed by the POs. PIs and POs include flop outputs and inputs (the normalized GIA layout
//! of an XAIG with an `h` section).

use std::ops::Range;

use thiserror::Error;

use crate::io::BoxLibrary;

/// `TIM_DUMP_VER_NUM` (timDump.c).
const DUMP_VERSION: u32 = 1;
/// `TIM_ETERNITY` (tim.h).
pub const TIM_ETERNITY: f32 = 1e9;

#[derive(Error, Clone, PartialEq, Eq, Debug)]
pub enum TimError {
    #[error("hierarchy payload ends at byte {offset}, a 4-byte field was expected")]
    Truncated { offset: usize },
    #[error("hierarchy payload has version {found}, expected {DUMP_VERSION}")]
    Version { found: u32 },
    #[error("boxes cover {found} {terminal}s, the header declares {expected}")]
    TerminalCount {
        terminal: &'static str,
        found: usize,
        expected: usize,
    },
    #[error("box {box_index} uses library box id {id}, which the box library does not define")]
    UnknownLibraryBox { box_index: usize, id: u32 },
    #[error(
        "box {box_index} has {inputs} inputs and {outputs} outputs, library box {id} has {lib_inputs} and {lib_outputs}"
    )]
    LibraryBoxShape {
        box_index: usize,
        id: u32,
        inputs: usize,
        outputs: usize,
        lib_inputs: usize,
        lib_outputs: usize,
    },
}

/// Arrival and required time of one CI or CO (`Tim_Obj_t::timeArr`, `timeReq`).
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct TimObj {
    pub arrival: f32,
    pub required: f32,
}

impl Default for TimObj {
    /// The values Tim_ManStart (timMan.c) assigns.
    fn default() -> TimObj {
        TimObj {
            arrival: 0.0,
            required: TIM_ETERNITY,
        }
    }
}

/// Input-to-output delays of a box, row-major by output (`pDelayTable + 3`). `None` is a
/// missing arc (`-ABC_INFINITY`, `-` in the box library).
#[derive(Clone, PartialEq, Debug)]
pub struct DelayTable {
    pub inputs: usize,
    pub outputs: usize,
    pub delays: Vec<Option<f32>>,
}

impl DelayTable {
    pub fn delay(&self, output: usize, input: usize) -> Option<f32> {
        self.delays[output * self.inputs + input]
    }
}

/// One box (`Tim_Box_t`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TimBox {
    /// CO index of the first box input.
    pub input_first: usize,
    pub inputs: usize,
    /// CI index of the first box output.
    pub output_first: usize,
    pub outputs: usize,
    /// Index into [`TimingManager::delay_tables`] (`iDelayTable`).
    pub delay_table: usize,
    /// Black boxes have no logic in the box AIG and stay cut points.
    pub black: bool,
    /// Box of the original hierarchy this one descends from (`iCopy`); `None` is ABC's -1.
    pub copy: Option<usize>,
}

impl TimBox {
    /// COs of the box inputs.
    pub fn input_range(&self) -> Range<usize> {
        self.input_first..self.input_first + self.inputs
    }

    /// CIs of the box outputs.
    pub fn output_range(&self) -> Range<usize> {
        self.output_first..self.output_first + self.outputs
    }
}

/// The box pin a terminal is attached to (`iObj2Box`, `iObj2Num`).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
struct BoxPin {
    index: usize,
    pin: usize,
}

/// Port of Tim_Man_t (timInt.h).
#[derive(Clone, PartialEq, Debug)]
pub struct TimingManager {
    cis: Vec<TimObj>,
    cos: Vec<TimObj>,
    ci_pin: Vec<Option<BoxPin>>,
    co_pin: Vec<Option<BoxPin>>,
    boxes: Vec<TimBox>,
    delay_tables: Vec<Option<DelayTable>>,
}

/// A box record of the `h` section before Tim_ManCreate assigns its delay table.
struct LoadedBox {
    inputs: usize,
    outputs: usize,
    table_id: Option<u32>,
    copy: Option<usize>,
}

fn read_u32(bytes: &[u8], offset: &mut usize) -> Result<u32, TimError> {
    let field = bytes
        .get(*offset..*offset + 4)
        .ok_or(TimError::Truncated { offset: *offset })?;
    *offset += 4;
    Ok(u32::from_be_bytes(
        field.try_into().expect("slice has 4 bytes"),
    ))
}

/// `-1` in the payload is ABC's "none".
fn optional(raw: u32) -> Option<u32> {
    (raw != u32::MAX).then_some(raw)
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_optional(out: &mut Vec<u8>, value: Option<usize>) {
    put_u32(
        out,
        value.map_or(u32::MAX, |v| {
            u32::try_from(v).expect("hierarchy field exceeds u32")
        }),
    );
}

/// Size of `If_LibBox_t::vBoxes` after If_LibBoxAdd (ifLibBox.c) added every library box: the
/// vector grows to `2 * Id + 10` entries whenever an id does not fit.
fn library_slots(library: &BoxLibrary) -> usize {
    library.boxes.iter().fold(0, |size, b| {
        let id = b.id as usize;
        if id >= size { 2 * id + 10 } else { size }
    })
}

impl TimingManager {
    /// Port of Tim_ManStart (timMan.c).
    pub fn start(ci_num: usize, co_num: usize) -> TimingManager {
        TimingManager {
            cis: vec![TimObj::default(); ci_num],
            cos: vec![TimObj::default(); co_num],
            ci_pin: vec![None; ci_num],
            co_pin: vec![None; co_num],
            boxes: Vec::new(),
            delay_tables: Vec::new(),
        }
    }

    /// Tim_ManStart followed by Tim_ManCreate (timMan.c) without boxes, box library or
    /// required times.
    pub fn without_boxes(ci_num: usize, co_num: usize, arrivals: &[f32]) -> TimingManager {
        let mut manager = TimingManager::start(ci_num, co_num);
        manager.set_arrivals(arrivals);
        manager
    }

    /// Port of Tim_ManCreateBox (timBox.c). The copy is 0, as ABC's zeroed allocation leaves
    /// it. Returns the box index.
    ///
    /// # Panics
    /// If the ranges leave the CI or CO space.
    pub fn create_box(
        &mut self,
        input_first: usize,
        inputs: usize,
        output_first: usize,
        outputs: usize,
        delay_table: usize,
        black: bool,
    ) -> usize {
        assert!(
            input_first + inputs <= self.cos.len(),
            "box inputs exceed the COs"
        );
        assert!(
            output_first + outputs <= self.cis.len(),
            "box outputs exceed the CIs"
        );
        let index = self.boxes.len();
        for pin in 0..inputs {
            self.co_pin[input_first + pin] = Some(BoxPin { index, pin });
        }
        for pin in 0..outputs {
            self.ci_pin[output_first + pin] = Some(BoxPin { index, pin });
        }
        self.boxes.push(TimBox {
            input_first,
            inputs,
            output_first,
            outputs,
            delay_table,
            black,
            copy: Some(0),
        });
        index
    }

    /// Port of Tim_ManBoxSetCopy (timBox.c).
    pub fn set_box_copy(&mut self, index: usize, copy: Option<usize>) {
        self.boxes[index].copy = copy;
    }

    /// Port of Tim_ManLoad (timDump.c) with `fHieOnly = 1`, followed by Tim_ManCreate
    /// (timMan.c), as Gia_AigerReadFromMemory (giaAiger.c) runs them. `library` is the
    /// `read_box` library (`Abc_FrameReadLibBox`), `arrivals` the XAIG `i` section and
    /// `requireds` the `o` section.
    pub fn load(
        payload: &[u8],
        library: Option<&BoxLibrary>,
        arrivals: &[f32],
        requireds: &[f32],
    ) -> Result<TimingManager, TimError> {
        let mut offset = 0;
        let version = read_u32(payload, &mut offset)?;
        if version != DUMP_VERSION {
            return Err(TimError::Version { found: version });
        }
        let ci_num = read_u32(payload, &mut offset)? as usize;
        let co_num = read_u32(payload, &mut offset)? as usize;
        let pi_num = read_u32(payload, &mut offset)? as usize;
        let po_num = read_u32(payload, &mut offset)? as usize;
        let box_num = read_u32(payload, &mut offset)? as usize;
        let mut loaded = Vec::with_capacity(box_num);
        let (mut cur_pi, mut cur_po) = (pi_num, 0);
        for _ in 0..box_num {
            let inputs = read_u32(payload, &mut offset)? as usize;
            let outputs = read_u32(payload, &mut offset)? as usize;
            let table_id = optional(read_u32(payload, &mut offset)?);
            let copy = optional(read_u32(payload, &mut offset)?).map(|c| c as usize);
            loaded.push(LoadedBox {
                inputs,
                outputs,
                table_id,
                copy,
            });
            cur_pi += outputs;
            cur_po += inputs;
        }
        cur_po += po_num;
        if cur_pi != ci_num {
            return Err(TimError::TerminalCount {
                terminal: "CI",
                found: cur_pi,
                expected: ci_num,
            });
        }
        if cur_po != co_num {
            return Err(TimError::TerminalCount {
                terminal: "CO",
                found: cur_po,
                expected: co_num,
            });
        }
        let mut manager = TimingManager::create(ci_num, co_num, pi_num, &loaded, library)?;
        manager.set_arrivals(arrivals);
        manager.set_requireds(requireds);
        Ok(manager)
    }

    /// The box and delay-table part of Tim_ManCreate (timMan.c) on the boxes of Tim_ManLoad.
    fn create(
        ci_num: usize,
        co_num: usize,
        pi_num: usize,
        loaded: &[LoadedBox],
        library: Option<&BoxLibrary>,
    ) -> Result<TimingManager, TimError> {
        let mut manager = TimingManager::start(ci_num, co_num);
        manager.delay_tables = vec![None; library.map_or(0, library_slots)];
        let (mut cur_pi, mut cur_po) = (pi_num, 0);
        for (box_index, raw) in loaded.iter().enumerate() {
            let (delay_table, black) = match (raw.table_id, library) {
                (Some(id), Some(lib)) => {
                    let lib_box = lib
                        .boxes
                        .iter()
                        .find(|b| b.id == id)
                        .ok_or(TimError::UnknownLibraryBox { box_index, id })?;
                    if lib_box.input_count != raw.inputs || lib_box.output_count != raw.outputs {
                        return Err(TimError::LibraryBoxShape {
                            box_index,
                            id,
                            inputs: raw.inputs,
                            outputs: raw.outputs,
                            lib_inputs: lib_box.input_count,
                            lib_outputs: lib_box.output_count,
                        });
                    }
                    let slot = id as usize;
                    if manager.delay_tables[slot].is_none() {
                        manager.delay_tables[slot] = Some(DelayTable {
                            inputs: raw.inputs,
                            outputs: raw.outputs,
                            delays: lib_box.delays.iter().map(|d| d.map(|d| d as f32)).collect(),
                        });
                    }
                    (slot, !lib_box.whitebox)
                }
                // Unit delays; fBlack keeps Tim_ManLoad's 0.
                _ => {
                    manager.delay_tables.push(Some(DelayTable {
                        inputs: raw.inputs,
                        outputs: raw.outputs,
                        delays: vec![Some(1.0); raw.inputs * raw.outputs],
                    }));
                    (manager.delay_tables.len() - 1, false)
                }
            };
            let index =
                manager.create_box(cur_po, raw.inputs, cur_pi, raw.outputs, delay_table, black);
            manager.set_box_copy(index, raw.copy);
            cur_pi += raw.outputs;
            cur_po += raw.inputs;
        }
        Ok(manager)
    }

    /// Arrival part of Tim_ManCreate (timMan.c). Its three cases (fewer than, exactly, or more
    /// than the PIs) all assign the leading CIs in order.
    fn set_arrivals(&mut self, arrivals: &[f32]) {
        for (obj, &arrival) in self.cis.iter_mut().zip(arrivals) {
            obj.arrival = arrival;
        }
    }

    /// Required part of Tim_ManCreate (timMan.c): the POs in order when there are at most as
    /// many values as POs, otherwise the leading COs.
    fn set_requireds(&mut self, requireds: &[f32]) {
        let po_num = self.po_num();
        let first = if requireds.len() <= po_num {
            self.cos.len() - po_num
        } else {
            0
        };
        for (obj, &required) in self.cos[first..].iter_mut().zip(requireds) {
            obj.required = required;
        }
    }

    /// Port of Tim_ManSave (timDump.c) with `fHieOnly = 1`: the `h` section payload.
    pub fn save_hierarchy(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_u32(&mut out, DUMP_VERSION);
        for count in [
            self.ci_num(),
            self.co_num(),
            self.pi_num(),
            self.po_num(),
            self.boxes.len(),
        ] {
            put_optional(&mut out, Some(count));
        }
        for b in &self.boxes {
            put_optional(&mut out, Some(b.inputs));
            put_optional(&mut out, Some(b.outputs));
            put_optional(&mut out, Some(b.delay_table));
            put_optional(&mut out, b.copy);
        }
        out
    }

    /// `Tim_ManCiNum`.
    pub fn ci_num(&self) -> usize {
        self.cis.len()
    }

    /// `Tim_ManCoNum`.
    pub fn co_num(&self) -> usize {
        self.cos.len()
    }

    /// Port of Tim_ManPiNum (timMan.c): CIs before the first box output.
    pub fn pi_num(&self) -> usize {
        self.boxes
            .first()
            .map_or(self.cis.len(), |b| b.output_first)
    }

    /// Port of Tim_ManPoNum (timMan.c): COs after the last box input.
    pub fn po_num(&self) -> usize {
        self.boxes.last().map_or(self.cos.len(), |b| {
            self.cos.len() - (b.input_first + b.inputs)
        })
    }

    /// `Tim_ManBoxNum`.
    pub fn box_num(&self) -> usize {
        self.boxes.len()
    }

    pub fn boxes(&self) -> &[TimBox] {
        &self.boxes
    }

    pub fn delay_tables(&self) -> &[Option<DelayTable>] {
        &self.delay_tables
    }

    pub fn cis(&self) -> &[TimObj] {
        &self.cis
    }

    pub fn cos(&self) -> &[TimObj] {
        &self.cos
    }

    /// Port of Tim_ManBoxForCi (timBox.c): the box driving CI `ci`, `None` for a PI.
    pub fn box_for_ci(&self, ci: usize) -> Option<usize> {
        self.ci_pin.get(ci).copied().flatten().map(|p| p.index)
    }

    /// Port of Tim_ManAlignTwo (timMan.c): which boxes of `self` survive in `implementation`,
    /// found through each implementation box's copy. `None` when a copy is missing or out of
    /// range.
    ///
    /// # Panics
    /// If `implementation` has no fewer boxes than `self`, or two of its boxes share a copy.
    pub fn align_two(&self, implementation: &TimingManager) -> Option<Vec<bool>> {
        assert!(
            self.box_num() > implementation.box_num(),
            "Tim_ManAlignTwo needs the spec to have more boxes"
        );
        let mut present = vec![false; self.box_num()];
        for b in &implementation.boxes {
            let copy = b.copy.filter(|&copy| copy < self.box_num())?;
            assert!(!present[copy], "box {copy} is the copy of two boxes");
            present[copy] = true;
        }
        Some(present)
    }

    /// Port of Tim_ManBlackBoxNum (timMan.c).
    pub fn black_box_num(&self) -> usize {
        self.boxes.iter().filter(|b| b.black).count()
    }

    /// Port of Tim_ManBlackBoxIoNum (timMan.c): total inputs and outputs of the black boxes.
    pub fn black_box_io_counts(&self) -> (usize, usize) {
        self.boxes
            .iter()
            .filter(|b| b.black)
            .fold((0, 0), |(ins, outs), b| (ins + b.inputs, outs + b.outputs))
    }

    fn table(&self, b: &TimBox) -> &DelayTable {
        self.delay_tables[b.delay_table]
            .as_ref()
            .expect("every box has a delay table")
    }

    /// Port of Tim_ManReduce (timMan.c): keeps the boxes `boxes_left` in that order and drops
    /// the last `terms_diff` PIs and POs (removed flops). The kept PIs and POs are the leading
    /// ones with their timing; delay tables keep their indices.
    pub fn reduce(&self, boxes_left: &[usize], terms_diff: usize) -> TimingManager {
        assert!(
            boxes_left.len() <= self.boxes.len(),
            "more boxes left than exist"
        );
        let new_pi_num = self.pi_num() - terms_diff;
        let new_po_num = self.po_num() - terms_diff;
        let new_cis = new_pi_num
            + boxes_left
                .iter()
                .map(|&b| self.boxes[b].outputs)
                .sum::<usize>();
        let new_cos = new_po_num
            + boxes_left
                .iter()
                .map(|&b| self.boxes[b].inputs)
                .sum::<usize>();
        let mut reduced = TimingManager::start(new_cis, new_cos);
        reduced.cis[..new_pi_num].copy_from_slice(&self.cis[..new_pi_num]);
        let old_po_first = self.co_num() - self.po_num();
        reduced.cos[new_cos - new_po_num..]
            .copy_from_slice(&self.cos[old_po_first..old_po_first + new_po_num]);
        reduced.delay_tables = self.delay_tables.clone();
        let (mut cur_pi, mut cur_po) = (new_pi_num, 0);
        for &old_index in boxes_left {
            let old = &self.boxes[old_index];
            let index = reduced.create_box(
                cur_po,
                old.inputs,
                cur_pi,
                old.outputs,
                old.delay_table,
                old.black,
            );
            reduced.set_box_copy(index, Some(old.copy.unwrap_or(old_index)));
            cur_pi += old.outputs;
            cur_po += old.inputs;
        }
        assert_eq!(cur_pi, new_cis, "reduced CI count mismatch");
        assert_eq!(cur_po + new_po_num, new_cos, "reduced CO count mismatch");
        reduced
    }

    /// Port of Tim_ManGetCiArrival (timTime.c); `co_arrival` holds this round's
    /// Tim_ManSetCoArrival values.
    pub fn ci_arrival(&self, ci: usize, co_arrival: &[f32]) -> f32 {
        match self.ci_pin[ci] {
            None => self.cis[ci].arrival,
            Some(BoxPin { index, pin }) => {
                let b = &self.boxes[index];
                let table = self.table(b);
                let mut best = -TIM_ETERNITY;
                for input in 0..b.inputs {
                    if let Some(delay) = table.delay(pin, input) {
                        // Abc_MaxInt truncates both operands to int.
                        best = (best as i32).max((co_arrival[b.input_first + input] + delay) as i32)
                            as f32;
                    }
                }
                best
            }
        }
    }

    /// Port of Tim_ManGetCoRequired (timTime.c) after Tim_ManInitPoRequiredAll(po_required);
    /// `ci_required` holds this pass's Tim_ManSetCiRequired values.
    pub fn co_required(&self, co: usize, po_required: f32, ci_required: &[f32]) -> f32 {
        match self.co_pin[co] {
            None => po_required,
            Some(BoxPin { index, pin }) => {
                let b = &self.boxes[index];
                let table = self.table(b);
                let mut best = TIM_ETERNITY;
                for output in 0..b.outputs {
                    let required = ci_required[b.output_first + output];
                    if let Some(delay) = table.delay(output, pin)
                        && required < TIM_ETERNITY
                    {
                        best = best.min(required - delay);
                    }
                }
                best
            }
        }
    }
}
