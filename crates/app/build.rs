// Embeds assets/icons/rc/*.svg (served as icons/rc/<name>.svg) and
// assets/icons/override/*.svg (served as icons/<name>.svg, replacing the
// component library's Lucide icons of the same name with Raycast ones).
use std::fmt::Write;
use std::path::Path;

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut out = String::from("pub static EMBEDDED: &[(&str, &[u8])] = &[\n");
    for (dir, prefix) in [("rc", "icons/rc/"), ("override", "icons/")] {
        let mut files: Vec<_> = std::fs::read_dir(root.join(dir)).unwrap().map(|e| e.unwrap().path()).collect();
        files.sort();
        for f in files {
            let name = f.file_name().unwrap().to_str().unwrap();
            writeln!(out, "    (\"{prefix}{name}\", include_bytes!({:?})),", f.display().to_string()).unwrap();
        }
    }
    out.push_str("];\n");
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("embedded_icons.rs"), out).unwrap();
}
