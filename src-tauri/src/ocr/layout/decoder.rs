use ort::session::SessionOutputs;
use std::collections::HashSet;
use std::path::Path;

use super::{LAYOUT_LABELS, LayoutBox, LayoutError, PageLayout, PageWarpParams};

const MIN_BOX_EDGE_PX: i32 = 6;
const NMS_IOU_SAME: f64 = 0.6;
const NMS_IOU_DIFF: f64 = 0.98;
pub(crate) const MERGE_LARGE_IOA: f64 = 0.9;

pub(crate) enum IntTensorView<'a> {
    I32(&'a [usize], &'a [i32]),
    I64(&'a [usize], &'a [i64]),
    InvalidType,
}

pub(crate) struct RawV4Outputs<'a> {
    pub boxes: Option<(&'a [usize], &'a [f32])>,
    pub bbox_num: Option<IntTensorView<'a>>,
    pub query_indices: Option<IntTensorView<'a>>,
    pub rel_logits: Option<(&'a [usize], &'a [f32])>,
    pub roor_logits: Option<(&'a [usize], &'a [f32])>,
    pub warp_params: Option<(&'a [usize], &'a [f32])>,
}

fn shape_to_usize(shape: &[i64]) -> Vec<usize> {
    shape.iter().map(|&d| d.max(0) as usize).collect()
}

pub(crate) fn decode_ort_outputs(
    outputs: &SessionOutputs<'_>,
    orig_w: u32,
    orig_h: u32,
    score_threshold: f32,
    model_path: &Path,
) -> Result<PageLayout, LayoutError> {
    let boxes_extracted = match outputs.get("fetch_name_0") {
        Some(v) => {
            let (s, d) = v.try_extract_tensor::<f32>().map_err(|e| {
                LayoutError::CorruptModel(
                    model_path.to_path_buf(),
                    format!("fetch_name_0 must be f32 tensor: {e}"),
                )
            })?;
            Some((shape_to_usize(s), d))
        }
        None => None,
    };

    let bbox_num_i32 = outputs
        .get("fetch_name_1")
        .and_then(|v| v.try_extract_tensor::<i32>().ok())
        .map(|(s, d)| (shape_to_usize(s), d));
    let bbox_num_i64 = if bbox_num_i32.is_none() {
        outputs
            .get("fetch_name_1")
            .and_then(|v| v.try_extract_tensor::<i64>().ok())
            .map(|(s, d)| (shape_to_usize(s), d))
    } else {
        None
    };
    let bbox_num_view = match outputs.get("fetch_name_1") {
        None => None,
        Some(_) => {
            if let Some((ref s, d)) = bbox_num_i32 {
                Some(IntTensorView::I32(s.as_slice(), d))
            } else if let Some((ref s, d)) = bbox_num_i64 {
                Some(IntTensorView::I64(s.as_slice(), d))
            } else {
                Some(IntTensorView::InvalidType)
            }
        }
    };

    let qi_i64 = outputs
        .get("fetch_name_2")
        .and_then(|v| v.try_extract_tensor::<i64>().ok())
        .map(|(s, d)| (shape_to_usize(s), d));
    let qi_i32 = if qi_i64.is_none() {
        outputs
            .get("fetch_name_2")
            .and_then(|v| v.try_extract_tensor::<i32>().ok())
            .map(|(s, d)| (shape_to_usize(s), d))
    } else {
        None
    };
    let qi_view = match outputs.get("fetch_name_2") {
        None => None,
        Some(_) => {
            if let Some((ref s, d)) = qi_i64 {
                Some(IntTensorView::I64(s.as_slice(), d))
            } else if let Some((ref s, d)) = qi_i32 {
                Some(IntTensorView::I32(s.as_slice(), d))
            } else {
                Some(IntTensorView::InvalidType)
            }
        }
    };

    let rel_extracted = match outputs.get("fetch_name_3") {
        Some(v) => {
            let (s, d) = v.try_extract_tensor::<f32>().map_err(|e| {
                LayoutError::CorruptModel(
                    model_path.to_path_buf(),
                    format!("fetch_name_3 must be f32 tensor: {e}"),
                )
            })?;
            Some((shape_to_usize(s), d))
        }
        None => None,
    };

    let roor_extracted = match outputs.get("fetch_name_4") {
        Some(v) => {
            let (s, d) = v.try_extract_tensor::<f32>().map_err(|e| {
                LayoutError::CorruptModel(
                    model_path.to_path_buf(),
                    format!("fetch_name_4 must be f32 tensor: {e}"),
                )
            })?;
            Some((shape_to_usize(s), d))
        }
        None => None,
    };

    let warp_extracted = match outputs.get("fetch_name_5") {
        Some(v) => {
            let (s, d) = v.try_extract_tensor::<f32>().map_err(|e| {
                LayoutError::CorruptModel(
                    model_path.to_path_buf(),
                    format!("fetch_name_5 must be f32 tensor: {e}"),
                )
            })?;
            Some((shape_to_usize(s), d))
        }
        None => None,
    };

    let raw = RawV4Outputs {
        boxes: boxes_extracted.as_ref().map(|(s, d)| (s.as_slice(), *d)),
        bbox_num: bbox_num_view,
        query_indices: qi_view,
        rel_logits: rel_extracted.as_ref().map(|(s, d)| (s.as_slice(), *d)),
        roor_logits: roor_extracted.as_ref().map(|(s, d)| (s.as_slice(), *d)),
        warp_params: warp_extracted.as_ref().map(|(s, d)| (s.as_slice(), *d)),
    };

    decode_v4_outputs(&raw, orig_w, orig_h, score_threshold, model_path)
}

