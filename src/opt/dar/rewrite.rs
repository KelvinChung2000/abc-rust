//! DAG-aware AIG rewriting with precomputed 4-input subgraphs, ABC's darCore.c and the
//! evaluation part of darLib.c.

use rustc_hash::FxHashMap;

use super::cut::{Cut, CutManager, trivial_cut_function};
use super::library::{LibId, Library, library};
use super::strash::{ObjId, Signal, StrashAig};

/// `ABC_INFINITY`.
const INFINITY_LEVEL: i32 = 1_000_000_000;

/// Cut-count period of cut-memory recycling (`fRecycle`).
const RECYCLE_PERIOD: usize = 50_000;

/// Options of Dar_ManRewrite that differ between the steps of the scripts. Default equals
/// Dar_ManDefaultRwrParams; `nCutsMax = 8`, `nSubgMax = 5`, `fFanout = 1` and `fRecycle = 1`
/// are fixed.
#[derive(Copy, Clone, Debug, Default)]
pub(crate) struct RewriteParams {
    /// `fUpdateLevel`: maintain reverse levels and reject candidates that increase the depth.
    pub(crate) update_level: bool,
    /// `fUseZeros`: accept zero-gain replacements (`nMinSaved` becomes 0).
    pub(crate) use_zeros: bool,
}

/// Evaluation data of a library object (`Dar_LibDat_t`).
#[derive(Copy, Clone, Debug)]
struct LibData {
    func: Option<Signal>,
    level: i32,
    trav_id: u32,
    in_mffc: bool,
}

impl LibData {
    const EMPTY: LibData = LibData {
        func: None,
        level: 0,
        trav_id: 0,
        in_mffc: false,
    };
}

/// Best candidate found for the current node.
#[derive(Copy, Clone, Debug)]
struct Candidate {
    leaves: [Signal; 4],
    output: LibId,
}

/// State of Dar_ManRewrite (`Dar_Man_t` with the library scratch data).
struct Rewriter<'a> {
    lib: &'a Library,
    params: RewriteParams,
    cuts: CutManager,
    /// `pDatas`.
    datas: Vec<LibData>,
    /// `Num` of each library object: index into `datas`.
    num_of: Vec<u32>,
    gain_best: i32,
    level_best: i32,
    best: Option<Candidate>,
}

