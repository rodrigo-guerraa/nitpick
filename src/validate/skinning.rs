//! Rules for nodes that carry a skinned mesh, after the node tree and scenes are known
//! (Khronos `gltf.dart`, the "Node has a skinned mesh" block).

use super::*;

/// True if the node's TRS or matrix is anything but the identity.
fn has_transform(nd: &Value) -> bool {
    let nums = |k: &str| -> Option<Vec<f64>> {
        nd.get(k)?.as_array()?.iter().map(Value::as_f64).collect()
    };
    let is = |k: &str, want: &[f64]| nums(k).is_none_or(|v| v == want);
    let mut identity = [0.0; 16];
    for i in [0, 5, 10, 15] {
        identity[i] = 1.0;
    }
    !(is("matrix", &identity)
        && is("translation", &[0.0, 0.0, 0.0])
        && is("rotation", &[0.0, 0.0, 0.0, 1.0])
        && is("scale", &[1.0, 1.0, 1.0]))
}

impl Ctx<'_, '_> {
    /// The node's skin, if it names one that exists.
    pub(super) fn node_skin(&self, n: usize) -> Option<usize> {
        let nd = self.root.get("nodes")?.as_array()?.get(n)?;
        let s = nd.get("skin")?.as_uint()? as usize;
        (s < self.len[Skins as usize]).then_some(s)
    }

    /// Ancestors of `n` including itself, nearest first; stops at a loop.
    fn chain(&self, n: usize) -> Vec<usize> {
        let mut out = vec![n];
        let mut cur = n;
        while let Some(p) = self.parents.get(cur).copied().flatten() {
            if out.contains(&p) {
                break;
            }
            out.push(p);
            cur = p;
        }
        out
    }

    /// Nodes that are ancestors-or-self of every joint of the skin, in the order they appear
    /// in the first joint's chain (Khronos keeps them in a set built the same way).
    fn common_roots(&self, skin: usize) -> Vec<usize> {
        let joints: Vec<usize> = self
            .root
            .get("skins")
            .and_then(Value::as_array)
            .and_then(|s| s.get(skin))
            .and_then(|s| s.get("joints"))
            .and_then(Value::as_array)
            .unwrap_or(&[])
            .iter()
            .filter_map(Value::as_uint)
            .map(|n| n as usize)
            .filter(|&n| n < self.len[Nodes as usize])
            .collect();
        let mut common: Option<Vec<usize>> = None;
        for j in joints {
            let chain = self.chain(j);
            common = Some(match common {
                None => chain,
                Some(c) => c.into_iter().filter(|x| chain.contains(x)).collect(),
            });
        }
        common.unwrap_or_default()
    }

    /// For every node: the scenes it is part of, walking each scene's roots and their children.
    fn node_scenes(&self) -> Vec<Vec<usize>> {
        let n = self.len[Nodes as usize];
        let mut out = vec![Vec::new(); n];
        for (si, sc, _) in items(self.root, Scenes) {
            for r in sc.get("nodes").and_then(Value::as_array).unwrap_or(&[]) {
                let Some(r) = r.as_uint().map(|r| r as usize).filter(|&r| r < n) else { continue };
                let mut seen = vec![false; n];
                let mut stack = vec![r];
                while let Some(x) = stack.pop() {
                    if !out[x].contains(&si) {
                        out[x].push(si);
                    }
                    if std::mem::replace(&mut seen[x], true) {
                        continue;
                    }
                    stack.extend(self.children.get(x).into_iter().flatten().copied());
                }
            }
        }
        out
    }

    pub(super) fn skinned_nodes(&mut self) {
        let root = self.root;
        let nodes = root.get("nodes").and_then(Value::as_array).unwrap_or(&[]);
        if !nodes.iter().enumerate().any(|(i, _)| self.node_skin(i).is_some()) {
            return;
        }
        let scenes = self.node_scenes();
        for (i, nd) in nodes.iter().enumerate() {
            let Some(skin) = self.node_skin(i) else { continue };
            let p = format!("/nodes/{i}");
            if has_transform(nd) {
                self.sink.warn("NODE_SKINNED_MESH_LOCAL_TRANSFORMS", p.clone(), "Local transforms will not affect a skinned mesh.");
            }
            if self.parents.get(i).copied().flatten().is_some() {
                if self.chain(i).iter().skip(1).any(|&a| has_transform(&nodes[a])) {
                    self.sink.warn("NODE_SKINNED_MESH_PARENT_TRANSFORMS", p.clone(), "Node with a skinned mesh has parent nodes with transforms. Parent transforms will not affect a skinned mesh.");
                }
                self.sink.info("NODE_SKINNED_MESH_NON_ROOT", p.clone(), "Node with a skinned mesh is not root. Parent transforms will not affect a skinned mesh.");
            }
            let top = self
                .common_roots(skin)
                .into_iter()
                .find(|&r| self.parents.get(r).copied().flatten().is_none());
            if let Some(t) = top
                && !scenes[i].iter().all(|s| scenes[t].contains(s))
            {
                self.sink.error("NODE_SKIN_NO_SCENE", p, "A node with a skinned mesh is used in a scene that does not contain joint nodes.");
            }
        }
    }
}
