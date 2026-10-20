//! Sfm network back to a LUT-mapped AIG (ABC's `Gia_ManInsertMfs`, `aig/gia/giaMfs.c`).

use crate::aig::{Aig, Lit, Var};
use crate::design::Design;
use crate::design::dup::update_extra_aig2;
use crate::map::mapping::{Lut, LutMapping};
use crate::opt::sfm::extract::Extraction;
use crate::opt::sfm::ntk::{BoxGroup, Network, ObjId};
use crate::truth::ELEMENTARY6;
use crate::truth::factor::truth_to_aig;

/// Which side of a box an Sfm object sits on (the complement bit of ABC's `vGroupMap`).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum BoxPin {
    /// A box-input CO.
    Input,
    /// A box-output CI.
    Output,
}

/// Port of Gia_ManFromIfLogicCreateLut (giaIf.c): builds the AIG of `truth` over `leaves`
/// and records a LUT unless the result is a constant or one of the leaves.
fn create_lut(aig: &mut Aig, truth: &[u64], leaves: &[Lit], luts: &mut Vec<Lut>) -> Lit {
    let lit = truth_to_aig(aig, truth, leaves);
    if lit.var() == Var::CONST || leaves.iter().any(|l| l.var() == lit.var()) {
        return lit;
    }
    luts.push(Lut {
        root: lit.var(),
        leaves: leaves.iter().map(|l| l.var()).collect(),
    });
    lit
}