fn corrupt(model_path: &Path, msg: impl Into<String>) -> LayoutError {
    LayoutError::CorruptModel(model_path.to_path_buf(), msg.into())
}

fn parse_bbox_num(
    view: Option<&IntTensorView<'_>>,
    max_rows: usize,
    model_path: &Path,
) -> Result<usize, LayoutError> {
    let view =
        view.ok_or_else(|| corrupt(model_path, "Missing output 'fetch_name_1' (bbox_num)"))?;
    let val: i64 = match view {
        IntTensorView::I32(shape, data) => {
            if shape.len() != 1 || shape[0] == 0 || data.is_empty() {
                return Err(corrupt(
                    model_path,
                    format!("Expected 1D non-empty bbox_num, got shape {shape:?}"),
                ));
            }
            i64::from(data[0])
        }
        IntTensorView::I64(shape, data) => {
            if shape.len() != 1 || shape[0] == 0 || data.is_empty() {
                return Err(corrupt(
                    model_path,
                    format!("Expected 1D non-empty bbox_num, got shape {shape:?}"),
                ));
            }
            data[0]
        }
        IntTensorView::InvalidType => {
            return Err(corrupt(
                model_path,
                "Output 'fetch_name_1' (bbox_num) must be i32 or i64",
            ));
        }
    };
    if val < 0 {
        return Err(corrupt(
            model_path,
            format!("Negative bbox_num in fetch_name_1: {val}"),
        ));
    }
    let count = usize::try_from(val)
        .map_err(|_| corrupt(model_path, format!("bbox_num overflow: {val}")))?;
    if count > max_rows {
        return Err(corrupt(
            model_path,
            format!("bbox_num ({count}) exceeds fetch_name_0 row count ({max_rows})"),
        ));
    }
    Ok(count)
}

fn parse_query_indices(
    view: Option<&IntTensorView<'_>>,
    bbox_num: usize,
    model_path: &Path,
) -> Result<(usize, Vec<usize>), LayoutError> {
    let view = view.ok_or_else(|| corrupt(model_path, "Missing output 'fetch_name_2' (qi)"))?;
    let (q, raw_vals): (usize, Vec<i64>) = match view {
        IntTensorView::I64(shape, data) => {
            if shape.len() != 2 || shape[0] == 0 || shape[1] == 0 || data.len() < shape[1] {
                return Err(corrupt(
                    model_path,
                    format!("Expected 2D non-empty qi [B, Q], got shape {shape:?}"),
                ));
            }
            (shape[1], data[..shape[1]].to_vec())
        }
        IntTensorView::I32(shape, data) => {
            if shape.len() != 2 || shape[0] == 0 || shape[1] == 0 || data.len() < shape[1] {
                return Err(corrupt(
                    model_path,
                    format!("Expected 2D non-empty qi [B, Q], got shape {shape:?}"),
                ));
            }
            (
                shape[1],
                data[..shape[1]].iter().map(|&v| i64::from(v)).collect(),
            )
        }
        IntTensorView::InvalidType => {
            return Err(corrupt(
                model_path,
                "Output 'fetch_name_2' (qi) must be i64 or i32",
            ));
        }
    };

    if bbox_num > q {
        return Err(corrupt(
            model_path,
            format!("bbox_num ({bbox_num}) exceeds query capacity Q ({q})"),
        ));
    }

    let mut parsed = Vec::with_capacity(bbox_num);
    for (idx, &v) in raw_vals.iter().take(bbox_num).enumerate() {
        if v < 0 || (v as usize) >= q {
            return Err(corrupt(
                model_path,
                format!("Query index qi[{idx}]={v} out of bounds for Q={q}"),
            ));
        }
        parsed.push(v as usize);
    }
    Ok((q, parsed))
}

