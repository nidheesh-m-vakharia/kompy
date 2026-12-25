//! CPU meshes: built-in primitives and OBJ/glTF import.

use std::f32::consts::{PI, TAU};
use std::path::Path;

use anyhow::{Context, Result, bail};
use glam::{Mat3, Mat4, Vec2, Vec3};

/// Triangle mesh with per-vertex normals and UVs.
#[derive(Clone, Debug, Default)]
pub struct CpuMesh {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub uvs: Vec<Vec2>,
    pub indices: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Primitive {
    Cube,
    Sphere,
    Plane,
    Cylinder,
    Cone,
    Torus,
}

impl Primitive {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "cube" => Self::Cube,
            "sphere" => Self::Sphere,
            "plane" => Self::Plane,
            "cylinder" => Self::Cylinder,
            "cone" => Self::Cone,
            "torus" => Self::Torus,
            _ => return None,
        })
    }

    /// Unit-sized geometry centred on the origin (fits in [-1, 1]).
    /// `segments` controls the smoothness of curved primitives.
    pub fn build(self, segments: u32) -> CpuMesh {
        let n = segments.clamp(3, 256);
        match self {
            Self::Cube => cube(),
            Self::Sphere => sphere(n),
            Self::Plane => plane(),
            Self::Cylinder => lathe(&[(1.0, -1.0), (1.0, 1.0)], n, true, true),
            Self::Cone => lathe(&[(1.0, -1.0), (0.0, 1.0)], n, true, false),
            Self::Torus => torus(0.75, 0.25, n),
        }
    }
}

impl CpuMesh {
    fn push(&mut self, p: Vec3, n: Vec3, uv: Vec2) -> u32 {
        self.positions.push(p);
        self.normals.push(n);
        self.uvs.push(uv);
        (self.positions.len() - 1) as u32
    }

    /// Recomputes smooth normals from faces (for imports without normals).
    pub fn compute_normals(&mut self) {
        let mut acc = vec![Vec3::ZERO; self.positions.len()];
        for t in self.indices.chunks_exact(3) {
            let [a, b, c] = [t[0] as usize, t[1] as usize, t[2] as usize];
            let n = (self.positions[b] - self.positions[a]).cross(self.positions[c] - self.positions[a]);
            for i in [a, b, c] {
                acc[i] += n;
            }
        }
        self.normals = acc.into_iter().map(|n| n.normalize_or(Vec3::Y)).collect();
    }

    fn append(&mut self, other: CpuMesh, transform: Mat4) {
        let base = self.positions.len() as u32;
        let nm = Mat3::from_mat4(transform).inverse().transpose();
        self.positions.extend(other.positions.iter().map(|p| transform.transform_point3(*p)));
        self.normals.extend(other.normals.iter().map(|n| (nm * *n).normalize_or(Vec3::Y)));
        self.uvs.extend(other.uvs);
        self.indices.extend(other.indices.iter().map(|i| i + base));
    }
}

fn cube() -> CpuMesh {
    let mut m = CpuMesh::default();
    let faces = [
        (Vec3::X, Vec3::Z, Vec3::Y),
        (Vec3::NEG_X, Vec3::NEG_Z, Vec3::Y),
        (Vec3::Y, Vec3::X, Vec3::NEG_Z),
        (Vec3::NEG_Y, Vec3::X, Vec3::Z),
        (Vec3::Z, Vec3::X, Vec3::Y),
        (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
    ];
    for (n, u, v) in faces {
        let base = m.positions.len() as u32;
        for (su, sv) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            m.push(n + u * su + v * sv, n, Vec2::new((su + 1.0) / 2.0, 1.0 - (sv + 1.0) / 2.0));
        }
        // Wind so the face points along `n`.
        if u.cross(v).dot(n) > 0.0 {
            m.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        } else {
            m.indices.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
        }
    }
    m
}

