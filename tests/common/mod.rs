#![allow(dead_code)]

use std::path::{Path, PathBuf};

pub struct Design {
    pub name: &'static str,
    pub top: &'static str,
}

pub const DESIGNS: &[Design] = &[
    Design {
        name: "ctrl",
        top: "top",
    },
    Design {
        name: "int2float",
        top: "top",
    },
    Design {
        name: "router",
        top: "top",
    },
    Design {
        name: "cavlc",
        top: "top",
    },
    Design {
        name: "dec",
        top: "dec",
    },
    Design {
        name: "priority",
        top: "top",
    },
    Design {
        name: "i2c",
        top: "i2c",
    },
    Design {
        name: "edge_cases",
        top: "edge_cases",
    },
    Design {
        name: "picorv32",
        top: "picorv32",
    },
];

pub fn design(name: &str) -> &'static Design {
    DESIGNS
        .iter()
        .find(|d| d.name == name)
        .unwrap_or_else(|| panic!("design `{name}` is not listed in tests/common DESIGNS"))
}

pub fn manifest_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

pub fn design_path(name: &str) -> PathBuf {
    manifest_dir()
        .join("tests/designs")
        .join(format!("{name}.v"))
}

pub fn fixture_dir(design: &str, k: usize) -> PathBuf {
    manifest_dir()
        .join("tests/fixtures")
        .join(format!("{design}_k{k}"))
}

pub fn fixture_bytes(design: &str, k: usize, file: &str) -> Vec<u8> {
    let path = fixture_dir(design, k).join(file);
    std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "cannot read fixture {}: {e}; run scripts/gen_fixtures.sh",
            path.display()
        )
    })
}

pub fn fixture_text(design: &str, k: usize, file: &str) -> String {
    let path = fixture_dir(design, k).join(file);
    std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "cannot read fixture {}: {e}; run scripts/gen_fixtures.sh",
            path.display()
        )
    })
}

pub fn require_tool(name: &str) -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| panic!("`{name}` is required on PATH for this test"))
}
