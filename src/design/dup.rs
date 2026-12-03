//! The box-aware GIA duplicators (giaTim.c, giaSweep.c). Each creates nodes in the order ABC
//! creates them.
//!
//! An unnormalized design places each box's output CIs right after the cones of its input COs;
//! CI and CO positions stay those of the normalized design, so the timing manager carries over.

use crate::aig::dup::{cleanup, cleanup_remap, copy_lit, dup_move_last, dup_selected_outputs};
use crate::aig::dup::{has_dangling, is_normalized, start_values};
use crate::aig::seq::SeqAig;
use crate::aig::strash::Strash;
use crate::aig::{Aig, Lit, Node, Var};
use crate::tim::TimingManager;

use super::{Design, DesignError, FlopInit};

/// One step of Gia_ManOrderWithBoxes: a CI or AND, or the CO at a position.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum OrderItem {
    Obj(Var),
    Co(usize),
}

/// Gia_ManOrderWithBoxes returns NULL: input `input` of box `box_index` depends on CI `ci`, an
/// output of a later box.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct BoxOrderError {
    pub box_index: usize,
    pub input: usize,
    pub ci: usize,
}

impl From<BoxOrderError> for DesignError {
    fn from(err: BoxOrderError) -> DesignError {
        DesignError::BoxOrder {
            box_index: err.box_index,
            input: err.input,
            ci: err.ci,
        }
    }
}

/// Port of Gia_ManOrderWithBoxes_rec (giaTim.c): sibling, fanin 0, fanin 1, then the node.
/// `Err` carries the CI position of an unplaced CI in the cone.
fn order_rec(
    aig: &Aig,
    siblings: Option<&[Option<Var>]>,
    root: Var,
    visited: &mut [bool],
    order: &mut Vec<OrderItem>,
) -> Result<(), usize> {
    struct Frame {
        var: Var,
        child: u8,
    }
    if visited[root.index()] {
        return Ok(());
    }
    visited[root.index()] = true;
    if let Node::Ci { position } = aig.node(root) {
        return Err(position);
    }
    let mut stack = vec![Frame {
        var: root,
        child: 0,
    }];
    while let Some(frame) = stack.last_mut() {
        let var = frame.var;
        let (fanin0, fanin1) = aig.fanins(var);
        let child = match frame.child {
            0 => siblings.and_then(|s| s[var.index()]),
            1 => Some(fanin0.var()),
            2 => Some(fanin1.var()),
            _ => {
                order.push(OrderItem::Obj(var));
                stack.pop();
                continue;
            }
        };
        frame.child += 1;
        let Some(child) = child else { continue };
        if visited[child.index()] {
            continue;
        }
        visited[child.index()] = true;
        match aig.node(child) {
            Node::Ci { position } => return Err(position),
            Node::Const => unreachable!("var 0 is visited up front"),
            Node::And { .. } => stack.push(Frame {
                var: child,
                child: 0,
            }),
        }
    }
    Ok(())
}

/// Port of Gia_ManOrderWithBoxes (giaTim.c): the PIs, then per box the cones of its inputs, its
/// input COs and its output CIs, then the cones of the POs and the POs. `siblings` are the
/// choice links (`pSibls`).
///
/// # Panics
/// If the AIG is not normalized, as ABC asserts.
pub fn order_with_boxes(
    aig: &Aig,
    siblings: Option<&[Option<Var>]>,
    tim: &TimingManager,
) -> Result<Vec<OrderItem>, BoxOrderError> {
    assert!(is_normalized(aig), "Gia_ManOrderWithBoxes needs CIs first");
    let cis = aig.cis();
    let mut visited = vec![false; aig.num_vars()];
    visited[Var::CONST.index()] = true;
    let mut order = Vec::with_capacity(aig.num_vars() + aig.cos().len());
    for &ci in &cis[..tim.pi_num()] {
        order.push(OrderItem::Obj(ci));
        visited[ci.index()] = true;
    }
    for (box_index, b) in tim.boxes().iter().enumerate() {
        for input in 0..b.inputs {
            let driver = aig.cos()[b.input_first + input].var();
            order_rec(aig, siblings, driver, &mut visited, &mut order).map_err(|ci| {
                BoxOrderError {
                    box_index,
                    input,
                    ci,
                }
            })?;
        }
        order.extend(b.input_range().map(OrderItem::Co));
        for &ci in &cis[b.output_range()] {
            order.push(OrderItem::Obj(ci));
            visited[ci.index()] = true;
        }
    }
    let first_po = tim.co_num() - tim.po_num();
    for co in first_po..tim.co_num() {
        order_rec(aig, siblings, aig.cos()[co].var(), &mut visited, &mut order)
            .unwrap_or_else(|ci| panic!("CI {ci} is unplaced after all boxes"));
    }
    order.extend((first_po..tim.co_num()).map(OrderItem::Co));
    Ok(order)
}