fn validate_d2ro_matrix<'a>(
    tensor: Option<(&'a [usize], &'a [f32])>,
    name: &str,
    q: usize,
    model_path: &Path,
) -> Result<&'a [f32], LayoutError> {
    let (shape, data) =
        tensor.ok_or_else(|| corrupt(model_path, format!("Missing output '{name}'")))?;
    if shape.len() != 3 || shape[0] == 0 || shape[1] != q || shape[2] != q {
        return Err(corrupt(
            model_path,
            format!("Output '{name}' shape {shape:?} does not match [B>=1, {q}, {q}]"),
        ));
    }
    let expected_plane = q
        .checked_mul(q)
        .ok_or_else(|| corrupt(model_path, format!("Output '{name}' dimensions overflow")))?;
    if data.len() < expected_plane {
        return Err(corrupt(
            model_path,
            format!(
                "Output '{name}' buffer length {} smaller than Q*Q ({expected_plane})",
                data.len()
            ),
        ));
    }
    Ok(&data[..expected_plane])
}

fn parse_warp_params(
    tensor: Option<(&[usize], &[f32])>,
    model_path: &Path,
) -> Result<Option<PageWarpParams>, LayoutError> {
    let Some((shape, data)) = tensor else {
        return Ok(None);
    };
    if shape.len() != 2 || shape[0] == 0 || shape[1] != 5 || data.len() < 5 {
        return Err(corrupt(
            model_path,
            format!("Output 'fetch_name_5' (warp_params) shape {shape:?} does not match [B>=1, 5]"),
        ));
    }
    let w = &data[..5];
    if !w.iter().all(|v| v.is_finite()) {
        return Ok(None);
    }
    Ok(Some(PageWarpParams {
        roll_deg: w[0],
        quadrant_conf: w[1],
        shear_deg: w[2],
        kx: w[3],
        ky: w[4],
    }))
}

#[derive(Clone)]
struct Candidate {
    class_id: usize,
    label: &'static str,
    score: f32,
    bbox: [i32; 4],
    quad: [[f32; 2]; 4],
    query_idx: usize,
    orig_idx: usize,
}

fn signed_area(pts: &[[f64; 2]]) -> f64 {
    let n = pts.len();
    if n < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..n {
        let j = (i + 1) % n;
        sum += pts[i][0] * pts[j][1] - pts[j][0] * pts[i][1];
    }
    0.5 * sum
}

fn polygon_area(pts: &[[f64; 2]]) -> f64 {
    signed_area(pts).abs()
}

fn quad_to_f64(q: &[[f32; 2]; 4]) -> [[f64; 2]; 4] {
    [
        [f64::from(q[0][0]), f64::from(q[0][1])],
        [f64::from(q[1][0]), f64::from(q[1][1])],
        [f64::from(q[2][0]), f64::from(q[2][1])],
        [f64::from(q[3][0]), f64::from(q[3][1])],
    ]
}

fn aabb_polygon(bbox: [i32; 4]) -> Vec<[f64; 2]> {
    let x1 = f64::from(bbox[0]);
    let y1 = f64::from(bbox[1]);
    let x2 = f64::from(bbox[2]);
    let y2 = f64::from(bbox[3]);
    vec![[x1, y1], [x2, y1], [x2, y2], [x1, y2]]
}

