//! Shared annotation (whiteboard) state and frame compositor.

use std::sync::{Arc, RwLock};

use crate::protocol::{WhiteboardPoint, WhiteboardStroke};

const MAX_STROKES: usize = 512;
const MAX_POINTS: usize = 50_000;
const MAX_STROKE_POINTS: usize = 4096;

/// 把一条笔迹夹到存储/广播允许的范围内。
pub(crate) fn normalize_stroke(stroke: &mut WhiteboardStroke) {
    stroke.points.truncate(MAX_STROKE_POINTS);
    stroke.width = stroke.width.clamp(0.0005, 0.05);
}

pub type WhiteboardHandle = Arc<RwLock<WhiteboardState>>;

#[derive(Debug, Default)]
pub struct WhiteboardState {
    pub strokes: Vec<WhiteboardStroke>,
    pub visible: bool,
}

impl WhiteboardState {
    pub fn add_stroke(&mut self, mut stroke: WhiteboardStroke) {
        normalize_stroke(&mut stroke);
        if stroke.points.is_empty() {
            return;
        }
        let mut total: usize = self.strokes.iter().map(|item| item.points.len()).sum();
        while total + stroke.points.len() > MAX_POINTS && !self.strokes.is_empty() {
            let removed = self.strokes.remove(0);
            total = total.saturating_sub(removed.points.len());
        }
        if self.strokes.len() >= MAX_STROKES {
            self.strokes.remove(0);
        }
        self.strokes.push(stroke);
    }

    pub fn clear(&mut self) {
        self.strokes.clear();
    }

    pub fn undo(&mut self) {
        self.strokes.pop();
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }
}

/// Blend every visible stroke into a tightly packed RGB frame.
pub fn composite(rgb: &mut [u8], width: u32, height: u32, board: &WhiteboardHandle) {
    let width = width as usize;
    let height = height as usize;
    if width == 0 || height == 0 || rgb.len() < width * height * 3 {
        return;
    }
    let Ok(board) = board.read() else {
        return;
    };
    if !board.visible {
        return;
    }
    for stroke in &board.strokes {
        draw_stroke(rgb, width, height, stroke);
    }
}

fn draw_stroke(rgb: &mut [u8], width: usize, height: usize, stroke: &WhiteboardStroke) {
    let color = [
        ((stroke.color >> 16) & 0xff) as u8,
        ((stroke.color >> 8) & 0xff) as u8,
        (stroke.color & 0xff) as u8,
    ];
    let pen = (stroke.width.clamp(0.0005, 0.05) * width.min(height) as f32 * 0.5).max(0.5);
    let radius = pen.ceil() as i32;
    if stroke.points.len() == 1 {
        let point = pixel(stroke.points[0], width, height);
        draw_dot(rgb, width, height, point, radius, color);
        return;
    }
    for pair in stroke.points.windows(2) {
        let start = pixel(pair[0], width, height);
        let end = pixel(pair[1], width, height);
        draw_segment(rgb, width, height, start, end, radius, color);
    }
}

fn pixel(point: WhiteboardPoint, width: usize, height: usize) -> (i32, i32) {
    (
        (point.x.clamp(0.0, 1.0) * (width.saturating_sub(1)) as f32).round() as i32,
        (point.y.clamp(0.0, 1.0) * (height.saturating_sub(1)) as f32).round() as i32,
    )
}

fn draw_segment(
    rgb: &mut [u8],
    width: usize,
    height: usize,
    start: (i32, i32),
    end: (i32, i32),
    radius: i32,
    color: [u8; 3],
) {
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    let steps = ((dx * dx + dy * dy) as f64).sqrt().ceil() as i32;
    for step in 0..=steps.max(1) {
        let ratio = step as f32 / steps.max(1) as f32;
        let x = start.0 + (dx as f32 * ratio).round() as i32;
        let y = start.1 + (dy as f32 * ratio).round() as i32;
        draw_dot(rgb, width, height, (x, y), radius, color);
    }
}

fn draw_dot(
    rgb: &mut [u8],
    width: usize,
    height: usize,
    center: (i32, i32),
    radius: i32,
    color: [u8; 3],
) {
    let radius = radius.max(1);
    let radius_sq = radius * radius;
    for y in (center.1 - radius)..=(center.1 + radius) {
        if y < 0 || y >= height as i32 {
            continue;
        }
        for x in (center.0 - radius)..=(center.0 + radius) {
            if x < 0 || x >= width as i32 {
                continue;
            }
            let dx = x - center.0;
            let dy = y - center.1;
            if dx * dx + dy * dy > radius_sq {
                continue;
            }
            let offset = (y as usize * width + x as usize) * 3;
            rgb[offset] = color[0];
            rgb[offset + 1] = color[1];
            rgb[offset + 2] = color[2];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composites_a_stroke_into_rgb() {
        let board = Arc::new(RwLock::new(WhiteboardState {
            strokes: vec![WhiteboardStroke {
                color: 0xff0000,
                width: 0.02,
                points: vec![
                    WhiteboardPoint { x: 0.0, y: 0.5 },
                    WhiteboardPoint { x: 1.0, y: 0.5 },
                ],
            }],
            visible: true,
        }));
        let mut rgb = vec![0u8; 32 * 32 * 3];
        composite(&mut rgb, 32, 32, &board);
        assert!(rgb.chunks_exact(3).any(|pixel| pixel == [255, 0, 0]));
    }

    #[test]
    fn hidden_board_does_not_change_pixels() {
        let board = Arc::new(RwLock::new(WhiteboardState {
            strokes: vec![WhiteboardStroke {
                color: 0xff0000,
                width: 0.02,
                points: vec![WhiteboardPoint { x: 0.5, y: 0.5 }],
            }],
            visible: false,
        }));
        let mut rgb = vec![7u8; 16 * 16 * 3];
        composite(&mut rgb, 16, 16, &board);
        assert!(rgb.iter().all(|byte| *byte == 7));
    }

    #[test]
    fn limits_and_undo() {
        let mut board = WhiteboardState::default();
        board.add_stroke(WhiteboardStroke {
            color: 0,
            width: 0.01,
            points: vec![WhiteboardPoint { x: 0.1, y: 0.1 }],
        });
        assert_eq!(board.strokes.len(), 1);
        board.undo();
        assert!(board.strokes.is_empty());
    }
}
