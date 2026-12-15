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
        let s = us(nd.get("skin")?.as_uint()?);
        self.is_object(Skins, s as u64).then_some(s)
    }

    /// Ancestors of `n` including itself, nearest first; stops at a loop.
    fn chain(&self, n: usize) -> Vec<usize> {
        let mut out = vec![n];
        let mut seen = std::collections::HashSet::from([n]);
        let mut cur = n;
        while let Some(p) = self.parents.get(cur).copied().flatten() {
            if !seen.insert(p) {
                break;
            }
            out.push(p);
            cur = p;
        }
        out
    }

    /// The root node that is an ancestor (or self) of every joint of the skin, if there is
    /// one: all joints must sit in the same tree, and none may hang off a node loop. This is
    /// what Khronos's set of common ancestors comes down to once only a parentless node is
    /// wanted, and it costs one lookup per joint instead of one walk to the root.
    fn common_top(&self, skin: usize) -> Option<usize> {
        let mut joints = self
            .root
            .get("skins")
            .and_then(Value::as_array)
            .and_then(|s| s.get(skin))
            .and_then(|s| s.get("joints"))
            .and_then(Value::as_array)
            .unwrap_or(&[])
            .iter()
            .filter_map(Value::as_uint)
            .map(us)
            .filter(|&n| n < self.len[Nodes as usize]);
        let first = joints.next()?;
        let top = self.node_roots[first];
        (!self.node_cyclic[first] && joints.all(|j| !self.node_cyclic[j] && self.node_roots[j] == top)).then_some(top)
    }

    /// For every node: true if a node above it (not itself) has a transform. Trees are done
    /// in one pass from the roots down; a node whose parents run into a loop is walked on its
    /// own, as before (such a file is already an error).
    fn transformed_above(&self, nodes: &[Value]) -> Vec<bool> {
        let n = self.len[Nodes as usize];
        let mut out = vec![false; n];
        let mut stack: Vec<usize> = (0..n).filter(|&i| self.parents[i].is_none()).collect();
        while let Some(x) = stack.pop() {
            let below = out[x] || has_transform(&nodes[x]);
            for &c in &self.parent_kids[x] {
                out[c] = below;
                stack.push(c);
            }
        }
        for i in (0..n).filter(|&i| self.node_cyclic[i]) {
            out[i] = self.chain(i).iter().skip(1).any(|&a| has_transform(&nodes[a]));
        }
        out
    }

    /// For every node: the scenes it is part of (ascending), walking each scene's roots and
    /// their children. One marker array serves all scenes.
    fn node_scenes(&self) -> Vec<Vec<usize>> {
        let n = self.len[Nodes as usize];
        let mut out = vec![Vec::new(); n];
        let mut seen_in = vec![usize::MAX; n];
        for (si, sc, _) in items(self.root, Scenes) {
            let mut stack: Vec<usize> = sc
                .get("nodes")
                .and_then(Value::as_array)
                .unwrap_or(&[])
                .iter()
                .filter_map(|r| r.as_uint().map(us).filter(|&r| r < n))
                .collect();
            while let Some(x) = stack.pop() {
                if std::mem::replace(&mut seen_in[x], si) == si {
                    continue;
                }
                out[x].push(si);
                stack.extend(self.children.get(x).into_iter().flatten().copied());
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
        let above = self.transformed_above(nodes);
        // Many nodes can share one skin: work out each skin's top joint root once.
        let mut tops: Vec<Option<Option<usize>>> = vec![None; self.len[Skins as usize]];
        // `a` and `b` are ascending: is every element of `a` in `b`?
        let subset = |a: &[usize], b: &[usize]| {
            let mut b = b.iter();
            a.iter().all(|x| b.any(|y| y == x))
        };
        for (i, nd) in nodes.iter().enumerate() {
            let Some(skin) = self.node_skin(i) else { continue };
            let p = format!("/nodes/{i}");
            if has_transform(nd) {
                self.sink.warn("NODE_SKINNED_MESH_LOCAL_TRANSFORMS", p.clone(), "Local transforms will not affect a skinned mesh.");
            }
            if self.parents.get(i).copied().flatten().is_some() {
                if above[i] {
                    self.sink.warn("NODE_SKINNED_MESH_PARENT_TRANSFORMS", p.clone(), "Node with a skinned mesh has parent nodes with transforms. Parent transforms will not affect a skinned mesh.");
                }
                self.sink.info("NODE_SKINNED_MESH_NON_ROOT", p.clone(), "Node with a skinned mesh is not root. Parent transforms will not affect a skinned mesh.");
            }
            let top = match tops[skin] {
                Some(t) => t,
                None => {
                    let t = self.common_top(skin);
                    tops[skin] = Some(t);
                    t
                }
            };
            if let Some(t) = top
                && !subset(&scenes[i], &scenes[t])
            {
                self.sink.error("NODE_SKIN_NO_SCENE", p, "A node with a skinned mesh is used in a scene that does not contain joint nodes.");
            }
        }
    }
}
