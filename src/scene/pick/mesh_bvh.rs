//! Bounding-volume hierarchy over a large mesh's triangles, for ray picking
//! (click and hover) without testing every triangle.
//!
//! Small meshes keep the plain scan: a hierarchy only pays off past
//! [`MIN_TRIANGLES`]. Built lazily on the first pick of a mesh and kept in a
//! small per-thread cache keyed by the mesh's buffers (address, length and a
//! sample of their contents), so a rebuilt or edited mesh — new buffers —
//! simply builds a new one; the old entry ages out.
//!
//! The answer is exactly the plain scan's: node boxes are padded outwards,
//! a node is skipped only when its box starts beyond the best hit found, and
//! leaves run the same ray–triangle test, so the nearest hit is the same.

use crate::scene::model::mesh_model::MeshModel;
use std::cell::RefCell;
use std::sync::Arc;

/// Meshes with fewer triangles are scanned directly.
pub(crate) const MIN_TRIANGLES: usize = 4096;
const LEAF: usize = 8;
const CACHE: usize = 32;

#[derive(Debug)]
struct Node {
    aabb: [f64; 6],
    /// Leaf: `count > 0`, triangles `order[first..first + count]`.
    /// Inner: `count == 0`, children `first` and `first + 1`.
    first: u32,
    count: u32,
}

#[derive(Debug)]
pub(crate) struct MeshBvh {
    nodes: Vec<Node>,
    /// Triangle numbers (index of the triplet in `indices`), leaf order.
    order: Vec<u32>,
}

type Key = (usize, usize, usize, usize, u64);

thread_local! {
    static BVHS: RefCell<Vec<(Key, Arc<MeshBvh>)>> = const { RefCell::new(Vec::new()) };
}

fn key(mesh: &MeshModel) -> Key {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let n = mesh.indices.len();
    for k in [0, n / 4, n / 2, 3 * n / 4, n.saturating_sub(1)] {
        if let Some(&i) = mesh.indices.get(k) {
            i.hash(&mut h);
            if let Some(v) = mesh.verts.get(i as usize) {
                v.map(f32::to_bits).hash(&mut h);
            }
        }
    }
    mesh.verts_low.len().hash(&mut h);
    (mesh.verts.as_ptr() as usize, mesh.verts.len(), mesh.indices.as_ptr() as usize, n, h.finish())
}

/// The hierarchy of `mesh`, from the cache or built now; `None` for a small
/// mesh.
pub(crate) fn for_mesh(mesh: &MeshModel, vert: impl Fn(usize) -> glam::DVec3) -> Option<Arc<MeshBvh>> {
    if mesh.indices.len() / 3 < MIN_TRIANGLES {
        return None;
    }
    let k = key(mesh);
    if let Some(found) = BVHS.with(|c| c.borrow().iter().find(|(kk, _)| *kk == k).map(|(_, b)| b.clone())) {
        return Some(found);
    }
    let bvh = Arc::new(MeshBvh::build(&mesh.indices, vert));
    BVHS.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= CACHE {
            c.remove(0);
        }
        c.push((k, bvh.clone()));
    });
    Some(bvh)
}

fn grow(b: &mut [f64; 6], p: glam::DVec3) {
    for a in 0..3 {
        b[a] = b[a].min(p[a]);
        b[a + 3] = b[a + 3].max(p[a]);
    }
}

const EMPTY: [f64; 6] = [f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];

impl MeshBvh {
    fn build(indices: &[u32], vert: impl Fn(usize) -> glam::DVec3) -> MeshBvh {
        let n = indices.len() / 3;
        let mut boxes = Vec::with_capacity(n);
        let mut centres = Vec::with_capacity(n);
        for t in 0..n {
            let mut b = EMPTY;
            for k in 0..3 {
                grow(&mut b, vert(indices[3 * t + k] as usize));
            }
            centres.push([(b[0] + b[3]) / 2.0, (b[1] + b[4]) / 2.0, (b[2] + b[5]) / 2.0]);
            boxes.push(b);
        }
        let mut order: Vec<u32> = (0..n as u32).collect();
        let mut nodes = vec![Node { aabb: EMPTY, first: 0, count: 0 }];
        // (node, start, end) still to split.
        let mut stack = vec![(0usize, 0usize, n)];
        while let Some((node, start, end)) = stack.pop() {
            let mut b = EMPTY;
            let mut c = EMPTY;
            for &t in &order[start..end] {
                let tb = boxes[t as usize];
                for a in 0..3 {
                    b[a] = b[a].min(tb[a]);
                    b[a + 3] = b[a + 3].max(tb[a + 3]);
                }
                grow(&mut c, glam::DVec3::from_array(centres[t as usize]));
            }
            // Pad outwards (relative to the magnitude, for UTM coordinates):
            // only ever adds candidates.
            for a in 0..3 {
                let pad = 1e-9 * (b[a].abs().max(b[a + 3].abs()) + (b[a + 3] - b[a])) + 1e-9;
                b[a] -= pad;
                b[a + 3] += pad;
            }
            nodes[node].aabb = b;
            let axis = (0..3).max_by(|&x, &y| (c[x + 3] - c[x]).total_cmp(&(c[y + 3] - c[y]))).unwrap_or(0);
            if end - start <= LEAF || c[axis + 3] - c[axis] <= 0.0 {
                nodes[node].first = start as u32;
                nodes[node].count = (end - start) as u32;
                continue;
            }
            let mid = start + (end - start) / 2;
            order[start..end].select_nth_unstable_by(mid - start, |&p, &q| {
                centres[p as usize][axis].total_cmp(&centres[q as usize][axis])
            });
            let left = nodes.len();
            nodes.push(Node { aabb: EMPTY, first: 0, count: 0 });
            nodes.push(Node { aabb: EMPTY, first: 0, count: 0 });
            nodes[node].first = left as u32;
            stack.push((left, start, mid));
            stack.push((left + 1, mid, end));
        }
        MeshBvh { nodes, order }
    }

    /// The nearest `hit(triangle)` along the ray among triangles whose
    /// boxes the ray meets: same result as testing every triangle.
    pub(crate) fn nearest(
        &self,
        ray_box: impl Fn([f64; 6]) -> Option<f64>,
        mut hit: impl FnMut(usize) -> Option<f64>,
    ) -> Option<f64> {
        let mut best: Option<f64> = None;
        let mut stack = vec![0usize];
        while let Some(i) = stack.pop() {
            let node = &self.nodes[i];
            let Some(near) = ray_box(node.aabb) else { continue };
            if best.is_some_and(|b| near > b) {
                continue;
            }
            if node.count > 0 {
                for &t in &self.order[node.first as usize..(node.first + node.count) as usize] {
                    if let Some(d) = hit(t as usize) {
                        if best.is_none_or(|b| d < b) {
                            best = Some(d);
                        }
                    }
                }
            } else {
                stack.push(node.first as usize);
                stack.push(node.first as usize + 1);
            }
        }
        best
    }

    #[cfg(test)]
    pub(crate) fn node_count(&self) -> usize {
        self.nodes.len()
    }
}
