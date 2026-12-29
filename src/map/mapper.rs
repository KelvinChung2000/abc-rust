//! The `&if` mapping rounds: ifCore.c, ifMap.c and the timing-manager branch of ifTime.c.

use std::cmp::Ordering;

use crate::aig::{Aig, Node, Var};
use crate::io::{LutLibrary, PairRule, PinDelays};
use crate::map::cuts::Cut;
use crate::map::lut_map::{MapInput, MapLutParams, MapWarning, RoundKind, RoundReport};
use crate::map::subject::{Step, Subject};
use crate::map::wires::NodeWires;
use crate::tim::TimingManager;

/// `fEpsilon` (`Gia_ManSetIfParsDefault`).
pub(super) const EPSILON: f32 = 0.005;
/// `IF_FLOAT_LARGE` (if.h).
pub(super) const FLOAT_LARGE: f32 = 1.0e20;
/// `IF_INFINITY` (if.h).
const INFINITY: f32 = 100_000_000.0;

/// The `Mode` argument of `If_ManPerformMappingRound`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Mode {
    Delay,
    AreaFlow,
    ExactArea,
}

/// `p->SortMode`, the key order of `If_ManSortCompare` (ifCut.c).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SortMode {
    /// 0: delay, leaves, area, edge.
    Delay,
    /// 1: area, edge, leaves.
    Area,
    /// 2 (`fFancy`): delay, area, edge, leaves.
    DelayFancy,
}

/// The preprocessing flags `fFancy` and `fArea` that `If_ManPerformMappingComb` toggles.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Preference {
    Plain,
    Fancy,
    Area,
}

/// A cut with the costs `If_Cut_t` carries.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct MappedCut {
    pub(super) cut: Cut,
    pub(super) delay: f32,
    pub(super) area: f32,
    pub(super) edge: f32,
}

impl MappedCut {
    /// Port of `If_ManSetupCutTriv` (ifMan.c); its costs are never read.
    fn trivial(var: Var) -> MappedCut {
        MappedCut {
            cut: Cut::trivial(var),
            delay: 0.0,
            area: 0.0,
            edge: 0.0,
        }
    }
}

/// `pLutAreas` and `pLutDelays` (`If_LibLut_t`) with the `-W` wire delay added as `Abc_CommandAbc9If` does.
pub(super) struct LutCosts {
    area: Vec<f32>,
    delay: Vec<Vec<f32>>,
    /// `fVarPinDelays`: some LUT size lists one delay per pin.
    per_pin: bool,
}

impl LutCosts {
    pub(super) fn new(library: &LutLibrary, wire_delay: f32) -> LutCosts {
        let max = library.max_lut_size();
        let mut area = vec![0.0];
        let mut delay = vec![Vec::new()];
        let mut per_pin = false;
        for size in 1..=max {
            let entry = library.entry(size);
            area.push(entry.area);
            let mut pins = vec![0.0; size];
            match &entry.pin_delays {
                PinDelays::Uniform(d) => pins[0] = *d,
                PinDelays::PerPin(d) => {
                    per_pin = true;
                    pins.copy_from_slice(d);
                }
            }
            if wire_delay > 0.0 {
                pins.iter_mut().for_each(|d| *d += wire_delay);
            }
            delay.push(pins);
        }
        LutCosts {
            area,
            delay,
            per_pin,
        }
    }

    /// `If_CutLutArea` (if.h).
    pub(super) fn area(&self, leaves: usize) -> f32 {
        self.area[leaves]
    }

    /// `pLutDelays[leaves]`, one entry per pin.
    pub(super) fn delay_of(&self, leaves: usize) -> &[f32] {
        &self.delay[leaves]
    }

    pub(super) fn per_pin(&self) -> bool {
        self.per_pin
    }
}

