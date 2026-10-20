//! The multiply-with-carry generator of ABC, held as a value instead of a global.

/// Port of Aig_ManRandom (aigUtil.c) and Gia_ManRandom (giaUtil.c), which are the same
/// generator over separate static state.
#[derive(Clone, Debug)]
pub struct Random {
    z: u32,
    w: u32,
}

impl Random {
    /// The `fReset = 1` call: resets the state and draws once, as the C does.
    pub fn reset() -> Random {
        let mut random = Random {
            z: 3_716_960_521,
            w: 2_174_103_536,
        };
        random.next_u32();
        random
    }

    /// The `fReset = 0` call.
    pub fn next_u32(&mut self) -> u32 {
        self.z = 36969u32
            .wrapping_mul(self.z & 65535)
            .wrapping_add(self.z >> 16);
        self.w = 18000u32
            .wrapping_mul(self.w & 65535)
            .wrapping_add(self.w >> 16);
        (self.z << 16).wrapping_add(self.w)
    }
}
