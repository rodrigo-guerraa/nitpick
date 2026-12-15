//! The extensions the Khronos validator checks, ported from its `lib/src/ext` sources.
//!
//! Each `extensions` object is first matched to the kind of glTF object that holds it
//! (`ext_kind`): a known extension in the wrong place is UNEXPECTED_EXTENSION_OBJECT, and a
//! "standalone" one next to others is MULTIPLE_EXTENSIONS. The bodies are then checked where
//! the holder is checked (materials, textures, nodes, primitives, channels, the root), because
//! their rules depend on that holder: texture coordinates, tangents, lights, variants.

use super::*;
use super::vertex::dart;
use crate::json::Member;

/// Every extension the Khronos validator (2.0.0-dev.3.11) knows, in its order.
pub(super) const SUPPORTED: [&str; 22] = [
    "EXT_texture_webp",
    "KHR_animation_pointer",
    "KHR_lights_punctual",
    "KHR_materials_anisotropy",
    "KHR_materials_clearcoat",
    "KHR_materials_dispersion",
    "KHR_materials_emissive_strength",
    "KHR_materials_ior",
    "KHR_materials_iridescence",
    "KHR_materials_pbrSpecularGlossiness",
    "KHR_materials_retroreflection",
    "KHR_materials_sheen",
    "KHR_materials_specular",
    "KHR_materials_transmission",
    "KHR_materials_unlit",
    "KHR_materials_variants",
    "KHR_materials_volume",
    "KHR_mesh_quantization",
    "KHR_node_hoverability",
    "KHR_node_selectability",
    "KHR_node_visibility",
    "KHR_texture_transform",
];

/// The kind of object an `extensions` member sits on, as far as extensions care.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Root,
    Node,
    Material,
    TextureInfo,
    Texture,
    Primitive,
    ChannelTarget,
    Other,
}

/// Where each extension may appear, and whether it must be alone ("standalone").
fn allowed(name: &str) -> (&'static [Kind], bool) {
    use Kind::*;
    match name {
        "KHR_lights_punctual" => (&[Root, Node], false),
        "KHR_materials_variants" => (&[Root, Primitive], false),
        "KHR_node_visibility" | "KHR_node_hoverability" | "KHR_node_selectability" => (&[Node], false),
        "KHR_materials_unlit" | "KHR_materials_pbrSpecularGlossiness" => (&[Material], true),
        "KHR_texture_transform" => (&[TextureInfo], false),
        "EXT_texture_webp" => (&[Texture], false),
        "KHR_animation_pointer" => (&[ChannelTarget], false),
        "KHR_mesh_quantization" => (&[], false),
        n if n.starts_with("KHR_materials_") => (&[Material], false),
        _ => (&[], false),
    }
}

/// The holder's kind from its path (a stack of borrowed segments).
pub(super) fn ext_kind(path: &[Seg]) -> Kind {
    let key = |i: usize| match path.get(i) {
        Some(Seg::Key(k)) => Some(*k),
        _ => None,
    };
    let idx = |i: usize| matches!(path.get(i), Some(Seg::Idx(_)));
    match path.len() {
        0 => return Kind::Root,
        2 if idx(1) => match key(0) {
            Some("nodes") => return Kind::Node,
            Some("materials") => return Kind::Material,
            Some("textures") => return Kind::Texture,
            _ => {}
        },
        4 if key(0) == Some("meshes") && key(2) == Some("primitives") && idx(1) && idx(3) => {
            return Kind::Primitive;
        }
        5 if key(0) == Some("animations") && key(2) == Some("channels") && key(4) == Some("target") => {
            return Kind::ChannelTarget;
        }
        _ => {}
    }
    // Texture references inside a material, including inside its extensions.
    if key(0) == Some("materials") && key(path.len() - 1).is_some_and(|k| k.ends_with("Texture")) {
        return Kind::TextureInfo;
    }
    Kind::Other
}

/// Khronos `getFloat` bounds.
#[derive(Clone, Copy)]
pub(super) struct Bounds {
    min: f64,
    max: f64,
    excl_min: f64,
    excl_max: f64,
    /// A value accepted even outside the range (`ior: 0` means "no refraction").
    standalone: Option<f64>,
}

