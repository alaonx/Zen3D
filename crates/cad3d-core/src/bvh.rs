use glam::{Mat4, Vec3};

use crate::scene::{Aabb, EdgeKind, SceneDocument};

/// 3D 射线
#[derive(Debug, Clone, Copy)]
pub struct Ray {
    pub origin: Vec3,
    pub dir: Vec3,
}

impl Ray {
    pub fn new(origin: Vec3, dir: Vec3) -> Self {
        Self {
            origin,
            dir: dir.normalize_or_zero(),
        }
    }

    pub fn at(&self, t: f32) -> Vec3 {
        self.origin + self.dir * t
    }
}

/// 3D 捕捉类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapKind {
    SurfacePoint,
    Vertex,
    EdgeMidpoint,
    CircleCenter,
}

impl SnapKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::SurfacePoint => "表面点",
            Self::Vertex => "顶点",
            Self::EdgeMidpoint => "边中点",
            Self::CircleCenter => "圆心",
        }
    }
}

/// 射线拾取命中结果
#[derive(Debug, Clone)]
pub struct PickHit {
    pub node_id: usize,
    pub part_index: usize,
    pub face_index: Option<usize>,
    pub triangle_index: u32,
    pub distance: f32,
    pub world_point: Vec3,
    pub world_normal: Vec3,
    /// 若触发了顶点/中点/圆心智能捕捉，记录捕捉点与类型
    pub snapped_point: Vec3,
    pub snap_kind: SnapKind,
    /// 若靠近某条特征边，记录边索引
    pub edge_index: Option<usize>,
}

/// 单零件轻量 BVH 节点
#[derive(Debug, Clone)]
struct BvhNode {
    bounds: Aabb,
    left: u32,
    right: u32,
    tri_start: u32,
    tri_count: u32,
}

/// 单零件三角形 BVH 加速结构（局部空间，零开销支持变换与爆炸偏移！）
#[derive(Debug, Clone)]
pub struct PartBvh {
    nodes: Vec<BvhNode>,
    tri_order: Vec<u32>,
}

impl PartBvh {
    pub fn build(positions: &[[f32; 3]], indices: &[u32]) -> Self {
        let tri_count = indices.len() / 3;
        if tri_count == 0 {
            return Self {
                nodes: Vec::new(),
                tri_order: Vec::new(),
            };
        }
        let mut tri_order: Vec<u32> = (0..tri_count as u32).collect();
        let mut centroids: Vec<Vec3> = Vec::with_capacity(tri_count);
        let mut tri_aabbs: Vec<Aabb> = Vec::with_capacity(tri_count);

        for t in 0..tri_count {
            let p0 = positions[indices[t * 3] as usize];
            let p1 = positions[indices[t * 3 + 1] as usize];
            let p2 = positions[indices[t * 3 + 2] as usize];
            let mut b = Aabb::empty();
            b.include_point(p0);
            b.include_point(p1);
            b.include_point(p2);
            tri_aabbs.push(b);
            centroids.push(Vec3::new(
                (p0[0] + p1[0] + p2[0]) / 3.0,
                (p0[1] + p1[1] + p2[1]) / 3.0,
                (p0[2] + p1[2] + p2[2]) / 3.0,
            ));
        }

        let mut nodes = Vec::with_capacity(tri_count / 2 + 16);
        build_recursive(
            &mut nodes,
            &mut tri_order,
            &tri_aabbs,
            &centroids,
            0,
            tri_count,
            0,
        );
        Self { nodes, tri_order }
    }

    /// 局部空间射线相交，返回 (t, triangle_index, local_normal)
    pub fn intersect_local(
        &self,
        ray: Ray,
        positions: &[[f32; 3]],
        indices: &[u32],
        max_t: f32,
    ) -> Option<(f32, u32, Vec3)> {
        if self.nodes.is_empty() {
            return None;
        }
        let inv_dir = Vec3::new(
            if ray.dir.x.abs() > 1e-12 { 1.0 / ray.dir.x } else { f32::INFINITY },
            if ray.dir.y.abs() > 1e-12 { 1.0 / ray.dir.y } else { f32::INFINITY },
            if ray.dir.z.abs() > 1e-12 { 1.0 / ray.dir.z } else { f32::INFINITY },
        );

        let mut best_t = max_t;
        let mut best_hit: Option<(u32, Vec3)> = None;
        let mut stack = [0u32; 64];
        let mut sp = 0usize;
        stack[sp] = 0;
        sp += 1;

        while sp > 0 {
            sp -= 1;
            let nidx = stack[sp] as usize;
            let node = &self.nodes[nidx];
            if !ray_aabb_hit(ray.origin, inv_dir, &node.bounds, best_t) {
                continue;
            }
            if node.tri_count > 0 {
                let start = node.tri_start as usize;
                let end = start + node.tri_count as usize;
                for &t in &self.tri_order[start..end] {
                    let ti = t as usize * 3;
                    let v0 = Vec3::from_array(positions[indices[ti] as usize]);
                    let v1 = Vec3::from_array(positions[indices[ti + 1] as usize]);
                    let v2 = Vec3::from_array(positions[indices[ti + 2] as usize]);
                    if let Some((hit_t, n)) = moller_trumbore(ray, v0, v1, v2) {
                        if hit_t > 1e-5 && hit_t < best_t {
                            best_t = hit_t;
                            best_hit = Some((t, n));
                        }
                    }
                }
            } else if sp + 2 <= stack.len() {
                stack[sp] = node.left;
                sp += 1;
                stack[sp] = node.right;
                sp += 1;
            }
        }

        best_hit.map(|(tri, n)| (best_t, tri, n))
    }