impl<'a> Rewriter<'a> {
    fn new(lib: &'a Library, params: RewriteParams) -> Rewriter<'a> {
        let mut num_of = vec![u32::MAX; lib.num_objs()];
        for (i, num) in num_of.iter_mut().enumerate().take(4) {
            *num = i as u32;
        }
        Rewriter {
            lib,
            params,
            cuts: CutManager::new(),
            datas: vec![LibData::EMPTY; lib.max_class_nodes + 32],
            num_of,
            gain_best: -1,
            level_best: 0,
            best: None,
        }
    }

    fn data(&self, obj: LibId) -> &LibData {
        &self.datas[self.num_of[obj.index()] as usize]
    }

    fn data_mut(&mut self, obj: LibId) -> &mut LibData {
        &mut self.datas[self.num_of[obj.index()] as usize]
    }

    /// Port of Dar_LibCutMatch (darLib.c). Assigns the leaves to the library inputs.
    fn cut_match(&mut self, aig: &StrashAig, cut: &Cut) -> bool {
        assert_eq!(cut.num_leaves, 4);
        let truth = usize::from(cut.truth);
        let phase = self.lib.npn.phases[truth];
        let perm = self.lib.npn.perms4[usize::from(self.lib.npn.perms[truth])];
        for (i, &position) in perm.iter().enumerate() {
            let leaf = cut.leaves[usize::from(position)];
            if !aig.exists(leaf) {
                return false;
            }
            let data = &mut self.datas[i];
            data.func = Some(Signal::new(leaf, (phase >> i) & 1 == 1));
            data.level = aig.level(leaf) as i32;
        }
        true
    }

    fn leaf_func(&self, i: usize) -> Signal {
        self.datas[i].func.expect("matched cut leaf")
    }

    /// Port of Dar_LibCutMarkMffc (darLib.c).
    fn mark_mffc(&self, aig: &mut StrashAig, root: ObjId) -> i32 {
        for i in 0..4 {
            aig.inc_refs(self.leaf_func(i).id());
        }
        let size = aig.mffc_label(root);
        for i in 0..4 {
            aig.dec_refs(self.leaf_func(i).id());
        }
        size
    }

    /// Port of Dar_LibEvalAssignNums (darLib.c).
    fn assign_nums(&mut self, aig: &StrashAig, class: usize, root: ObjId) {
        let lib = self.lib;
        for (i, &obj) in lib.classes[class].nodes.iter().enumerate() {
            let num = 4 + i as u32;
            assert!((num as usize) < lib.max_class_nodes + 4);
            self.num_of[obj.index()] = num;
            let node = lib.node(obj);
            let data0 = *self.data(node.fan0);
            let data1 = *self.data(node.fan1);
            let mut data = LibData {
                func: None,
                level: 1 + data0.level.max(data1.level),
                trav_id: 0xFFFF,
                in_mffc: false,
            };
            if let (Some(func0), Some(func1)) = (data0.func, data1.func) {
                let fanin0 = func0.not_cond(node.compl0);
                let fanin1 = func1.not_cond(node.compl1);
                if fanin0.id() != root && fanin1.id() != root {
                    data.func = aig.lookup_two(fanin0, fanin1);
                    if let Some(func) = data.func {
                        data.level = aig.level(func.id()) as i32;
                        data.in_mffc = aig.is_trav_id_current(func.id());
                    }
                }
            }
            self.datas[num as usize] = data;
        }
    }

    /// Port of Dar_LibEval_rec (darLib.c) without power estimation.
    fn eval_rec(&mut self, obj: LibId, out: u32, mut saved: i32, required: i32) -> i32 {
        let data = self.data_mut(obj);
        if data.trav_id == out {
            return 0;
        }
        data.trav_id = out;
        if obj.is_terminal() {
            return 0;
        }
        if data.level > required {
            return 0xff;
        }
        if data.func.is_some() && !data.in_mffc {
            return 0;
        }
        saved -= 1;
        let node = *self.lib.node(obj);
        let mut area = self.eval_rec(node.fan0, out, saved, required + 1);
        if area > saved {
            return 0xff;
        }
        area += self.eval_rec(node.fan1, out, saved, required + 1);
        if area > saved {
            return 0xff;
        }
        area + 1
    }

    /// Port of Dar_LibEval (darLib.c) without power estimation.
    fn eval(&mut self, aig: &mut StrashAig, root: ObjId, cut: &Cut, required: i32) {
        if cut.num_leaves != 4 || !self.cut_match(aig, cut) {
            return;
        }
        let saved = self.mark_mffc(aig, root);
        let class = usize::from(self.lib.npn.classes[usize::from(cut.truth)]);
        self.assign_nums(aig, class, root);
        let lib = self.lib;
        let use_zeros = self.params.use_zeros;
        for (out, &obj) in lib.classes[class].outputs.iter().enumerate() {
            if self.data(obj).func.map(Signal::id) == Some(root) {
                continue;
            }
            let out = out as u32;
            let added = self.eval_rec(obj, out, saved - i32::from(!use_zeros), required);
            let gained = saved - added;
            if gained < 0 || (gained == 0 && !use_zeros) {
                continue;
            }
            let level = self.data(obj).level;
            if gained < self.gain_best || (gained == self.gain_best && level >= self.level_best) {
                continue;
            }
            self.best = Some(Candidate {
                leaves: [0, 1, 2, 3].map(|i| self.leaf_func(i)),
                output: obj,
            });
            self.level_best = level;
            self.gain_best = gained;
            assert!(self.level_best <= required);
        }
    }

    /// Port of Dar_LibBuildBest (darLib.c): a memoized DFS from the best output, fanin0 first.
    fn build_best(&self, aig: &mut StrashAig) -> Signal {
        let best = self.best.expect("no rewriting candidate");
        let mut built: FxHashMap<usize, Signal> = FxHashMap::default();
        self.build_best_rec(aig, best.output, &best.leaves, &mut built)
    }

    /// Port of Dar_LibBuildBest_rec (darLib.c).
    fn build_best_rec(
        &self,
        aig: &mut StrashAig,
        obj: LibId,
        leaves: &[Signal; 4],
        built: &mut FxHashMap<usize, Signal>,
    ) -> Signal {
        if obj.is_terminal() {
            return leaves[obj.index()];
        }
        if let Some(&func) = built.get(&obj.index()) {
            return func;
        }
        let node = *self.lib.node(obj);
        let fanin0 = self.build_best_rec(aig, node.fan0, leaves, built);
        let fanin1 = self.build_best_rec(aig, node.fan1, leaves, built);
        let func = aig.and(fanin0.not_cond(node.compl0), fanin1.not_cond(node.compl1));
        built.insert(obj.index(), func);
        func
    }
}

/// Port of Dar_ManRewrite (darCore.c) without power estimation and time limit.
pub(crate) fn rewrite(aig: &mut StrashAig, params: RewriteParams) {
    let min_saved = if params.use_zeros { 0 } else { 1 };
    let mut rw = Rewriter::new(library(), params);
    aig.cleanup();
    aig.fanout_start();
    if params.update_level {
        aig.start_reverse_levels();
    }
    let num_old = aig.num_ids();
    let mut counter = 0usize;
    let mut i = 0;
    while i < aig.num_ids() {
        let id = ObjId::from_index(i);
        i += 1;
        if !aig.exists(id) || !aig.is_node(id) {
            continue;
        }
        if id.index() > num_old {
            break;
        }
        counter += 1;
        if counter.is_multiple_of(RECYCLE_PERIOD)
            && aig.dag_size(id) < rw.cuts.num_cut_nodes() / 100
        {
            rw.cuts.restart(aig);
        }
        rw.cuts.clear(id);
        rw.cuts.compute_rec(aig, id);
        let set = *rw.cuts.cuts(id).expect("cuts were just computed");
        let trivial = set.iter().filter(|cut| cut.used).find(|cut| {
            cut.num_leaves == 0
                || (cut.num_leaves == 1 && cut.leaves[0] != id && aig.exists(cut.leaves[0]))
        });
        if let Some(cut) = trivial {
            let new = trivial_cut_function(cut);
            rw.cuts.clear(id);
            aig.replace(id, new, params.update_level);
            continue;
        }
        rw.gain_best = -1;
        let required = if aig.has_reverse_levels() {
            aig.required_level(id)
        } else {
            INFINITY_LEVEL
        };
        for cut in set.iter().filter(|cut| cut.used) {
            let mut cut = *cut;
            if cut.num_leaves == 3 {
                cut.leaves[3] = ObjId::CONST1;
                cut.num_leaves = 4;
            }
            rw.eval(aig, id, &cut, required);
        }
        if rw.gain_best < min_saved {
            continue;
        }
        rw.cuts.clear(id);
        let nodes_before = aig.num_nodes();
        let new = rw.build_best(aig);
        let new = new.not_cond(aig.phase_real(new) ^ aig.phase(id));
        assert!(aig.level(new.id()) as i32 <= required);
        aig.replace(id, new, params.update_level);
        let nodes_after = aig.num_nodes();
        assert!(
            i64::from(rw.gain_best) <= nodes_before as i64 - nodes_after as i64,
            "rewriting gained less than estimated"
        );
    }
    aig.fanout_stop();
    if params.update_level {
        aig.stop_reverse_levels();
    }
    aig.check();
}