/// Port of Gia_ManDupUnnormalize (giaTim.c) without choices, followed by the
/// Gia_ManTransferTiming that hands the box data over. ANDs outside every CO cone are dropped.
///
/// # Panics
/// If the design has no timing manager.
pub fn dup_unnormalize(design: &Design) -> Result<Design, BoxOrderError> {
    let tim = design
        .timing()
        .expect("Gia_ManDupUnnormalize needs a timing manager");
    let src = design.aig();
    let order = order_with_boxes(src, None, tim)?;
    let mut aig = Aig::new();
    let mut values = start_values(src.num_vars());
    for item in order {
        match item {
            OrderItem::Obj(var) => {
                values[var.index()] = Some(match src.node(var) {
                    Node::Ci { .. } => aig.add_ci(),
                    Node::And { .. } => {
                        let (fanin0, fanin1) = src.fanins(var);
                        aig.append_and(copy_lit(&values, fanin0), copy_lit(&values, fanin1))
                    }
                    Node::Const => unreachable!("the constant is not ordered"),
                })
            }
            OrderItem::Co(index) => aig.add_co(copy_lit(&values, src.cos()[index])),
        }
    }
    Ok(Design {
        aig,
        ..design.clone()
    })
}

/// The box-free AIG of [`dup_collapse`], the copy of each var of the source design in it
/// (`Gia_ObjValue`), `None` where the copy was swept away, and the collapsed CO of each source
/// CO, `None` for a white-box input.
#[derive(Clone, Debug)]
pub struct Collapsed {
    pub seq: SeqAig,
    pub values: Vec<Option<Lit>>,
    pub cos: Vec<Option<usize>>,
}

/// Port of Gia_ManDupCollapse_rec (giaTim.c) without choices: strashes the cone of `root`,
/// fanin 0 first. `Err` carries the CI position of a CI without a copy.
fn collapse_rec(
    src: &Aig,
    root: Var,
    visited: &mut [bool],
    values: &mut [Option<Lit>],
    new: &mut Strash,
) -> Result<(), usize> {
    enum Step {
        Enter(Var),
        Exit(Var),
    }
    let mut stack = vec![Step::Enter(root)];
    while let Some(step) = stack.pop() {
        match step {
            Step::Enter(var) => {
                if visited[var.index()] {
                    continue;
                }
                visited[var.index()] = true;
                match src.node(var) {
                    Node::Ci { position } => return Err(position),
                    Node::And { .. } => {
                        let (fanin0, fanin1) = src.fanins(var);
                        stack.push(Step::Exit(var));
                        stack.push(Step::Enter(fanin1.var()));
                        stack.push(Step::Enter(fanin0.var()));
                    }
                    Node::Const => unreachable!("the constant is visited first"),
                }
            }
            Step::Exit(var) => {
                let (fanin0, fanin1) = src.fanins(var);
                values[var.index()] =
                    Some(new.and(copy_lit(values, fanin0), copy_lit(values, fanin1)));
            }
        }
    }
    Ok(())
}