    /// 局部空间点到网格表面的精确最近距离平方（带 AABB 下界优先剪枝，供 3D Diff 高速比对）
    pub fn closest_distance_sq_local(
        &self,
        pt: Vec3,
        positions: &[[f32; 3]],
        indices: &[u32],
        max_dist_sq: f32,
    ) -> f32 {
        if self.nodes.is_empty() {
            return max_dist_sq;
        }
        let mut best_sq = max_dist_sq;
        let mut stack = [(0u32, 0.0f32); 64];
        let mut sp = 0usize;
        let root_d = point_aabb_dist_sq(pt, &self.nodes[0].bounds);
        if root_d >= best_sq {
            return best_sq;
        }
        stack[sp] = (0, root_d);
        sp += 1;

        while sp > 0 {
            sp -= 1;
            let (nidx, lb) = stack[sp];
            if lb >= best_sq {
                continue;
            }
            let node = &self.nodes[nidx as usize];
            if node.tri_count > 0 {
                let start = node.tri_start as usize;
                let end = start + node.tri_count as usize;
                for &t in &self.tri_order[start..end] {
                    let ti = t as usize * 3;
                    let a = Vec3::from_array(positions[indices[ti] as usize]);
                    let b = Vec3::from_array(positions[indices[ti + 1] as usize]);
                    let c = Vec3::from_array(positions[indices[ti + 2] as usize]);
                    let d2 = point_triangle_dist_sq(pt, a, b, c);
                    if d2 < best_sq {
                        best_sq = d2;
                    }
                }
            } else if sp + 2 <= stack.len() {
                let dl = point_aabb_dist_sq(pt, &self.nodes[node.left as usize].bounds);
                let dr = point_aabb_dist_sq(pt, &self.nodes[node.right as usize].bounds);
                // 距离更近的子节点后入栈先弹出，最大化剪枝效率
                if dl < dr {
                    if dr < best_sq {
                        stack[sp] = (node.right, dr);
                        sp += 1;
                    }
                    if dl < best_sq {
                        stack[sp] = (node.left, dl);
                        sp += 1;
                    }
                } else {
                    if dl < best_sq {
                        stack[sp] = (node.left, dl);
                        sp += 1;
                    }
                    if dr < best_sq {
                        stack[sp] = (node.right, dr);
                        sp += 1;
                    }
                }
            }
        }
        best_sq
    }
}

fn point_aabb_dist_sq(p: Vec3, aabb: &Aabb) -> f32 {
    let dx = (aabb.min[0] - p.x).max(0.0).max(p.x - aabb.max[0]);
    let dy = (aabb.min[1] - p.y).max(0.0).max(p.y - aabb.max[1]);
    let dz = (aabb.min[2] - p.z).max(0.0).max(p.z - aabb.max[2]);
    dx * dx + dy * dy + dz * dz
}

/// Real-Time Collision Detection (Christer Ericson) 精确点到三角形最近距离平方
fn point_triangle_dist_sq(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> f32 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return (p - a).length_squared();
    }
    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return (p - b).length_squared();
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return (p - (a + ab * v)).length_squared();
    }
    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return (p - c).length_squared();
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return (p - (a + ac * w)).length_squared();
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return (p - (b + (c - b) * w)).length_squared();
    }
    let denom = 1.0 / (va + vb + vc).max(1e-12);
    let v = vb * denom;
    let w = vc * denom;
    let closest = a + ab * v + ac * w;
    (p - closest).length_squared()
}

