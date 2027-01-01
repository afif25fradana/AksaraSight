use super::crop::{crop_layout_region, crop_region, is_blank_page};
use super::decoder::{IntTensorView, RawV4Outputs, decode_v4_outputs};
use super::*;
use image::Rgb;
use std::path::Path;

fn rect_quad(x1: f32, y1: f32, x2: f32, y2: f32) -> [f32; 8] {
    [x1, y1, x2, y1, x2, y2, x1, y2]
}

fn make_row(class_id: usize, score: f32, q: [f32; 8]) -> [f32; 10] {
    [
        class_id as f32,
        score,
        q[0],
        q[1],
        q[2],
        q[3],
        q[4],
        q[5],
        q[6],
        q[7],
    ]
}

fn flatten_rows(rows: &[[f32; 10]]) -> Vec<f32> {
    rows.iter().flat_map(|r| r.iter().copied()).collect()
}

fn decode_simple(
    rows: &[[f32; 10]],
    qi: &[i64],
    q: usize,
    rel: &[f32],
    roor: &[f32],
    warp: Option<&[f32]>,
    dims: (u32, u32),
) -> Result<PageLayout, LayoutError> {
    let (orig_w, orig_h) = dims;
    let flat = flatten_rows(rows);
    let box_shape = [rows.len(), 10];
    let bbox_num = [rows.len() as i32];
    let bbox_num_shape = [1usize];
    let mut qi_padded = vec![0i64; q];
    for (i, &v) in qi.iter().enumerate() {
        qi_padded[i] = v;
    }
    let qi_shape = [1usize, q];
    let rel_shape = [1usize, q, q];
    let roor_shape = [1usize, q, q];
    let warp_shape = [1usize, 5];

    let raw = RawV4Outputs {
        boxes: Some((&box_shape, &flat)),
        bbox_num: Some(IntTensorView::I32(&bbox_num_shape, &bbox_num)),
        query_indices: Some(IntTensorView::I64(&qi_shape, &qi_padded)),
        rel_logits: Some((&rel_shape, rel)),
        roor_logits: Some((&roor_shape, roor)),
        warp_params: warp.map(|w| (&warp_shape[..], w)),
    };
    decode_v4_outputs(&raw, orig_w, orig_h, 0.3, Path::new("inference.onnx"))
}

fn make_box(label: &str, class_id: usize, bbox: [i32; 4], reading_order: usize) -> LayoutBox {
    let [x1, y1, x2, y2] = bbox;
    LayoutBox {
        label: label.to_string(),
        class_id,
        score: 0.95,
        bbox,
        quad: [
            [x1 as f32, y1 as f32],
            [x2 as f32, y1 as f32],
            [x2 as f32, y2 as f32],
            [x1 as f32, y2 as f32],
        ],
        reading_order,
    }
}

fn make_region(
    label: &str,
    markdown: &str,
    status: RegionStatus,
    error: Option<&str>,
) -> RegionResult {
    RegionResult {
        box_info: make_box(label, 22, [0, 0, 100, 30], 0),
        markdown: markdown.to_string(),
        latency: 0.1,
        status,
        truncated: false,
        error: error.map(ToString::to_string),
    }
}

#[test]
fn layout_constants_and_prompts_contract() {
    assert_eq!(LAYOUT_LABELS.len(), 25);
    assert_eq!(LAYOUT_LABELS[0], "abstract");
    assert_eq!(LAYOUT_LABELS[21], "table");
    assert_eq!(LAYOUT_LABELS[24], "vision_footnote");
    assert_eq!(MAX_REGIONS_PER_PAGE, 40);
    assert_eq!(prompt_for_label("table"), "Table Recognition:");
    assert_eq!(prompt_for_label("display_formula"), "Formula Recognition:");
    assert_eq!(prompt_for_label("inline_formula"), "Formula Recognition:");
    assert_eq!(prompt_for_label("chart"), "Chart Recognition:");
    assert_eq!(prompt_for_label("seal"), "Seal Recognition:");
    assert_eq!(prompt_for_label("text"), "OCR:");
}

#[test]
fn validate_session_io_accepts_v4_and_rejects_mismatched_io() {
    let p = Path::new("inference.onnx");
    let valid_in = ["im_shape", "image", "scale_factor"];
    let valid_out = [
        "fetch_name_0",
        "fetch_name_1",
        "fetch_name_2",
        "fetch_name_3",
        "fetch_name_4",
        "fetch_name_5",
    ];
    assert!(validate_session_io(&valid_in, &valid_out, p).is_ok());

    let v3_out = ["fetch_name_0", "fetch_name_1"];
    assert!(matches!(
        validate_session_io(&valid_in, &v3_out, p),
        Err(LayoutError::CorruptModel(_, _))
    ));

    let bad_in = ["im_shape", "image"];
    assert!(matches!(
        validate_session_io(&bad_in, &valid_out, p),
        Err(LayoutError::CorruptModel(_, _))
    ));
}

