//! Port of Gia_ManSweepWithBoxes (giaSweep.c): the box-aware wrapper ABC runs around an
//! equivalence engine. The design is unnormalized, its boxes are collapsed into one AIG with
//! the box AIG, the engine computes classes on that AIG, the equivalent nodes of the boxed
//! design are merged (never across flop-input boxes, carry chains or clock domains), unused
//! boxes and flops are dropped and the result is normalized.
//!
//! ABC GIA object ids include CO objects; [`Aig`] has none, so every id here is the GIA id with
//! the COs skipped. The mapping is monotonic, so "lowest id" decisions are unchanged.

use crate::aig::dup::{dup_perm_flop, dup_remap_equiv, is_normalized};
use crate::aig::equiv::{EquivClasses, Representatives};
use crate::aig::seq::SeqAig;
use crate::aig::strash::Strash;
use crate::aig::{Aig, Lit, Node, Var};
use crate::tim::TimingManager;

use super::dup::{Collapsed, dup_collapse, dup_normalize, dup_unnormalize, dup_with_boxes};
use super::{ClockDomain, Design, DesignError};

/// The equivalence engine of Gia_ManSweepWithBoxes.
pub enum Engine<'a, E> {
    /// `pParsC`: Gia_ManFraigSweepPerform on the combinational collapsed AIG (`fSeq = 0`),
    /// as `&sweep` calls it.
    Comb(&'a mut dyn FnMut(&Aig) -> Result<Representatives, E>),
    /// `pParsS`: Cec_ManLSCorrespondenceClasses on the sequential collapsed AIG (`fSeq = 1`),
    /// as `&scorr` calls it; designs with several clock domains are swept per domain.
    Seq(&'a mut dyn FnMut(&SeqAig) -> Result<EquivClasses, E>),
}

/// Port of Gia_ManSweepWithBoxes (giaSweep.c) with `fConst = fEquiv = 0`.
///
/// # Panics
/// If the design has no timing manager.
pub fn sweep_with_boxes<E: From<DesignError>>(
    design: &Design,
    engine: Engine<'_, E>,
) -> Result<Design, E> {
    check_sweepable(design)?;
    match engine {
        Engine::Seq(compute) if design.clock_domain_num() > 1 => {
            sweep_with_boxes_and_domains(design, compute)
        }
        Engine::Comb(compute) => {
            let net = dup_unnormalize(design).map_err(DesignError::from)?;
            let collapsed = dup_collapse(&net, None, false)?;
            let reprs = compute(collapsed.seq.aig())?;
            assert_eq!(
                reprs.len(),
                collapsed.seq.aig().num_vars(),
                "representatives must cover the collapsed AIG"
            );
            let selected = select_reprs(&net, &collapsed, |var| reprs.var_or_self(var));
            let net = dup_with_boxes(&fraig_reduce(net, &selected), false);
            Ok(dup_normalize(net))
        }
        Engine::Seq(compute) => {
            let net = dup_unnormalize(design).map_err(DesignError::from)?;
            let collapsed = dup_collapse(&net, None, true)?;
            let classes = compute(&collapsed.seq)?;
            check_classes(&classes, &collapsed.seq);
            let selected = select_reprs(&net, &collapsed, |var| classes.repr_self(var));
            let net = dup_with_boxes(&fraig_reduce(net, &selected), true);
            Ok(dup_normalize(net))
        }
    }
}

/// Port of Gia_ManSweepWithBoxesAndDomains (giaSweep.c): one sweep per clock domain with at
/// least two flops, each on the result of the previous one.
fn sweep_with_boxes_and_domains<E: From<DesignError>>(
    design: &Design,
    compute: &mut dyn FnMut(&SeqAig) -> Result<EquivClasses, E>,
) -> Result<Design, E> {
    let num_domains = max_domain(design.reg_classes().unwrap_or_default());
    let mut net = dup_unnormalize(design).map_err(DesignError::from)?;
    for d in 1..=num_domains {
        let domain = ClockDomain(d);
        let classes = net.reg_classes().unwrap_or_default();
        if classes.iter().filter(|&&c| c == domain).count() < 2 {
            continue;
        }
        let collapsed = dup_collapse(&net, None, true)?;
        let equivs = sweep_compute_one_domain_equivs(&collapsed.seq, classes, domain, compute)?;
        let selected = select_reprs(&net, &collapsed, |var| equivs.repr_self(var));
        net = dup_with_boxes(&fraig_reduce(net, &selected), true);
    }
    Ok(dup_normalize(net))
}

/// Port of Gia_ManSweepComputeOneDomainEquivs (giaSweep.c): the flops of `domain` stay flops,
/// the others become PIs and POs, and the classes found are mapped back onto `collapsed`.
fn sweep_compute_one_domain_equivs<E>(
    collapsed: &SeqAig,
    classes: &[ClockDomain],
    domain: ClockDomain,
    compute: &mut dyn FnMut(&SeqAig) -> Result<EquivClasses, E>,
) -> Result<EquivClasses, E> {
    assert!(
        domain.0 >= 1 && domain.0 <= max_domain(classes),
        "domain {domain:?} out of range"
    );
    assert_eq!(collapsed.num_regs(), classes.len(), "one register per flop");
    let mut perm: Vec<usize> = (0..classes.len())
        .filter(|&i| classes[i] != domain)
        .collect();
    let others = perm.len();
    perm.extend((0..classes.len()).filter(|&i| classes[i] == domain));
    let (permuted, old_to_new) = dup_perm_flop(collapsed, &perm);
    let permuted = SeqAig::new(permuted.into_aig(), perm.len() - others);
    let equivs = compute(&permuted)?;
    check_classes(&equivs, &permuted);
    let mut new_to_old = vec![Var::CONST; old_to_new.len()];
    for (old, &new) in old_to_new.iter().enumerate() {
        new_to_old[new.index()] = Var::from_index(old);
    }
    Ok(dup_remap_equiv(
        &equivs,
        &new_to_old,
        collapsed.aig().num_vars(),
    ))
}

/// `Vec_IntFindMax(vRegClasses)`.
fn max_domain(classes: &[ClockDomain]) -> u32 {
    classes.iter().map(|d| d.0).max().unwrap_or(0)
}

fn check_classes(classes: &EquivClasses, seq: &SeqAig) {
    assert_eq!(
        classes.num_vars(),
        seq.aig().num_vars(),
        "equivalence classes must cover every var of the collapsed AIG"
    );
}

/// What ABC asserts on this path: a timing manager with boxes, a box AIG, a normalized AIG,
/// boxes with inputs and outputs (Gia_ManComputeCarryOuts), and flop inputs driven by CIs (the
/// outputs of their flop boxes, Gia_ManFraigSelectReprs).
fn check_sweepable(design: &Design) -> Result<(), DesignError> {
    let tim = design
        .timing()
        .expect("Gia_ManSweepWithBoxes needs a timing manager");
    if design.box_aig().is_none() {
        return Err(DesignError::MissingBoxAig);
    }
    let aig = design.aig();
    check_normalized(aig)?;
    if let Some((box_index, b)) = tim
        .boxes()
        .iter()
        .enumerate()
        .find(|(_, b)| b.inputs == 0 || b.outputs == 0)
    {
        return Err(DesignError::EmptyBoxSide {
            box_index,
            inputs: b.inputs,
            outputs: b.outputs,
        });
    }
    let first_flop_co = aig.cos().len() - design.reg_box_num();
    for (flop, co) in aig.cos()[first_flop_co..].iter().enumerate() {
        if !aig.is_ci(co.var()) {
            return Err(DesignError::FlopInputNotBoxOutput { flop });
        }
    }
    Ok(())
}

/// Port of Gia_ManComputeCarryOuts (giaSweep.c): a box output that drives the last input of a
/// box and is the last output of its own box (a carry chain link), plus the last output of the
/// receiving box when nothing reads it.
fn compute_carry_outs(aig: &Aig, tim: &TimingManager) -> Vec<Var> {
    let refs = aig.fanout_counts();
    let mut carry_outs = Vec::with_capacity(tim.box_num());
    for b in tim.boxes() {
        let driver = aig.cos()[b.input_range().end - 1].var();
        let Some(position) = aig.ci_position(driver) else {
            continue;
        };
        let Some(source) = tim.box_for_ci(position) else {
            continue;
        };
        if position == tim.boxes()[source].output_range().end - 1 {
            carry_outs.push(driver);
            let last = aig.cis()[b.output_range().end - 1];
            if refs[last.index()] == 0 {
                carry_outs.push(last);
            }
        }
    }
    carry_outs
}

/// Port of Gia_ManFraigMarkRestrictedBoxOutputs (giaSweep.c) without `vFlopClasses`: for flop
/// `i` in domain 0, marks the CI at position `i + 1`, which ABC takes to be the box output
/// feeding that flop.
fn mark_restricted_box_outputs(aig: &Aig, classes: &[ClockDomain]) -> Vec<bool> {
    let mut marks = vec![false; aig.num_vars()];
    for (i, &domain) in classes.iter().enumerate() {
        if domain == ClockDomain::UNMERGEABLE
            && let Some(&ci) = aig.cis().get(i + 1)
        {
            marks[ci.index()] = true;
        }
    }
    marks
}

/// Port of Gia_ManFraigCheckFlopRestrictions (giaSweep.c) without `vFlopClasses`: whether
/// merging `var` into `repr` is forbidden. ABC treats the last register-class-count CIs as flop
/// outputs here.
fn check_flop_restrictions(
    aig: &Aig,
    classes: Option<&[ClockDomain]>,
    restricted: &[bool],
    var: Var,
    repr: Var,
) -> bool {
    let (var_ci, repr_ci) = (aig.ci_position(var), aig.ci_position(repr));
    if var_ci.is_some() && restricted[var.index()] {
        return true;
    }
    if repr_ci.is_some() && restricted[repr.index()] {
        return true;
    }
    let (Some(classes), Some(var_ci)) = (classes, var_ci) else {
        return false;
    };
    let first_flop = aig.cis().len() - classes.len();
    let flop_of = |ci: usize| ci.checked_sub(first_flop);
    let (Some(cur), Some(rep)) = (flop_of(var_ci), repr_ci.and_then(flop_of)) else {
        return false;
    };
    let (domain_cur, domain_repr) = (classes[cur], classes[rep]);
    domain_cur == ClockDomain::UNMERGEABLE
        || domain_repr == ClockDomain::UNMERGEABLE
        || domain_cur != domain_repr
}

/// Port of Gia_ManFraigSelectReprs (giaSweep.c) without the verbose-only statistics: for each
/// var of `net`, the literal of an earlier var it may be replaced by. The first var (in order)
/// whose copy lands in a class of `collapsed` represents every later var landing there.
/// Flop-input box outputs and carry links are never merged. `repr_self` is
/// `Gia_ObjReprSelf` on the collapsed AIG.
fn select_reprs(
    net: &Design,
    collapsed: &Collapsed,
    repr_self: impl Fn(Var) -> Var,
) -> Vec<Option<Lit>> {
    let aig = net.aig();
    let tim = net.timing().expect("checked by check_sweepable");
    let clp = collapsed.seq.aig();
    let mut fixed = vec![false; aig.num_vars()];
    for co in &aig.cos()[aig.cos().len() - net.reg_box_num()..] {
        assert!(aig.is_ci(co.var()), "every flop input is driven by a CI");
        fixed[co.var().index()] = true;
    }
    for var in compute_carry_outs(aig, tim) {
        fixed[var.index()] = true;
    }
    let restricted = match net.reg_classes() {
        Some(classes) => mark_restricted_box_outputs(aig, classes),
        None => vec![false; aig.num_vars()],
    };
    let phases = clp.phases();
    let mut reprs: Vec<Option<Lit>> = vec![None; aig.num_vars()];
    let mut clp_to_gia: Vec<Option<Var>> = vec![None; clp.num_vars()];
    clp_to_gia[Var::CONST.index()] = Some(Var::CONST);
    for index in 1..aig.num_vars() {
        let var = Var::from_index(index);
        if aig.is_ci(var) && fixed[index] {
            continue;
        }
        let Some(lit_clp) = collapsed.values[index] else {
            continue;
        };
        let repr_clp = repr_self(lit_clp.var());
        let Some(repr) = clp_to_gia[repr_clp.index()] else {
            clp_to_gia[repr_clp.index()] = Some(var);
            continue;
        };
        let lit_clp2 = collapsed.values[repr.index()].expect("a representative has a copy");
        assert_eq!(
            repr_self(lit_clp2.var()),
            repr_clp,
            "a representative lands in the class it represents"
        );
        if check_flop_restrictions(aig, net.reg_classes(), &restricted, var, repr) {
            continue;
        }
        let complement = lit_clp.is_complemented()
            ^ lit_clp2.is_complemented()
            ^ phases[lit_clp.var().index()]
            ^ phases[lit_clp2.var().index()];
        assert!(repr < var, "a representative precedes the var it replaces");
        reprs[index] = Some(Lit::new(repr, complement));
    }
    reprs
}

/// Port of Gia_ManFraigReduceGia (giaSweep.c), with the Gia_ManTransferTiming pair that moves
/// the box data along: every fanin with a representative reads the representative instead.
fn fraig_reduce(net: Design, reprs: &[Option<Lit>]) -> Design {
    let src = net.aig();
    let mut new = Strash::new();
    let mut values = crate::aig::dup::start_values(src.num_vars());
    // Gia_ObjFanin0CopyRepr; `node` is the AND or CO reading `fanin`.
    let copy_repr =
        |values: &[Option<Lit>], fanin: Lit, node: Option<Var>| match reprs[fanin.var().index()] {
            None => crate::aig::dup::copy_lit(values, fanin),
            Some(repr) => {
                if let Some(node) = node {
                    assert!(repr.var() < node, "representatives precede their users");
                }
                crate::aig::dup::copy_lit(values, Lit::new(repr.var(), false))
                    .not_cond(fanin.is_complemented() ^ repr.is_complemented())
            }
        };
    for index in 1..src.num_vars() {
        let var = Var::from_index(index);
        values[index] = Some(match src.node(var) {
            Node::Ci { .. } => new.add_ci(),
            Node::And { .. } => {
                let (fanin0, fanin1) = src.fanins(var);
                let lit0 = copy_repr(&values, fanin0, Some(var));
                let lit1 = copy_repr(&values, fanin1, Some(var));
                new.and(lit0, lit1)
            }
            Node::Const => unreachable!("only var 0 is the constant"),
        });
    }
    for &co in src.cos() {
        let lit = copy_repr(&values, co, None);
        new.add_co(lit);
    }
    Design {
        aig: new.into_aig(),
        ..net
    }
}

pub(crate) fn check_normalized(aig: &Aig) -> Result<(), DesignError> {
    if is_normalized(aig) {
        return Ok(());
    }
    let (position, &ci) = aig
        .cis()
        .iter()
        .enumerate()
        .find(|&(i, ci)| ci.index() != i + 1)
        .expect("an unnormalized AIG has a misplaced CI");
    Err(DesignError::NotNormalized {
        position,
        found: ci.index(),
    })
}
