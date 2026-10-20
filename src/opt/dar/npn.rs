//! NPN classification of 4-input functions, ABC's darPrec.c.

/// Number of NPN classes of 4-input functions, including the constant class 0.
pub(crate) const NUM_CLASSES: usize = 222;

/// Tables produced by Dar_Truth4VarNPN, indexed by 16-bit truth table.
pub(crate) struct NpnTables {
    /// `pPerms4`: the 24 permutations in Dar_Permutations order.
    pub(crate) perms4: [[u8; 4]; 24],
    /// `pPhases`: input complementation bits 0..3, bit 4 marks output complementation.
    pub(crate) phases: Vec<u8>,
    /// `pPerms`: index into `perms4`.
    pub(crate) perms: Vec<u8>,
    /// `pMap`: NPN class of each truth table.
    pub(crate) classes: Vec<u8>,
}

/// Port of Dar_Permutations_rec (darPrec.c).
fn permutations_rec(result: &mut [[u8; 4]], num_fact: usize, n: usize, array: &mut [u8; 4]) {
    if n == 1 {
        result[0][0] = array[0];
        return;
    }
    let num_fact_next = num_fact / n;
    let last = n - 1;
    for current in 0..n {
        array.swap(current, last);
        let base = (n - 1 - current) * num_fact_next;
        let next = &mut result[base..base + num_fact_next];
        for row in next.iter_mut() {
            row[last] = array[last];
        }
        permutations_rec(next, num_fact_next, n - 1, array);
        array.swap(current, last);
    }
}

/// Port of Dar_Permutations (darPrec.c) for n = 4.
fn permutations4() -> [[u8; 4]; 24] {
    let mut result = [[0u8; 4]; 24];
    let mut array = [0, 1, 2, 3];
    permutations_rec(&mut result, 24, 4, &mut array);
    result
}

/// Port of Dar_TruthPermute (darPrec.c) with `fReverse = 0`, 4 variables.
fn truth_permute(truth: u32, perm: &[u8; 4]) -> u32 {
    let mut result = 0;
    for minterm in 0..16u32 {
        if truth & (1 << minterm) == 0 {
            continue;
        }
        let mut permuted = 0u32;
        for (var, &target) in perm.iter().enumerate() {
            if minterm & (1 << var) != 0 {
                permuted |= 1 << target;
            }
        }
        result |= 1 << permuted;
    }
    result
}

/// Port of Dar_TruthPolarize (darPrec.c), 4 variables.
fn truth_polarize(mut truth: u32, polarity: u32) -> u32 {
    const SIGNS: [u32; 4] = [0xAAAA_AAAA, 0xCCCC_CCCC, 0xF0F0_F0F0, 0xFF00_FF00];
    for (var, sign) in SIGNS.iter().enumerate() {
        if polarity & (1 << var) != 0 {
            let shift = 1 << var;
            let cof0 = (truth & !sign) << shift;
            let cof1 = (truth & sign) >> shift;
            truth = cof0 | cof1;
        }
    }
    truth
}

impl NpnTables {
    /// Port of Dar_Truth4VarNPN (darPrec.c).
    pub(crate) fn compute() -> NpnTables {
        let perms4 = permutations4();
        let mut canons = vec![0u16; 1 << 16];
        let mut phases = vec![0u8; 1 << 16];
        let mut perms = vec![0u8; 1 << 16];
        let mut classes = vec![0u8; 1 << 16];
        let mut num_classes = 1usize;
        for truth in 1u32..(1 << 15) {
            let canon = canons[truth as usize];
            if canon != 0 {
                assert!(truth > u32::from(canon));
                let class = classes[canon as usize];
                classes[(!truth & 0xFFFF) as usize] = class;
                classes[truth as usize] = class;
                continue;
            }
            classes[truth as usize] = u8::try_from(num_classes).expect("class fits u8");
            num_classes += 1;
            for polarity in 0..16u32 {
                for base in [truth, !truth & 0xFFFF] {
                    let polarized = truth_polarize(base, polarity);
                    for (k, perm) in perms4.iter().enumerate() {
                        let permuted = truth_permute(polarized, perm) as usize;
                        if canons[permuted] == 0 {
                            let class = classes[truth as usize];
                            let canon = u16::try_from(truth).expect("15-bit truth");
                            let k = u8::try_from(k).expect("permutation index");
                            let phase = u8::try_from(polarity).expect("polarity");
                            canons[permuted] = canon;
                            phases[permuted] = phase;
                            perms[permuted] = k;
                            classes[permuted] = class;
                            let complement = !permuted & 0xFFFF;
                            canons[complement] = canon;
                            phases[complement] = phase | 16;
                            perms[complement] = k;
                            classes[complement] = class;
                        } else {
                            assert_eq!(u32::from(canons[permuted]), truth);
                        }
                    }
                }
            }
        }
        assert!((1..0xFFFF).all(|truth| classes[truth] != 0));
        phases[0xFFFF] = 16;
        assert_eq!(num_classes, NUM_CLASSES, "Dar_Truth4VarNPN class count");
        NpnTables {
            perms4,
            phases,
            perms,
            classes,
        }
    }
}