pub(super) struct Mapper<'a> {
    pub(super) subject: &'a Subject,
    timing: &'a TimingManager,
    wires: Option<&'a NodeWires<'a>>,
    pub(super) lut: LutCosts,
    pub(super) lut_size: usize,
    cuts_max: usize,
    edge: bool,
    area_only: bool,
    delay_target: Option<f32>,
    relax_ratio: u32,
    /// `DelayTargetNew`, fixed by the first required-time pass when `relax_ratio > 0`.
    delay_target_new: f32,
    /// `fNextRound`: the delay target has been compared once.
    next_round: bool,
    sort_mode: SortMode,
    fanins: Vec<(Var, Var)>,
    pub(super) refs: Vec<i32>,
    pub(super) est_refs: Vec<f32>,
    pub(super) required: Vec<f32>,
    pub(super) best: Vec<MappedCut>,
    sets: Vec<Vec<MappedCut>>,
    pairing: Option<PairRule>,
    /// Per leaf, the mapped LUT roots reading it, from the previous round's mapping.
    pub(super) siblings: Vec<Vec<Var>>,
    co_arrival: Vec<f32>,
    ci_required: Vec<f32>,
    pub(super) cuts_merged: u64,
    pub(super) required_glo: f32,
    pub(super) area_glo: f32,
    pub(super) nets: usize,
    pub(super) warnings: Vec<MapWarning>,
}