#[test]
fn preprocessing_tensors_match_exact_shapes_and_normalization() {
    let mut img = RgbImage::new(1000, 700);
    for p in img.pixels_mut() {
        *p = Rgb([255, 128, 0]);
    }
    let (image_t, im_shape, scale_factor) = preprocess_image(&img).unwrap();
    assert_eq!(image_t.shape(), &[1, 3, 800, 800]);
    assert_eq!(im_shape.shape(), &[1, 2]);
    assert!((im_shape[[0, 0]] - 800.0).abs() < 1e-4);
    assert!((scale_factor[[0, 0]] - (800.0 / 700.0)).abs() < 1e-4);
    assert!((scale_factor[[0, 1]] - (800.0 / 1000.0)).abs() < 1e-4);
    assert!((image_t[[0, 0, 100, 100]] - 1.0).abs() < 1e-4);
    assert!((image_t[[0, 1, 100, 100]] - (128.0 / 255.0)).abs() < 1e-2);
    assert!(image_t[[0, 2, 100, 100]].abs() < 1e-4);

    let mut split = RgbImage::new(200, 100);
    for y in 0..100 {
        for x in 0..200 {
            let px = if x < 100 {
                Rgb([255, 0, 0])
            } else {
                Rgb([0, 0, 255])
            };
            split.put_pixel(x, y, px);
        }
    }
    let (split_t, _, _) = preprocess_image(&split).unwrap();
    assert!((split_t[[0, 0, 400, 100]] - 1.0).abs() < 1e-3);
    assert!(split_t[[0, 2, 400, 100]].abs() < 1e-3);
    assert!(split_t[[0, 0, 400, 700]].abs() < 1e-3);
    assert!((split_t[[0, 2, 400, 700]] - 1.0).abs() < 1e-3);
}

#[test]
fn real_onnxruntime_dll_initializes_cleanly() {
    ensure_ort_environment(None).expect("staged onnxruntime.dll should initialize ort");
}

#[test]
fn decoder_fails_loud_with_corrupt_model_on_malformed_tensors() {
    let p = Path::new("inference.onnx");
    let valid_row = flatten_rows(&[make_row(22, 0.9, rect_quad(10.0, 10.0, 100.0, 100.0))]);
    let zeros_2x2 = vec![0.0_f32; 4];

    // 1. Missing fetch_name_0
    let missing_boxes = RawV4Outputs {
        boxes: None,
        bbox_num: Some(IntTensorView::I32(&[1], &[1])),
        query_indices: Some(IntTensorView::I64(&[1, 2], &[0, 1])),
        rel_logits: Some((&[1, 2, 2], &zeros_2x2)),
        roor_logits: Some((&[1, 2, 2], &zeros_2x2)),
        warp_params: None,
    };
    assert!(matches!(
        decode_v4_outputs(&missing_boxes, 1000, 1000, 0.3, p),
        Err(LayoutError::CorruptModel(_, _))
    ));

    // 2. Wrong rank (3D) or wrong width (cols != 10, e.g. 7)
    let bad_cols = RawV4Outputs {
        boxes: Some((&[1, 7], &[0.0; 7])),
        bbox_num: Some(IntTensorView::I32(&[1], &[1])),
        query_indices: Some(IntTensorView::I64(&[1, 2], &[0, 1])),
        rel_logits: Some((&[1, 2, 2], &zeros_2x2)),
        roor_logits: Some((&[1, 2, 2], &zeros_2x2)),
        warp_params: None,
    };
    assert!(matches!(
        decode_v4_outputs(&bad_cols, 1000, 1000, 0.3, p),
        Err(LayoutError::CorruptModel(_, _))
    ));

    let bad_rank = RawV4Outputs {
        boxes: Some((&[1, 1, 10], &valid_row)),
        bbox_num: Some(IntTensorView::I32(&[1], &[1])),
        query_indices: Some(IntTensorView::I64(&[1, 2], &[0, 1])),
        rel_logits: Some((&[1, 2, 2], &zeros_2x2)),
        roor_logits: Some((&[1, 2, 2], &zeros_2x2)),
        warp_params: None,
    };
    assert!(matches!(
        decode_v4_outputs(&bad_rank, 1000, 1000, 0.3, p),
        Err(LayoutError::CorruptModel(_, _))
    ));

    // 3. Non-integer bbox_num and negative/OOB bbox_num
    for bad_bn in [
        IntTensorView::InvalidType,
        IntTensorView::I32(&[1], &[-1]),
        IntTensorView::I64(&[1], &[5]),
    ] {
        let raw = RawV4Outputs {
            boxes: Some((&[1, 10], &valid_row)),
            bbox_num: Some(bad_bn),
            query_indices: Some(IntTensorView::I64(&[1, 2], &[0, 1])),
            rel_logits: Some((&[1, 2, 2], &zeros_2x2)),
            roor_logits: Some((&[1, 2, 2], &zeros_2x2)),
            warp_params: None,
        };
        assert!(matches!(
            decode_v4_outputs(&raw, 1000, 1000, 0.3, p),
            Err(LayoutError::CorruptModel(_, _))
        ));
    }

    // 4. Non-integer qi, negative qi, and OOB qi >= Q
    for bad_qi in [
        IntTensorView::InvalidType,
        IntTensorView::I64(&[1, 2], &[-1, 0]),
        IntTensorView::I32(&[1, 2], &[2, 0]),
    ] {
        let raw = RawV4Outputs {
            boxes: Some((&[1, 10], &valid_row)),
            bbox_num: Some(IntTensorView::I32(&[1], &[1])),
            query_indices: Some(bad_qi),
            rel_logits: Some((&[1, 2, 2], &zeros_2x2)),
            roor_logits: Some((&[1, 2, 2], &zeros_2x2)),
            warp_params: None,
        };
        assert!(matches!(
            decode_v4_outputs(&raw, 1000, 1000, 0.3, p),
            Err(LayoutError::CorruptModel(_, _))
        ));
    }

    // 5. Shape-mismatched rel_logits / roor_logits / warp_params
    let bad_rel = RawV4Outputs {
        boxes: Some((&[1, 10], &valid_row)),
        bbox_num: Some(IntTensorView::I32(&[1], &[1])),
        query_indices: Some(IntTensorView::I64(&[1, 2], &[0, 1])),
        rel_logits: Some((&[1, 3, 2], &[0.0; 6])),
        roor_logits: Some((&[1, 2, 2], &zeros_2x2)),
        warp_params: None,
    };
    assert!(matches!(
        decode_v4_outputs(&bad_rel, 1000, 1000, 0.3, p),
        Err(LayoutError::CorruptModel(_, _))
    ));

    let bad_roor = RawV4Outputs {
        boxes: Some((&[1, 10], &valid_row)),
        bbox_num: Some(IntTensorView::I32(&[1], &[1])),
        query_indices: Some(IntTensorView::I64(&[1, 2], &[0, 1])),
        rel_logits: Some((&[1, 2, 2], &zeros_2x2)),
        roor_logits: None,
        warp_params: None,
    };
    assert!(matches!(
        decode_v4_outputs(&bad_roor, 1000, 1000, 0.3, p),
        Err(LayoutError::CorruptModel(_, _))
    ));

    let bad_warp = RawV4Outputs {
        boxes: Some((&[1, 10], &valid_row)),
        bbox_num: Some(IntTensorView::I32(&[1], &[1])),
        query_indices: Some(IntTensorView::I64(&[1, 2], &[0, 1])),
        rel_logits: Some((&[1, 2, 2], &zeros_2x2)),
        roor_logits: Some((&[1, 2, 2], &zeros_2x2)),
        warp_params: Some((&[1, 4], &[0.0; 4])),
    };
    assert!(matches!(
        decode_v4_outputs(&bad_warp, 1000, 1000, 0.3, p),
        Err(LayoutError::CorruptModel(_, _))
    ));
}

