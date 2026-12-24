// Embeds every node folder under nodes/ (manifest.json + optional
// shader.wgsl), so adding an effect needs only a new folder.
use std::fmt::Write;
use std::path::Path;

fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("nodes");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut kinds: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_dir()).collect();
    kinds.sort();
    let mut out = String::from("pub static EMBEDDED_NODES: &[(&str, &str, &str)] = &[\n");
    for k in kinds {
        println!("cargo:rerun-if-changed={}", k.display());
        let name = k.file_name().unwrap().to_str().unwrap();
        let shader = k.join("shader.wgsl");
        let shader_expr = if shader.exists() { format!("include_str!({:?})", shader.display().to_string()) } else { "\"\"".into() };
        writeln!(out, "    ({name:?}, include_str!({:?}), {shader_expr}),", k.join("manifest.json").display().to_string()).unwrap();
    }
    out.push_str("];\n");
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("embedded_nodes.rs"), out).unwrap();
}
