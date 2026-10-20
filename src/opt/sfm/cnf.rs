//! Node CNF from truth tables (ABC's `opt/sfm/sfmCnf.c`).

use crate::sat::{SatLit, SatVar};
use crate::truth::isop::isop;
use crate::truth::to_kit_words;
use crate::truth::{is_const0, is_const1, word_count};

/// A literal over a node's local variables: fanin `k` is variable `k`, the output is
/// variable `fanin_count`. Encoded `2 * var + negated` as ABC's `Abc_Var2Lit`.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct LocalLit(u8);

impl LocalLit {
    fn new(var: usize, negated: bool) -> LocalLit {
        let raw = 2 * var + usize::from(negated);
        LocalLit(u8::try_from(raw).expect("node CNF variables fit in a byte"))
    }

    fn var(self) -> usize {
        usize::from(self.0 >> 1)
    }

    fn is_negated(self) -> bool {
        self.0 & 1 == 1
    }
}

/// The clauses of one node over its local variables.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct NodeCnf {
    clauses: Vec<Vec<LocalLit>>,
}

/// Port of Sfm_TruthToCnf (sfmCnf.c): one clause per ISOP cube of the function and of its
/// complement, each joined with the output literal.
///
/// # Panics
/// If a constant function has fanins, or Kit's ISOP runs out of memory.
pub fn truth_to_cnf(truth: &[u64], n_vars: usize) -> NodeCnf {
    let n_words = word_count(n_vars);
    let truth = &truth[..n_words];
    let constant0 = is_const0(truth);
    if constant0 || is_const1(truth) {
        assert!(
            n_vars == 0,
            "Sfm_TruthToCnf got a constant function over {n_vars} fanins"
        );
        return NodeCnf {
            clauses: vec![vec![LocalLit::new(0, constant0)]],
        };
    }
    let mut clauses = Vec::new();
    for complemented in [false, true] {
        let table: Vec<u64> = if complemented {
            truth.iter().map(|w| !w).collect()
        } else {
            truth.to_vec()
        };
        let cover = isop(&to_kit_words(&table, n_vars), n_vars, false)
            .expect("Sfm_TruthToCnf asserts that Kit_TruthIsop succeeds");
        for cube in cover.cubes {
            let mut clause = Vec::with_capacity(n_vars + 1);
            for k in 0..n_vars {
                match (cube >> (2 * k)) & 3 {
                    0 => {}
                    1 => clause.push(LocalLit::new(k, false)),
                    2 => clause.push(LocalLit::new(k, true)),
                    _ => panic!("ISOP cube {cube:#x} holds both literals of variable {k}"),
                }
            }
            clause.push(LocalLit::new(n_vars, complemented));
            clauses.push(clause);
        }
    }
    NodeCnf { clauses }
}

/// Port of Sfm_TranslateCnf (sfmCnf.c): maps local variables through `var_map` (fanins, then
/// the output) and complements every literal on `pivot`.
pub fn translate_cnf(cnf: &NodeCnf, var_map: &[SatVar], pivot: Option<SatVar>) -> Vec<Vec<SatLit>> {
    assert!(
        cnf.clauses.first().is_none_or(|c| c.len() != 1) || var_map.len() == 1,
        "a unit node CNF belongs to a node without fanins"
    );
    cnf.clauses
        .iter()
        .map(|clause| {
            clause
                .iter()
                .map(|&lit| {
                    let var = var_map[lit.var()];
                    let flip = pivot == Some(var);
                    SatLit::new(var, lit.is_negated() ^ flip)
                })
                .collect()
        })
        .collect()
}