#[test]
fn quad_to_aabb_normalization_handles_cw_ccw_skewed_clamping_and_non_finite() {
    let rows = [
        // CW quad with negative/OOB corners -> clamped to [0, 500, 300, 700]
        make_row(
            22,
            0.91,
            [-10.0, 500.0, 300.0, 500.0, 300.0, 750.0, -10.0, 750.0],
        ),
        // CCW skewed parallelogram with .5 ties_even check (100.5 -> 100, 201.5 -> 202)
        make_row(
            21,
            0.88,
            [100.5, 50.0, 110.0, 201.5, 410.0, 190.0, 400.0, 40.0],
        ),
        // Below score threshold (0.30) -> dropped
        make_row(22, 0.30, rect_quad(10.0, 10.0, 100.0, 100.0)),
        // Sliver after clamp (height 5px < 6px) -> dropped
        make_row(22, 0.95, rect_quad(10.0, 695.0, 300.0, 800.0)),
        // NaN / Inf rows -> dropped
        make_row(22, f32::NAN, rect_quad(10.0, 10.0, 100.0, 100.0)),
        [
            f32::NAN,
            0.95,
            10.0,
            10.0,
            100.0,
            10.0,
            100.0,
            100.0,
            10.0,
            100.0,
        ],
        [
            22.0,
            0.95,
            f32::INFINITY,
            10.0,
            100.0,
            10.0,
            100.0,
            100.0,
            10.0,
            100.0,
        ],
    ];
    let q = 8;
    let qi = [0, 1, 2, 3, 4, 5, 6];
    let rel = vec![0.0; q * q];
    let roor = vec![0.0; q * q];
    let warp = [1.5, 0.99, -0.4, 0.01, -0.02];

    let layout = decode_simple(&rows, &qi, q, &rel, &roor, Some(&warp), (1000, 700)).unwrap();
    assert_eq!(layout.boxes.len(), 2);
    assert_eq!(layout.boxes[0].bbox, [0, 500, 300, 700]);
    assert_eq!(layout.boxes[1].bbox, [100, 40, 410, 202]);
    let wp = layout.warp.expect("warp params parsed");
    assert_eq!(wp.roll_deg, 1.5);
    assert_eq!(wp.ky, -0.02);
}

#[test]
fn quad_iou_nms_enforces_same_and_cross_class_thresholds() {
    let rows = [
        // Pair 1: same class ("text"), IoU ~ 0.72 > 0.6 -> lower score suppressed
        make_row(22, 0.95, rect_quad(0.0, 0.0, 100.0, 100.0)),
        make_row(22, 0.80, rect_quad(15.0, 0.0, 115.0, 100.0)),
        // Pair 2: cross class ("text" vs "table"), IoU ~ 0.85 <= 0.98 -> both kept
        make_row(22, 0.92, rect_quad(300.0, 0.0, 400.0, 100.0)),
        make_row(21, 0.85, rect_quad(308.0, 0.0, 408.0, 100.0)),
        // Pair 3: cross class ("text" vs "table"), identical (IoU = 1.0 > 0.98) -> lower suppressed
        make_row(22, 0.94, rect_quad(600.0, 0.0, 700.0, 100.0)),
        make_row(21, 0.70, rect_quad(600.0, 0.0, 700.0, 100.0)),
    ];
    let q = 8;
    let qi = [0, 1, 2, 3, 4, 5];
    let rel = vec![0.0; q * q];
    let roor = vec![0.0; q * q];

    let layout = decode_simple(&rows, &qi, q, &rel, &roor, None, (1000, 1000)).unwrap();
    assert_eq!(layout.boxes.len(), 4);
    assert_eq!(layout.boxes[0].bbox, [0, 0, 100, 100]);
    assert_eq!(layout.boxes[1].bbox, [300, 0, 400, 100]);
    assert_eq!(layout.boxes[2].bbox, [308, 0, 408, 100]);
    assert_eq!(layout.boxes[3].bbox, [600, 0, 700, 100]);
}