/// Port of Gia_ManDupCollapse (giaTim.c): white boxes are replaced by their box-AIG logic, black
/// boxes become a CO per input and a CI per output. A black box that `box_present`
/// (`vBoxPres`) marks absent has no COs and constant-0 outputs instead. With `seq` (`fSeq`) the
/// result has one register per register class.
///
/// # Panics
/// If `net` has no timing manager or no box AIG, or a box input reads a later box's output.
pub fn dup_collapse(
    net: &Design,
    box_present: Option<&[bool]>,
    seq: bool,
) -> Result<Collapsed, DesignError> {
    let num_regs = if seq { net.reg_box_num() } else { 0 };
    // Gia_ManDupZeroUndc runs for non-zero inits; Yosys `abc9 -dff` passes init-0 flops only.
    if seq
        && let Some((flop, &init)) = net
            .reg_inits()
            .into_iter()
            .flatten()
            .enumerate()
            .find(|(_, init)| **init != FlopInit::Zero)
    {
        return Err(DesignError::UnsupportedFlopInit { flop, init });
    }
    let tim = net
        .timing()
        .expect("Gia_ManDupCollapse needs a timing manager");
    let box_aig = net.box_aig().expect("Gia_ManDupCollapse needs the box AIG");
    let src = net.aig();
    assert_eq!(
        src.cis().len(),
        tim.pi_num() + box_aig.cos().len(),
        "CIs must be the PIs plus one per box-AIG output"
    );
    if let Some((box_index, b)) = tim
        .boxes()
        .iter()
        .enumerate()
        .find(|(_, b)| !b.black && b.inputs > box_aig.cis().len())
    {
        return Err(DesignError::BoxAigInputs {
            box_index,
            inputs: b.inputs,
            cis: box_aig.cis().len(),
        });
    }
    let mut new = Strash::new();
    let mut values = start_values(src.num_vars());
    let mut visited = vec![false; src.num_vars()];
    visited[Var::CONST.index()] = true;
    for &ci in &src.cis()[..tim.pi_num()] {
        values[ci.index()] = Some(new.add_ci());
        visited[ci.index()] = true;
    }
    let mut box_values = start_values(box_aig.num_vars());
    let mut co_copies = vec![None; src.cos().len()];
    let mut next_co = 0;
    let mut new_pis = 0;
    for (box_index, b) in tim.boxes().iter().enumerate() {
        let mut box_visited = vec![false; box_aig.num_vars()];
        box_visited[Var::CONST.index()] = true;
        let unplaced = |ci| panic!("an input of box {box_index} reads unplaced CI {ci}");
        if b.black {
            let skip = box_present.is_some_and(|present| !present[box_index]);
            for index in b.input_range() {
                let co = src.cos()[index];
                collapse_rec(src, co.var(), &mut visited, &mut values, &mut new)
                    .unwrap_or_else(unplaced);
                if !skip {
                    new.add_co(copy_lit(&values, co));
                    co_copies[index] = Some(next_co);
                    next_co += 1;
                }
            }
            for &ci in &src.cis()[b.output_range()] {
                values[ci.index()] = Some(if skip { Lit::FALSE } else { new.add_ci() });
                visited[ci.index()] = true;
                new_pis += usize::from(!skip);
            }
        } else {
            for (k, &co) in src.cos()[b.input_range()].iter().enumerate() {
                collapse_rec(src, co.var(), &mut visited, &mut values, &mut new)
                    .unwrap_or_else(unplaced);
                let box_ci = box_aig.cis()[k];
                box_values[box_ci.index()] = Some(copy_lit(&values, co));
                box_visited[box_ci.index()] = true;
            }
            for k in 0..b.outputs {
                let box_co = box_aig.cos()[b.output_first - tim.pi_num() + k];
                collapse_rec(
                    box_aig,
                    box_co.var(),
                    &mut box_visited,
                    &mut box_values,
                    &mut new,
                )
                .map_err(|input| DesignError::BoxAigReadsMissingInput { box_index, input })?;
                let ci = src.cis()[b.output_first + k];
                values[ci.index()] = Some(copy_lit(&box_values, box_co));
                visited[ci.index()] = true;
            }
        }
    }
    let first_po = tim.co_num() - tim.po_num();
    for (&co, copy) in src.cos()[first_po..].iter().zip(&mut co_copies[first_po..]) {
        collapse_rec(src, co.var(), &mut visited, &mut values, &mut new)
            .unwrap_or_else(|ci| panic!("a PO reads unplaced CI {ci}"));
        new.add_co(copy_lit(&values, co));
        *copy = Some(next_co);
        next_co += 1;
    }
    let (mut collapsed, later) = cleanup(&new.into_aig());
    cleanup_remap(&mut values, &later);
    if new_pis > 0 {
        let (moved, later) = dup_move_last(&collapsed, tim.pi_num() - num_regs, new_pis);
        cleanup_remap(&mut values, &later);
        collapsed = moved;
    }
    Ok(Collapsed {
        seq: SeqAig::new(collapsed, num_regs),
        values,
        cos: co_copies,
    })
}