fn build_recursive(
    nodes: &mut Vec<BvhNode>,
    tri_order: &mut [u32],
    tri_aabbs: &[Aabb],
    centroids: &[Vec3],
    start: usize,
    end: usize,
    depth: usize,
) -> u32 {
    let mut bounds = Aabb::empty();
    let mut c_bounds = Aabb::empty();
    for &t in &tri_order[start..end] {
        bounds = bounds.union(&tri_aabbs[t as usize]);
        c_bounds.include_point(centroids[t as usize].to_array());
    }

    let count = end - start;
    let node_idx = nodes.len() as u32;
    nodes.push(BvhNode {
        bounds,
        left: 0,
        right: 0,
        tri_start: start as u32,
        tri_count: count as u32,
    });

    if count <= 8 || depth >= 28 {
        return node_idx;
    }

    let extent = c_bounds.size();
    let axis = if extent.x >= extent.y && extent.x >= extent.z {
        0
    } else if extent.y >= extent.z {
        1
    } else {
        2
    };
    let split_pos = c_bounds.center()[axis];

    let mut mid = start;
    for i in start..end {
        let t = tri_order[i] as usize;
        if centroids[t][axis] < split_pos {
            tri_order.swap(i, mid);
            mid += 1;
        }
    }
    if mid == start || mid == end {
        mid = start + count / 2;
    }

    let left = build_recursive(nodes, tri_order, tri_aabbs, centroids, start, mid, depth + 1);
    let right = build_recursive(nodes, tri_order, tri_aabbs, centroids, mid, end, depth + 1);
    nodes[node_idx as usize].left = left;
    nodes[node_idx as usize].right = right;
    nodes[node_idx as usize].tri_count = 0;
    node_idx
}

fn ray_aabb_hit(origin: Vec3, inv_dir: Vec3, aabb: &Aabb, max_t: f32) -> bool {
    let t1 = (aabb.min[0] - origin.x) * inv_dir.x;
    let t2 = (aabb.max[0] - origin.x) * inv_dir.x;
    let mut tmin = t1.min(t2);
    let mut tmax = t1.max(t2);

    let t3 = (aabb.min[1] - origin.y) * inv_dir.y;
    let t4 = (aabb.max[1] - origin.y) * inv_dir.y;
    tmin = tmin.max(t3.min(t4));
    tmax = tmax.min(t3.max(t4));

    let t5 = (aabb.min[2] - origin.z) * inv_dir.z;
    let t6 = (aabb.max[2] - origin.z) * inv_dir.z;
    tmin = tmin.max(t5.min(t6));
    tmax = tmax.min(t5.max(t6));

    tmax >= tmin.max(0.0) && tmin <= max_t
}

fn moller_trumbore(ray: Ray, v0: Vec3, v1: Vec3, v2: Vec3) -> Option<(f32, Vec3)> {
    let e1 = v1 - v0;
    let e2 = v2 - v0;
    let h = ray.dir.cross(e2);
    let a = e1.dot(h);
    if a.abs() < 1e-10 {
        return None;
    }
    let f = 1.0 / a;
    let s = ray.origin - v0;
    let u = f * s.dot(h);
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = f * ray.dir.dot(q);
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = f * e2.dot(q);
    if t > 1e-5 {
        let mut n = e1.cross(e2).normalize_or_zero();
        if n.dot(ray.dir) > 0.0 {
            n = -n;
        }
        Some((t, n))
    } else {
        None
    }
}

/// 场景级 BVH 缓存（按需构建，零重复开销）
#[derive(Debug, Default)]
pub struct ScenePicker {
    part_bvhs: Vec<PartBvh>,
}

impl ScenePicker {
    pub fn build(doc: &SceneDocument) -> Self {
        use rayon::prelude::*;
        let part_bvhs = doc
            .parts
            .par_iter()
            .map(|p| PartBvh::build(&p.positions, &p.indices))
            .collect();
        Self { part_bvhs }
    }

    /// 射线拾取整个场景（自动支持可见性过滤、爆炸偏移、剖切面裁剪与智能捕捉）
    pub fn pick(
        &self,
        doc: &SceneDocument,
        ray: Ray,
        explode_factor: f32,
        clip_plane: Option<[f32; 4]>,
        enable_snap: bool,
    ) -> Option<PickHit> {
        let mut best_dist = f32::INFINITY;
        let mut best: Option<PickHit> = None;
        let snap_radius = (doc.bounds.diagonal() * 0.018).clamp(0.5, 15.0);

        for node in &doc.nodes {
            let Some(pidx) = node.part_index else {
                continue;
            };
            if !doc.is_node_effectively_visible(node.id) {
                continue;
            }
            let Some(part) = doc.parts.get(pidx) else {
                continue;
            };
            let Some(bvh) = self.part_bvhs.get(pidx) else {
                continue;
            };

            let world_m = doc.effective_node_transform(node.id, explode_factor);
            let inv_m = world_m.inverse();
            let local_origin = inv_m.transform_point3(ray.origin);
            let local_dir = inv_m.transform_vector3(ray.dir);
            let dir_scale = local_dir.length();
            if dir_scale < 1e-12 {
                continue;
            }
            let local_ray = Ray::new(local_origin, local_dir / dir_scale);

            if let Some((local_t, tri_idx, local_n)) =
                bvh.intersect_local(local_ray, &part.positions, &part.indices, f32::INFINITY)
            {
                let local_pt = local_ray.at(local_t);
                let world_pt = world_m.transform_point3(local_pt);

                // 如果启用了剖切平面，丢弃被切掉一侧的命中点
                if let Some(cp) = clip_plane {
                    let signed = cp[0] * world_pt.x + cp[1] * world_pt.y + cp[2] * world_pt.z + cp[3];
                    if signed > 1e-4 {
                        continue;
                    }
                }

                let world_dist = (world_pt - ray.origin).length();
                if world_dist < best_dist {
                    best_dist = world_dist;
                    let world_n = world_m.transform_vector3(local_n).normalize_or_zero();
                    let face_index = part.face_index_for_triangle(tri_idx);
                    let (snapped_point, snap_kind, edge_index) = if enable_snap {
                        compute_smart_snap(part, world_m, world_pt, snap_radius)
                    } else {
                        (world_pt, SnapKind::SurfacePoint, None)
                    };

                    best = Some(PickHit {
                        node_id: node.id,
                        part_index: pidx,
                        face_index,
                        triangle_index: tri_idx,
                        distance: world_dist,
                        world_point: world_pt,
                        world_normal: world_n,
                        snapped_point,
                        snap_kind,
                        edge_index,
                    });
                }
            }
        }
        best
    }

