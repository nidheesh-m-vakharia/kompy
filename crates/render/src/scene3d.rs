//! 3D in the graph: Mesh 3D and Light 3D nodes build a scene by chaining
//! through their `scene` input; Render 3D rasterizes it into an image.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::{Context, Result, anyhow, bail};
use kompy_3d::glam::{EulerRot, Mat4, Quat, Vec3};
use kompy_3d::{Camera, GpuMesh, Light, LightKind, Material, Object, Primitive, Scene, Target};
use kompy_core::{Node, Value};

use super::{RenderRequest, Rendered, Renderer, hash_value, resolve_media, working_format};
use crate::kinds::Source;

/// GPU meshes by what produced them, shared across renders.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum MeshKey {
    Primitive(Primitive, u32),
    File(PathBuf, Option<SystemTime>),
}

fn num(values: &BTreeMap<String, Value>, name: &str) -> f32 {
    values.get(name).and_then(Value::as_f64).unwrap_or(0.0) as f32
}

fn vec3(values: &BTreeMap<String, Value>, prefix: &str) -> Vec3 {
    Vec3::new(num(values, &format!("{prefix}_x")), num(values, &format!("{prefix}_y")), num(values, &format!("{prefix}_z")))
}

fn rgb(values: &BTreeMap<String, Value>, name: &str) -> Vec3 {
    let c = values.get(name).and_then(Value::as_vec4).unwrap_or([0.0; 4]);
    Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32)
}

impl Renderer {
    fn resolved(&self, node: &Node, frame: i64) -> Result<BTreeMap<String, Value>> {
        let kind = self.kinds.get(&node.kind).ok_or_else(|| anyhow!("unknown node kind {:?}", node.kind))?;
        let t = frame as f64 + self.time_offset;
        Ok(kind.spec.params.iter().map(|p| (p.name.clone(), node.param_at(&p.name, t).unwrap_or(p.default.clone()))).collect())
    }

    /// The scene produced by a Mesh 3D / Light 3D chain ending at `id`, and
    /// a signature of everything in it (for caching the Render 3D image).
    pub(super) fn eval_scene(
        &mut self,
        req: &RenderRequest,
        id: &str,
        encoder: &mut wgpu::CommandEncoder,
        visiting: &mut Vec<String>,
    ) -> Result<(Scene, u64)> {
        if visiting.iter().any(|v| v == id) {
            bail!("graph has a cycle through {id}");
        }
        let node = req.project.nodes.get(id).ok_or_else(|| anyhow!("link to missing node {id}"))?;
        let source = self.kinds.get(&node.kind).and_then(|k| k.source);
        if !matches!(source, Some(Source::Mesh3d | Source::Light3d)) {
            bail!("{} ({}) does not output a 3D scene", node.id, node.kind);
        }
        visiting.push(id.to_string());
        let upstream = match node.inputs.get("scene") {
            Some(link) => self.eval_scene(req, &link.node.clone(), encoder, visiting),
            None => Ok((Scene::default(), 0)),
        };
        let (mut scene, up_sig) = match upstream {
            Ok(v) => v,
            Err(e) => {
                visiting.pop();
                return Err(e);
            }
        };
        // Bypassed, or outside its time range: contributes nothing.
        if node.bypass || !node.visible_at(req.frame) {
            visiting.pop();
            return Ok((scene, up_sig));
        }
        let values = self.resolved(node, req.frame)?;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (up_sig, &node.kind).hash(&mut h);
        for (k, v) in &values {
            k.hash(&mut h);
            hash_value(v, &mut h);
        }
        match source {
            Some(Source::Light3d) => {
                let kind = if values.get("light").and_then(Value::as_str) == Some("point") { LightKind::Point } else { LightKind::Directional };
                scene.lights.push(Light { kind, position: vec3(&values, "position"), color: rgb(&values, "color"), intensity: num(&values, "intensity") });
            }
            _ => {
                let mesh = self.mesh_for(req, node, &values, &mut h)?;
                let texture = match node.inputs.get("texture") {
                    Some(link) => {
                        let r = self.eval(req, &link.node.clone(), encoder, visiting)?;
                        r.signature.hash(&mut h);
                        Some(r.tex.view.clone())
                    }
                    None => None,
                };
                let rot = vec3(&values, "rotation");
                let model = Mat4::from_scale_rotation_translation(
                    vec3(&values, "scale") * num(&values, "uniform_scale"),
                    Quat::from_euler(EulerRot::ZYX, rot.z.to_radians(), rot.y.to_radians(), rot.x.to_radians()),
                    vec3(&values, "position"),
                );
                let material = Material {
                    base_color: rgb(&values, "color"),
                    metallic: num(&values, "metallic"),
                    roughness: num(&values, "roughness"),
                    emissive: rgb(&values, "emissive") * num(&values, "emissive_intensity"),
                    texture,
                };
                scene.objects.push(Object { mesh, model, material });
            }
        }
        visiting.pop();
        Ok((scene, h.finish()))
    }

