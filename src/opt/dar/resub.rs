//! Fast bit-parallel AIG resubstitution (0-, 1-, 2-, and 3-resub over reconvergence-driven k-cuts),
//! inspired by ABC's `Abc_NtkResubstitute` (`opt/rwr` / `base/abci/abcResub.c`).

use rustc_hash::FxHashMap;

use super::aig_man::{AigMan, ObjId, Signal};
use crate::truth::{ELEMENTARY6, word_count};

/// Options for AIG resubstitution.
#[derive(Copy, Clone, Debug)]
pub struct ResubParams {
    /// Maximum cut size (`-K`, clamped to `2..=10`).
    pub max_cut_size: usize,
    /// Maximum number of AND gates a replacement may add (`0..=3`).
    pub max_nodes: usize,
    /// Maximum number of divisors collected per node.
    pub max_divs: usize,
    /// Accept zero-gain replacements (`-z`).
    pub use_zeros: bool,
    /// Preserve logic depth (do not exceed required level).
    pub update_level: bool,
}

impl Default for ResubParams {
    fn default() -> ResubParams {
        ResubParams {
            max_cut_size: 8,
            max_nodes: 3,
            max_divs: 128,
            use_zeros: false,
            update_level: false,
        }
    }
}

/// A divisor literal (possibly complemented) with its index in the truth-table store.
#[derive(Copy, Clone, Debug)]
struct DivLit {
    signal: Signal,
    idx: usize,
    compl: bool,
}

/// A candidate Boolean expression to replace the pivot node.
#[derive(Clone, Debug)]
enum Expr {
    Const(bool),
    Lit(Signal),
    And2(Signal, Signal),
    Or2(Signal, Signal),
    And3(Signal, Signal, Signal),
    Or3(Signal, Signal, Signal),
    /// `(a & b) | c`
    AndOr(Signal, Signal, Signal),
    /// `(a | b) & c`
    OrAnd(Signal, Signal, Signal),
    /// `(a & b) | (c & d)`
    OrOfAnds(Signal, Signal, Signal, Signal),
    /// `(a | b) & (c | d)`
    AndOfOrs(Signal, Signal, Signal, Signal),
    /// `(a & b) | c | d`
    AndOrOr(Signal, Signal, Signal, Signal),
    /// `(a | b) & c & d`
    OrAndAnd(Signal, Signal, Signal, Signal),
}

impl Expr {
    fn max_level(&self, aig: &AigMan) -> u32 {
        let lv = |s: Signal| aig.level(s.id());
        match *self {
            Expr::Const(_) => 0,
            Expr::Lit(s) => lv(s),
            Expr::And2(a, b) | Expr::Or2(a, b) => 1 + lv(a).max(lv(b)),
            Expr::And3(a, b, c)
            | Expr::Or3(a, b, c)
            | Expr::AndOr(a, b, c)
            | Expr::OrAnd(a, b, c) => 1 + (1 + lv(a).max(lv(b))).max(lv(c)),
            Expr::OrOfAnds(a, b, c, d) | Expr::AndOfOrs(a, b, c, d) => {
                2 + lv(a).max(lv(b)).max(lv(c)).max(lv(d))
            }
            Expr::AndOrOr(a, b, c, d) | Expr::OrAndAnd(a, b, c, d) => {
                1 + (1 + (1 + lv(a).max(lv(b))).max(lv(c))).max(lv(d))
            }
        }
    }

    fn build(&self, aig: &mut AigMan) -> Signal {
        let or2 = |aig: &mut AigMan, x: Signal, y: Signal| !aig.and(!x, !y);
        match *self {
            Expr::Const(v) => {
                if v {
                    Signal::CONST1
                } else {
                    Signal::CONST0
                }
            }
            Expr::Lit(s) => s,
            Expr::And2(a, b) => aig.and(a, b),
            Expr::Or2(a, b) => or2(aig, a, b),
            Expr::And3(a, b, c) => {
                let t = aig.and(a, b);
                aig.and(t, c)
            }
            Expr::Or3(a, b, c) => {
                let t = or2(aig, a, b);
                or2(aig, t, c)
            }
            Expr::AndOr(a, b, c) => {
                let t = aig.and(a, b);
                or2(aig, t, c)
            }
            Expr::OrAnd(a, b, c) => {
                let t = or2(aig, a, b);
                aig.and(t, c)
            }
            Expr::OrOfAnds(a, b, c, d) => {
                let t0 = aig.and(a, b);
                let t1 = aig.and(c, d);
                or2(aig, t0, t1)
            }
            Expr::AndOfOrs(a, b, c, d) => {
                let t0 = or2(aig, a, b);
                let t1 = or2(aig, c, d);
                aig.and(t0, t1)
            }
            Expr::AndOrOr(a, b, c, d) => {
                let t0 = aig.and(a, b);
                let t1 = or2(aig, t0, c);
                or2(aig, t1, d)
            }
            Expr::OrAndAnd(a, b, c, d) => {
                let t0 = or2(aig, a, b);
                let t1 = aig.and(t0, c);
                aig.and(t1, d)
            }
        }
    }
}

