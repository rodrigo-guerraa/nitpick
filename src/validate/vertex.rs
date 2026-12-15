//! Per-element checks on vertex and skin data, run once after the JSON has been validated, as
//! the Khronos validator does (`validate_accessors.dart`): sparse indices, unit NORMAL and
//! TANGENT vectors, the COLOR_0 range, inverse bind matrices, and skinning influences
//! (JOINTS_n / WEIGHTS_n). Thresholds, arithmetic and pointers follow the Khronos code, so the
//! same vertex is flagged by both tools.

use super::*;

/// What to check in an accessor's elements, scheduled where the accessor is used.
#[derive(Clone, Copy)]
pub(super) enum Check {
    Normal,
    Tangent,
    Color,
    Ibm,
}

pub(super) struct ElemCheck {
    pub acc: usize,
    pub kind: Check,
    pub ptr: String,
}

fn attrs_of<'a>(p: &'a Value<'a>) -> &'a [crate::json::Member<'a>] {
    p.get("attributes").and_then(Value::as_object).unwrap_or(&[])
}

/// Largest sparse accessor without a buffer view that is expanded for the per-element checks
/// (16.7 million components, 128 MB as f64). Bigger ones are skipped.
const MAX_UNBACKED_COMPONENTS: usize = 1 << 24;

/// Khronos's tolerance on the length of a unit vector.
const UNIT_LENGTH_THRESHOLD: f64 = 0.00674;

