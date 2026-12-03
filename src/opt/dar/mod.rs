//! DAG-aware AIG rewriting (ABC's src/opt/dar): the `&dc2` script and the synthesis snapshots of
//! `&dch`.

mod aig_man;
mod balance;
mod cut;
mod gia;
mod lib_data;
mod library;
mod npn;
mod refactor;
pub mod resub;
mod rewrite;
mod script;

pub use gia::choice_miter;
pub use resub::ResubParams;

use crate::aig::Aig;

/// Recoverable failures of the dar entry points.
#[derive(Debug, thiserror::Error)]
pub enum DarError {
    #[error("{actual} CI levels given for an AIG with {expected} CIs")]
    CiLevelCount { expected: usize, actual: usize },
}

/// Options of `&dc2` (Abc_CommandAbc9Dc2). Default equals ABC's defaults.
#[derive(Clone, Debug)]
pub struct Dc2Params {
    /// `-l`: update levels during rewriting and refactoring and balance for delay.
    pub update_level: bool,
    /// CI levels that ABC's `p->vLevels` carries into Gia_ManToAig, in CI order. ABC sets them
    /// with Gia_ManLevelWithBoxes when a timing manager is present; `None` leaves all CIs at
    /// level 0, as without a timing manager.
    pub ci_levels: Option<Vec<u32>>,
}

impl Default for Dc2Params {
    fn default() -> Dc2Params {
        Dc2Params {
            update_level: true,
            ci_levels: None,
        }
    }
}

/// Options of the snapshot phase of `&dch` (Dch_ManSetDefaultParams). Default equals ABC's
/// defaults; `&dch -f` sets `light_synthesis`.
#[derive(Clone, Debug, Default)]
pub struct DchSnapshotParams {
    /// `fLightSynth`.
    pub light_synthesis: bool,
}

/// Port of Gia_ManCompress2 (giaAig.c) as `&dc2` calls it: Gia_ManToAig, Dar_ManCompress2,
/// Gia_ManFromAig.
pub fn dc2(aig: &Aig, params: &Dc2Params) -> Result<Aig, DarError> {
    let man = gia::to_aig_man(aig, params.ci_levels.as_deref())?;
    let result = script::compress2(&man, params.update_level);
    Ok(gia::from_aig_man(&result))
}

/// Port of the synthesis part of Gia_ManPerformDch (giaAig.c) and Dar_ManChoiceNew
/// (darScript.c): Gia_ManDup, Gia_ManToAig, Aig_ManDupDfs and Dar_NewChoiceSynthesis up to,
/// not including, Gia_ManChoiceMiter. Returns the three snapshots in ABC's miter order.
pub fn dch_snapshots(aig: &Aig, params: &DchSnapshotParams) -> Result<Vec<Aig>, DarError> {
    let man = gia::to_aig_man(aig, None)?.dup_dfs();
    Ok(script::new_choice_synthesis(man, params.light_synthesis))
}

/// Runs DAG-aware AIG resubstitution (`resub -K <k>`) on `aig`.
pub fn resub_aig(aig: &Aig, params: &ResubParams) -> Result<Aig, DarError> {
    let mut man = gia::to_aig_man(aig, None)?;
    resub::resub(&mut man, *params);
    let man = man.dup_dfs();
    Ok(gia::from_aig_man(&man))
}

/// Runs AIG balancing on `aig`.
pub fn balance_aig(aig: &Aig, update_level: bool) -> Result<Aig, DarError> {
    let man = gia::to_aig_man(aig, None)?;
    let balanced = balance::balance(&man, update_level);
    Ok(gia::from_aig_man(&balanced))
}

/// Runs one pass of 4-input DAG-aware AIG rewriting (`rw` / `rwz`).
pub fn rewrite_aig(aig: &Aig, update_level: bool, use_zeros: bool) -> Result<Aig, DarError> {
    let mut man = gia::to_aig_man(aig, None)?;
    rewrite::rewrite(
        &mut man,
        rewrite::RewriteParams {
            update_level,
            use_zeros,
        },
    );
    let man = man.dup_dfs();
    Ok(gia::from_aig_man(&man))
}

/// Runs one pass of cone refactoring (`rf` / `rfz`).
pub fn refactor_aig(aig: &Aig, update_level: bool, use_zeros: bool) -> Result<Aig, DarError> {
    let mut man = gia::to_aig_man(aig, None)?;
    refactor::refactor(
        &mut man,
        refactor::RefactorParams {
            update_level,
            use_zeros,
        },
    );
    let man = man.dup_dfs();
    Ok(gia::from_aig_man(&man))
}