fn cross(o: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

/// Returns a CCW convex polygon for `quad`, falling back to its AABB slab polygon when degenerate or non-convex.
fn convex_ccw_or_slab(quad: &[[f32; 2]; 4], bbox: [i32; 4]) -> Vec<[f64; 2]> {
    let mut pts = quad_to_f64(quad).to_vec();
    let sa = signed_area(&pts);
    if sa.abs() < 1e-6 {
        return aabb_polygon(bbox);
    }
    if sa < 0.0 {
        pts.reverse();
    }
    let is_convex = (0..4).all(|i| cross(pts[i], pts[(i + 1) % 4], pts[(i + 2) % 4]) >= -1e-6);
    if is_convex { pts } else { aabb_polygon(bbox) }
}

fn clip_polygon_edge(poly: &[[f64; 2]], a: [f64; 2], b: [f64; 2]) -> Vec<[f64; 2]> {
    if poly.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(poly.len() + 1);
    let mut prev = *poly.last().unwrap();
    let mut prev_inside = cross(a, b, prev) >= 0.0;
    for &curr in poly {
        let curr_inside = cross(a, b, curr) >= 0.0;
        if curr_inside != prev_inside {
            let d1 = cross(a, b, prev);
            let d2 = cross(a, b, curr);
            let denom = d1 - d2;
            if denom.abs() > 1e-12 {
                let t = (d1 / denom).clamp(0.0, 1.0);
                out.push([
                    prev[0] + t * (curr[0] - prev[0]),
                    prev[1] + t * (curr[1] - prev[1]),
                ]);
            }
        }
        if curr_inside {
            out.push(curr);
        }
        prev = curr;
        prev_inside = curr_inside;
    }
    out
}

fn convex_intersection_area(subject: &[[f64; 2]], clip: &[[f64; 2]]) -> f64 {
    let mut poly = subject.to_vec();
    for i in 0..clip.len() {
        let a = clip[i];
        let b = clip[(i + 1) % clip.len()];
        poly = clip_polygon_edge(&poly, a, b);
        if poly.len() < 3 {
            return 0.0;
        }
    }
    polygon_area(&poly)
}

pub(crate) fn quad_area(quad: &[[f32; 2]; 4], bbox: [i32; 4]) -> f64 {
    let poly = convex_ccw_or_slab(quad, bbox);
    polygon_area(&poly)
}

pub(crate) fn quad_intersection(
    quad_a: &[[f32; 2]; 4],
    bbox_a: [i32; 4],
    quad_b: &[[f32; 2]; 4],
    bbox_b: [i32; 4],
) -> f64 {
    if bbox_a[2] <= bbox_b[0]
        || bbox_b[2] <= bbox_a[0]
        || bbox_a[3] <= bbox_b[1]
        || bbox_b[3] <= bbox_a[1]
    {
        return 0.0;
    }
    let pa = convex_ccw_or_slab(quad_a, bbox_a);
    let pb = convex_ccw_or_slab(quad_b, bbox_b);
    convex_intersection_area(&pa, &pb)
}

fn candidate_quad_area(c: &Candidate) -> f64 {
    quad_area(&c.quad, c.bbox)
}

fn candidate_quad_intersection(a: &Candidate, b: &Candidate) -> f64 {
    quad_intersection(&a.quad, a.bbox, &b.quad, b.bbox)
}

fn candidate_quad_iou(a: &Candidate, b: &Candidate) -> f64 {
    let inter = candidate_quad_intersection(a, b);
    if inter <= 0.0 {
        return 0.0;
    }
    let union = candidate_quad_area(a) + candidate_quad_area(b) - inter;
    if union > 1e-9 { inter / union } else { 0.0 }
}

fn is_merge_large_label(label: &str) -> bool {
    matches!(
        label,
        "chart" | "display_formula" | "doc_title" | "inline_formula" | "paragraph_title"
    )
}

fn stable_sigmoid(x: f32) -> f64 {
    if !x.is_finite() {
        return if x.is_sign_positive() { 1.0 } else { 0.0 };
    }
    let xf = f64::from(x);
    if xf >= 0.0 {
        1.0 / (1.0 + (-xf).exp())
    } else {
        let e = xf.exp();
        e / (1.0 + e)
    }
}

fn find_cycle_dfs(
    u: usize,
    adj: &[Vec<(usize, f32)>],
    state: &mut [u8],
    stack: &mut Vec<usize>,
) -> Option<Vec<(usize, usize, f32)>> {
    state[u] = 1;
    stack.push(u);
    for &(v, w) in &adj[u] {
        if state[v] == 1 {
            let pos = stack.iter().position(|&node| node == v).unwrap();
            let mut cycle_edges = Vec::with_capacity(stack.len() - pos);
            for k in pos..(stack.len() - 1) {
                let src = stack[k];
                let dst = stack[k + 1];
                let weight = adj[src]
                    .iter()
                    .find(|&&(n, _)| n == dst)
                    .map(|&(_, wt)| wt)
                    .unwrap_or(0.0);
                cycle_edges.push((src, dst, weight));
            }
            cycle_edges.push((u, v, w));
            return Some(cycle_edges);
        } else if state[v] == 0
            && let Some(cycle) = find_cycle_dfs(v, adj, state, stack)
        {
            return Some(cycle);
        }
    }
    stack.pop();
    state[u] = 2;
    None
}

fn break_cycles_weakest_edge(adj: &mut [Vec<(usize, f32)>]) {
    let m = adj.len();
    loop {
        let mut state = vec![0u8; m];
        let mut stack = Vec::with_capacity(m);
        let mut found = None;
        for start in 0..m {
            if state[start] == 0
                && let Some(cycle) = find_cycle_dfs(start, adj, &mut state, &mut stack)
            {
                found = Some(cycle);
                break;
            }
        }
        let Some(cycle) = found else {
            break;
        };
        let &(weak_u, weak_v, _) = cycle
            .iter()
            .min_by(|a, b| {
                a.2.total_cmp(&b.2)
                    .then_with(|| (a.0, a.1).cmp(&(b.0, b.1)))
            })
            .unwrap();
        adj[weak_u].retain(|&(dst, _)| dst != weak_v);
    }
}

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            self.parent[rb] = ra;
        }
    }
}

