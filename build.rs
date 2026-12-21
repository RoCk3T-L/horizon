//! Compiles the interface's shaders (`src/fui/fui.hlsl`) into `OUT_DIR` with dxc: the one `DXC` names,
//! else the newest of the Windows Kits, else `dxc` on the path.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The flags every compile here uses (the layer's, minus HLSL 2021: this shader needs no newer language).
const FLAGS: [&str; 3] = ["-nologo", "-O3", "-Qstrip_reflect"];

/// The shaders: output file, profile, entry point.
const OUTPUTS: [(&str, &str, &str); 2] = [("fui_vs.dxil", "vs_6_0", "vs"), ("fui_ps.dxil", "ps_6_0", "ps")];

fn compilers() -> Vec<PathBuf> {
    if let Some(named) = std::env::var_os("DXC").filter(|d| !d.is_empty()) {
        return vec![named.into()];
    }
    let mut found: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
        let mut kit: Vec<PathBuf> = std::fs::read_dir(kits)
            .into_iter()
            .flatten()
            .flatten()
            .map(|version| version.path().join("x64").join("dxc.exe"))
            .filter(|exe| exe.is_file())
            .collect();
        kit.sort();
        found.extend(kit.pop());
    }
    found.push("dxc".into());
    found
}

fn main() {
    println!("cargo:rerun-if-changed=src/fui/fui.hlsl");
    println!("cargo:rerun-if-env-changed=DXC");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let mut tried = Vec::new();
    let mut chosen = None;
    for dxc in compilers() {
        let probe = Command::new(&dxc)
            .args(FLAGS)
            .args(["-T", "vs_6_0", "-E", "vs"])
            .arg("src/fui/fui.hlsl")
            .arg("-Fo")
            .arg(out.join("probe.dxil"))
            .output();
        match probe {
            Ok(run) if run.status.success() => {
                chosen = Some(dxc);
                break;
            }
            Ok(run) => tried.push(format!("{}: {}", dxc.display(), String::from_utf8_lossy(&run.stderr).trim())),
            Err(e) => tried.push(format!("{}: did not start ({e})", dxc.display())),
        }
    }
    let Some(dxc) = chosen else {
        panic!("no dxc that compiles src/fui/fui.hlsl:\n{}", tried.join("\n"));
    };
    for (name, profile, entry) in OUTPUTS {
        let run = Command::new(&dxc)
            .args(FLAGS)
            .args(["-T", profile, "-E", entry])
            .arg("src/fui/fui.hlsl")
            .arg("-Fo")
            .arg(out.join(name))
            .output()
            .unwrap_or_else(|e| panic!("dxc ({}) did not start: {e}", dxc.display()));
        if !run.status.success() {
            panic!(
                "src/fui/fui.hlsl ({entry}, {profile}):\n{}",
                String::from_utf8_lossy(&run.stderr)
            );
        }
    }
}