impl<'a> Mapper<'a> {
    pub(super) fn new(
        subject: &'a Subject,
        input: &MapInput<'a>,
        library: &LutLibrary,
        params: &MapLutParams,
    ) -> Mapper<'a> {
        let aig = &subject.aig;
        let n = aig.num_vars();
        let fanins = (0..n)
            .map(|i| match aig.node(Var::from_index(i)) {
                Node::And { fanin0, fanin1 } => (fanin0.var(), fanin1.var()),
                Node::Const | Node::Ci { .. } => (Var::CONST, Var::CONST),
            })
            .collect();
        let mut best = vec![
            MappedCut {
                cut: Cut::empty(),
                delay: 0.0,
                area: 0.0,
                edge: 0.0
            };
            n
        ];
        let mut est_refs = vec![0.0; n];
        for &ci in aig.cis() {
            best[ci.index()] = MappedCut::trivial(ci);
            est_refs[ci.index()] = 1.0;
        }
        Mapper {
            subject,
            timing: input.timing,
            wires: input.wires,
            lut: LutCosts::new(library, params.wire_delay),
            lut_size: library.max_lut_size(),
            cuts_max: params.cuts_per_node,
            edge: params.edge_recovery,
            area_only: params.area_only,
            delay_target: params.delay_target,
            relax_ratio: params.relax_ratio,
            delay_target_new: 0.0,
            next_round: false,
            sort_mode: SortMode::Delay,
            fanins,
            refs: structural_refs(aig),
            est_refs,
            required: vec![FLOAT_LARGE; n],
            best,
            sets: vec![Vec::new(); n],
            pairing: library.pairing(),
            siblings: vec![Vec::new(); n],
            co_arrival: vec![0.0; aig.cos().len()],
            ci_required: vec![0.0; aig.cis().len()],
            cuts_merged: 0,
            required_glo: 0.0,
            area_glo: 0.0,
            nets: 0,
            warnings: Vec::new(),
        }
    }

    /// The delay of the wire from `leaf` to the LUT at `root`.
    pub(super) fn wire(&self, leaf: Var, root: Var) -> f32 {
        let source = &self.subject.source;
        self.wires.map_or(0.0, |wires| {
            wires.between(source[leaf.index()], source[root.index()])
        })
    }

    fn wire_to_co(&self, driver: Var, co: usize) -> f32 {
        let source = &self.subject.source;
        self.wires
            .map_or(0.0, |wires| wires.to_co(source[driver.index()], co))
    }

    pub(super) fn arrival_at(&self, leaf: Var, root: Var) -> f32 {
        self.best[leaf.index()].delay + self.wire(leaf, root)
    }

    fn arrival_at_co(&self, driver: Var, co: usize) -> f32 {
        self.best[driver.index()].delay + self.wire_to_co(driver, co)
    }

    pub(super) fn is_and(&self, var: Var) -> bool {
        self.subject.aig.is_and(var)
    }

    pub(super) fn fanins(&self, var: Var) -> (Var, Var) {
        self.fanins[var.index()]
    }

    /// Port of `If_ManPerformMappingComb` (ifCore.c).
    pub(super) fn run(&mut self, params: &MapLutParams) -> Vec<RoundReport> {
        let expand_reduce = params.expand_reduce && !self.subject.has_choices;
        let mut rounds = Vec::new();
        if params.area_only {
            rounds.push(self.round(Mode::Delay, false, true, Preference::Area));
        } else if params.preprocess {
            rounds.push(self.round(Mode::Delay, true, true, Preference::Plain));
            self.reset_original_refs();
            rounds.push(self.round(Mode::Delay, true, false, Preference::Fancy));
            self.reset_original_refs();
            rounds.push(self.round(Mode::Delay, true, false, Preference::Area));
        } else {
            rounds.push(self.round(Mode::Delay, false, true, Preference::Plain));
        }
        if expand_reduce {
            rounds.push(self.improve_mapping());
        }
        for _ in 0..params.area_flow_iterations {
            rounds.push(self.round(Mode::AreaFlow, false, false, Preference::Plain));
            if expand_reduce {
                rounds.push(self.improve_mapping());
            }
        }
        for _ in 0..params.exact_area_iterations {
            rounds.push(self.round(Mode::ExactArea, false, false, Preference::Plain));
            if expand_reduce {
                rounds.push(self.improve_mapping());
            }
        }
        rounds
    }

    pub(super) fn report(&self, kind: RoundKind) -> RoundReport {
        RoundReport {
            kind,
            delay: self.required_glo,
            area: self.area_glo,
            edges: self.nets,
            cuts_merged: self.cuts_merged,
        }
    }

    /// Port of `If_ManResetOriginalRefs` (ifUtil.c).
    fn reset_original_refs(&mut self) {
        self.refs = structural_refs(&self.subject.aig);
    }

    /// Port of `If_ManPerformMappingRound` (ifMap.c), timing-manager branch.
    fn round(
        &mut self,
        mode: Mode,
        preprocess: bool,
        first: bool,
        preference: Preference,
    ) -> RoundReport {
        self.sort_mode = if mode != Mode::Delay || preference == Preference::Area {
            SortMode::Area
        } else if preference == Preference::Fancy {
            SortMode::DelayFancy
        } else {
            SortMode::Delay
        };
        self.cuts_merged = 0;
        if self.pairing.is_some() && mode != Mode::Delay {
            self.index_siblings();
        }
        self.best[Var::CONST.index()].delay = -INFINITY;
        let subject = self.subject;
        for &step in &subject.steps {
            match step {
                Step::Ci { var, ci } => {
                    self.best[var.index()].delay = self.timing.ci_arrival(ci, &self.co_arrival);
                }
                Step::And(var) => {
                    self.perform_and(var, mode, preprocess, first);
                    if subject.repr[var.index()] {
                        self.perform_choice(var, mode, preprocess);
                    }
                }
                Step::Co(co) => {
                    let driver = subject.aig.cos()[co].var();
                    self.co_arrival[co] = self.arrival_at_co(driver, co);
                }
            }
        }
        self.sets.iter_mut().for_each(Vec::clear);
        self.compute_required();
        let kind = match (preprocess, mode) {
            (true, _) => RoundKind::Preprocess,
            (false, Mode::Delay) => RoundKind::Delay,
            (false, Mode::AreaFlow) => RoundKind::AreaFlow,
            (false, Mode::ExactArea) => RoundKind::ExactArea,
        };
        self.report(kind)
    }

    /// The cut set of a fanin: an AND's set from this round, or a CI's trivial best cut.
    fn fanin_cuts(&self, var: Var) -> Vec<Cut> {
        if self.is_and(var) {
            self.sets[var.index()].iter().map(|c| c.cut).collect()
        } else {
            vec![self.best[var.index()].cut]
        }
    }

    fn costs(&mut self, root: Var, cut: &mut MappedCut, mode: Mode) {
        cut.area = if mode == Mode::ExactArea {
            self.area_derefed(&cut.cut)
        } else {
            self.area_flow(&cut.cut)
        };
        if let Some(rule) = self.pairing
            && mode != Mode::Delay
            && self.paired(rule, root, &cut.cut)
        {
            cut.area -= self.lut.area(cut.cut.len()) - rule.paired_area;
        }
        if self.edge {
            cut.edge = if mode == Mode::ExactArea {
                self.edge_derefed(&cut.cut)
            } else {
                self.edge_flow(&cut.cut)
            };
        }
    }

    /// Port of `If_ObjPerformMappingAnd` (ifMap.c).
    fn perform_and(&mut self, var: Var, mode: Mode, preprocess: bool, first: bool) {
        let v = var.index();
        match mode {
            Mode::Delay => self.est_refs[v] = self.refs[v] as f32,
            Mode::AreaFlow => {
                self.est_refs[v] =
                    ((2.0 * f64::from(self.est_refs[v]) + f64::from(self.refs[v])) / 3.0) as f32;
            }
            Mode::ExactArea => {}
        }
        if mode != Mode::Delay && self.refs[v] > 0 {
            let cut = self.best[v].cut;
            self.area_deref(&cut);
        }
        let mut set: Vec<MappedCut> = Vec::with_capacity(self.cuts_max + 1);
        if !first {
            let mut best = self.best[v];
            best.delay = self.cut_delay(var, &best.cut);
            if best.delay > self.required[v] + 2.0 * EPSILON {
                self.warnings.push(MapWarning::NodeDelayExceedsRequired {
                    node: self.subject.source[v],
                    delay: best.delay,
                    required: self.required[v],
                });
            }
            self.costs(var, &mut best, mode);
            self.best[v] = best;
            if !preprocess || best.cut.len() <= 1 {
                set.push(best);
            }
        }
        let (fanin0, fanin1) = self.fanins(var);
        let cuts1 = self.fanin_cuts(fanin1);
        for cut0 in self.fanin_cuts(fanin0) {
            for cut1 in &cuts1 {
                if (cut0.signature() | cut1.signature()).count_ones() as usize > self.lut_size {
                    continue;
                }
                let Some(cut) = cut0.merge(cut1, self.lut_size) else {
                    continue;
                };
                self.cuts_merged += 1;
                if filter(&mut set, &cut) {
                    continue;
                }
                let delay = self.cut_delay(var, &cut);
                if delay == -1.0 {
                    continue;
                }
                if mode != Mode::Delay && delay > self.required[v] + EPSILON && !set.is_empty() {
                    continue;
                }
                let mut candidate = MappedCut {
                    cut,
                    delay,
                    area: 0.0,
                    edge: 0.0,
                };
                self.costs(var, &mut candidate, mode);
                self.sort_insert(&mut set, candidate);
            }
        }
        self.finish_node(var, set, mode, preprocess);
    }

    /// Port of `If_ObjPerformMappingChoice` (ifMap.c).
    fn perform_choice(&mut self, var: Var, mode: Mode, preprocess: bool) {
        let v = var.index();
        let subject = self.subject;
        let equiv = &subject.equiv;
        if mode != Mode::Delay && self.refs[v] > 0 {
            let cut = self.best[v].cut;
            self.area_deref(&cut);
        }
        // Drop each set's trailing cut, the trivial one when the node's best cut has 2+ leaves.
        let mut member = Some(var);
        while let Some(m) = member {
            if m != var || self.sets[m.index()].len() > 1 {
                self.sets[m.index()]
                    .pop()
                    .expect("a mapped choice member has a cut");
            }
            member = equiv[m.index()];
        }
        let mut set = std::mem::take(&mut self.sets[v]);
        let mut member = equiv[v];
        while let Some(m) = member {
            for mut candidate in self.sets[m.index()].clone() {
                if filter(&mut set, &candidate.cut) {
                    continue;
                }
                if mode != Mode::Delay
                    && candidate.delay > self.required[v] + EPSILON
                    && !set.is_empty()
                {
                    continue;
                }
                self.costs(var, &mut candidate, mode);
                self.sort_insert(&mut set, candidate);
            }
            member = equiv[m.index()];
        }
        self.finish_node(var, set, mode, preprocess);
    }

    /// The common tail of `If_ObjPerformMappingAnd` and `If_ObjPerformMappingChoice`.
    fn finish_node(&mut self, var: Var, mut set: Vec<MappedCut>, mode: Mode, preprocess: bool) {
        let v = var.index();
        let first = *set.first().expect("every AND gets at least one cut");
        if !preprocess || first.delay <= self.required[v] + EPSILON {
            self.best[v] = first;
        }
        if self.best[v].cut.len() > 1 {
            set.push(MappedCut::trivial(var));
        }
        if mode != Mode::Delay && self.refs[v] > 0 {
            let cut = self.best[v].cut;
            self.area_ref(&cut);
        }
        self.sets[v] = set;
    }

    /// Port of `If_ManSortCompare` (ifCut.c) with `fPower` and `fUseless` off.
    fn compare(&self, a: &MappedCut, b: &MappedCut) -> Ordering {
        let float = |x: f32, y: f32| {
            if x < y - EPSILON {
                Ordering::Less
            } else if x > y + EPSILON {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        };
        let leaves = a.cut.len().cmp(&b.cut.len());
        match self.sort_mode {
            SortMode::Area => float(a.area, b.area)
                .then(float(a.edge, b.edge))
                .then(leaves),
            SortMode::Delay => float(a.delay, b.delay)
                .then(leaves)
                .then(float(a.area, b.area))
                .then(float(a.edge, b.edge)),
            SortMode::DelayFancy => float(a.delay, b.delay)
                .then(float(a.area, b.area))
                .then(float(a.edge, b.edge))
                .then(leaves),
        }
    }

    /// Port of `If_CutSort` (ifCut.c): insert after every cut that is not worse; the worst falls off a full set.
    fn sort_insert(&self, set: &mut Vec<MappedCut>, cut: MappedCut) {
        let mut position = set.len();
        while position > 0 && self.compare(&set[position - 1], &cut) == Ordering::Greater {
            position -= 1;
        }
        set.insert(position, cut);
        if set.len() > self.cuts_max {
            set.pop();
        }
    }

    /// Port of `If_ManComputeRequired` (ifTime.c), timing-manager branch without `pTimesReq` or CO attributes.
    pub(super) fn compute_required(&mut self) {
        self.mark_mapping();
        let aig = &self.subject.aig;
        self.required_glo = aig
            .cos()
            .iter()
            .enumerate()
            .map(|(co, lit)| self.arrival_at_co(lit.var(), co))
            .fold(-FLOAT_LARGE, |acc, d| if acc < d { d } else { acc });
        if self.area_only && self.delay_target.is_none() && self.relax_ratio == 0 {
            return;
        }
        if self.relax_ratio > 0 && self.delay_target_new == 0.0 {
            self.delay_target_new = (f64::from(self.required_glo)
                * (100.0 + f64::from(self.relax_ratio))
                / 100.0) as f32;
        }
        if let Some(target) = self.delay_target {
            if self.required_glo > target + EPSILON {
                if !self.next_round {
                    self.next_round = true;
                    self.warnings.push(MapWarning::DelayTargetMissed {
                        target,
                        achieved: self.required_glo,
                    });
                }
            } else if self.required_glo < target - EPSILON {
                self.next_round = true;
                self.required_glo = target;
            }
        } else if self.delay_target_new > 0.0 {
            self.required_glo = self.delay_target_new;
        }
        let subject = self.subject;
        for &step in subject.steps.iter().rev() {
            match step {
                Step::And(var) => {
                    if self.refs[var.index()] > 0 {
                        self.propagate_required(var);
                    }
                }
                Step::Ci { var, ci } => self.ci_required[ci] = self.required[var.index()],
                Step::Co(co) => {
                    let driver = subject.aig.cos()[co].var();
                    let required =
                        self.timing
                            .co_required(co, self.required_glo, &self.ci_required)
                            - self.wire_to_co(driver, co);
                    if required < self.required[driver.index()] {
                        self.required[driver.index()] = required;
                    }
                }
            }
        }
    }

    /// Port of `If_ManMarkMapping` (ifUtil.c).
    fn mark_mapping(&mut self) {
        self.required.fill(FLOAT_LARGE);
        self.refs.fill(0);
        self.nets = 0;
        self.area_glo = 0.0;
        let subject = self.subject;
        for co in subject.aig.cos() {
            let area = self.mark_mapping_rec(co.var());
            self.area_glo += area;
        }
    }

    /// Port of `If_ManMarkMapping_rec` (ifUtil.c).
    fn mark_mapping_rec(&mut self, var: Var) -> f32 {
        let v = var.index();
        let referenced = self.refs[v] > 0;
        self.refs[v] += 1;
        if referenced || !self.is_and(var) {
            return 0.0;
        }
        let cut = self.best[v].cut;
        self.nets += cut.len();
        let mut area = self.lut.area(cut.len());
        for &leaf in cut.leaves() {
            area += self.mark_mapping_rec(leaf);
        }
        area
    }
}

/// `nRefs` as `If_ManCreateAnd` and `If_ManCreateCo` leave them.
fn structural_refs(aig: &Aig) -> Vec<i32> {
    aig.fanout_counts()
        .into_iter()
        .map(|c| i32::try_from(c).expect("fanout count fits i32"))
        .collect()
}

/// Port of `If_CutFilter` (ifCut.c) with `fSaveCut0` off: true when a set cut dominates `cut`;
/// set cuts that `cut` dominates are removed first, in order.
fn filter(set: &mut Vec<MappedCut>, cut: &Cut) -> bool {
    let mut i = 0;
    while i < set.len() {
        let existing = &set[i].cut;
        if existing.len() > cut.len() {
            if cut.dominates(existing) {
                set.remove(i);
                continue;
            }
        } else if existing.dominates(cut) {
            return true;
        }
        i += 1;
    }
    false
}