    fn mesh_for(
        &mut self,
        req: &RenderRequest,
        node: &Node,
        values: &BTreeMap<String, Value>,
        h: &mut impl Hasher,
    ) -> Result<Arc<GpuMesh>> {
        let shape = values.get("shape").and_then(Value::as_str).unwrap_or("cube");
        let key = match Primitive::parse(shape) {
            Some(p) => MeshKey::Primitive(p, num(values, "segments") as u32),
            None => {
                let file = values.get("file").and_then(Value::as_str).unwrap_or("");
                if file.is_empty() {
                    bail!("mesh3d node {} ({}) has shape \"file\" but no file set; choose an .obj, .gltf or .glb", node.id, node.name);
                }
                let path = resolve_media(req.dir, file);
                let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
                MeshKey::File(path, modified)
            }
        };
        if let MeshKey::File(p, m) = &key {
            (p, m).hash(h);
        }
        if let Some(m) = self.meshes.get(&key) {
            return Ok(m.clone());
        }
        let cpu = match &key {
            MeshKey::Primitive(p, segments) => p.build(*segments),
            MeshKey::File(path, _) => kompy_3d::load_file(path).with_context(|| format!("mesh3d node {} ({})", node.id, node.name))?,
        };
        let gpu = Arc::new(GpuMesh::upload(&self.gpu.device, &cpu));
        self.meshes.insert(key, gpu.clone());
        Ok(gpu)
    }

    /// A Render 3D node: the scene from its `scene` input, from its camera,
    /// over its `background` input.
    pub(super) fn eval_render3d(
        &mut self,
        req: &RenderRequest,
        node: &Node,
        encoder: &mut wgpu::CommandEncoder,
        visiting: &mut Vec<String>,
    ) -> Result<Rendered> {
        let (w, h) = Self::output_size(req.project, req.scale);
        let precision = req.project.settings.precision;
        visiting.push(node.id.clone());
        let result = (|| {
            let background = match node.inputs.get("background") {
                Some(link) => Some(self.eval(req, &link.node.clone(), encoder, visiting)?),
                None => None,
            };
            if node.bypass || !node.visible_at(req.frame) {
                return match background {
                    Some(bg) => Ok(bg),
                    None => self.transparent(w, h, precision, encoder),
                };
            }
            let (scene, scene_sig) = match node.inputs.get("scene") {
                Some(link) => self.eval_scene(req, &link.node.clone(), encoder, visiting)?,
                None => (Scene::default(), 0),
            };
            let values = self.resolved(node, req.frame)?;
            let mut hs = std::collections::hash_map::DefaultHasher::new();
            ("render3d", scene_sig, background.as_ref().map(|b| b.signature), w, h, precision as u8).hash(&mut hs);
            for (k, v) in &values {
                k.hash(&mut hs);
                hash_value(v, &mut hs);
            }
            let signature = hs.finish();
            if let Some(hit) = self.cache_lookup(signature) {
                self.stats.cache_hits += 1;
                return Ok(hit);
            }
            let camera = Camera {
                position: vec3(&values, "camera"),
                target: vec3(&values, "target"),
                fov_y: num(&values, "fov"),
                ambient: rgb(&values, "ambient"),
            };
            let out = self.take_texture(w, h, precision);
            let raster = self.raster3d.get_or_insert_with(|| kompy_3d::Raster3d::new(&self.gpu.device, &self.gpu.queue));
            raster.render(
                &self.gpu.device,
                encoder,
                &scene,
                &camera,
                &Target { view: &out.view, format: working_format(precision), width: w, height: h },
                background.as_ref().map(|b| &b.tex.view),
            );
            self.stats.nodes_rendered += 1;
            Ok(self.cache_insert(signature, out))
        })();
        visiting.pop();
        result
    }
}