const ANY: Bounds = Bounds {
    min: f64::NEG_INFINITY,
    max: f64::INFINITY,
    excl_min: f64::NEG_INFINITY,
    excl_max: f64::INFINITY,
    standalone: None,
};
const UNIT: Bounds = Bounds { min: 0.0, max: 1.0, ..ANY };
const NON_NEG: Bounds = Bounds { min: 0.0, ..ANY };
const POSITIVE: Bounds = Bounds { excl_min: 0.0, ..ANY };
const HALF_PI: f64 = std::f64::consts::FRAC_PI_2;

/// Facts a material's extensions add for its primitives.
#[derive(Default)]
pub(super) struct MaterialExt {
    pub uvs: Vec<(String, u64)>,
    pub needs_tangent: bool,
}

/// Root-level `lights` and `variants`, with use marks.
#[derive(Default)]
pub(super) struct RootExt {
    pub lights: Option<Vec<bool>>,
    pub variants: Option<Vec<bool>>,
}

fn esc_join(ptr: &str, key: &str) -> String {
    format!("{ptr}/{}", crate::report::esc(key))
}

impl Ctx<'_, '_> {
    pub(super) fn loaded(&self, name: &str) -> bool {
        SUPPORTED.contains(&name) && self.ext_set.contains(name)
    }

    /// Placement rules for one `extensions` object; called by the tree walk.
    pub(super) fn ext_placement(&mut self, kind: Kind, exts: &[Member], ptr: &str) {
        for (name, _) in exts {
            if !self.loaded(name) {
                continue;
            }
            let (kinds, standalone) = allowed(name);
            let ep = esc_join(ptr, name);
            if !kinds.contains(&kind) {
                self.sink.error("UNEXPECTED_EXTENSION_OBJECT", ep, "Unexpected location for this extension.");
            } else if standalone && exts.len() > 1 {
                self.sink.warn("MULTIPLE_EXTENSIONS", ep, "This extension may be incompatible with other extensions for the object.");
            }
        }
    }