/// Port of Gia_ManMarkSeqGiaWithBoxes (giaSweep.c): marks what the Tim POs observe through
/// box outputs to box inputs; with `seq` (`fSeq`) the flops are not marked up front and are
/// followed from their outputs to their inputs. Returns the var marks and the CO marks.
fn mark_seq_with_boxes(net: &Design, seq: bool) -> (Vec<bool>, Vec<bool>) {
    let tim = net
        .timing()
        .expect("marking with boxes needs a timing manager");
    let aig = net.aig();
    assert!(tim.box_num() > 0, "marking with boxes needs boxes");
    let n_real_cis = tim.pi_num();
    let n_real_cos = tim.po_num();
    let n_regs = if seq { net.reg_box_num() } else { 0 };
    let n_cos = aig.cos().len();
    let mut var_mark = vec![false; aig.num_vars()];
    let mut co_mark = vec![false; n_cos];
    var_mark[Var::CONST.index()] = true;
    for &pi in &aig.cis()[..n_real_cis - n_regs] {
        var_mark[pi.index()] = true;
    }
    let mut roots: Vec<usize> = Vec::with_capacity(net.reg_box_num());
    let mark_rec =
        |root: Var, var_mark: &mut [bool], co_mark: &mut [bool], roots: &mut Vec<usize>| {
            let mut stack = vec![root];
            while let Some(var) = stack.pop() {
                if var_mark[var.index()] {
                    continue;
                }
                var_mark[var.index()] = true;
                match aig.node(var) {
                    Node::And { fanin0, fanin1 } => {
                        stack.push(fanin0.var());
                        stack.push(fanin1.var());
                    }
                    Node::Ci { position } if position < n_real_cis => {
                        let flop = position
                            .checked_sub(n_real_cis - n_regs)
                            .expect("real PIs are marked up front");
                        roots.push(n_cos - n_regs + flop);
                    }
                    Node::Ci { position } => {
                        let index = tim
                            .box_for_ci(position)
                            .expect("a CI past the PIs is a box output");
                        let b = &tim.boxes()[index];
                        for &out in &aig.cis()[b.output_range()] {
                            var_mark[out.index()] = true;
                        }
                        for co in b.input_range() {
                            co_mark[co] = true;
                            stack.push(aig.cos()[co].var());
                        }
                    }
                    Node::Const => unreachable!("the constant is marked up front"),
                }
            }
        };
    for co in n_cos - n_real_cos..n_cos - n_regs {
        co_mark[co] = true;
        mark_rec(aig.cos()[co].var(), &mut var_mark, &mut co_mark, &mut roots);
    }
    let mut next = 0;
    while next < roots.len() {
        let co = roots[next];
        co_mark[co] = true;
        mark_rec(aig.cos()[co].var(), &mut var_mark, &mut co_mark, &mut roots);
        next += 1;
    }
    (var_mark, co_mark)
}