/// Truth table helper operating on slices of `u64` words.
struct TruthStore {
    n_words: usize,
    data: Vec<u64>,
}

impl TruthStore {
    fn new(n_words: usize, capacity: usize) -> Self {
        TruthStore {
            n_words,
            data: Vec::with_capacity(n_words * capacity),
        }
    }

    fn push_elem(&mut self, var: usize) -> usize {
        let idx = self.data.len() / self.n_words;
        for k in 0..self.n_words {
            let word = if var < 6 {
                ELEMENTARY6[var]
            } else if k & (1 << (var - 6)) != 0 {
                u64::MAX
            } else {
                0
            };
            self.data.push(word);
        }
        idx
    }

    fn push_and(&mut self, i0: usize, c0: bool, i1: usize, c1: bool) -> usize {
        let idx = self.data.len() / self.n_words;
        let base0 = i0 * self.n_words;
        let base1 = i1 * self.n_words;
        for k in 0..self.n_words {
            let w0 = if c0 {
                !self.data[base0 + k]
            } else {
                self.data[base0 + k]
            };
            let w1 = if c1 {
                !self.data[base1 + k]
            } else {
                self.data[base1 + k]
            };
            self.data.push(w0 & w1);
        }
        idx
    }

    fn words(&self, idx: usize) -> &[u64] {
        let start = idx * self.n_words;
        &self.data[start..start + self.n_words]
    }

    fn word(&self, lit: DivLit, k: usize) -> u64 {
        let w = self.data[lit.idx * self.n_words + k];
        if lit.compl { !w } else { w }
    }
}

#[inline]
fn is_subset(a: &[u64], b: &[u64]) -> bool {
    a.iter().zip(b).all(|(&x, &y)| (x & !y) == 0)
}

#[inline]
fn lit_subset_of(store: &TruthStore, lit: DivLit, target: &[u64]) -> bool {
    (0..store.n_words).all(|k| (store.word(lit, k) & !target[k]) == 0)
}

#[inline]
fn lit_superset_of(store: &TruthStore, lit: DivLit, target: &[u64]) -> bool {
    (0..store.n_words).all(|k| (target[k] & !store.word(lit, k)) == 0)
}

#[inline]
fn or2_covers(store: &TruthStore, a: DivLit, b: DivLit, on_set: &[u64]) -> bool {
    (0..store.n_words).all(|k| (on_set[k] & !(store.word(a, k) | store.word(b, k))) == 0)
}

#[inline]
fn and2_avoids(store: &TruthStore, a: DivLit, b: DivLit, off_set: &[u64]) -> bool {
    (0..store.n_words).all(|k| (off_set[k] & store.word(a, k) & store.word(b, k)) == 0)
}

/// Runs AIG resubstitution in place on `aig`.
pub(crate) fn resub(aig: &mut AigMan, params: ResubParams) {
    let max_cut = params.max_cut_size.clamp(2, 10);
    let max_nodes = params.max_nodes.min(3);
    aig.cleanup();
    aig.fanout_start();
    if params.update_level {
        aig.start_reverse_levels();
    }
    let num_old = aig.num_ids();
    let mut cut: Vec<ObjId> = Vec::with_capacity(max_cut);
    let mut i = 0;
    while i < aig.num_ids() {
        let id = ObjId::from_index(i);
        i += 1;
        if id.index() > num_old {
            break;
        }
        if !aig.exists(id) || !aig.is_node(id) {
            continue;
        }
        aig.find_cut(id, &mut cut, max_cut, 50);
        if cut.is_empty() || cut.len() > max_cut {
            continue;
        }
        // Label the full MFFC of `id` with the current trav_id so no MFFC node becomes a divisor.
        let saved = aig.mffc_label(id);
        let max_added = (saved - 1 + i32::from(params.use_zeros)).min(max_nodes as i32);
        if max_added < 0 {
            continue;
        }
        let level_limit = if params.update_level && aig.has_reverse_levels() {
            let req = aig.required_level(id);
            if req <= 0 {
                continue;
            }
            (req as u32).saturating_sub(1)
        } else {
            u32::MAX
        };
        let Some(expr) = try_resub_node(
            aig,
            id,
            &cut,
            max_added as usize,
            params.max_divs,
            level_limit,
        ) else {
            continue;
        };
        if params.update_level
            && aig.has_reverse_levels()
            && expr.max_level(aig) > aig.required_level(id) as u32
        {
            continue;
        }
        let new = expr.build(aig);
        if new.id() == id {
            continue;
        }
        aig.replace(id, new, params.update_level);
    }
    aig.fanout_stop();
    if params.update_level {
        aig.stop_reverse_levels();
    }
    aig.cleanup();
    aig.check();
}