fn plane() -> CpuMesh {
    let mut m = CpuMesh::default();
    for (x, z) in [(-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
        m.push(Vec3::new(x, 0.0, z), Vec3::Y, Vec2::new((x + 1.0) / 2.0, (z + 1.0) / 2.0));
    }
    m.indices = vec![0, 1, 2, 0, 2, 3];
    m
}

fn sphere(n: u32) -> CpuMesh {
    let mut m = CpuMesh::default();
    let (lon, lat) = (n.max(3), (n / 2).max(2));
    for j in 0..=lat {
        let v = j as f32 / lat as f32;
        let theta = v * PI;
        for i in 0..=lon {
            let u = i as f32 / lon as f32;
            let phi = u * TAU;
            let p = Vec3::new(theta.sin() * phi.cos(), theta.cos(), -theta.sin() * phi.sin());
            m.push(p, p, Vec2::new(u, v));
        }
    }
    let row = lon + 1;
    for j in 0..lat {
        for i in 0..lon {
            let (a, b, c, d) = (j * row + i, j * row + i + 1, (j + 1) * row + i, (j + 1) * row + i + 1);
            m.indices.extend([a, c, b, b, c, d]);
        }
    }
    m
}

/// Surface of revolution around Y from a profile of (radius, y) points
/// (bottom to top), with optional caps.
fn lathe(profile: &[(f32, f32)], n: u32, bottom_cap: bool, top_cap: bool) -> CpuMesh {
    let mut m = CpuMesh::default();
    let (r0, y0) = profile[0];
    let (r1, y1) = profile[profile.len() - 1];
    // Side normal for a straight profile (cylinder, cone).
    let slope = Vec2::new(y1 - y0, r0 - r1).normalize_or(Vec2::X);
    for (k, (r, y)) in profile.iter().enumerate() {
        for i in 0..=n {
            let u = i as f32 / n as f32;
            let a = u * TAU;
            let (c, s) = (a.cos(), -a.sin());
            m.push(Vec3::new(r * c, *y, r * s), Vec3::new(slope.x * c, slope.y, slope.x * s).normalize(), Vec2::new(u, 1.0 - k as f32));
        }
    }
    let row = n + 1;
    for i in 0..n {
        let (a, b, c, d) = (i, i + 1, row + i, row + i + 1);
        m.indices.extend([a, b, c, b, d, c]);
    }
    let mut cap = |r: f32, y: f32, up: bool| {
        if r <= 0.0 {
            return;
        }
        let nrm = if up { Vec3::Y } else { Vec3::NEG_Y };
        let centre = m.push(Vec3::new(0.0, y, 0.0), nrm, Vec2::splat(0.5));
        let start = m.positions.len() as u32;
        for i in 0..=n {
            let a = i as f32 / n as f32 * TAU;
            let (c, s) = (a.cos(), -a.sin());
            m.push(Vec3::new(r * c, y, r * s), nrm, Vec2::new(0.5 + c * 0.5, 0.5 + s * 0.5));
        }
        for i in 0..n {
            if up {
                m.indices.extend([centre, start + i, start + i + 1]);
            } else {
                m.indices.extend([centre, start + i + 1, start + i]);
            }
        }
    };
    if bottom_cap {
        cap(r0, y0, false);
    }
    if top_cap {
        cap(r1, y1, true);
    }
    m
}

fn torus(major: f32, minor: f32, n: u32) -> CpuMesh {
    let mut m = CpuMesh::default();
    let (ring, tube) = (n.max(3), (n / 2).max(3));
    for i in 0..=ring {
        let u = i as f32 / ring as f32;
        let a = u * TAU;
        let centre = Vec3::new(a.cos() * major, 0.0, -a.sin() * major);
        for j in 0..=tube {
            let v = j as f32 / tube as f32;
            let b = v * TAU;
            let dir = Vec3::new(a.cos() * b.cos(), b.sin(), -a.sin() * b.cos());
            m.push(centre + dir * minor, dir, Vec2::new(u, v));
        }
    }
    let row = tube + 1;
    for i in 0..ring {
        for j in 0..tube {
            let (a, b, c, d) = (i * row + j, i * row + j + 1, (i + 1) * row + j, (i + 1) * row + j + 1);
            m.indices.extend([a, c, b, b, c, d]);
        }
    }
    m
}

/// Loads every mesh in an OBJ or glTF/GLB file into one mesh (glTF node
/// transforms applied).
pub fn load_file(path: &Path) -> Result<CpuMesh> {
    let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
    let mut mesh = match ext.as_str() {
        "obj" => load_obj(path)?,
        "gltf" | "glb" => load_gltf(path)?,
        _ => bail!("{}: unsupported 3D file; use .obj, .gltf or .glb", path.display()),
    };
    if mesh.indices.is_empty() {
        bail!("{} contains no triangles", path.display());
    }
    if mesh.normals.len() != mesh.positions.len() {
        mesh.compute_normals();
    }
    if mesh.uvs.len() != mesh.positions.len() {
        mesh.uvs = vec![Vec2::ZERO; mesh.positions.len()];
    }
    Ok(mesh)
}

fn load_obj(path: &Path) -> Result<CpuMesh> {
    let opts = tobj::LoadOptions { triangulate: true, single_index: true, ..Default::default() };
    let (models, _) = tobj::load_obj(path, &opts).with_context(|| format!("reading {}", path.display()))?;
    let mut out = CpuMesh::default();
    let mut all_have_normals = true;
    for model in models {
        let m = model.mesh;
        let count = m.positions.len() / 3;
        let positions: Vec<Vec3> = m.positions.chunks_exact(3).map(|p| Vec3::new(p[0], p[1], p[2])).collect();
        let normals: Vec<Vec3> = if m.normals.len() == m.positions.len() {
            m.normals.chunks_exact(3).map(|n| Vec3::new(n[0], n[1], n[2])).collect()
        } else {
            all_have_normals = false;
            vec![Vec3::Y; count]
        };
        let uvs = if m.texcoords.len() / 2 == count {
            m.texcoords.chunks_exact(2).map(|t| Vec2::new(t[0], 1.0 - t[1])).collect()
        } else {
            vec![Vec2::ZERO; count]
        };
        out.append(CpuMesh { positions, normals, uvs, indices: m.indices }, Mat4::IDENTITY);
    }
    if !all_have_normals {
        out.compute_normals();
    }
    Ok(out)
}

fn load_gltf(path: &Path) -> Result<CpuMesh> {
    let (doc, buffers, _) = gltf::import(path).with_context(|| format!("reading {}", path.display()))?;
    let mut out = CpuMesh::default();
    fn visit(node: gltf::Node, parent: Mat4, buffers: &[gltf::buffer::Data], out: &mut CpuMesh) {
        let world = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
        if let Some(mesh) = node.mesh() {
            for prim in mesh.primitives() {
                let reader = prim.reader(|b| Some(&buffers[b.index()]));
                let Some(pos) = reader.read_positions() else { continue };
                let positions: Vec<Vec3> = pos.map(Vec3::from).collect();
                let count = positions.len();
                let mut normals: Vec<Vec3> = reader.read_normals().map(|n| n.map(Vec3::from).collect()).unwrap_or_default();
                let uvs: Vec<Vec2> =
                    reader.read_tex_coords(0).map(|t| t.into_f32().map(Vec2::from).collect()).unwrap_or_else(|| vec![Vec2::ZERO; count]);
                let indices: Vec<u32> =
                    reader.read_indices().map(|i| i.into_u32().collect()).unwrap_or_else(|| (0..count as u32).collect());
                let mut m = CpuMesh { positions, normals: std::mem::take(&mut normals), uvs, indices };
                if m.normals.len() != count {
                    m.compute_normals();
                }
                out.append(m, world);
            }
        }
        for child in node.children() {
            visit(child, world, buffers, out);
        }
    }
    let scene = doc.default_scene().or_else(|| doc.scenes().next()).context("glTF file has no scene")?;
    for node in scene.nodes() {
        visit(node, Mat4::IDENTITY, &buffers, &mut out);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_outward(m: &CpuMesh, convex: bool) {
        // Every triangle's winding agrees with its vertex normals, and on
        // convex shapes points away from the origin.
        for t in m.indices.chunks_exact(3) {
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| m.positions[i as usize]);
            let face = (b - a).cross(c - a);
            if face.length() < 1e-6 {
                continue;
            }
            let centre = (a + b + c) / 3.0;
            if convex {
                assert!(face.dot(centre) > -1e-4, "inward triangle at {centre:?}");
            }
            let vn = m.normals[t[0] as usize];
            assert!(vn.dot(face) > -1e-4, "normal disagrees with winding at {centre:?}");
        }
    }

    #[test]
    fn primitives_are_closed_outward_and_unit_sized() {
        for p in [Primitive::Cube, Primitive::Sphere, Primitive::Cylinder, Primitive::Cone, Primitive::Torus] {
            let m = p.build(24);
            assert!(!m.indices.is_empty() && m.indices.len() % 3 == 0);
            assert_eq!(m.positions.len(), m.normals.len());
            assert_eq!(m.positions.len(), m.uvs.len());
            assert!(m.positions.iter().all(|v| v.abs().max_element() <= 1.0 + 1e-5), "{p:?} exceeds the unit box");
            check_outward(&m, p != Primitive::Torus);
        }
        let plane = Primitive::Plane.build(1);
        assert!(plane.normals.iter().all(|n| *n == Vec3::Y));
    }

    #[test]
    fn obj_import_reads_triangles_and_derives_normals() {
        let dir = std::env::temp_dir().join(format!("kompy3d-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("tri.obj");
        std::fs::write(&p, "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        let m = load_file(&p).unwrap();
        assert_eq!(m.indices, vec![0, 1, 2]);
        assert!((m.normals[0] - Vec3::Z).length() < 1e-5);
        assert!(load_file(&dir.join("x.fbx")).unwrap_err().to_string().contains(".obj, .gltf or .glb"));
    }
}
