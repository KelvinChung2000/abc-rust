//! LUT-mapped AIG to Sfm network (ABC's `Gia_ManExtractMfs`, `aig/gia/giaMfs.c`).

use crate::aig::{Aig, Lit, Var};
use crate::design::Design;
use crate::map::mapping::LutMapping;
use crate::opt::sfm::ntk::{Network, ObjId, ObjSpec};
use crate::truth::{ELEMENTARY6, cone_truth, min_base, word_count};

/// Where the AIG's objects went in the Sfm network (ABC's copy array), plus the
/// terminal counts both directions need.
#[derive(Debug)]
pub struct Extraction {
    /// Sfm object of each CI, by CI position.
    pub ci_ids: Vec<ObjId>,
    pub const_id: ObjId,
    /// Sfm object of each CO, by CO position; consecutive ids.
    pub co_ids: Vec<ObjId>,
    /// Sfm object of every AIG var that has one (CIs, constant, LUT roots).
    pub var_ids: Vec<Option<ObjId>>,
    pub real_pi_count: usize,
    pub real_po_count: usize,
    pub black_box_inputs: usize,
    pub black_box_outputs: usize,
}

impl Extraction {
    fn id_of(&self, var: Var) -> ObjId {
        self.var_ids[var.index()].unwrap_or_else(|| panic!("AIG var {var:?} has no Sfm object"))
    }

    /// Sfm object of the driver of CO `co`.
    pub fn driver_id(&self, aig: &Aig, co: usize) -> ObjId {
        self.id_of(aig.cos()[co].var())
    }

    /// CO position of an Sfm object that represents a CO.
    pub fn co_position(&self, id: ObjId) -> usize {
        let first = self.co_ids[0].index();
        assert!(
            id.index() >= first && id.index() < first + self.co_ids.len(),
            "{id:?} is not a CO object"
        );
        id.index() - first
    }
}

fn buffer_truth(complemented: bool) -> Vec<u64> {
    vec![if complemented {
        !ELEMENTARY6[0]
    } else {
        ELEMENTARY6[0]
    }]
}

/// Port of Gia_ManExtractMfs (giaMfs.c).
///
/// # Panics
/// If the mapping, the timing manager and the box AIG disagree on the interface.
pub fn extract(design: &Design, mapping: &LutMapping) -> (Network, Extraction) {
    let aig = design.aig();
    let timing = design.timing();
    let box_count = timing.map_or(0, |t| t.boxes().len());
    let ci_count = aig.cis().len();
    let co_count = aig.cos().len();
    if let Some(t) = timing {
        assert_eq!(
            t.ci_num(),
            ci_count,
            "timing manager and AIG disagree on the CI count"
        );
        assert_eq!(
            t.co_num(),
            co_count,
            "timing manager and AIG disagree on the CO count"
        );
    }
    let real_pi_count = match timing {
        Some(t) if box_count > 0 => t.pi_num(),
        _ => ci_count,
    };
    let real_po_count = match timing {
        Some(t) if box_count > 0 => t.po_num(),
        _ => co_count,
    };
    let (bb_ins, bb_outs) = timing.map_or((0, 0), |t| t.black_box_io_counts());
    let mut luts: Vec<_> = mapping.luts.iter().collect();
    luts.sort_by_key(|lut| lut.root);
    let obj_count = ci_count + 1 + luts.len() + co_count + bb_ins + bb_outs;
    let mut objs: Vec<ObjSpec> = (0..obj_count)
        .map(|_| ObjSpec {
            fanins: Vec::new(),
            fixed: false,
            empty: false,
            truth: vec![0],
        })
        .collect();
    let mut var_ids: Vec<Option<ObjId>> = vec![None; aig.num_vars()];
    let mut counter = bb_outs;
    let mut next_id = || {
        let id = ObjId::from_index(counter);
        counter += 1;
        id
    };
    let ci_ids: Vec<ObjId> = aig
        .cis()
        .iter()
        .map(|&ci| {
            let id = next_id();
            var_ids[ci.index()] = Some(id);
            id
        })
        .collect();
    let const_id = next_id();
    objs[const_id.index()].fixed = true;
    var_ids[Var::CONST.index()] = Some(const_id);
    for lut in &luts {
        let id = next_id();
        let mut fanins: Vec<ObjId> = lut
            .leaves
            .iter()
            .map(|leaf| {
                var_ids[leaf.index()].unwrap_or_else(|| panic!("LUT leaf {leaf:?} is not driven"))
            })
            .collect();
        assert!(
            fanins.len() < 16,
            "LUT at {:?} has more than 15 leaves",
            lut.root
        );
        let mut truth = cone_truth(aig, lut.root, &lut.leaves);
        let n_vars = min_base(&mut truth, &mut fanins);
        truth.truncate(word_count(n_vars));
        objs[id.index()].fanins = fanins;
        objs[id.index()].truth = truth;
        var_ids[lut.root.index()] = Some(id);
    }
    let co_ids: Vec<ObjId> = aig
        .cos()
        .iter()
        .enumerate()
        .map(|(i, &driver)| {
            let id = next_id();
            let fanin = var_ids[driver.var().index()].unwrap_or_else(|| {
                panic!("CO {i} driver {driver:?} is not a LUT root, CI or constant")
            });
            let obj = &mut objs[id.index()];
            obj.fanins = vec![fanin];
            if i < co_count - real_po_count {
                obj.fixed = true;
                obj.empty = true;
                obj.truth = buffer_truth(driver.is_complemented());
            }
            id
        })
        .collect();
    let next = counter;
    assert_eq!(next + bb_ins, obj_count, "Sfm object count mismatch");
    let extraction = Extraction {
        ci_ids,
        const_id,
        co_ids,
        var_ids,
        real_pi_count,
        real_po_count,
        black_box_inputs: bb_ins,
        black_box_outputs: bb_outs,
    };
    if let (Some(timing), Some(box_aig)) = (timing, design.box_aig()) {
        add_box_functions(aig, &extraction, timing, box_aig, &mut objs);
    }
    let ntk = Network::new(objs, bb_outs + real_pi_count, real_po_count + bb_ins);
    (ntk, extraction)
}