/// Port of Gia_ManInsertMfs (giaMfs.c) with `fAllBoxes` from `all_boxes`: the rebuilt design
/// and its mapping.
pub fn insert(
    design: &Design,
    ntk: &Network,
    ex: &Extraction,
    all_boxes: bool,
) -> (Design, LutMapping) {
    let aig = design.aig();
    let timing = design.timing();
    let box_list = timing.map_or(&[][..], |t| t.boxes());
    let n_bb_outs = ex.black_box_outputs;
    let obj_count = ntk.obj_count();
    let mut groups = vec![BoxGroup::default(); box_list.len()];
    let mut group_of: Vec<Option<usize>> = vec![None; obj_count];
    let mut pin_of: Vec<Option<BoxPin>> = vec![None; obj_count];
    let (mut cur_ci, mut cur_co) = (ex.real_pi_count, 0);
    for (i, tbox) in box_list.iter().enumerate() {
        for k in 0..tbox.inputs {
            let id = ex.co_ids[cur_co + k];
            groups[i].objs.push(id);
            group_of[id.index()] = Some(i);
            pin_of[id.index()] = Some(BoxPin::Input);
        }
        for k in 0..tbox.outputs {
            let id = ex.ci_ids[cur_ci + k];
            groups[i].objs.push(id);
            group_of[id.index()] = Some(i);
            pin_of[id.index()] = Some(BoxPin::Output);
        }
        cur_co += tbox.inputs;
        cur_ci += tbox.outputs;
    }
    assert_eq!(
        cur_ci,
        aig.cis().len(),
        "boxes do not cover the box-output CIs"
    );
    assert_eq!(
        cur_co + ex.real_po_count,
        aig.cos().len(),
        "boxes do not cover the box-input COs"
    );

    let mut pi_box: Vec<Option<usize>> = Vec::new();
    let mut bb_of_ci: Vec<Option<usize>> = vec![None; aig.cis().len()];
    if n_bb_outs > 0 {
        pi_box = vec![None; n_bb_outs + ex.real_pi_count];
        let mut bb_out = 0;
        let mut cur_ci = ex.real_pi_count;
        for (i, tbox) in box_list.iter().enumerate() {
            if tbox.black {
                for k in 0..tbox.outputs {
                    pi_box[bb_out] = Some(i);
                    bb_of_ci[cur_ci + k] = Some(bb_out);
                    bb_out += 1;
                }
            }
            cur_ci += tbox.outputs;
        }
        assert_eq!(bb_out, n_bb_outs, "black-box output count mismatch");
    }
    let mut bb_out_lit: Vec<Option<Lit>> = vec![None; n_bb_outs];
    let (topo, mut boxes_left) = ntk.dfs(&groups, &group_of, &pi_box, all_boxes);
    boxes_left.sort_unstable();
    boxes_left.dedup();
    let mut keep = vec![false; box_list.len()];
    for &b in &boxes_left {
        keep[b] = true;
    }
    assert!(
        !topo.is_empty(),
        "the Sfm network has no logic reachable from the POs"
    );

    let mut new = Aig::new();
    let mut luts: Vec<Lut> = Vec::new();
    let mut mfs2gia: Vec<Option<Lit>> = vec![None; obj_count];
    mfs2gia[ex.const_id.index()] = Some(Lit::FALSE);
    for (i, &id) in ex.ci_ids.iter().enumerate() {
        let tbox = timing.and_then(|t| t.box_for_ci(i));
        if tbox.is_some_and(|b| !keep[b]) {
            mfs2gia[id.index()] = None;
            if let Some(bb) = bb_of_ci[i] {
                bb_out_lit[bb] = None;
            }
            continue;
        }
        let lit = new.add_ci();
        mfs2gia[id.index()] = Some(lit);
        if let Some(bb) = bb_of_ci[i] {
            bb_out_lit[bb] = Some(lit);
        }
    }
    let mut co_drivers: Vec<Option<Lit>> = vec![None; aig.cos().len()];
    for &id in &topo {
        let truth = ntk.truth(id);
        let pin = pin_of[id.index()];
        let fanins = ntk.fanins(id);
        // A black-box output buffer stands for the CI it feeds.
        if pin == Some(BoxPin::Output) && fanins.len() == 1 && fanins[0].index() < n_bb_outs {
            let lit = bb_out_lit[fanins[0].index()].expect("kept black-box output has a CI");
            mfs2gia[id.index()] = Some(lit);
            continue;
        }
        let leaves: Vec<Lit> = fanins
            .iter()
            .map(|&f: &ObjId| {
                let lit = if f.index() < n_bb_outs {
                    bb_out_lit[f.index()]
                } else {
                    mfs2gia[f.index()]
                };
                lit.unwrap_or_else(|| panic!("fanin {f:?} of {id:?} was not rebuilt"))
            })
            .collect();
        let lit = match pin {
            None => {
                assert!(ntk.is_used(id), "unused Sfm node {id:?} reached from a PO");
                create_lut(&mut new, truth, &leaves, &mut luts)
            }
            Some(BoxPin::Output) => match mfs2gia[id.index()] {
                Some(lit) => lit,
                None => continue,
            },
            Some(BoxPin::Input) => {
                let word = truth[0];
                assert!(
                    word == ELEMENTARY6[0] || word == !ELEMENTARY6[0],
                    "box-input CO {id:?} is not a buffer or inverter"
                );
                let lit = if word == ELEMENTARY6[0] {
                    leaves[0]
                } else {
                    !leaves[0]
                };
                co_drivers[ex.co_position(id)] = Some(lit);
                lit
            }
        };
        mfs2gia[id.index()] = Some(lit);
    }
    let internal_cos = aig.cos().len() - ex.real_po_count;
    for (i, &driver) in aig.cos().iter().enumerate() {
        if i < internal_cos {
            if let Some(lit) = co_drivers[i] {
                new.add_co(lit);
            }
            continue;
        }
        let lit = mfs2gia[ex.driver_id(aig, i).index()].expect("PO driver was rebuilt");
        new.add_co(if driver.is_complemented() { !lit } else { lit });
    }
    let timing_new = timing.map(|t| t.reduce(&boxes_left, 0));
    let box_aig_new = design.box_aig().map(|box_aig| {
        let t = timing.expect("a box AIG comes with a timing manager");
        update_extra_aig2(t, box_aig, &boxes_left)
    });
    let inserted = Design::new(
        new,
        timing_new,
        box_aig_new,
        design.reg_classes().map(<[_]>::to_vec),
        design.reg_inits().map(<[_]>::to_vec),
    )
    .expect("Gia_ManInsertMfs keeps the design consistent");
    (inserted, LutMapping { luts })
}
