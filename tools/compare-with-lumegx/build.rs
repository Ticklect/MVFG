// SPDX-License-Identifier: GPL-3.0-or-later
//! Takes LumeGX's mvfg.rs and mvfg.hlsl as they are, for src/main.rs to include.

fn main() {
    println!("cargo::rerun-if-env-changed=LUMEGX_DIR");
    let lumegx = std::env::var("LUMEGX_DIR").expect("LUMEGX_DIR: the folder of LumeGX's source");
    let out = std::env::var("OUT_DIR").unwrap();
    for name in ["mvfg.rs", "mvfg.hlsl"] {
        let from = format!("{lumegx}/crates/larp-gpu/src/{name}");
        println!("cargo::rerun-if-changed={from}");
        let mut text = std::fs::read_to_string(&from).unwrap_or_else(|e| panic!("{from}: {e}"));
        if name == "mvfg.rs" {
            // (An included file cannot begin with the comments of a module.)
            text = text.lines().map(|l| l.strip_prefix("//!").map_or(l.to_owned(), |l| format!("//{l}"))).collect::<Vec<_>>().join("\n");
        }
        std::fs::write(format!("{out}/{name}"), text).unwrap();
    }
}