/// Computes D²RO reading order ranks for `unique_qis` using the `Q x Q` `rel_logits` and `roor_logits`.
fn compute_d2ro_ranks(
    unique_qis: &[usize],
    q: usize,
    rel_logits: &[f32],
    roor_logits: &[f32],
) -> Vec<usize> {
    let m = unique_qis.len();
    if m <= 1 {
        return vec![0; m];
    }

    let mut adj: Vec<Vec<(usize, f32)>> = vec![Vec::new(); m];
    for (i, &qi) in unique_qis.iter().enumerate() {
        for (j, &qj) in unique_qis.iter().enumerate() {
            if i == j {
                continue;
            }
            let logit = roor_logits[qi * q + qj];
            if logit.is_finite() && logit > 0.0 {
                adj[i].push((j, logit));
            }
        }
    }

    break_cycles_weakest_edge(&mut adj);

    let mut uf = UnionFind::new(m);
    for (u, neighbors) in adj.iter().enumerate() {
        for &(v, _) in neighbors {
            uf.union(u, v);
        }
    }

    let mut col_vote = vec![0.0_f64; m];
    for (i, &qi) in unique_qis.iter().enumerate() {
        for (j, &qj) in unique_qis.iter().enumerate() {
            if i == j {
                continue;
            }
            col_vote[j] += stable_sigmoid(rel_logits[qi * q + qj]);
        }
    }

    let mut comp_map: Vec<(usize, Vec<usize>)> = Vec::new();
    for u in 0..m {
        let root = uf.find(u);
        if let Some((_, members)) = comp_map.iter_mut().find(|(r, _)| *r == root) {
            members.push(u);
        } else {
            comp_map.push((root, vec![u]));
        }
    }

    let mut ordered_components: Vec<(f64, usize, Vec<usize>)> = Vec::with_capacity(comp_map.len());
    for (_, members) in comp_map {
        let mut in_deg = vec![0usize; m];
        for &u in &members {
            for &(v, _) in &adj[u] {
                in_deg[v] += 1;
            }
        }
        let mut ready: Vec<usize> = members
            .iter()
            .copied()
            .filter(|&u| in_deg[u] == 0)
            .collect();
        let mut comp_order = Vec::with_capacity(members.len());

        while !ready.is_empty() {
            ready.sort_by(|&a, &b| col_vote[a].total_cmp(&col_vote[b]).then_with(|| a.cmp(&b)));
            let u = ready.remove(0);
            comp_order.push(u);
            for &(v, _) in &adj[u] {
                in_deg[v] -= 1;
                if in_deg[v] == 0 {
                    ready.push(v);
                }
            }
        }

        let mean_vote = members.iter().map(|&u| col_vote[u]).sum::<f64>() / (members.len() as f64);
        let min_member = members.iter().copied().min().unwrap_or(0);
        ordered_components.push((mean_vote, min_member, comp_order));
    }

    ordered_components.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut ranks = vec![0usize; m];
    let mut next_rank = 0usize;
    for (_, _, comp_order) in ordered_components {
        for u in comp_order {
            ranks[u] = next_rank;
            next_rank += 1;
        }
    }
    ranks
}