/// Port of Gia_ManDupWithBoxes (giaSweep.c): keeps the marked logic, boxes and (with `seq`)
/// flops, and shrinks the timing manager (Gia_ManUpdateTimMan2) and the box AIG
/// (Gia_ManUpdateExtraAig2) to match. Without `seq` the register data is kept whole.
///
/// # Panics
/// If a box is partly used or the result has dangling ANDs, as ABC asserts.
pub fn dup_with_boxes(net: &Design, seq: bool) -> Design {
    let (var_mark, co_mark) = mark_seq_with_boxes(net, seq);
    let tim = net.timing().expect("marking checked the timing manager");
    let src = net.aig();
    let mut aig = Aig::new();
    let mut values = start_values(src.num_vars());
    for index in 1..src.num_vars() {
        if !var_mark[index] {
            continue;
        }
        let var = Var::from_index(index);
        values[index] = Some(match src.node(var) {
            Node::Ci { .. } => aig.add_ci(),
            Node::And { .. } => {
                let (fanin0, fanin1) = src.fanins(var);
                aig.append_and(copy_lit(&values, fanin0), copy_lit(&values, fanin1))
            }
            Node::Const => unreachable!("only var 0 is the constant"),
        });
    }
    for (index, &co) in src.cos().iter().enumerate() {
        if co_mark[index] {
            aig.add_co(copy_lit(&values, co));
        }
    }
    assert!(
        !has_dangling(&aig),
        "Gia_ManDupWithBoxes left dangling ANDs"
    );
    let (reg_classes, reg_inits) = if seq {
        let flop_marks = &co_mark[src.cos().len() - net.reg_box_num()..];
        (
            Some(keep_marked(
                net.reg_classes().unwrap_or_default(),
                flop_marks,
            )),
            net.reg_inits().map(|inits| keep_marked(inits, flop_marks)),
        )
    } else {
        (net.reg_classes.clone(), net.reg_inits.clone())
    };
    let mut boxes_left = Vec::with_capacity(tim.box_num());
    for (index, b) in tim.boxes().iter().enumerate() {
        let marked = co_mark[b.input_range()].iter().filter(|&&m| m).count()
            + src.cis()[b.output_range()]
                .iter()
                .filter(|ci| var_mark[ci.index()])
                .count();
        assert!(
            marked == 0 || marked == b.inputs + b.outputs,
            "box {index} is kept either whole or not at all"
        );
        if marked > 0 {
            boxes_left.push(index);
        }
    }
    let terms_diff = net.reg_box_num() - reg_classes.as_ref().map_or(0, Vec::len);
    let timing = tim.reduce(&boxes_left, terms_diff);
    let box_aig = update_extra_aig2(
        tim,
        net.box_aig()
            .expect("Gia_ManDupWithBoxes needs the box AIG"),
        &boxes_left,
    );
    assert_eq!(
        aig.cis().len(),
        timing.pi_num() + box_aig.cos().len(),
        "the kept CIs are the Tim PIs and the kept box outputs"
    );
    Design {
        aig,
        timing: Some(timing),
        box_aig: Some(box_aig),
        reg_classes,
        reg_inits,
    }
}

fn keep_marked<T: Copy>(values: &[T], marks: &[bool]) -> Vec<T> {
    values
        .iter()
        .zip(marks)
        .filter(|&(_, &marked)| marked)
        .map(|(&value, _)| value)
        .collect()
}

/// Port of Gia_ManUpdateExtraAig2 (giaTim.c): the box-AIG outputs of the boxes left.
pub fn update_extra_aig2(tim: &TimingManager, box_aig: &Aig, boxes_left: &[usize]) -> Aig {
    assert_eq!(
        box_aig.cos().len(),
        tim.ci_num() - tim.pi_num(),
        "one box-AIG output per box output"
    );
    let outputs: Vec<usize> = boxes_left
        .iter()
        .flat_map(|&index| {
            let b = &tim.boxes()[index];
            let first = b.output_first - tim.pi_num();
            first..first + b.outputs
        })
        .collect();
    dup_selected_outputs(box_aig, &outputs)
}

/// Port of Gia_ManDupNormalize (giaTim.c) with `fHashMapping = 0`, followed by the
/// Gia_ManTransferTiming that hands the box data over.
pub fn dup_normalize(net: Design) -> Design {
    Design {
        aig: crate::aig::dup::dup_normalize(&net.aig),
        ..net
    }
}