#[test]
fn full_page_image_suppression_respects_landscape_portrait_and_sole_box() {
    let q = 4;
    let rel = vec![0.0; q * q];
    let roor = vec![0.0; q * q];

    // Landscape 1000x700 (area 700_000): 85% image suppressed when text exists
    let landscape_rows = [
        make_row(14, 0.90, rect_quad(0.0, 0.0, 922.0, 646.0)), // ~85.1%
        make_row(22, 0.85, rect_quad(50.0, 50.0, 200.0, 120.0)),
    ];
    let out_land =
        decode_simple(&landscape_rows, &[0, 1], q, &rel, &roor, None, (1000, 700)).unwrap();
    assert_eq!(out_land.boxes.len(), 1);
    assert_eq!(out_land.boxes[0].label, "text");

    // Portrait 700x1000 (area 700_000): 88% image kept (<= 93%), 95% image suppressed
    let portrait_keep = [
        make_row(14, 0.90, rect_quad(0.0, 0.0, 650.0, 950.0)), // 88.2%
        make_row(22, 0.85, rect_quad(50.0, 50.0, 200.0, 120.0)),
    ];
    let out_pkeep =
        decode_simple(&portrait_keep, &[0, 1], q, &rel, &roor, None, (700, 1000)).unwrap();
    assert_eq!(out_pkeep.boxes.len(), 2);

    let portrait_drop = [
        make_row(14, 0.90, rect_quad(0.0, 0.0, 690.0, 980.0)), // 96.6%
        make_row(22, 0.85, rect_quad(50.0, 50.0, 200.0, 120.0)),
    ];
    let out_pdrop =
        decode_simple(&portrait_drop, &[0, 1], q, &rel, &roor, None, (700, 1000)).unwrap();
    assert_eq!(out_pdrop.boxes.len(), 1);
    assert_eq!(out_pdrop.boxes[0].label, "text");

    // Sole full-page image box MUST be preserved
    let sole_img = [make_row(14, 0.90, rect_quad(0.0, 0.0, 990.0, 690.0))];
    let out_sole = decode_simple(&sole_img, &[0], q, &rel, &roor, None, (1000, 700)).unwrap();
    assert_eq!(out_sole.boxes.len(), 1);
    assert_eq!(out_sole.boxes[0].label, "image");
}

#[test]
fn merge_bbox_large_drops_contained_large_mode_boxes_only() {
    let rows = [
        // Large doc_title containing smaller doc_title (IoA = 1.0 >= 0.9) -> smaller dropped
        make_row(6, 0.95, rect_quad(20.0, 20.0, 400.0, 100.0)),
        make_row(6, 0.85, rect_quad(40.0, 30.0, 200.0, 80.0)),
        // Large display_formula containing inline_formula (IoA = 1.0 >= 0.9) -> inline dropped
        make_row(5, 0.92, rect_quad(20.0, 150.0, 400.0, 250.0)),
        make_row(15, 0.80, rect_quad(50.0, 170.0, 150.0, 220.0)),
        // Image containing text (text is NOT MergeBboxMode::Large) -> both kept
        make_row(14, 0.90, rect_quad(500.0, 20.0, 900.0, 300.0)),
        make_row(22, 0.85, rect_quad(550.0, 50.0, 700.0, 120.0)),
    ];
    let q = 8;
    let qi = [0, 1, 2, 3, 4, 5];
    let rel = vec![0.0; q * q];
    let roor = vec![0.0; q * q];

    let layout = decode_simple(&rows, &qi, q, &rel, &roor, None, (1000, 1000)).unwrap();
    let labels: Vec<&str> = layout.boxes.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(
        labels,
        vec!["doc_title", "display_formula", "image", "text"]
    );
}

#[test]
fn image_container_does_not_suppress_contained_title_formula_or_chart() {
    let rows = [
        // 700x700 image (49% of 1000x1000 page, kept by full-page filter)
        make_row(14, 0.95, rect_quad(50.0, 50.0, 750.0, 750.0)),
        // Contained doc_title, display_formula, chart
        make_row(6, 0.90, rect_quad(80.0, 80.0, 350.0, 140.0)),
        make_row(5, 0.88, rect_quad(80.0, 200.0, 350.0, 280.0)),
        make_row(3, 0.86, rect_quad(80.0, 350.0, 500.0, 650.0)),
    ];
    let q = 4;
    let qi = [0, 1, 2, 3];
    let rel = vec![0.0; q * q];
    let roor = vec![0.0; q * q];

    let layout = decode_simple(&rows, &qi, q, &rel, &roor, None, (1000, 1000)).unwrap();
    let labels: Vec<&str> = layout.boxes.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(
        labels,
        vec!["image", "doc_title", "display_formula", "chart"]
    );
}

#[test]
fn text_container_does_not_suppress_contained_formulas() {
    let rows = [
        // Large text container
        make_row(22, 0.95, rect_quad(50.0, 50.0, 800.0, 400.0)),
        // Contained display_formula and inline_formula
        make_row(5, 0.90, rect_quad(100.0, 80.0, 400.0, 160.0)),
        make_row(15, 0.88, rect_quad(100.0, 220.0, 260.0, 260.0)),
    ];
    let q = 4;
    let qi = [0, 1, 2];
    let rel = vec![0.0; q * q];
    let roor = vec![0.0; q * q];

    let layout = decode_simple(&rows, &qi, q, &rel, &roor, None, (1000, 1000)).unwrap();
    let labels: Vec<&str> = layout.boxes.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(labels, vec!["text", "display_formula", "inline_formula"]);
}