pub(crate) fn decode_v4_outputs(
    raw: &RawV4Outputs<'_>,
    orig_w: u32,
    orig_h: u32,
    score_threshold: f32,
    model_path: &Path,
) -> Result<PageLayout, LayoutError> {
    let (box_shape, box_data) = raw
        .boxes
        .ok_or_else(|| corrupt(model_path, "Missing output 'fetch_name_0' (boxes)"))?;
    if box_shape.len() != 2 || box_shape[1] != 10 {
        return Err(corrupt(
            model_path,
            format!("Expected 2D fetch_name_0 with width 10, got shape {box_shape:?}"),
        ));
    }
    let total_rows = box_shape[0];
    if box_data.len() < total_rows.saturating_mul(10) {
        return Err(corrupt(
            model_path,
            format!(
                "fetch_name_0 buffer length {} smaller than {}x10",
                box_data.len(),
                total_rows
            ),
        ));
    }

    let bbox_num = parse_bbox_num(raw.bbox_num.as_ref(), total_rows, model_path)?;
    let (q, qi_slice) = parse_query_indices(raw.query_indices.as_ref(), bbox_num, model_path)?;
    let rel_logits = validate_d2ro_matrix(raw.rel_logits, "fetch_name_3", q, model_path)?;
    let roor_logits = validate_d2ro_matrix(raw.roor_logits, "fetch_name_4", q, model_path)?;
    let warp = parse_warp_params(raw.warp_params, model_path)?;

    if orig_w == 0 || orig_h == 0 || bbox_num == 0 {
        return Ok(PageLayout {
            boxes: Vec::new(),
            warp,
        });
    }

    let ow = orig_w as i32;
    let oh = orig_h as i32;
    let ow_f = orig_w as f32;
    let oh_f = orig_h as f32;
    let mut candidates = Vec::with_capacity(bbox_num);

    for (r, &query_idx) in qi_slice.iter().enumerate() {
        let row = &box_data[r * 10..(r + 1) * 10];
        if !row.iter().all(|v| v.is_finite()) {
            continue;
        }
        let score = row[1];
        if score.partial_cmp(&score_threshold) != Some(std::cmp::Ordering::Greater) {
            continue;
        }
        let cls_id = row[0].round() as isize;
        if cls_id < 0 || (cls_id as usize) >= LAYOUT_LABELS.len() {
            continue;
        }
        let quad = [
            [row[2].clamp(0.0, ow_f), row[3].clamp(0.0, oh_f)],
            [row[4].clamp(0.0, ow_f), row[5].clamp(0.0, oh_f)],
            [row[6].clamp(0.0, ow_f), row[7].clamp(0.0, oh_f)],
            [row[8].clamp(0.0, ow_f), row[9].clamp(0.0, oh_f)],
        ];
        let min_x = quad.iter().map(|p| p[0]).fold(f32::INFINITY, f32::min);
        let min_y = quad.iter().map(|p| p[1]).fold(f32::INFINITY, f32::min);
        let max_x = quad.iter().map(|p| p[0]).fold(f32::NEG_INFINITY, f32::max);
        let max_y = quad.iter().map(|p| p[1]).fold(f32::NEG_INFINITY, f32::max);

        let x1 = (min_x.round_ties_even() as i32).clamp(0, ow);
        let y1 = (min_y.round_ties_even() as i32).clamp(0, oh);
        let x2 = (max_x.round_ties_even() as i32).clamp(0, ow);
        let y2 = (max_y.round_ties_even() as i32).clamp(0, oh);
        if (x2 - x1) < MIN_BOX_EDGE_PX || (y2 - y1) < MIN_BOX_EDGE_PX {
            continue;
        }

        let class_id = cls_id as usize;
        candidates.push(Candidate {
            class_id,
            label: LAYOUT_LABELS[class_id],
            score,
            bbox: [x1, y1, x2, y2],
            quad,
            query_idx,
            orig_idx: r,
        });
    }

    if candidates.is_empty() {
        return Ok(PageLayout {
            boxes: Vec::new(),
            warp,
        });
    }

    // Class-aware quad-IoU NMS descending by score
    candidates.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.orig_idx.cmp(&b.orig_idx))
    });
    let mut kept: Vec<Candidate> = Vec::with_capacity(candidates.len());
    for cand in candidates {
        let suppressed = kept.iter().any(|prev| {
            let thresh = if cand.class_id == prev.class_id {
                NMS_IOU_SAME
            } else {
                NMS_IOU_DIFF
            };
            candidate_quad_iou(&cand, prev) > thresh
        });
        if !suppressed {
            kept.push(cand);
        }
    }

    // Full-page 'image' quad-area suppression unless sole box
    if kept.len() > 1 {
        let img_area = f64::from(orig_w) * f64::from(orig_h);
        let full_ratio = if orig_w > orig_h { 0.82 } else { 0.93 };
        let filtered: Vec<Candidate> = kept
            .iter()
            .filter(|c| !(c.label == "image" && candidate_quad_area(c) > full_ratio * img_area))
            .cloned()
            .collect();
        if !filtered.is_empty() {
            kept = filtered;
        }
    }

    // Containment filter (IoA >= 0.9)
    if kept.len() > 1 {
        let areas: Vec<f64> = kept.iter().map(candidate_quad_area).collect();
        let mut drop_indices: HashSet<usize> = HashSet::new();
        for i in 0..kept.len() {
            let large_mode_i = is_merge_large_label(kept[i].label);
            let table_inner_i = matches!(kept[i].label, "text" | "footnote" | "number");
            if (!large_mode_i && !table_inner_i) || areas[i] <= 1e-9 {
                continue;
            }
            for j in 0..kept.len() {
                if i == j {
                    continue;
                }
                if table_inner_i {
                    if !matches!(kept[j].label, "table" | "abstract" | "algorithm") {
                        continue;
                    }
                } else {
                    if kept[j].label == "image" {
                        continue;
                    }
                    if matches!(kept[i].label, "display_formula" | "inline_formula")
                        && !matches!(kept[j].label, "display_formula" | "inline_formula")
                    {
                        continue;
                    }
                }
                let is_smaller = areas[i] < areas[j]
                    || ((areas[i] - areas[j]).abs() <= 1e-6
                        && (kept[i].score < kept[j].score
                            || (kept[i].score == kept[j].score
                                && kept[i].orig_idx > kept[j].orig_idx)));
                if !is_smaller {
                    continue;
                }
                let inter = candidate_quad_intersection(&kept[i], &kept[j]);
                if inter / areas[i] >= MERGE_LARGE_IOA {
                    drop_indices.insert(i);
                    break;
                }
            }
        }
        kept = kept
            .into_iter()
            .enumerate()
            .filter_map(|(idx, c)| (!drop_indices.contains(&idx)).then_some(c))
            .collect();
    }

    // D²RO reading order over deduplicated query IDs
    let mut unique_qis: Vec<usize> = kept.iter().map(|c| c.query_idx).collect();
    unique_qis.sort_unstable();
    unique_qis.dedup();
    let ranks = compute_d2ro_ranks(&unique_qis, q, rel_logits, roor_logits);

    let mut ranked: Vec<(usize, usize, LayoutBox)> = kept
        .into_iter()
        .map(|c| {
            let u = unique_qis
                .binary_search(&c.query_idx)
                .expect("query_idx present in unique_qis");
            let order = ranks[u];
            let lbox = LayoutBox {
                label: c.label.to_string(),
                class_id: c.class_id,
                score: c.score,
                bbox: c.bbox,
                quad: c.quad,
                reading_order: order,
            };
            (order, c.orig_idx, lbox)
        })
        .collect();

    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    Ok(PageLayout {
        boxes: ranked.into_iter().map(|(_, _, b)| b).collect(),
        warp,
    })
}
