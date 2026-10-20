//! The mapper's subject graph, built the way `Gia_ManToIf` (giaIf.c) builds the `If_Man_t`.
//!
//! Subject vars follow the If object order without the CO objects; only relative order of ids
//! reaches the mapper (leaf order and pin tie-breaks), so dropping the CO slots changes nothing.

use crate::aig::{Aig, Lit, Node, Var};
use crate::design::dup::{OrderItem, order_with_boxes};
use crate::map::lut_map::MapError;
use crate::tim::TimingManager;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Step {
    Ci { var: Var, ci: usize },
    And(Var),
    Co(usize),
}

pub(super) struct Subject {
    /// Every AND has `fanin0 < fanin1` as literals (`Gia_ManAppendAnd`).
    pub(super) aig: Aig,
    pub(super) steps: Vec<Step>,
    /// `fPhase`: the value of each var under the all-zero input.
    pub(super) phase: Vec<bool>,
    /// `pEquiv`: the next member of the var's choice class.
    pub(super) equiv: Vec<Option<Var>>,
    /// `fRepr`: the var heads a choice class with a fanout.
    pub(super) repr: Vec<bool>,
    /// The source var each subject var was created from.
    pub(super) source: Vec<Var>,
    /// The subject literal of each source var, where the source var was kept.
    pub(super) lit_of_source: Vec<Option<Lit>>,
    pub(super) has_choices: bool,
}

impl Subject {
    /// Port of `Gia_ManToIf` (giaIf.c), after `Gia_ManDupUnnormalize` (giaTim.c) when there are boxes.
    pub(super) fn build(
        source: &Aig,
        next: Option<&[Option<Var>]>,
        timing: &TimingManager,
    ) -> Result<Subject, MapError> {
        let order = if timing.box_num() > 0 {
            order_with_boxes(source, next, timing).map_err(|err| MapError::BoxOrder {
                box_index: err.box_index,
                input: err.input,
                ci: err.ci,
            })?
        } else {
            (1..source.num_vars())
                .map(|i| OrderItem::Obj(Var::from_index(i)))
                .chain((0..source.cos().len()).map(OrderItem::Co))
                .collect()
        };
        let fanout_driver = next.map(|_| mark_fanout_drivers(source, &order));

        let mut aig = Aig::new();
        let mut steps = Vec::with_capacity(order.len());
        let mut phase = vec![false];
        let mut subject_source = vec![Var::CONST];
        let mut lit_of: Vec<Option<Lit>> = vec![None; source.num_vars()];
        lit_of[0] = Some(Lit::FALSE);
        let mut equiv: Vec<Option<Var>> = vec![None];
        let mut repr = vec![false];
        let mut has_choices = false;
        let map = |lit_of: &[Option<Lit>], lit: Lit| {
            let base = lit_of[lit.var().index()].expect("fanins are created before their fanouts");
            if lit.is_complemented() { !base } else { base }
        };
        for step in order {
            match step {
                OrderItem::Co(index) => {
                    aig.add_co(map(&lit_of, source.cos()[index]));
                    steps.push(Step::Co(index));
                }
                OrderItem::Obj(var) => match source.node(var) {
                    Node::Const => unreachable!("only var 0 is the constant"),
                    Node::Ci { position } => {
                        let lit = aig.add_ci();
                        assert_eq!(
                            aig.cis().len() - 1,
                            position,
                            "box ordering keeps the CI order"
                        );
                        lit_of[var.index()] = Some(lit);
                        steps.push(Step::Ci {
                            var: lit.var(),
                            ci: position,
                        });
                        phase.push(false);
                        subject_source.push(var);
                        equiv.push(None);
                        repr.push(false);
                    }
                    Node::And { fanin0, fanin1 } => {
                        let (a, b) = (map(&lit_of, fanin0), map(&lit_of, fanin1));
                        let folded = fold_and(a, b);
                        lit_of[var.index()] = Some(match folded {
                            Some(lit) => lit,
                            None => {
                                let (lo, hi) = if a < b { (a, b) } else { (b, a) };
                                let lit = aig.add_and(lo, hi);
                                let value = |l: Lit| phase[l.var().index()] ^ l.is_complemented();
                                let and_phase = value(lo) & value(hi);
                                phase.push(and_phase);
                                subject_source.push(var);
                                equiv.push(None);
                                repr.push(false);
                                steps.push(Step::And(lit.var()));
                                lit
                            }
                        });
                        if let (Some(next), Some(marks)) = (next, &fanout_driver)
                            && next[var.index()].is_some()
                            && marks[var.index()]
                        {
                            let member = |v: Var| {
                                let lit =
                                    lit_of[v.index()].expect("siblings precede their class head");
                                assert!(
                                    folded.is_none() && !lit.is_complemented(),
                                    "choice member {v:?} was folded, but ChoiceAig is strashed"
                                );
                                lit.var()
                            };
                            let head = member(var);
                            let (mut prev, mut sibling) = (var, next[var.index()]);
                            while let Some(s) = sibling {
                                equiv[member(prev).index()] = Some(member(s));
                                prev = s;
                                sibling = next[s.index()];
                            }
                            assert!(
                                !repr[head.index()],
                                "If_ManCreateChoice: {head:?} is already a representative"
                            );
                            repr[head.index()] = true;
                            has_choices = true;
                        }
                    }
                },
            }
        }
        Ok(Subject {
            aig,
            steps,
            phase,
            equiv,
            repr,
            source: subject_source,
            lit_of_source: lit_of,
            has_choices,
        })
    }
}

/// Port of the constant propagation in `If_ManCreateAnd` (ifMan.c), with GIA constant polarity.
fn fold_and(a: Lit, b: Lit) -> Option<Lit> {
    if a == b {
        return Some(a);
    }
    if a == !b {
        return Some(Lit::FALSE);
    }
    match (a, b) {
        (Lit::FALSE, _) | (_, Lit::FALSE) => Some(Lit::FALSE),
        (Lit::TRUE, other) | (other, Lit::TRUE) => Some(other),
        _ => None,
    }
}

/// Port of `Gia_ManMarkFanoutDrivers` (giaUtil.c) over the objects `Gia_ManToIf` will see.
fn mark_fanout_drivers(source: &Aig, order: &[OrderItem]) -> Vec<bool> {
    let mut marks = vec![false; source.num_vars()];
    for step in order {
        match *step {
            OrderItem::Obj(var) => {
                if let Node::And { fanin0, fanin1 } = source.node(var) {
                    marks[fanin0.var().index()] = true;
                    marks[fanin1.var().index()] = true;
                }
            }
            OrderItem::Co(index) => marks[source.cos()[index].var().index()] = true,
        }
    }
    marks
}