#[test]
fn table_abstract_algorithm_suppress_contained_text_footnote_number() {
    let rows = [
        // Table containing text, footnote, number -> all 3 inner boxes suppressed
        make_row(21, 0.95, rect_quad(20.0, 20.0, 450.0, 300.0)),
        make_row(22, 0.85, rect_quad(40.0, 40.0, 200.0, 90.0)),
        make_row(10, 0.82, rect_quad(40.0, 110.0, 200.0, 160.0)),
        make_row(16, 0.80, rect_quad(250.0, 40.0, 320.0, 90.0)),
        // Abstract containing text -> text suppressed
        make_row(0, 0.94, rect_quad(500.0, 20.0, 950.0, 250.0)),
        make_row(22, 0.84, rect_quad(530.0, 50.0, 900.0, 200.0)),
        // Algorithm containing text and number -> both suppressed
        make_row(1, 0.93, rect_quad(20.0, 400.0, 450.0, 700.0)),
        make_row(22, 0.83, rect_quad(50.0, 440.0, 350.0, 520.0)),
        make_row(16, 0.81, rect_quad(50.0, 550.0, 120.0, 600.0)),
    ];
    let q = 9;
    let qi = [0, 1, 2, 3, 4, 5, 6, 7, 8];
    let rel = vec![0.0; q * q];
    let roor = vec![0.0; q * q];

    let layout = decode_simple(&rows, &qi, q, &rel, &roor, None, (1000, 1000)).unwrap();
    let labels: Vec<&str> = layout.boxes.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(labels, vec!["table", "abstract", "algorithm"]);
}

#[test]
fn d2ro_orders_multicolumn_breaks_cycles_handles_components_dup_qi_and_extreme_logits() {
    let q = 6;
    let set_mat = |mat: &mut [f32], i: usize, j: usize, v: f32| {
        mat[i * q + j] = v;
    };

    // 1. Multi-column + cycle-breaking + disconnected components + duplicate qi
    // Component A (queries 3 -> 1 -> 4 with weak back-edge 4 -> 3 weight 0.2 broken): order 3, 1, 4
    // Component B (query 0 -> 2): order 0, 2
    // rel_logits makes Component B have LOWER column vote than Component A -> B precedes A: [0, 2, 3, 1, 4]
    // Box 5 shares query_idx = 1 with Box 1 -> both get the exact same reading_order!
    let rows = [
        make_row(22, 0.90, rect_quad(10.0, 10.0, 100.0, 50.0)), // box 0, qi=3
        make_row(22, 0.90, rect_quad(10.0, 70.0, 100.0, 110.0)), // box 1, qi=1
        make_row(22, 0.90, rect_quad(10.0, 130.0, 100.0, 170.0)), // box 2, qi=4
        make_row(22, 0.90, rect_quad(500.0, 10.0, 600.0, 50.0)), // box 3, qi=0
        make_row(22, 0.90, rect_quad(500.0, 70.0, 600.0, 110.0)), // box 4, qi=2
        make_row(17, 0.90, rect_quad(200.0, 70.0, 300.0, 110.0)), // box 5, dup qi=1
    ];
    let qi = [3, 1, 4, 0, 2, 1];
    let mut roor = vec![-5.0_f32; q * q];
    // Component A cycle: 3->1 (5.0), 1->4 (4.0), 4->3 (0.2 weakest -> broken!)
    set_mat(&mut roor, 3, 1, 5.0);
    set_mat(&mut roor, 1, 4, 4.0);
    set_mat(&mut roor, 4, 3, 0.2);
    // Component B edge: 0->2 (6.0)
    set_mat(&mut roor, 0, 2, 6.0);

    // Extreme ±1e4 rel_logits: B={0,2} precedes A={3,1,4}
    let mut rel = vec![0.0_f32; q * q];
    for &b in &[0usize, 2] {
        for &a in &[3usize, 1, 4] {
            set_mat(&mut rel, b, a, 1e4);
            set_mat(&mut rel, a, b, -1e4);
        }
    }
    set_mat(&mut rel, 0, 2, 1e4);
    set_mat(&mut rel, 2, 0, -1e4);

    let layout = decode_simple(&rows, &qi, q, &rel, &roor, None, (1000, 1000)).unwrap();
    assert_eq!(layout.boxes.len(), 6);
    let ordered_bboxes_and_ranks: Vec<([i32; 4], usize)> = layout
        .boxes
        .iter()
        .map(|b| (b.bbox, b.reading_order))
        .collect();
    assert_eq!(
        ordered_bboxes_and_ranks,
        vec![
            ([500, 10, 600, 50], 0),  // qi=0
            ([500, 70, 600, 110], 1), // qi=2
            ([10, 10, 100, 50], 2),   // qi=3
            ([10, 70, 100, 110], 3),  // qi=1
            ([200, 70, 300, 110], 3), // dup qi=1 shares rank 3!
            ([10, 130, 100, 170], 4), // qi=4
        ]
    );
}

#[test]
fn crop_region_and_layout_region_handle_sentinels_bounds_overflow_and_zero_image() {
    let mut img = RgbImage::from_pixel(200, 100, Rgb([255, 255, 255]));
    assert!(is_blank_page(&img, 2.0));
    img.put_pixel(10, 20, Rgb([12, 34, 56]));
    img.put_pixel(49, 39, Rgb([98, 76, 54]));
    assert!(!is_blank_page(&img, 2.0));

    // Exact RGB pixel sentinel with negative pad_px clamped to 0
    let exact = crop_region(&img, [10, 20, 50, 40], -8).unwrap();
    assert_eq!(exact.dimensions(), (40, 20));
    assert_eq!(*exact.get_pixel(0, 0), Rgb([12, 34, 56]));
    assert_eq!(*exact.get_pixel(39, 19), Rgb([98, 76, 54]));

    // Edge-straddling box clamps cleanly
    let straddle = crop_region(&img, [-10, 20, 20, 40], 2).unwrap();
    assert_eq!(straddle.dimensions(), (22, 24));

    // Off-canvas box MUST fail BEFORE padding (no 2px garbage strip)
    assert!(matches!(
        crop_region(&img, [-50, 10, -2, 40], 4),
        Err(LayoutError::InvalidCrop(_, 200, 100))
    ));
    assert!(matches!(
        crop_region(&img, [202, 10, 250, 40], 4),
        Err(LayoutError::InvalidCrop(_, 200, 100))
    ));

    // i32::MIN / i32::MAX saturation never panics or overflows
    let sat = crop_region(&img, [i32::MIN, i32::MIN, i32::MAX, i32::MAX], i32::MAX).unwrap();
    assert_eq!(sat.dimensions(), (200, 100));

    // 0x0 image returns InvalidCrop & is_blank_page returns true
    let zero_img = RgbImage::new(0, 0);
    assert!(is_blank_page(&zero_img, 2.0));
    assert!(matches!(
        crop_region(&zero_img, [0, 0, 10, 10], 0),
        Err(LayoutError::InvalidCrop(_, 0, 0))
    ));

    // crop_layout_region delegates cleanly with Some(&warp) or None for >= 28px crops
    let lbox = make_box("text", 22, [10, 20, 50, 50], 0);
    let warp = PageWarpParams {
        roll_deg: 0.5,
        quadrant_conf: 0.99,
        shear_deg: 0.0,
        kx: 0.0,
        ky: 0.0,
    };
    let via_layout = crop_layout_region(&img, &lbox, Some(&warp), 0).unwrap();
    assert_eq!(via_layout.dimensions(), (40, 30));
    assert_eq!(*via_layout.get_pixel(0, 0), Rgb([12, 34, 56]));
}