/// A number the way Dart prints a double (`1.0`, `0.5`, `1e-7`), so messages read the same.
pub(crate) fn dart(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if x == x.trunc() && x.abs() < 1e21 {
        return format!("{x:.1}");
    }
    let sci = format!("{x:e}"); // shortest round-trip digits, e.g. "1.2345e-7"
    let (mantissa, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if (-7 < exp) && (exp < 21) {
        format!("{x}")
    } else {
        format!("{mantissa}e{}{exp}", if exp > 0 { "+" } else { "" })
    }
}

impl Ctx<'_, '_> {
    /// Bytes of a buffer view from `offset` to the view's end.
    fn view_bytes(&self, bv: usize, offset: u64) -> Option<&[u8]> {
        self.view_slice(self.views.get(bv)?.as_ref()?, offset)
    }

    /// The accessor's own buffer view data, ignoring any sparse substitution.
    fn base_view(&self, i: usize, a: &Accessor) -> Option<View<'_>> {
        let bv = self.views.get(a.buffer_view?)?.as_ref()?;
        self.accessors.get(i)?.as_ref()?;
        Self::view_over(self.view_slice(bv, a.byte_offset)?, bv.stride, a)
    }

    /// Sparse indices of accessor `i`, decoded, or None if they cannot be read.
    fn sparse_indices(&self, i: usize) -> Option<Vec<u64>> {
        let s = self.root.get("accessors")?.as_array()?.get(i)?.get("sparse")?;
        let count = usize::try_from(s.get("count")?.as_uint()?).ok()?;
        let ix = s.get("indices")?;
        let ct = ix.get("componentType")?.as_uint()?;
        let size = match ct {
            UNSIGNED_BYTE => 1,
            UNSIGNED_SHORT => 2,
            UNSIGNED_INT => 4,
            _ => return None,
        };
        let off = ix.get("byteOffset").and_then(Value::as_uint).unwrap_or(0);
        let bytes = self.view_bytes(us(ix.get("bufferView")?.as_uint()?), off)?;
        let bytes = bytes.get(..count.checked_mul(size)?)?;
        Some(
            bytes
                .chunks_exact(size)
                .map(|c| match size {
                    1 => c[0] as u64,
                    2 => u16::from_le_bytes([c[0], c[1]]) as u64,
                    _ => u32::from_le_bytes([c[0], c[1], c[2], c[3]]) as u64,
                })
                .collect(),
        )
    }

    /// Every component of accessor `i` as stored (not normalized), sparse values applied.
    /// None when the data cannot be read; such accessors are reported elsewhere.
    fn components(&self, i: usize, a: &Accessor) -> Option<Vec<f64>> {
        let n = a.layout.components;
        let count = usize::try_from(a.count).ok()?;
        let total = count.checked_mul(n)?;
        // Look at the data before allocating: with a buffer view, `count` is bounded by the
        // bytes really present. Without one nothing backs `count` (a 400-byte file can declare
        // 10^12 elements), so the copy is refused above a fixed size instead of taking the
        // machine's memory.
        let base = match a.buffer_view {
            Some(_) => Some(self.base_view(i, a)?),
            None => None,
        };
        if base.is_none() && total > MAX_UNBACKED_COMPONENTS {
            return None;
        }
        let mut out = vec![0.0; total];
        if let Some(v) = base {
            for e in 0..count {
                for c in 0..n {
                    out[e * n + c] = v.raw(e, c);
                }
            }
        } else if !a.sparse {
            return None;
        }
        if a.sparse {
            let s = self.root.get("accessors")?.as_array()?.get(i)?.get("sparse")?;
            let indices = self.sparse_indices(i)?;
            let vals = s.get("values")?;
            let off = vals.get("byteOffset").and_then(Value::as_uint).unwrap_or(0);
            let bytes = self.view_bytes(us(vals.get("bufferView")?.as_uint()?), off)?;
            let k = indices.len();
            let needed = a.layout.element_size.checked_mul(k.checked_sub(1)?)?.checked_add(a.layout.last_size)?;
            if bytes.len() < needed {
                return None;
            }
            let values = View { bytes, stride: a.layout.element_size, count: k, layout: a.layout, normalized: a.normalized };
            for (j, &idx) in indices.iter().enumerate() {
                let idx = idx as usize;
                if idx >= count {
                    return None; // reported as ACCESSOR_SPARSE_INDEX_OOB
                }
                for c in 0..n {
                    out[idx * n + c] = values.raw(j, c);
                }
            }
        }
        Some(out)
    }

    /// Calls `f(flat index, raw value)` for every component. The common case (no sparse data)
    /// reads the buffer directly without building a copy.
    fn each_component(&self, i: usize, a: &Accessor, mut f: impl FnMut(usize, f64)) {
        let n = a.layout.components;
        if !a.sparse {
            if let Some(v) = self.base_view(i, a) {
                for e in 0..v.count {
                    for c in 0..n {
                        f(e * n + c, v.raw(e, c));
                    }
                }
            }
        } else if let Some(all) = self.components(i, a) {
            for (k, x) in all.into_iter().enumerate() {
                f(k, x);
            }
        }
    }

    /// Sparse indices must increase and stay below the accessor's count.
    pub(super) fn sparse_data(&mut self) {
        for i in 0..self.accessors.len() {
            let Some(a) = self.accessor(i) else { continue };
            if !a.sparse {
                continue;
            }
            let Some(indices) = self.sparse_indices(i) else { continue };
            let p = format!("/accessors/{i}/sparse");
            let mut last: Option<u64> = None;
            for (k, &v) in indices.iter().enumerate() {
                if let Some(l) = last
                    && v <= l
                {
                    self.sink.lazy(crate::report::Severity::Error, "ACCESSOR_SPARSE_INDICES_NON_INCREASING", || (p.clone(), format!("Accessor sparse indices element at index {k} is less than or equal to previous: {v} <= {l}.")));
                }
                if v >= a.count {
                    self.sink.lazy(crate::report::Severity::Error, "ACCESSOR_SPARSE_INDEX_OOB", || (p.clone(), format!("Accessor sparse indices element at index {k} is greater than or equal to the number of accessor elements: {v} >= {}.", a.count)));
                }
                last = Some(v);
            }
        }
    }

    /// Runs the checks scheduled by `primitive` and `skins`. An accessor used twice is
    /// checked twice, once per pointer, like Khronos.
    pub(super) fn element_checks(&mut self) {
        let checks = std::mem::take(&mut self.elem_checks);
        for ch in &checks {
            let Some(a) = self.accessor(ch.acc) else { continue };
            let n = a.layout.components;
            // Once the sink is full nothing more is recorded: one issue past the room left is
            // enough to mark the report truncated, so stop building messages there.
            let room = self.sink.room("ACCESSOR_VECTOR3_NON_UNIT");
            if let Some(issues) = self.float_fast_path(ch, &a, room) {
                for (code, msg) in issues {
                    self.sink.error(code, ch.ptr.clone(), msg);
                }
                continue;
            }
            // Khronos's `normalizeValue`: integers become [-1, 1] / [0, 1] only if normalized.
            let unit = |x: f64| -> f64 {
                if !a.normalized || a.ct == FLOAT {
                    return x;
                }
                match a.ct {
                    BYTE => (x / 127.0).max(-1.0),
                    SHORT => (x / 32767.0).max(-1.0),
                    UNSIGNED_BYTE => x / 255.0,
                    UNSIGNED_SHORT => x / 65535.0,
                    _ => x / 4294967295.0,
                }
            };
            let mut issues: Vec<(&'static str, String)> = Vec::new();
            let mut sum = 0.0f64;
            self.each_component(ch.acc, &a, |k, x| {
                if issues.len() > room {
                    return;
                }
                let c = k % n;
                match ch.kind {
                    Check::Normal | Check::Tangent => {
                        let v = unit(x);
                        if c == 3 {
                            if v != 1.0 && v != -1.0 {
                                issues.push(("ACCESSOR_INVALID_SIGN", format!("Vector3 with sign at accessor indices {}..{k} has invalid w component: {}. Must be 1.0 or -1.0.", k - 3, dart(v))));
                            }
                        } else {
                            sum += v * v;
                            if c == 2 {
                                let len = sum.sqrt();
                                if (len - 1.0).abs() > UNIT_LENGTH_THRESHOLD {
                                    issues.push(("ACCESSOR_VECTOR3_NON_UNIT", format!("Vector3 at accessor indices {}..{k} is not of unit length: {}.", k - 2, dart(len))));
                                }
                                sum = 0.0;
                            }
                        }
                    }
                    Check::Color => {
                        if !(0.0..=1.0).contains(&x) && !x.is_nan() {
                            issues.push(("ACCESSOR_NON_CLAMPED", format!("Accessor element at index {k} is not clamped to 0..1 range: {}.", dart(x))));
                        }
                    }
                    Check::Ibm => {
                        let bad = match c {
                            3 | 7 | 11 => x != 0.0,
                            15 => x != 1.0,
                            _ => false,
                        };
                        if bad {
                            issues.push(("ACCESSOR_INVALID_IBM", format!("Matrix element at index {k} (component index {c}) contains invalid value: {}.", dart(x))));
                        }
                    }
                }
            });
            for (code, msg) in issues {
                self.sink.error(code, ch.ptr.clone(), msg);
            }
        }
    }

    /// The common case of `element_checks`, read straight from the buffer: float NORMAL,
    /// TANGENT or COLOR_0 data without sparse substitution. Same arithmetic and messages as
    /// the general path; None when the case does not apply.
    fn float_fast_path(&self, ch: &ElemCheck, a: &Accessor, room: usize) -> Option<Vec<(&'static str, String)>> {
        if a.sparse || a.ct != FLOAT || matches!(ch.kind, Check::Ibm) {
            return None;
        }
        let v = self.base_view(ch.acc, a)?;
        let n = a.layout.components;
        let mut issues = Vec::new();
        for e in 0..v.count {
            if issues.len() > room {
                break;
            }
            let k0 = e * n;
            // One bounds check per element (base_view guaranteed the bytes exist).
            let el = &v.bytes[e * v.stride..e * v.stride + n * 4];
            let f = |c: usize| -> f64 {
                f32::from_le_bytes([el[c * 4], el[c * 4 + 1], el[c * 4 + 2], el[c * 4 + 3]]) as f64
            };
            match ch.kind {
                Check::Normal | Check::Tangent => {
                    let (x, y, z) = (f(0), f(1), f(2));
                    let sq = x * x + y * y + z * z;
                    // Squares of the tolerance band are about 0.9866 and 1.0135: anything well
                    // inside needs no square root. Outside it, decide exactly as Khronos does.
                    let len = if sq > 0.987 && sq < 1.013 { 1.0 } else { sq.sqrt() };
                    if (len - 1.0).abs() > UNIT_LENGTH_THRESHOLD {
                        issues.push(("ACCESSOR_VECTOR3_NON_UNIT", format!("Vector3 at accessor indices {k0}..{} is not of unit length: {}.", k0 + 2, dart(len))));
                    }
                    if n == 4 {
                        let w = f(3);
                        if w != 1.0 && w != -1.0 {
                            issues.push(("ACCESSOR_INVALID_SIGN", format!("Vector3 with sign at accessor indices {k0}..{} has invalid w component: {}. Must be 1.0 or -1.0.", k0 + 3, dart(w))));
                        }
                    }
                }
                Check::Color => {
                    for c in 0..n {
                        let x = f(c);
                        if !(0.0..=1.0).contains(&x) && !x.is_nan() {
                            issues.push(("ACCESSOR_NON_CLAMPED", format!("Accessor element at index {} is not clamped to 0..1 range: {}.", k0 + c, dart(x))));
                        }
                    }
                }
                Check::Ibm => unreachable!(),
            }
        }
        Some(issues)
    }

    /// Number of usable JOINTS_n/WEIGHTS_n pairs in a primitive, by Khronos's rules: sets
    /// must be numbered from 0 without gaps, and both semantics must have the same count.
    fn influence_sets(attrs: &[crate::json::Member]) -> usize {
        let count = |base: &str| {
            let (mut n, mut max) = (0i64, -1i64);
            for (name, _) in attrs {
                if let Some((b, Some(s))) = semantic(name)
                    && b == base
                {
                    n += 1;
                    max = max.max(s);
                }
            }
            if max.wrapping_add(1) != n { 0 } else { n as usize }
        };
        let (j, w) = (count("JOINTS"), count("WEIGHTS"));
        if j == w { j } else { 0 }
    }

    /// Skinning influences: joint indices within the smallest skin that uses the mesh, no
    /// duplicate joints per vertex, no negative weights, weights that sum to one, and zero
    /// weights paired with joint 0.
    pub(super) fn influences(&mut self) {
        let root = self.root;
        let Some(meshes) = root.get("meshes").and_then(Value::as_array) else { return };
        let skins = root.get("skins").and_then(Value::as_array).unwrap_or(&[]);
        let nodes = root.get("nodes").and_then(Value::as_array).unwrap_or(&[]);
        for (m, mesh) in meshes.iter().enumerate() {
            let Some(prims) = mesh.get("primitives").and_then(Value::as_array) else { continue };
            if prims.iter().all(|p| Self::influence_sets(attrs_of(p)) == 0) {
                continue;
            }
            // The smallest skin among the nodes that instantiate this mesh limits joint indices.
            let mut limit: Option<(usize, usize)> = None; // (joint count, skin index)
            for (ni, node) in nodes.iter().enumerate() {
                if self.node_mesh.get(ni).copied().flatten() != Some(m) {
                    continue;
                }
                let Some(si) = node.get("skin").and_then(Value::as_uint).map(us) else { continue };
                let Some(joints) = skins.get(si).and_then(|s| s.get("joints")).and_then(Value::as_array) else { continue };
                if limit.is_none_or(|(n, _)| joints.len() < n) {
                    limit = Some((joints.len(), si));
                }
            }
            let Some((max_joints, skin)) = limit.filter(|(n, _)| *n >= 1) else { continue };
            let max_joint = (max_joints - 1) as f64;

            for (pi, prim) in prims.iter().enumerate() {
                let attrs = attrs_of(prim);
                let sets = Self::influence_sets(attrs);
                if sets == 0 {
                    continue;
                }
                let acc_of = |name: &str| -> Option<usize> {
                    attrs.iter().find(|(k, _)| k == name)?.1.as_uint().map(us)
                };
                // The primitive's vertex count: the first attribute with a valid accessor.
                let vertex_count = attrs
                    .iter()
                    .filter_map(|(_, v)| v.as_uint())
                    .find_map(|n| self.accessor(us(n)))
                    .map(|a| a.count);
                let mut joints = Vec::new();
                let mut weights = Vec::new();
                let mut ok = true;
                for s in 0..sets {
                    let ja = acc_of(&format!("JOINTS_{s}")).and_then(|i| self.accessor(i).map(|a| (i, a)));
                    let wa = acc_of(&format!("WEIGHTS_{s}")).and_then(|i| self.accessor(i).map(|a| (i, a)));
                    let (Some((ji, ja)), Some((wi, wa))) = (ja, wa) else {
                        ok = false;
                        break;
                    };
                    let usable = |a: &Accessor| (a.buffer_view.is_some() || a.sparse) && Some(a.count) == vertex_count;
                    if !usable(&ja) || !usable(&wa) {
                        ok = false;
                        break;
                    }
                    let (Some(j), Some(w)) = (self.components(ji, &ja), self.components(wi, &wa)) else {
                        ok = false;
                        break;
                    };
                    // Khronos's getElementsNormalized: integers are multiplied by 1 / (2^bits - 1).
                    let scale = match wa.ct {
                        UNSIGNED_BYTE => Some(1.0 / 255.0),
                        UNSIGNED_SHORT => Some(1.0 / 65535.0),
                        BYTE => Some(1.0 / 127.0),
                        SHORT => Some(1.0 / 32767.0),
                        UNSIGNED_INT => Some(1.0 / 4294967295.0),
                        _ => None,
                    };
                    let signed = matches!(wa.ct, BYTE | SHORT);
                    let w = match scale {
                        Some(s) => w.into_iter().map(|x| if signed { (x * s).max(-1.0) } else { x * s }).collect(),
                        None => w,
                    };
                    joints.push(j);
                    weights.push(w);
                }
                if !ok {
                    continue;
                }
                let ap = format!("/meshes/{m}/primitives/{pi}/attributes");
                self.check_influences(&ap, &joints, &weights, max_joint, skin);
            }
        }
    }

    fn check_influences(&mut self, ap: &str, joints: &[Vec<f64>], weights: &[Vec<f64>], max_joint: f64, skin: usize) {
        let mut seen: Vec<f64> = Vec::with_capacity(16);
        let (mut sum, mut threshold) = (0.0f64, 0.0f64);
        let mut k = 0usize;
        'outer: loop {
            for s in 0..joints.len() {
                let Some(&joint) = joints[s].get(k) else { break 'outer };
                if joint > max_joint {
                    self.sink.lazy(crate::report::Severity::Error, "ACCESSOR_JOINTS_INDEX_OOB", || (format!("{ap}/JOINTS_{s}"), format!("Joints accessor element at index {k} (component index {}) has value {joint} that is greater than the maximum joint index ({max_joint}) set by skin {skin}.", k % 4)));
                    continue;
                }
                let Some(&weight) = weights[s].get(k) else { break 'outer };
                if weight != 0.0 {
                    let unique = !seen.contains(&joint);
                    if unique {
                        seen.push(joint);
                    } else {
                        self.sink.lazy(crate::report::Severity::Error, "ACCESSOR_JOINTS_INDEX_DUPLICATE", || (format!("{ap}/JOINTS_{s}"), format!("Joints accessor element at index {k} (component index {}) has value {joint} that is already in use for the vertex.", k % 4)));
                    }
                    if weight < 0.0 {
                        self.sink.lazy(crate::report::Severity::Error, "ACCESSOR_WEIGHTS_NEGATIVE", || (format!("{ap}/WEIGHTS_{s}"), format!("Weights accessor element at index {k} (component index {}) has negative value {}.", k % 4, dart(weight))));
                    } else if unique {
                        sum = (sum + weight) as f32 as f64; // Khronos keeps the sum at float32 precision
                        threshold += 2e-7;
                    }
                } else if joint != 0.0 {
                    self.sink.lazy(crate::report::Severity::Warning, "ACCESSOR_JOINTS_USED_ZERO_WEIGHT", || (format!("{ap}/JOINTS_{s}"), format!("Joints accessor element at index {k} (component index {}) is used with zero weight but has non-zero value ({joint}).", k % 4)));
                }
            }
            if k % 4 == 3 {
                if (sum - 1.0).abs() > threshold {
                    for s in 0..joints.len() {
                        self.sink.lazy(crate::report::Severity::Error, "ACCESSOR_WEIGHTS_NON_NORMALIZED", || (format!("{ap}/WEIGHTS_{s}"), format!("Weights accessor elements (at indices {}..{k}) have non-normalized sum: {}.", k - 3, dart(sum))));
                    }
                }
                seen.clear();
                sum = 0.0;
                threshold = 0.0;
            }
            k += 1;
        }
    }
}
