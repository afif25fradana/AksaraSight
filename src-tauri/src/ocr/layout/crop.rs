use image::{Rgb, RgbImage};

use super::{LayoutBox, LayoutError, PageWarpParams};

const MIN_VLM_CROP_EDGE: u32 = 28;

pub fn crop_region(img: &RgbImage, bbox: [i32; 4], pad_px: i32) -> Result<RgbImage, LayoutError> {
    let w = i32::try_from(img.width()).unwrap_or(i32::MAX);
    let h = i32::try_from(img.height()).unwrap_or(i32::MAX);
    let [x1, y1, x2, y2] = bbox;
    if w == 0 || h == 0 || x2 <= x1 || y2 <= y1 {
        return Err(LayoutError::InvalidCrop(bbox, img.width(), img.height()));
    }
    // Reject boxes that do not intersect the image canvas before applying padding.
    if x2 <= 0 || y2 <= 0 || x1 >= w || y1 >= h {
        return Err(LayoutError::InvalidCrop(bbox, img.width(), img.height()));
    }
    let pad = pad_px.max(0);
    let cx1 = x1.saturating_sub(pad).clamp(0, w);
    let cy1 = y1.saturating_sub(pad).clamp(0, h);
    let cx2 = x2.saturating_add(pad).clamp(0, w);
    let cy2 = y2.saturating_add(pad).clamp(0, h);
    if cx2 <= cx1 || cy2 <= cy1 {
        return Err(LayoutError::InvalidCrop(bbox, img.width(), img.height()));
    }
    Ok(image::imageops::crop_imm(
        img,
        cx1 as u32,
        cy1 as u32,
        (cx2 - cx1) as u32,
        (cy2 - cy1) as u32,
    )
    .to_image())
}

pub fn crop_layout_region(
    img: &RgbImage,
    region: &LayoutBox,
    _warp: Option<&PageWarpParams>,
    pad_px: i32,
) -> Result<RgbImage, LayoutError> {
    let cropped = crop_region(img, region.bbox, pad_px)?;
    let (w, h) = cropped.dimensions();
    if w >= MIN_VLM_CROP_EDGE && h >= MIN_VLM_CROP_EDGE {
        return Ok(cropped);
    }
    let out_w = w.max(MIN_VLM_CROP_EDGE);
    let out_h = h.max(MIN_VLM_CROP_EDGE);
    let mut canvas = RgbImage::from_pixel(out_w, out_h, Rgb([255, 255, 255]));
    image::imageops::replace(
        &mut canvas,
        &cropped,
        i64::from((out_w - w) / 2),
        i64::from((out_h - h) / 2),
    );
    Ok(canvas)
}

pub fn is_blank_page(img: &RgbImage, std_threshold: f64) -> bool {
    let total = (img.width() as usize) * (img.height() as usize);
    if total == 0 {
        return true;
    }
    let mut sum = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    for p in img.pixels() {
        // ITU-R BT.601 luma matching Pillow's convert("L")
        let luma = 0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]);
        sum += luma;
        sum_sq += luma * luma;
    }
    let n = total as f64;
    let mean = sum / n;
    let var = (sum_sq / n - mean * mean).max(0.0);
    var.sqrt() < std_threshold
}