#[test]
fn crop_layout_region_centers_sub_28px_crops_on_white_canvas() {
    let mut img = RgbImage::from_pixel(200, 100, Rgb([200, 200, 200]));
    img.put_pixel(10, 20, Rgb([10, 20, 30]));
    img.put_pixel(19, 31, Rgb([40, 50, 60]));

    // Raw crop_region stays unpadded
    let raw = crop_region(&img, [10, 20, 20, 32], 0).unwrap();
    assert_eq!(raw.dimensions(), (10, 12));

    // 10x12 -> centered on 28x28 white canvas at offset (9, 8)
    let small_box = make_box("inline_formula", 15, [10, 20, 20, 32], 0);
    let small = crop_layout_region(&img, &small_box, None, 0).unwrap();
    assert_eq!(small.dimensions(), (28, 28));
    assert_eq!(*small.get_pixel(0, 0), Rgb([255, 255, 255]));
    assert_eq!(*small.get_pixel(27, 27), Rgb([255, 255, 255]));
    assert_eq!(*small.get_pixel(9, 8), Rgb([10, 20, 30]));
    assert_eq!(*small.get_pixel(18, 19), Rgb([40, 50, 60]));

    // 40x20 -> centered on 40x28 white canvas at offset (0, 4)
    img.put_pixel(50, 10, Rgb([11, 22, 33]));
    let wide_box = make_box("text", 22, [50, 10, 90, 30], 0);
    let wide = crop_layout_region(&img, &wide_box, None, 0).unwrap();
    assert_eq!(wide.dimensions(), (40, 28));
    assert_eq!(*wide.get_pixel(0, 0), Rgb([255, 255, 255]));
    assert_eq!(*wide.get_pixel(39, 27), Rgb([255, 255, 255]));
    assert_eq!(*wide.get_pixel(0, 4), Rgb([11, 22, 33]));

    // 12x40 -> centered on 28x40 white canvas at offset (8, 0)
    img.put_pixel(100, 10, Rgb([77, 88, 99]));
    let tall_box = make_box("number", 16, [100, 10, 112, 50], 0);
    let tall = crop_layout_region(&img, &tall_box, None, 0).unwrap();
    assert_eq!(tall.dimensions(), (28, 40));
    assert_eq!(*tall.get_pixel(0, 0), Rgb([255, 255, 255]));
    assert_eq!(*tall.get_pixel(27, 39), Rgb([255, 255, 255]));
    assert_eq!(*tall.get_pixel(8, 0), Rgb([77, 88, 99]));
}

#[test]
fn select_regions_for_mode_covers_text_table_and_formula() {
    let boxes = vec![
        make_box("doc_title", 6, [0, 0, 100, 30], 0),
        make_box("image", 14, [0, 40, 100, 100], 1),
        make_box("table", 21, [0, 110, 100, 200], 2),
        make_box("display_formula", 5, [0, 210, 100, 260], 3),
        make_box("inline_formula", 15, [0, 270, 100, 300], 4),
    ];
    assert_eq!(select_regions_for_mode(&boxes, PromptMode::Text).len(), 4);
    assert_eq!(select_regions_for_mode(&boxes, PromptMode::Table).len(), 1);
    let formulas = select_regions_for_mode(&boxes, PromptMode::Formula);
    assert_eq!(formulas.len(), 2);
    assert_eq!(formulas[0].label, "display_formula");
    assert_eq!(formulas[1].label, "inline_formula");
}

#[test]
fn stitch_regions_formats_headings_and_handles_failed_regions() {
    assert_eq!(
        stitch_regions(&[make_region(
            "doc_title",
            "Annual Report",
            RegionStatus::Success,
            None
        )]),
        "# Annual Report"
    );
    assert_eq!(
        stitch_regions(&[make_region(
            "paragraph_title",
            "Methods",
            RegionStatus::Success,
            None
        )]),
        "## Methods"
    );
    assert_eq!(
        stitch_regions(&[make_region(
            "paragraph_title",
            "##1. Introduction",
            RegionStatus::Success,
            None
        )]),
        "## 1. Introduction"
    );
    assert_eq!(
        stitch_regions(&[make_region(
            "doc_title",
            "Line One \r\n Line Two",
            RegionStatus::Success,
            None
        )]),
        "# Line One Line Two"
    );
    assert_eq!(
        stitch_regions(&[make_region(
            "paragraph_title",
            "<TABLE><tr><td>Cell</td></tr></TABLE>",
            RegionStatus::Success,
            None
        )]),
        "<TABLE><tr><td>Cell</td></tr></TABLE>"
    );
    assert_eq!(
        stitch_regions(&[make_region(
            "text",
            "#1. Best Seller\n#FFFFFF",
            RegionStatus::Success,
            None
        )]),
        "#1. Best Seller\n#FFFFFF"
    );

    // Failed region with empty markdown falls back to error placeholder
    let failed_empty = make_region("table", "   ", RegionStatus::Failed, Some("VLM timeout"));
    let failed_with_md = make_region(
        "text",
        "> [Region 2 (text) failed: HTTP 500]",
        RegionStatus::Failed,
        Some("HTTP 500"),
    );
    assert_eq!(
        stitch_regions(&[failed_empty, failed_with_md]),
        "[Region 1 (table) failed: VLM timeout]\n\n> [Region 2 (text) failed: HTTP 500]"
    );
}