/// Attempts to find a resubstitution expression for `root` using `cut` and its divisors.
/// Precondition: `aig.mffc_label(root)` was just called so `aig.is_trav_id_current(x)` is true
/// for every node in `root`'s MFFC (including `root` itself).
fn try_resub_node(
    aig: &mut AigMan,
    root: ObjId,
    cut: &[ObjId],
    max_added: usize,
    max_divs: usize,
    level_limit: u32,
) -> Option<Expr> {
    let cone = aig.collect_cut(root, cut);
    let n_words = word_count(cut.len());
    let mut store = TruthStore::new(n_words, cut.len() + cone.len() + max_divs);
    let mut slot_of: FxHashMap<ObjId, usize> = FxHashMap::default();

    // Divisors strictly exclude MFFC nodes (and therefore `root` and its entire TFO).
    let mut divs: Vec<(ObjId, usize)> = Vec::with_capacity(max_divs);
    let mut known: Vec<ObjId> = Vec::with_capacity(max_divs);
    for (var, &leaf) in cut.iter().enumerate() {
        let idx = store.push_elem(var);
        slot_of.insert(leaf, idx);
        known.push(leaf);
        if !aig.is_trav_id_current(leaf) && aig.level(leaf) <= level_limit {
            divs.push((leaf, idx));
        }
    }

    // Simulate the cut cone (including MFFC nodes) to get `root`'s truth table, while adding
    // only non-MFFC nodes to `known` and `divs`.
    for &node in &cone {
        let f0 = aig.child0(node);
        let f1 = aig.child1(node);
        let i0 = slot_of[&f0.id()];
        let i1 = slot_of[&f1.id()];
        let idx = store.push_and(i0, f0.is_complemented(), i1, f1.is_complemented());
        slot_of.insert(node, idx);
        if !aig.is_trav_id_current(node) {
            known.push(node);
            if divs.len() < max_divs && aig.level(node) <= level_limit {
                divs.push((node, idx));
            }
        }
    }
    let root_idx = slot_of[&root];

    // Forward BFS from `known` (never crossing MFFC or `root`): any AND node whose both fanins
    // are in `known` is guaranteed acyclic relative to `root` and has an exact truth table over `cut`.
    let mut cursor = 0;
    while cursor < known.len() && divs.len() < max_divs {
        let cur = known[cursor];
        cursor += 1;
        for fo in aig.fanouts_of(cur) {
            if divs.len() >= max_divs {
                break;
            }
            if !aig.exists(fo) || !aig.is_node(fo) || aig.is_trav_id_current(fo) {
                continue;
            }
            if slot_of.contains_key(&fo) {
                continue;
            }
            let f0 = aig.child0(fo);
            let f1 = aig.child1(fo);
            let (Some(&i0), Some(&i1)) = (slot_of.get(&f0.id()), slot_of.get(&f1.id())) else {
                continue;
            };
            // Ensure neither fanin is in MFFC (which could be in `slot_of` from `cone`).
            if aig.is_trav_id_current(f0.id()) || aig.is_trav_id_current(f1.id()) {
                continue;
            }
            let idx = store.push_and(i0, f0.is_complemented(), i1, f1.is_complemented());
            slot_of.insert(fo, idx);
            known.push(fo);
            if aig.level(fo) <= level_limit {
                divs.push((fo, idx));
            }
        }
    }

    let on_set: Vec<u64> = store.words(root_idx).to_vec();
    let off_set: Vec<u64> = on_set.iter().map(|&w| !w).collect();

    // 0-resub: constants.
    if on_set.iter().all(|&w| w == 0) {
        return Some(Expr::Const(false));
    }
    if off_set.iter().all(|&w| w == 0) {
        return Some(Expr::Const(true));
    }

    // 0-resub: single divisor (direct or complemented) + unate/binate classification.
    // `pos_unate`: literals `l` with `l <= on_set` (can be OR'd).
    // `neg_unate`: literals `l` with `on_set <= l` (can be AND'd).
    let mut pos_unate: Vec<DivLit> = Vec::new();
    let mut neg_unate: Vec<DivLit> = Vec::new();
    let mut binate: Vec<(ObjId, usize)> = Vec::new();

    for &(div, idx) in &divs {
        let w = store.words(idx);
        if w == on_set.as_slice() {
            return Some(Expr::Lit(Signal::new(div, false)));
        }
        if w == off_set.as_slice() {
            return Some(Expr::Lit(Signal::new(div, true)));
        }
        let pos_lit = DivLit {
            signal: Signal::new(div, false),
            idx,
            compl: false,
        };
        let neg_lit = DivLit {
            signal: Signal::new(div, true),
            idx,
            compl: true,
        };
        let mut is_unate = false;
        if lit_subset_of(&store, pos_lit, &on_set) {
            pos_unate.push(pos_lit);
            is_unate = true;
        } else if lit_subset_of(&store, neg_lit, &on_set) {
            pos_unate.push(neg_lit);
            is_unate = true;
        }
        if lit_superset_of(&store, pos_lit, &on_set) {
            neg_unate.push(pos_lit);
            is_unate = true;
        } else if lit_superset_of(&store, neg_lit, &on_set) {
            neg_unate.push(neg_lit);
            is_unate = true;
        }
        if !is_unate {
            binate.push((div, idx));
        }
    }

    if max_added == 0 {
        return None;
    }

    // 1-resub: exact check over unate pairs.
    for i in 0..pos_unate.len() {
        for j in i + 1..pos_unate.len() {
            if or2_covers(&store, pos_unate[i], pos_unate[j], &on_set) {
                return Some(Expr::Or2(pos_unate[i].signal, pos_unate[j].signal));
            }
        }
    }
    for i in 0..neg_unate.len() {
        for j in i + 1..neg_unate.len() {
            if and2_avoids(&store, neg_unate[i], neg_unate[j], &off_set) {
                return Some(Expr::And2(neg_unate[i].signal, neg_unate[j].signal));
            }
        }
    }

    if max_added == 1 {
        return None;
    }

    // 2-resub (unate 3-way): u1 | u2 | u3 or v1 & v2 & v3.
    let pos_lim = pos_unate.len().min(32);
    for i in 0..pos_lim {
        for j in i + 1..pos_lim {
            for k in j + 1..pos_lim {
                if (0..n_words).all(|w| {
                    (on_set[w]
                        & !(store.word(pos_unate[i], w)
                            | store.word(pos_unate[j], w)
                            | store.word(pos_unate[k], w)))
                        == 0
                }) {
                    return Some(Expr::Or3(
                        pos_unate[i].signal,
                        pos_unate[j].signal,
                        pos_unate[k].signal,
                    ));
                }
            }
        }
    }
    let neg_lim = neg_unate.len().min(32);
    for i in 0..neg_lim {
        for j in i + 1..neg_lim {
            for k in j + 1..neg_lim {
                if (0..n_words).all(|w| {
                    (off_set[w]
                        & store.word(neg_unate[i], w)
                        & store.word(neg_unate[j], w)
                        & store.word(neg_unate[k], w))
                        == 0
                }) {
                    return Some(Expr::And3(
                        neg_unate[i].signal,
                        neg_unate[j].signal,
                        neg_unate[k].signal,
                    ));
                }
            }
        }
    }

    // Collect useful binate pairs (capped to stay fast):
    // `bin_pos`: `(a, b)` where `a & b <= on_set` and `(a & b) != 0`
    // `bin_neg`: `(a, b)` where `on_set <= a | b` and `(a | b) != !0`
    let bin_lim = binate.len().min(40);
    let mut bin_pos: Vec<(Signal, Signal, Vec<u64>)> = Vec::new();
    let mut bin_neg: Vec<(Signal, Signal, Vec<u64>)> = Vec::new();
    let mut tmp = vec![0u64; n_words];

    for (i, &(di, idx_i)) in binate.iter().take(bin_lim).enumerate() {
        for &(dj, idx_j) in binate.iter().take(bin_lim).skip(i + 1) {
            for ci in [false, true] {
                for cj in [false, true] {
                    // Check `a & b <= on_set` (i.e. `(a & b) & off_set == 0`)
                    if bin_pos.len() < 64 {
                        let mut any_on = false;
                        let mut ok = true;
                        for w in 0..n_words {
                            let wi = if ci {
                                !store.words(idx_i)[w]
                            } else {
                                store.words(idx_i)[w]
                            };
                            let wj = if cj {
                                !store.words(idx_j)[w]
                            } else {
                                store.words(idx_j)[w]
                            };
                            let p = wi & wj;
                            if (p & off_set[w]) != 0 {
                                ok = false;
                                break;
                            }
                            tmp[w] = p;
                            any_on |= p != 0;
                        }
                        if ok && any_on {
                            let sa = Signal::new(di, ci);
                            let sb = Signal::new(dj, cj);
                            // Check if `p == on_set` (rare, catches missed 1-resub if binate)
                            if tmp == on_set {
                                return Some(Expr::And2(sa, sb));
                            }
                            // 2-resub: `(a & b) | u == on_set`
                            for &u in &pos_unate {
                                if (0..n_words)
                                    .all(|w| (on_set[w] & !(tmp[w] | store.word(u, w))) == 0)
                                {
                                    return Some(Expr::AndOr(sa, sb, u.signal));
                                }
                            }
                            bin_pos.push((sa, sb, tmp.clone()));
                        }
                    }
                    // Check `on_set <= a | b` (i.e. `on_set & !(a | b) == 0`)
                    if bin_neg.len() < 64 {
                        let mut any_off = false;
                        let mut ok = true;
                        for w in 0..n_words {
                            let wi = if ci {
                                !store.words(idx_i)[w]
                            } else {
                                store.words(idx_i)[w]
                            };
                            let wj = if cj {
                                !store.words(idx_j)[w]
                            } else {
                                store.words(idx_j)[w]
                            };
                            let q = wi | wj;
                            if (on_set[w] & !q) != 0 {
                                ok = false;
                                break;
                            }
                            tmp[w] = q;
                            any_off |= (!q) != 0;
                        }
                        if ok && any_off {
                            let sa = Signal::new(di, ci);
                            let sb = Signal::new(dj, cj);
                            if is_subset(&tmp, &on_set) {
                                return Some(Expr::Or2(sa, sb));
                            }
                            // 2-resub: `(a | b) & v == on_set`
                            for &v in &neg_unate {
                                if (0..n_words)
                                    .all(|w| (off_set[w] & tmp[w] & store.word(v, w)) == 0)
                                {
                                    return Some(Expr::OrAnd(sa, sb, v.signal));
                                }
                            }
                            bin_neg.push((sa, sb, tmp.clone()));
                        }
                    }
                }
            }
        }
    }

    if max_added <= 2 {
        return None;
    }

    // 3-resub: `(a & b) | (c & d)` (catches MUXes, XORs, 2-cube SOPs) and dual `(a | b) & (c | d)`.
    for i in 0..bin_pos.len() {
        let (a, b, ref pi) = bin_pos[i];
        for (c, d, pj) in &bin_pos[i + 1..] {
            if (0..n_words).all(|w| (on_set[w] & !(pi[w] | pj[w])) == 0) {
                return Some(Expr::OrOfAnds(a, b, *c, *d));
            }
        }
        // `(a & b) | u1 | u2`
        for j in 0..pos_lim {
            for k in j + 1..pos_lim {
                if (0..n_words).all(|w| {
                    (on_set[w]
                        & !(pi[w] | store.word(pos_unate[j], w) | store.word(pos_unate[k], w)))
                        == 0
                }) {
                    return Some(Expr::AndOrOr(
                        a,
                        b,
                        pos_unate[j].signal,
                        pos_unate[k].signal,
                    ));
                }
            }
        }
    }
    for i in 0..bin_neg.len() {
        let (a, b, ref qi) = bin_neg[i];
        for (c, d, qj) in &bin_neg[i + 1..] {
            if (0..n_words).all(|w| (off_set[w] & qi[w] & qj[w]) == 0) {
                return Some(Expr::AndOfOrs(a, b, *c, *d));
            }
        }
        // `(a | b) & v1 & v2`
        for j in 0..neg_lim {
            for k in j + 1..neg_lim {
                if (0..n_words).all(|w| {
                    (off_set[w] & qi[w] & store.word(neg_unate[j], w) & store.word(neg_unate[k], w))
                        == 0
                }) {
                    return Some(Expr::OrAndAnd(
                        a,
                        b,
                        neg_unate[j].signal,
                        neg_unate[k].signal,
                    ));
                }
            }
        }
    }

    None
}