/// The `p->pAigExtra` part of Gia_ManExtractMfs (giaMfs.c): white-box outputs get the box
/// AIG's functions of the box inputs, black-box outputs become buffers of special PIs and
/// black-box inputs drive special POs.
fn add_box_functions(
    aig: &Aig,
    ex: &Extraction,
    timing: &crate::tim::TimingManager,
    box_aig: &Aig,
    objs: &mut [ObjSpec],
) {
    let obj_count = objs.len();
    let (mut bb_in, mut bb_out) = (0, 0);
    let mut cur_ci = ex.real_pi_count;
    let mut cur_co = 0;
    for tbox in timing.boxes() {
        let (n_ins, n_outs) = (tbox.inputs, tbox.outputs);
        if !tbox.black {
            assert!(
                n_ins <= box_aig.cis().len(),
                "white box with {n_ins} inputs exceeds the {} box AIG CIs",
                box_aig.cis().len()
            );
            let leaves = &box_aig.cis()[..n_ins];
            for j in 0..n_outs {
                let id = ex.ci_ids[cur_ci + j];
                let mut fanins: Vec<ObjId> = ex.co_ids[cur_co..cur_co + n_ins].to_vec();
                let out: Lit = box_aig.cos()[cur_ci - ex.real_pi_count + j];
                // ABC reads one word for constant and CI drivers; full tables avoid its
                // out-of-bounds reads when the box has more than six inputs.
                let mut truth = cone_truth(box_aig, out.var(), leaves);
                if out.is_complemented() {
                    truth.iter_mut().for_each(|w| *w = !*w);
                }
                let n_vars = min_base(&mut truth, &mut fanins);
                truth.truncate(word_count(n_vars));
                let obj = &mut objs[id.index()];
                obj.fanins = fanins;
                obj.fixed = true;
                obj.truth = truth;
            }
        } else {
            for j in 0..n_outs {
                let id = ex.ci_ids[cur_ci + j];
                let obj = &mut objs[id.index()];
                assert!(obj.fanins.is_empty(), "black-box output already has fanins");
                obj.fanins = vec![ObjId::from_index(bb_out)];
                bb_out += 1;
                obj.fixed = true;
                obj.empty = true;
                obj.truth = vec![ELEMENTARY6[0]];
            }
            for i in 0..n_ins {
                let po = &mut objs[obj_count - ex.black_box_inputs + bb_in];
                bb_in += 1;
                assert!(po.fanins.is_empty(), "special PO already has a fanin");
                po.fanins = vec![ex.co_ids[cur_co + i]];
            }
        }
        for i in 0..n_ins {
            let driver = aig.cos()[cur_co + i].var();
            if aig.is_ci(driver) {
                objs[ex.id_of(driver).index()].empty = true;
            }
        }
        cur_co += n_ins;
        cur_ci += n_outs;
    }
    cur_co += ex.real_po_count;
    assert_eq!(
        cur_ci,
        aig.cis().len(),
        "boxes do not cover the box-output CIs"
    );
    assert_eq!(
        cur_co,
        aig.cos().len(),
        "boxes do not cover the box-input COs"
    );
    assert_eq!(
        cur_ci - ex.real_pi_count,
        box_aig.cos().len(),
        "box AIG CO count differs from the box output count"
    );
    assert_eq!(bb_in, ex.black_box_inputs, "black-box input count mismatch");
    assert_eq!(
        bb_out, ex.black_box_outputs,
        "black-box output count mismatch"
    );
}
