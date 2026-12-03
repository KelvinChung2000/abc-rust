/// A literal over the object ids of the spec file `&verify` read (`vEquLitIds` entry): ids
/// `0..=M` are its AIGER vars and id `M + 1 + k` is its CO `k`.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct SpecLit(u32);

impl SpecLit {
    pub const NONE_RAW: u32 = u32::MAX;

    /// # Panics
    /// If the literal would reach [`SpecLit::NONE_RAW`].
    pub fn new(object: usize, complemented: bool) -> SpecLit {
        assert!(
            object < (SpecLit::NONE_RAW >> 1) as usize,
            "spec object id {object} collides with the none marker"
        );
        SpecLit(2 * object as u32 + u32::from(complemented))
    }

    pub fn from_raw(raw: u32) -> Option<SpecLit> {
        (raw != SpecLit::NONE_RAW).then_some(SpecLit(raw))
    }

    pub fn raw(self) -> u32 {
        self.0
    }

    pub fn object(self) -> usize {
        (self.0 >> 1) as usize
    }

    pub fn is_complemented(self) -> bool {
        self.0 & 1 == 1
    }

    pub fn not_cond(self, complement: bool) -> SpecLit {
        SpecLit(self.0 ^ u32::from(complement))
    }
}

/// The object ID mapping of `&verify -y` (`vEquLitIds`): for each var and CO of a design, the
/// spec literal it equals, `None` where `&verify` found none.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ObjIdMap {
    pub vars: Vec<Option<SpecLit>>,
    pub cos: Vec<Option<SpecLit>>,
}