    /// 计算世界空间任意点到场景所有可见网格表面的最短欧氏距离（mm）
    pub fn closest_distance_to_world_point(
        &self,
        doc: &SceneDocument,
        world_pt: Vec3,
        max_dist: f32,
    ) -> f32 {
        let mut best_dist = max_dist;
        for node in &doc.nodes {
            let Some(pidx) = node.part_index else {
                continue;
            };
            if !doc.is_node_effectively_visible(node.id) {
                continue;
            }
            let Some(part) = doc.parts.get(pidx) else {
                continue;
            };
            let Some(bvh) = self.part_bvhs.get(pidx) else {
                continue;
            };
            let wm = node.world_transform;
            let scale = wm.col(0).truncate().length().max(1e-6);
            // 先按世界包围盒快速剪枝
            let wb = part.mass.bounds.transform(wm);
            if point_aabb_dist_sq(world_pt, &wb) >= best_dist * best_dist {
                continue;
            }
            let local_pt = wm.inverse().transform_point3(world_pt);
            let local_max = best_dist / scale;
            let d2_local = bvh.closest_distance_sq_local(
                local_pt,
                &part.positions,
                &part.indices,
                local_max * local_max,
            );
            let d_world = d2_local.sqrt() * scale;
            if d_world < best_dist {
                best_dist = d_world;
            }
        }
        best_dist
    }
}

/// 智能捕捉：在命中的零件特征边中，优先捕捉圆心 > 边端点(顶点) > 边中点
fn compute_smart_snap(
    part: &crate::scene::PartMesh,
    world_m: Mat4,
    world_pt: Vec3,
    snap_radius: f32,
) -> (Vec3, SnapKind, Option<usize>) {
    let mut best_pt = world_pt;
    let mut best_kind = SnapKind::SurfacePoint;
    let mut best_score = snap_radius;
    let mut best_edge = None;

    for (eidx, edge) in part.edges.iter().enumerate() {
        if edge.points.is_empty() {
            continue;
        }
        // 1. 圆边优先检测：若点击靠近圆周，可自动捕捉圆心！
        if let EdgeKind::Circle { center, .. } = edge.kind {
            let wc = world_m.transform_point3(Vec3::new(
                center[0] as f32,
                center[1] as f32,
                center[2] as f32,
            ));
            let near_rim = edge.points.iter().any(|p| {
                let wp = world_m.transform_point3(Vec3::from_array(*p));
                (wp - world_pt).length() < snap_radius * 0.85
            });
            if near_rim {
                return (wc, SnapKind::CircleCenter, Some(eidx));
            }
        }

        // 2. 端点（顶点）捕捉
        let first = world_m.transform_point3(Vec3::from_array(edge.points[0]));
        let last = world_m.transform_point3(Vec3::from_array(*edge.points.last().unwrap()));
        for ep in [first, last] {
            let d = (ep - world_pt).length();
            if d < best_score {
                best_score = d;
                best_pt = ep;
                best_kind = SnapKind::Vertex;
                best_edge = Some(eidx);
            }
        }

        // 3. 直线段中点捕捉
        if matches!(edge.kind, EdgeKind::Line) {
            let mid = (first + last) * 0.5;
            let d = (mid - world_pt).length();
            if d < best_score * 0.9 {
                best_score = d;
                best_pt = mid;
                best_kind = SnapKind::EdgeMidpoint;
                best_edge = Some(eidx);
            }
        }
    }

    (best_pt, best_kind, best_edge)
}