    /// The body of a loaded extension on `o`. A body that is not an object (already reported)
    /// is read as an empty one, as in Khronos, so its required members are reported too.
    pub(super) fn ext_body<'v>(&self, o: &'v Value<'v>, name: &str) -> Option<&'v Value<'v>> {
        if !self.loaded(name) {
            return None;
        }
        let b = o.get("extensions")?.get(name)?;
        Some(if b.as_object().is_some() { b } else { &Value::Object(&[]) })
    }

    // ---- Khronos getters ------------------------------------------------------------------

    /// `getFloat`: None when absent or invalid (Khronos's NaN).
    pub(super) fn float(&mut self, o: &Value, ptr: &str, key: &str, b: Bounds) -> Option<f64> {
        let v = o.get(key)?;
        let Some(x) = v.as_f64() else {
            self.sink.error("TYPE_MISMATCH", esc_join(ptr, key), format!("Type mismatch. Property value {} is not a 'number'.", crate::validate::dart_value(v)));
            return None;
        };
        if Some(x) != b.standalone && (x < b.min || x <= b.excl_min || x > b.max || x >= b.excl_max) {
            self.sink.error("VALUE_NOT_IN_RANGE", esc_join(ptr, key), format!("Value {} is out of range.", crate::validate::dart_value(v)));
            return None;
        }
        Some(x)
    }

    /// `getFloatList` with one allowed length and element bounds.
    pub(super) fn float_list(&mut self, o: &Value, ptr: &str, key: &str, len: usize, lo: f64, hi: f64) -> Option<Vec<f64>> {
        let v = o.get(key)?;
        let kp = esc_join(ptr, key);
        let Some(items) = v.as_array() else {
            self.sink.error("TYPE_MISMATCH", kp, format!("Type mismatch. Property value {} is not a 'array'.", crate::validate::dart_value(v)));
            return None;
        };
        if items.is_empty() {
            self.sink.error("EMPTY_ENTITY", kp, "Entity cannot be empty.");
            return None;
        }
        if items.len() != len {
            self.sink.error("ARRAY_LENGTH_NOT_IN_LIST", kp, format!("Invalid array length {}. Valid lengths are: ({len}).", items.len()));
            return None;
        }
        let mut out = Vec::with_capacity(len);
        let mut bad = false;
        for (i, it) in items.iter().enumerate() {
            match it.as_f64() {
                Some(x) => {
                    if x.is_infinite() || x < lo || x > hi {
                        self.sink.error("VALUE_NOT_IN_RANGE", join_idx(&kp, i), format!("Value {} is out of range.", crate::validate::dart_value(it)));
                        bad = true;
                    }
                    out.push(x);
                }
                None => {
                    self.sink.error("ARRAY_TYPE_MISMATCH", kp.clone(), format!("Type mismatch. Array element {} is not a 'number'.", crate::validate::dart_value(it)));
                    bad = true;
                }
            }
        }
        (!bad).then_some(out)
    }

    /// `getMapList`: a required, non-empty array of objects.
    fn map_list<'v>(&mut self, o: &'v Value<'v>, ptr: &str, key: &str) -> Option<&'v [Value<'v>]> {
        let items = self.sink.array(o, ptr, key, Required)?;
        let mut bad = false;
        for it in items {
            if it.as_object().is_none() {
                self.sink.error("ARRAY_TYPE_MISMATCH", esc_join(ptr, key), format!("Type mismatch. Array element {} is not a 'object'.", crate::validate::dart_value(it)));
                bad = true;
            }
        }
        (!bad).then_some(items)
    }

    /// `getIndex`: a non-negative integer; None when absent or invalid.
    fn index(&mut self, o: &Value, ptr: &str, key: &str, req: Req) -> Option<usize> {
        let Some(v) = o.get(key) else {
            if matches!(req, Required) {
                self.sink.error("UNDEFINED_PROPERTY", ptr, format!("Property '{key}' must be defined."));
            }
            return None;
        };
        match v.as_f64() {
            Some(x) if x.fract() == 0.0 && x >= 0.0 => Some(x as usize),
            Some(x) if x.fract() == 0.0 => {
                self.sink.error("INVALID_INDEX", esc_join(ptr, key), "Index must be a non-negative integer.");
                None
            }
            _ => {
                self.sink.error("TYPE_MISMATCH", esc_join(ptr, key), format!("Type mismatch. Property value {} is not a 'integer'.", crate::validate::dart_value(v)));
                None
            }
        }
    }

    // ---- texture references ---------------------------------------------------------------

    /// A texture reference, core or in an extension: index, texCoord and KHR_texture_transform.
    /// Returns every texture-coordinate binding it adds to the material.
    pub(super) fn texture_ref(&mut self, o: &Value, ptr: &str, key: &str, extra: Option<&str>) -> Vec<(String, u64)> {
        let Some(t) = self.sink.field(o, ptr, key, Optional) else { return Vec::new() };
        let tp = esc_join(ptr, key);
        let mut allowed = vec!["index", "texCoord"];
        allowed.extend(extra);
        if !self.sink.props(t, &tp, &allowed) {
            return Vec::new();
        }
        self.idx(t, &tp, "index", Textures, Required);
        match extra {
            Some("scale") => {
                self.sink.num(t, &tp, "scale", Optional);
            }
            Some("strength") => {
                self.sink.num_range(t, &tp, "strength", 0.0, 1.0);
            }
            _ => {}
        }
        // Kept 64-bit: it is compared and printed, never used to index without a check.
        // Absent means set 0; unreadable (Khronos's -1) binds no set at all.
        let tc = match t.get("texCoord") {
            None => Some(0),
            Some(_) => self.sink.uint(t, &tp, "texCoord", Optional),
        };
        let mut out: Vec<(String, u64)> = tc.map(|tc| (tp.clone(), tc)).into_iter().collect();
        if let Some(tt) = self.ext_body(t, "KHR_texture_transform") {
            let ep = format!("{tp}/extensions/KHR_texture_transform");
            if self.sink.props(tt, &ep, &["offset", "rotation", "scale", "texCoord"]) {
                self.float_list(tt, &ep, "offset", 2, f64::NEG_INFINITY, f64::INFINITY);
                self.float(tt, &ep, "rotation", ANY);
                self.float_list(tt, &ep, "scale", 2, f64::NEG_INFINITY, f64::INFINITY);
                // The transform's texCoord overrides the binding's: both must exist.
                if let Some(n) = self.sink.uint(tt, &ep, "texCoord", Optional) {
                    out.push((ep, n));
                }
            }
        }
        out
    }

    /// texCoord of a texture reference as Khronos reads it (default 0, invalid -1).
    fn tex_coord_of(o: &Value, key: &str) -> Option<i64> {
        let t = o.get(key).filter(|t| t.as_object().is_some())?;
        Some(match t.get("texCoord") {
            None => 0,
            Some(v) => v.as_uint().map_or(-1, |n| n as i64),
        })
    }

    // ---- materials ------------------------------------------------------------------------

    /// Checks a material's known extensions; returns the bindings and tangent needs they add.
    pub(super) fn material_extensions(&mut self, m: &Value, p: &str) -> MaterialExt {
        let mut out = MaterialExt::default();
        let Some(exts) = m.get("extensions").and_then(Value::as_object) else { return out };
        for (name, body) in exts {
            if !self.loaded(name) || body.as_object().is_none() || allowed(name).0 != [Kind::Material] {
                continue;
            }
            let ep = format!("{p}/extensions/{name}");
            let b = body;
            let tex = |ctx: &mut Self, key: &str, out: &mut MaterialExt| {
                let r = ctx.texture_ref(b, &ep, key, None);
                out.uvs.extend(r);
            };
            match name.as_ref() {
                "KHR_materials_unlit" => {
                    self.sink.props(b, &ep, &[]);
                }
                "KHR_materials_ior" => {
                    self.sink.props(b, &ep, &["ior"]);
                    self.float(b, &ep, "ior", Bounds { min: 1.0, standalone: Some(0.0), ..ANY });
                }
                "KHR_materials_transmission" => {
                    self.sink.props(b, &ep, &["transmissionFactor", "transmissionTexture"]);
                    self.float(b, &ep, "transmissionFactor", UNIT);
                    tex(self, "transmissionTexture", &mut out);
                }
                "KHR_materials_emissive_strength" => {
                    self.sink.props(b, &ep, &["emissiveStrength"]);
                    let s = if b.get("emissiveStrength").is_some() {
                        self.float(b, &ep, "emissiveStrength", NON_NEG)
                    } else {
                        Some(1.0)
                    };
                    if s.is_some_and(|s| s != 1.0) {
                        let zero = match m.get("emissiveFactor") {
                            None => true,
                            Some(f) => f.as_array().is_some_and(|a| {
                                a.len() == 3
                                    && a.iter().all(|x| x.as_f64().is_some_and(|x| (0.0..=1.0).contains(&x)))
                                    && a.iter().all(|x| x.as_f64() == Some(0.0))
                            }),
                        };
                        if zero {
                            self.sink.warn("KHR_MATERIALS_EMISSIVE_STRENGTH_ZERO_FACTOR", ep.clone(), "Emissive strength has no effect when the emissive factor is zero or undefined.");
                        }
                    }
                }
                "KHR_materials_dispersion" => {
                    self.sink.props(b, &ep, &["dispersion"]);
                    self.float(b, &ep, "dispersion", NON_NEG);
                    if m.get("extensions").and_then(|e| e.get("KHR_materials_volume")).is_none() {
                        self.sink.warn("KHR_MATERIALS_DISPERSION_NO_VOLUME", ep.clone(), "The dispersion extension needs to be combined with the volume extension.");
                    }
                }
                "KHR_materials_clearcoat" => {
                    self.sink.props(b, &ep, &["clearcoatFactor", "clearcoatTexture", "clearcoatRoughnessFactor", "clearcoatRoughnessTexture", "clearcoatNormalTexture"]);
                    self.float(b, &ep, "clearcoatFactor", UNIT);
                    tex(self, "clearcoatTexture", &mut out);
                    self.float(b, &ep, "clearcoatRoughnessFactor", UNIT);
                    tex(self, "clearcoatRoughnessTexture", &mut out);
                    let normal = self.texture_ref(b, &ep, "clearcoatNormalTexture", Some("scale"));
                    if !normal.is_empty() {
                        out.needs_tangent = true;
                        if let Some(n) = Self::tex_coord_of(m, "normalTexture")
                            && Some(n) != Self::tex_coord_of(b, "clearcoatNormalTexture")
                        {
                            self.sink.warn("KHR_MATERIALS_CLEARCOAT_CLEARCOAT_NORMAL_TEXTURE_TEXCOORD", format!("{ep}/clearcoatNormalTexture"), "Normal and clearcoat normal textures should use the same texture coords.");
                        }
                    }
                    out.uvs.extend(normal);
                }
                "KHR_materials_iridescence" => {
                    self.sink.props(b, &ep, &["iridescenceFactor", "iridescenceTexture", "iridescenceIor", "iridescenceThicknessMinimum", "iridescenceThicknessMaximum", "iridescenceThicknessTexture"]);
                    self.float(b, &ep, "iridescenceFactor", UNIT);
                    tex(self, "iridescenceTexture", &mut out);
                    self.float(b, &ep, "iridescenceIor", Bounds { min: 1.0, ..ANY });
                    let present = |k: &str| b.get(k).is_some();
                    let lo = if present("iridescenceThicknessMinimum") { self.float(b, &ep, "iridescenceThicknessMinimum", NON_NEG) } else { Some(100.0) };
                    let hi = if present("iridescenceThicknessMaximum") { self.float(b, &ep, "iridescenceThicknessMaximum", NON_NEG) } else { Some(400.0) };
                    let thick = self.texture_ref(b, &ep, "iridescenceThicknessTexture", None);
                    if !thick.is_empty() {
                        if lo.is_some() && lo == hi {
                            self.sink.info("KHR_MATERIALS_IRIDESCENCE_THICKNESS_TEXTURE_UNUSED", format!("{ep}/iridescenceThicknessTexture"), "Thickness texture has no effect when the thickness minimum is equal to the thickness maximum.");
                        }
                    } else if lo.is_some() && present("iridescenceThicknessMinimum") {
                        self.sink.info("KHR_MATERIALS_IRIDESCENCE_THICKNESS_RANGE_WITHOUT_TEXTURE", format!("{ep}/iridescenceThicknessMinimum"), "Thickness minimum has no effect when a thickness texture is not defined.");
                    }
                    out.uvs.extend(thick);
                }
                "KHR_materials_volume" => {
                    self.sink.props(b, &ep, &["attenuationColor", "attenuationDistance", "thicknessFactor", "thicknessTexture"]);
                    self.float_list(b, &ep, "attenuationColor", 3, 0.0, 1.0);
                    self.float(b, &ep, "attenuationDistance", POSITIVE);
                    let thickness = if b.get("thicknessFactor").is_some() { self.float(b, &ep, "thicknessFactor", NON_NEG) } else { Some(0.0) };
                    tex(self, "thicknessTexture", &mut out);
                    // Unknown extensions (kept as raw objects by Khronos) silence the warning.
                    let transmits = exts.iter().any(|(n, v)| {
                        n == "KHR_materials_transmission" && self.loaded(n) && v.as_object().is_some()
                            || !self.loaded(n) && v.as_object().is_some()
                    });
                    if !transmits {
                        self.sink.warn("KHR_MATERIALS_VOLUME_NO_TRANSMISSION", ep.clone(), "The volume extension needs to be combined with an extension that allows light to transmit through the surface.");
                    }
                    if m.get("doubleSided").and_then(Value::as_bool) == Some(true) && thickness.is_some_and(|t| t > 0.0) {
                        self.sink.warn("KHR_MATERIALS_VOLUME_DOUBLE_SIDED", ep.clone(), "The volume extension should not be used with double-sided materials.");
                    }
                }
                "KHR_materials_anisotropy" => {
                    self.sink.props(b, &ep, &["anisotropyStrength", "anisotropyRotation", "anisotropyTexture"]);
                    self.float(b, &ep, "anisotropyStrength", UNIT);
                    self.float(b, &ep, "anisotropyRotation", ANY);
                    let t = self.texture_ref(b, &ep, "anisotropyTexture", None);
                    if !t.is_empty() {
                        out.needs_tangent = true;
                        if let Some(n) = Self::tex_coord_of(m, "normalTexture")
                            && Some(n) != Self::tex_coord_of(b, "anisotropyTexture")
                        {
                            self.sink.warn("KHR_MATERIALS_ANISOTROPY_ANISOTROPY_TEXTURE_TEXCOORD", format!("{ep}/anisotropyTexture"), "Normal and anisotropy textures should use the same texture coords.");
                        }
                    }
                    out.uvs.extend(t);
                }
                "KHR_materials_sheen" => {
                    self.sink.props(b, &ep, &["sheenColorFactor", "sheenColorTexture", "sheenRoughnessFactor", "sheenRoughnessTexture"]);
                    self.float_list(b, &ep, "sheenColorFactor", 3, 0.0, 1.0);
                    tex(self, "sheenColorTexture", &mut out);
                    self.float(b, &ep, "sheenRoughnessFactor", UNIT);
                    tex(self, "sheenRoughnessTexture", &mut out);
                }
                "KHR_materials_specular" => {
                    self.sink.props(b, &ep, &["specularFactor", "specularTexture", "specularColorFactor", "specularColorTexture"]);
                    self.float(b, &ep, "specularFactor", UNIT);
                    tex(self, "specularTexture", &mut out);
                    self.float_list(b, &ep, "specularColorFactor", 3, 0.0, f64::INFINITY);
                    tex(self, "specularColorTexture", &mut out);
                }
                "KHR_materials_pbrSpecularGlossiness" => {
                    self.sink.props(b, &ep, &["diffuseFactor", "diffuseTexture", "specularFactor", "glossinessFactor", "specularGlossinessTexture"]);
                    self.float_list(b, &ep, "diffuseFactor", 4, 0.0, 1.0);
                    tex(self, "diffuseTexture", &mut out);
                    self.float_list(b, &ep, "specularFactor", 3, 0.0, 1.0);
                    self.float(b, &ep, "glossinessFactor", UNIT);
                    tex(self, "specularGlossinessTexture", &mut out);
                }
                "KHR_materials_retroreflection" => {
                    self.sink.props(b, &ep, &["retroreflectionFactor", "retroreflectionTexture"]);
                    self.float(b, &ep, "retroreflectionFactor", UNIT);
                    tex(self, "retroreflectionTexture", &mut out);
                }
                _ => {}
            }
        }
        out
    }

    // ---- root, nodes, textures ------------------------------------------------------------

    /// Root `KHR_lights_punctual.lights` and `KHR_materials_variants.variants`.
    pub(super) fn root_extensions(&mut self) {
        let root = self.root;
        if let Some(b) = self.ext_body(root, "KHR_lights_punctual") {
            let ep = "/extensions/KHR_lights_punctual";
            self.sink.props(b, ep, &["lights"]);
            let lights = self.map_list(b, ep, "lights").unwrap_or(&[]);
            for (i, l) in lights.iter().enumerate() {
                let lp = format!("{ep}/lights/{i}");
                self.sink.props(l, &lp, &["color", "intensity", "spot", "type", "range", "name"]);
                self.float_list(l, &lp, "color", 3, 0.0, 1.0);
                self.float(l, &lp, "intensity", NON_NEG);
                let ty = self.sink.str_in(l, &lp, "type", Required, &["directional", "point", "spot"]);
                if ty == Some("spot") {
                    if let Some(s) = self.sink.field(l, &lp, "spot", Required) {
                        let sp = join(&lp, "spot");
                        if s.as_object().is_none() {
                            self.sink.error("TYPE_MISMATCH", sp, format!("Type mismatch. Property value {} is not a 'object'.", crate::validate::dart_value(s)));
                        } else {
                            self.sink.props(s, &sp, &["innerConeAngle", "outerConeAngle"]);
                            let inner = if s.get("innerConeAngle").is_some() {
                                self.float(s, &sp, "innerConeAngle", Bounds { min: 0.0, excl_max: HALF_PI, ..ANY })
                            } else {
                                Some(0.0)
                            };
                            let outer = if s.get("outerConeAngle").is_some() {
                                self.float(s, &sp, "outerConeAngle", Bounds { excl_min: 0.0, max: HALF_PI, ..ANY })
                            } else {
                                Some(std::f64::consts::FRAC_PI_4)
                            };
                            if let (Some(i), Some(o)) = (inner, outer)
                                && o <= i
                            {
                                self.sink.error("KHR_LIGHTS_PUNCTUAL_LIGHT_SPOT_ANGLES", join(&sp, "outerConeAngle"), format!("outerConeAngle ({}) is less than or equal to innerConeAngle ({}).", dart(o), dart(i)));
                            }
                        }
                    }
                } else if l.get("spot").is_some() {
                    self.sink.info("EXTRA_PROPERTY", join(&lp, "spot"), "This property should not be defined as it will not be used.");
                }
                let range = self.float(l, &lp, "range", POSITIVE);
                if ty == Some("directional") && range.is_some() {
                    self.sink.info("EXTRA_PROPERTY", join(&lp, "range"), "This property should not be defined as it will not be used.");
                }
                self.sink.string(l, &lp, "name", Optional);
            }
            self.root_ext.lights = Some(vec![false; lights.len()]);
        }
        if let Some(b) = self.ext_body(root, "KHR_materials_variants") {
            let ep = "/extensions/KHR_materials_variants";
            self.sink.props(b, ep, &["variants"]);
            let variants = self.map_list(b, ep, "variants").unwrap_or(&[]);
            for (i, v) in variants.iter().enumerate() {
                let vp = format!("{ep}/variants/{i}");
                self.sink.props(v, &vp, &["name"]);
                self.sink.string(v, &vp, "name", Required);
            }
            self.root_ext.variants = Some(vec![false; variants.len()]);
        }
    }

    pub(super) fn node_extensions(&mut self, nd: &Value, p: &str) {
        for (name, key) in [
            ("KHR_node_visibility", "visible"),
            ("KHR_node_hoverability", "hoverable"),
            ("KHR_node_selectability", "selectable"),
        ] {
            if let Some(b) = self.ext_body(nd, name) {
                let ep = format!("{p}/extensions/{name}");
                self.sink.props(b, &ep, &[key]);
                self.sink.boolean(b, &ep, key);
            }
        }
        if let Some(b) = self.ext_body(nd, "KHR_lights_punctual") {
            let ep = format!("{p}/extensions/KHR_lights_punctual");
            self.sink.props(b, &ep, &["light"]);
            let light = self.index(b, &ep, "light", Required);
            match self.root_ext.lights.as_mut() {
                Some(used) => {
                    if let Some(l) = light {
                        match used.get_mut(l) {
                            Some(u) => *u = true,
                            None => self.sink.error("UNRESOLVED_REFERENCE", join(&ep, "light"), format!("Unresolved reference: {l}.")),
                        }
                    }
                }
                None => self.sink.error("UNSATISFIED_DEPENDENCY", ep, "Dependency failed. '/extensions/KHR_lights_punctual' must be defined."),
            }
        }
    }

    /// EXT_texture_webp on a texture. Returns its source image, if it resolves.
    pub(super) fn texture_extensions(&mut self, t: &Value, p: &str) -> Option<usize> {
        let b = self.ext_body(t, "EXT_texture_webp")?;
        let ep = format!("{p}/extensions/EXT_texture_webp");
        self.sink.props(b, &ep, &["source"]);
        self.idx(b, &ep, "source", Images, Optional)
    }

    // ---- primitives, channels -------------------------------------------------------------

    /// KHR_materials_variants on a primitive. `uv_sets` is how many TEXCOORD_n sets the
    /// primitive has; mapped materials mark the sets they use in `used_uvs`.
    pub(super) fn primitive_variants(&mut self, prim: &Value, pp: &str, uv_sets: usize, used_uvs: &mut [bool]) {
        let Some(b) = self.ext_body(prim, "KHR_materials_variants") else { return };
        let ep = format!("{pp}/extensions/KHR_materials_variants");
        self.sink.props(b, &ep, &["mappings"]);
        let mappings = self.map_list(b, &ep, "mappings").unwrap_or(&[]);
        let mut seen: std::collections::HashSet<usize> = Default::default();
        for (i, mp) in mappings.iter().enumerate() {
            let mpp = format!("{ep}/mappings/{i}");
            self.sink.props(mp, &mpp, &["variants", "material", "name"]);
            // getIndicesList: required, non-empty, unique non-negative integers.
            let mut indices: Vec<Option<usize>> = Vec::new();
            if let Some(items) = self.sink.array(mp, &mpp, "variants", Required) {
                let vp = join(&mpp, "variants");
                let mut unique: std::collections::HashSet<usize> = Default::default();
                for (k, it) in items.iter().enumerate() {
                    match it.as_f64() {
                        Some(x) if x.fract() == 0.0 && x >= 0.0 => {
                            let x = x as usize;
                            if !unique.insert(x) {
                                self.sink.error("DUPLICATE_ELEMENTS", join_idx(&vp, k), "Duplicate element.");
                            }
                            indices.push(Some(x));
                        }
                        _ => {
                            self.sink.error("INVALID_INDEX", join_idx(&vp, k), "Index must be a non-negative integer.");
                            indices.push(None);
                        }
                    }
                }
            }
            let material = self.index(mp, &mpp, "material", Required);
            self.sink.string(mp, &mpp, "name", Optional);
            let Some(variants) = self.root_ext.variants.as_mut() else {
                self.sink.error("UNSATISFIED_DEPENDENCY", mpp.clone(), "Dependency failed. '/extensions/KHR_materials_variants' must be defined.");
                continue;
            };
            let vp = join(&mpp, "variants");
            let mut issues = Vec::new();
            for (k, v) in indices.iter().enumerate() {
                let Some(v) = *v else { continue };
                if !seen.insert(v) {
                    issues.push(("KHR_MATERIALS_VARIANTS_NON_UNIQUE_VARIANT", join_idx(&vp, k), "This variant is used more than once for this mesh primitive.".to_string()));
                }
                match variants.get_mut(v) {
                    Some(u) => *u = true,
                    None => issues.push(("UNRESOLVED_REFERENCE", join_idx(&vp, k), format!("Unresolved reference: {v}."))),
                }
            }
            for (code, ptr, msg) in issues {
                self.sink.error(code, ptr, msg);
            }
            if let Some(mi) = material {
                if mi >= self.len[Materials as usize] {
                    self.sink.error("UNRESOLVED_REFERENCE", join(&mpp, "material"), format!("Unresolved reference: {mi}."));
                } else {
                    self.used[Materials as usize][mi] = true;
                    for (binding, tc) in self.material_uvs.get(mi).cloned().unwrap_or_default() {
                        if tc >= uv_sets as u64 {
                            self.sink.error("MESH_PRIMITIVE_TOO_FEW_TEXCOORDS", join(&mpp, "material"), format!("Material is incompatible with mesh primitive: Texture binding '{binding}' needs 'TEXCOORD_{tc}' attribute."));
                        } else if let Some(u) = used_uvs.get_mut(us(tc)) {
                            *u = true;
                        }
                    }
                }
            }
        }
    }

    /// KHR_animation_pointer on a channel target. `node` is the target node if it resolves.
    /// KHR_animation_pointer on a channel target: the extension object itself.
    pub(super) fn channel_pointer_read(&mut self, t: &Value, tp: &str) {
        let Some(b) = self.ext_body(t, "KHR_animation_pointer") else { return };
        let ep = format!("{tp}/extensions/KHR_animation_pointer");
        self.sink.props(b, &ep, &["pointer"]);
        if let Some(s) = self.sink.string(b, &ep, "pointer", Required)
            && !json_pointer_ok(s)
        {
            self.sink.error("PATTERN_MISMATCH", join(&ep, "pointer"), format!("Value '{s}' does not match regexp pattern '^(?:\\/(?:[^/~]|~0|~1)*)*$'."));
        }
    }

    /// KHR_animation_pointer against its channel target: no node, and the path `pointer`.
    /// `path` is the target's path if it is a valid one; Khronos prints `null` otherwise.
    pub(super) fn channel_pointer_link(&mut self, t: &Value, tp: &str, has_node: bool, path: Option<&str>) {
        if self.ext_body(t, "KHR_animation_pointer").is_none() {
            return;
        }
        let ep = format!("{tp}/extensions/KHR_animation_pointer");
        self.sink.info("INCOMPLETE_EXTENSION_SUPPORT", ep.clone(), "Validation support for this extension is incomplete; the asset may have undetected issues.");
        if has_node {
            self.sink.error("KHR_ANIMATION_POINTER_ANIMATION_CHANNEL_TARGET_NODE", ep.clone(), "This extension requires the animation channel target node to be undefined.");
        }
        if path != Some("pointer") {
            self.sink.error("KHR_ANIMATION_POINTER_ANIMATION_CHANNEL_TARGET_PATH", ep, format!("This extension requires the animation channel target path to be 'pointer'. Found '{}' instead.", path.unwrap_or("null")));
        }
    }

    /// Lights and variants nobody references.
    pub(super) fn unused_root_extensions(&mut self) {
        for (list, ptr) in [
            (self.root_ext.lights.take(), "/extensions/KHR_lights_punctual/lights"),
            (self.root_ext.variants.take(), "/extensions/KHR_materials_variants/variants"),
        ] {
            for (i, used) in list.unwrap_or_default().iter().enumerate() {
                if !used {
                    self.sink.info("UNUSED_OBJECT", format!("{ptr}/{i}"), "This object may be unused.");
                }
            }
        }
    }
}

/// `^(?:\/(?:[^/~]|~0|~1)*)*$`: empty, or `/`-separated tokens where `~` only escapes 0 or 1.
fn json_pointer_ok(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }
    if !s.starts_with('/') {
        return false;
    }
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'~' {
            if !matches!(b.get(i + 1), Some(b'0' | b'1')) {
                return false;
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    true
}