#[test]
fn stitch_regions_wraps_undelimited_formulas_and_is_idempotent() {
    let cases = [
        ("display_formula", r"E = mc^2", r"$$E = mc^2$$"),
        (
            "display_formula",
            "\\begin{aligned}\na &= b\n\\end{aligned}",
            "$$\n\\begin{aligned}\na &= b\n\\end{aligned}\n$$",
        ),
        ("inline_formula", r"x^2 + y^2", r"$x^2 + y^2$"),
        ("inline_formula", "a\n+ b", "$$\na\n+ b\n$$"),
        ("display_formula", r"$$E = mc^2$$", r"$$E = mc^2$$"),
        ("display_formula", r"\[E = mc^2\]", r"\[E = mc^2\]"),
        ("inline_formula", r"\(x^2\)", r"\(x^2\)"),
        ("inline_formula", r"$x^2$", r"$x^2$"),
        ("display_formula", r"where $x > 0$", r"where $x > 0$"),
        ("display_formula", r"500\$ + 200\$", r"$$500\$ + 200\$$$"),
        ("display_formula", r"a \\$ b", r"a \\$ b"),
        (
            "display_formula",
            "<TABLE><tr><td>1</td></tr></TABLE>",
            "<TABLE><tr><td>1</td></tr></TABLE>",
        ),
        (
            "display_formula",
            "```latex\nx = 1\n```",
            "```latex\nx = 1\n```",
        ),
    ];

    for (label, input, expected) in cases {
        let once = stitch_regions(&[make_region(label, input, RegionStatus::Success, None)]);
        assert_eq!(once, expected, "label={label}, input={input:?}");
        let twice = stitch_regions(&[make_region(label, &once, RegionStatus::Success, None)]);
        assert_eq!(
            twice, once,
            "idempotence failed for label={label}, input={input:?}"
        );
    }
}

#[test]
fn select_regions_for_mode_text_suppresses_contained_formulas_while_formula_mode_keeps_all() {
    let boxes = vec![
        // Text paragraph containing an inline_formula and a contained display_formula (IoA = 1.0)
        make_box("text", 22, [50, 50, 800, 400], 0),
        make_box("inline_formula", 15, [100, 120, 220, 150], 1),
        make_box("display_formula", 5, [100, 200, 400, 280], 2),
        // Table containing an inline_formula (IoA = 1.0)
        make_box("table", 21, [50, 450, 800, 650], 3),
        make_box("inline_formula", 15, [100, 500, 200, 530], 4),
        // Standalone display_formula (disjoint)
        make_box("display_formula", 5, [50, 700, 400, 780], 5),
        // Display formula only slightly overlapping text (50x50 / 200x80 = 0.156 < 0.9)
        make_box("display_formula", 5, [750, 350, 950, 430], 6),
        // Image containing a display_formula (image is dropped in Text mode, so formula stays)
        make_box("image", 14, [50, 800, 800, 980], 7),
        make_box("display_formula", 5, [100, 840, 400, 920], 8),
    ];

    let text_selected = select_regions_for_mode(&boxes, PromptMode::Text);
    let text_orders: Vec<(&str, usize)> = text_selected
        .iter()
        .map(|b| (b.label.as_str(), b.reading_order))
        .collect();
    assert_eq!(
        text_orders,
        vec![
            ("text", 0),
            ("table", 3),
            ("display_formula", 5),
            ("display_formula", 6),
            ("display_formula", 8),
        ]
    );

    let formula_selected = select_regions_for_mode(&boxes, PromptMode::Formula);
    let formula_orders: Vec<(&str, usize)> = formula_selected
        .iter()
        .map(|b| (b.label.as_str(), b.reading_order))
        .collect();
    assert_eq!(
        formula_orders,
        vec![
            ("inline_formula", 1),
            ("display_formula", 2),
            ("inline_formula", 4),
            ("display_formula", 5),
            ("display_formula", 6),
            ("display_formula", 8),
        ]
    );

    let table_selected = select_regions_for_mode(&boxes, PromptMode::Table);
    assert_eq!(table_selected.len(), 1);
    assert_eq!(table_selected[0].reading_order, 3);
}

#[test]
fn select_regions_for_mode_text_uses_quad_ioa_for_skewed_boxes() {
    // Tilted band quad has AABB [0, 0, 200, 200], which encloses [10, 10, 40, 40],
    // but the actual quad (150 <= x + y <= 250) has zero intersection with [10, 10, 40, 40].
    let skewed_text = LayoutBox {
        label: "text".to_string(),
        class_id: 22,
        score: 0.95,
        bbox: [0, 0, 200, 200],
        quad: [[0.0, 150.0], [150.0, 0.0], [200.0, 50.0], [50.0, 200.0]],
        reading_order: 0,
    };
    let nearby_formula = make_box("display_formula", 5, [10, 10, 40, 40], 1);

    let selected = select_regions_for_mode(&[skewed_text, nearby_formula], PromptMode::Text);
    assert_eq!(selected.len(), 2);
    assert_eq!(selected[1].label, "display_formula");
}

