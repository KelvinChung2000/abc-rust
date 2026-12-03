//! Precomputed AIG subgraphs of 4-input NPN classes, ABC's darLib.c with the data of darData.c.

use std::sync::OnceLock;

use super::lib_data::{NODE_LITS, OUTPUTS, PRIORITIES};
use super::npn::{NUM_CLASSES, NpnTables};

/// `nSubgMax` of Dar_ManDefaultRwrParams: subgraphs tried per class, except class 1.
pub(crate) const SUBGRAPHS_MAX: usize = 5;

/// Truth tables of the four library inputs.
const TERMINAL_TRUTHS: [u32; 4] = [0xAAAA, 0xCCCC, 0xF0F0, 0xFF00];

/// Library object index; 0..3 are the inputs.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) struct LibId(u32);

impl LibId {
    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }

    pub(crate) fn is_terminal(self) -> bool {
        self.0 < 4
    }
}

/// AND node of the library (`Dar_LibObj_t`).
#[derive(Copy, Clone, Debug)]
pub(crate) struct LibNode {
    pub(crate) fan0: LibId,
    pub(crate) fan1: LibId,
    pub(crate) compl0: bool,
    pub(crate) compl1: bool,
}

/// Subgraphs prepared for one NPN class by Dar_LibPrepare.
#[derive(Debug, Default)]
pub(crate) struct ClassSubgraphs {
    /// `pSubgr0`: subgraph outputs in priority order.
    pub(crate) outputs: Vec<LibId>,
    /// `pNodes0`: internal nodes of those subgraphs in DFS postorder (fanin0 first).
    pub(crate) nodes: Vec<LibId>,
}

pub(crate) struct Library {
    /// Objects; entries 0..3 are terminals and carry no fanins.
    nodes: Vec<Option<LibNode>>,
    pub(crate) npn: NpnTables,
    pub(crate) classes: Vec<ClassSubgraphs>,
    /// `nNodes0Max`.
    pub(crate) max_class_nodes: usize,
}

impl Library {
    pub(crate) fn num_objs(&self) -> usize {
        self.nodes.len()
    }

    pub(crate) fn node(&self, id: LibId) -> &LibNode {
        self.nodes[id.index()]
            .as_ref()
            .unwrap_or_else(|| panic!("library object {id:?} is a terminal"))
    }

    /// Port of Dar_LibRead, Dar_LibSetup and Dar_LibPrepare (darLib.c) for `nSubgraphs = 5`.
    fn build() -> Library {
        let npn = NpnTables::compute();
        let num_objs = NODE_LITS.len() / 2 + 4;
        let mut nodes: Vec<Option<LibNode>> = vec![None; 4];
        let mut truths: Vec<u32> = TERMINAL_TRUTHS.to_vec();
        nodes.reserve(num_objs);
        truths.reserve(num_objs);
        for pair in NODE_LITS.as_chunks::<2>().0 {
            let fan0 = LibId(pair[0] >> 1);
            let fan1 = LibId(pair[1] >> 1);
            let compl0 = pair[0] & 1 == 1;
            let compl1 = pair[1] & 1 == 1;
            let truth0 = truths[fan0.index()];
            let truth1 = truths[fan1.index()];
            let truth0 = if compl0 { !truth0 } else { truth0 };
            let truth1 = if compl1 { !truth1 } else { truth1 };
            truths.push(0xFFFF & truth0 & truth1);
            nodes.push(Some(LibNode {
                fan0,
                fan1,
                compl0,
                compl1,
            }));
        }
        assert_eq!(nodes.len(), num_objs);

        // Dar_LibSetup: outputs grouped by class in vOuts order, priorities taken in class order.
        let mut subgraphs: Vec<Vec<LibId>> = vec![Vec::new(); NUM_CLASSES];
        for &out in OUTPUTS.iter() {
            let truth = truths[usize::from(out)];
            let canonical = truth.min(0xFFFF & !truth);
            let class = usize::from(npn.classes[canonical as usize]);
            subgraphs[class].push(LibId(u32::from(out)));
        }
        let mut priorities = PRIORITIES.iter();
        let class_priorities: Vec<Vec<usize>> = subgraphs
            .iter()
            .map(|outs| {
                outs.iter()
                    .map(|_| usize::from(*priorities.next().expect("priority per output")))
                    .collect()
            })
            .collect();
        assert!(priorities.next().is_none(), "unused output priorities");

        // Dar_LibPrepare.
        let mut visited: Vec<Option<usize>> = vec![None; num_objs];
        let mut classes = Vec::with_capacity(NUM_CLASSES);
        for (class, outs) in subgraphs.iter().enumerate() {
            let count = if class == 1 {
                outs.len()
            } else {
                outs.len().min(SUBGRAPHS_MAX)
            };
            let outputs: Vec<LibId> = (0..count)
                .map(|k| outs[class_priorities[class][k]])
                .collect();
            let mut class_nodes = Vec::new();
            for &out in &outputs {
                collect_class_nodes(&nodes, out, class, &mut visited, &mut class_nodes);
            }
            classes.push(ClassSubgraphs {
                outputs,
                nodes: class_nodes,
            });
        }
        let max_class_nodes = classes.iter().map(|c| c.nodes.len()).max().unwrap_or(0);
        Library {
            nodes,
            npn,
            classes,
            max_class_nodes,
        }
    }
}

/// Port of Dar_LibSetup0_rec (darLib.c).
fn collect_class_nodes(
    nodes: &[Option<LibNode>],
    id: LibId,
    class: usize,
    visited: &mut [Option<usize>],
    result: &mut Vec<LibId>,
) {
    if id.is_terminal() || visited[id.index()] == Some(class) {
        return;
    }
    visited[id.index()] = Some(class);
    let node = nodes[id.index()].expect("non-terminal library node");
    collect_class_nodes(nodes, node.fan0, class, visited, result);
    collect_class_nodes(nodes, node.fan1, class, visited, result);
    result.push(id);
}

/// The library, built on first use (`Dar_LibStart` plus `Dar_LibPrepare(5)`).
pub(crate) fn library() -> &'static Library {
    static LIBRARY: OnceLock<Library> = OnceLock::new();
    LIBRARY.get_or_init(Library::build)
}