#[test]
fn is_qualifying_embedded_image_enforces_label_score_and_min_size_bounds() {
    use crate::ocr::layout::is_qualifying_embedded_image;

    let img_box = |label: &str, score: f32, bbox: [i32; 4]| LayoutBox {
        label: label.to_string(),
        class_id: 14,
        score,
        bbox,
        quad: [
            [bbox[0] as f32, bbox[1] as f32],
            [bbox[2] as f32, bbox[1] as f32],
            [bbox[2] as f32, bbox[3] as f32],
            [bbox[0] as f32, bbox[3] as f32],
        ],
        reading_order: 0,
    };

    assert!(!is_qualifying_embedded_image(&img_box(
        "image",
        0.49,
        [0, 0, 100, 100]
    )));
    assert!(is_qualifying_embedded_image(&img_box(
        "image",
        0.50,
        [0, 0, 48, 48]
    )));
    assert!(!is_qualifying_embedded_image(&img_box(
        "image",
        0.95,
        [0, 0, 47, 48]
    )));
    assert!(!is_qualifying_embedded_image(&img_box(
        "image",
        0.95,
        [0, 0, 48, 47]
    )));
    assert!(!is_qualifying_embedded_image(&img_box(
        "image",
        f32::NAN,
        [0, 0, 100, 100]
    )));
    assert!(!is_qualifying_embedded_image(&img_box(
        "image",
        0.95,
        [100, 100, 20, 20]
    )));
    assert!(!is_qualifying_embedded_image(&img_box(
        "image",
        0.95,
        [i32::MIN, 0, i32::MAX, 10]
    )));
    assert!(is_qualifying_embedded_image(&img_box(
        "image",
        0.95,
        [-20, -20, 28, 28]
    )));
    for excluded in ["header_image", "footer_image", "chart", "seal", "text"] {
        assert!(
            !is_qualifying_embedded_image(&img_box(excluded, 0.99, [0, 0, 200, 200])),
            "{excluded} must be excluded"
        );
    }
}

#[test]
fn infer_block_alignment_enforces_all_six_conservative_gates() {
    use crate::ocr::engine::BlockAlignment;
    use crate::ocr::layout::infer_block_alignment;

    let warp_ok = PageWarpParams {
        roll_deg: 1.9,
        quadrant_conf: 0.9,
        shear_deg: 0.0,
        kx: 0.0,
        ky: 0.0,
    };
    let warp_tilted = PageWarpParams {
        roll_deg: 2.0,
        ..warp_ok
    };
    let warp_nan = PageWarpParams {
        roll_deg: f32::NAN,
        ..warp_ok
    };

    // Centered doc_title and figure_title on single-column page (frame [100, 900], center 500, w 800)
    let title = make_box("doc_title", 6, [300, 100, 700, 160], 0);
    let fig_title = make_box("figure_title", 7, [350, 500, 650, 530], 1);
    let body1 = make_box("text", 22, [100, 200, 900, 350], 2);
    let body2 = make_box("text", 22, [100, 600, 900, 750], 3);
    let page_boxes = vec![
        title.clone(),
        fig_title.clone(),
        body1.clone(),
        body2.clone(),
    ];

    assert_eq!(
        infer_block_alignment(&title, &page_boxes, 1000, Some(&warp_ok)),
        Some(BlockAlignment::Center)
    );
    assert_eq!(
        infer_block_alignment(&fig_title, &page_boxes, 1000, None),
        Some(BlockAlignment::Center)
    );

    // Gate 1: paragraph_title ignored
    let para_title = make_box("paragraph_title", 17, [300, 100, 700, 160], 0);
    assert_eq!(
        infer_block_alignment(&para_title, &page_boxes, 1000, None),
        None
    );

    // Gate 2: roll_deg >= 2.0 or NaN rejected
    assert_eq!(
        infer_block_alignment(&title, &page_boxes, 1000, Some(&warp_tilted)),
        None
    );
    assert_eq!(
        infer_block_alignment(&title, &page_boxes, 1000, Some(&warp_nan)),
        None
    );

    // Gate 3: formula_number beside centered display_formula must NOT trigger multi-column rejection
    let formula = make_box("display_formula", 5, [300, 380, 700, 440], 4);
    let formula_num = make_box("formula_number", 11, [840, 395, 900, 425], 5);
    let with_eq_num = vec![
        title.clone(),
        body1.clone(),
        body2.clone(),
        formula,
        formula_num,
    ];
    assert_eq!(
        infer_block_alignment(&title, &with_eq_num, 1000, None),
        Some(BlockAlignment::Center)
    );

    // Gate 4: 2-column body layout rejected
    let col_left = make_box("text", 22, [100, 200, 460, 500], 1);
    let col_right = make_box("text", 22, [540, 200, 900, 500], 2);
    let two_col = vec![title.clone(), col_left, col_right];
    assert_eq!(infer_block_alignment(&title, &two_col, 1000, None), None);

    // Gate 6: left-aligned rejected; wide title (>= 75% content width) rejected
    let left_title = make_box("doc_title", 6, [100, 100, 450, 160], 0);
    assert_eq!(
        infer_block_alignment(
            &left_title,
            &[left_title.clone(), body1.clone(), body2.clone()],
            1000,
            None
        ),
        None
    );
    let wide_title = make_box("doc_title", 6, [180, 100, 820, 160], 0); // 640 >= 0.75 * 800 = 600
    assert_eq!(
        infer_block_alignment(&wide_title, &[wide_title.clone(), body1, body2], 1000, None),
        None
    );

    // Degenerate page width
    assert_eq!(infer_block_alignment(&title, &page_boxes, 0, None), None);
}
