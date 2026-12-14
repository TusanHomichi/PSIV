//! Reusable straight-alpha RGBA8 + conservative-coverage render plane for
//! [`super::FieldCanvas`].

use crate::frame::{Coverage, FieldTarget, HEIGHT, Layer, Rect, WIDTH};
use crate::surface::over;

#[derive(Default)]
pub(super) struct RgbaPlane {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) rgba: Vec<u8>,
    covered: Vec<bool>,
}

impl RgbaPlane {
    pub(super) fn resize_clear(&mut self, width: usize, height: usize) {
        self.width = width;
        self.height = height;
        let pixels = width * height;
        self.rgba.resize(pixels * 4, 0);
        self.rgba.fill(0);
        self.covered.resize(pixels, false);
        self.covered.fill(false);
    }

    pub(super) fn clear_empty(&mut self) {
        self.width = 0;
        self.height = 0;
        self.rgba.clear();
        self.covered.clear();
    }

    pub(super) fn clear_and_shrink(&mut self) {
        self.clear_empty();
        self.rgba.shrink_to_fit();
        self.covered.shrink_to_fit();
    }

    pub(super) fn clear_coverage(&mut self) {
        self.covered.fill(false);
    }

    pub(super) fn copy_from(&mut self, src: &Self) {
        self.width = src.width;
        self.height = src.height;
        self.rgba.resize(src.rgba.len(), 0);
        self.rgba.copy_from_slice(&src.rgba);
        self.covered.resize(src.covered.len(), false);
        self.covered.copy_from_slice(&src.covered);
    }

    pub(super) fn byte_size(&self) -> usize {
        self.rgba.capacity() + self.covered.capacity()
    }

    pub(super) fn pixel_rgba(&self, x: usize, y: usize) -> Option<[u8; 4]> {
        (x < self.width && y < self.height).then(|| {
            let at = (y * self.width + x) * 4;
            [
                self.rgba[at],
                self.rgba[at + 1],
                self.rgba[at + 2],
                self.rgba[at + 3],
            ]
        })
    }

    pub(super) fn pixel(&self, x: usize, y: usize) -> Option<[u8; 3]> {
        (x < self.width && y < self.height).then(|| {
            let index = y * self.width + x;
            if self.covered[index] {
                let at = index * 4;
                [self.rgba[at], self.rgba[at + 1], self.rgba[at + 2]]
            } else {
                [0, 0, 0]
            }
        })
    }

    pub(super) fn rgb(&self) -> Vec<u8> {
        let mut out = vec![0; self.width * self.height * 3];
        for (index, (&covered, pixel)) in self
            .covered
            .iter()
            .zip(self.rgba.as_chunks::<4>().0)
            .enumerate()
        {
            if covered {
                out[index * 3..index * 3 + 3].copy_from_slice(&pixel[..3]);
            }
        }
        out
    }

    pub(super) fn covered(&self, region: Rect) -> Result<(), Coverage> {
        let inside = |start: i32, length: i32, limit: usize| {
            usize::try_from(start).is_ok_and(|start| {
                usize::try_from(length).is_ok_and(|length| {
                    length > 0 && start.checked_add(length).is_some_and(|end| end <= limit)
                })
            })
        };
        if !inside(region.x, region.width, self.width)
            || !inside(region.y, region.height, self.height)
        {
            return Err(Coverage::Outside(region));
        }
        let (x0, y0) = (region.x as usize, region.y as usize);
        for y in y0..y0 + region.height as usize {
            for x in x0..x0 + region.width as usize {
                if !self.covered[y * self.width + x] {
                    return Err(Coverage::Uncovered { x, y });
                }
            }
        }
        Ok(())
    }

    pub(super) fn to_layer(&self) -> Option<Layer> {
        if self.width != WIDTH || self.height != HEIGHT {
            return None;
        }
        let mut layer = Layer::new();
        for (index, (&covered, pixel)) in self
            .covered
            .iter()
            .zip(self.rgba.as_chunks::<4>().0)
            .enumerate()
        {
            if covered {
                layer.put(
                    (index % WIDTH) as i32,
                    (index / WIDTH) as i32,
                    [pixel[0], pixel[1], pixel[2]],
                );
            }
        }
        Some(layer)
    }
}

impl FieldTarget for RgbaPlane {
    fn width(&self) -> usize {
        self.width
    }

    fn height(&self) -> usize {
        self.height
    }

    fn put_rgb(&mut self, x: i32, y: i32, [r, g, b]: [u8; 3]) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x >= self.width || y >= self.height {
            return;
        }
        let index = y * self.width + x;
        let at = index * 4;
        self.rgba[at..at + 4].copy_from_slice(&[r, g, b, 255]);
        self.covered[index] = true;
    }

    fn put_rgb_uncovered(&mut self, x: i32, y: i32, [r, g, b]: [u8; 3]) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x >= self.width || y >= self.height {
            return;
        }
        let index = y * self.width + x;
        let at = index * 4;
        self.rgba[at..at + 4].copy_from_slice(&[r, g, b, 255]);
        self.covered[index] = false;
    }

    fn put_rgba(&mut self, x: i32, y: i32, pixel: [u8; 4]) {
        if pixel[3] == 0 {
            return;
        }
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x >= self.width || y >= self.height {
            return;
        }
        let index = y * self.width + x;
        let at = index * 4;
        if pixel[3] == 255 {
            self.rgba[at..at + 4].copy_from_slice(&pixel);
            self.covered[index] = true;
        } else {
            let mut dst = [
                self.rgba[at],
                self.rgba[at + 1],
                self.rgba[at + 2],
                self.rgba[at + 3],
            ];
            over(&mut dst, pixel);
            self.rgba[at..at + 4].copy_from_slice(&dst);
            self.covered[index] = false;
        }
    }

    fn uncover(&mut self, x: i32, y: i32) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x >= self.width || y >= self.height {
            return;
        }
        let index = y * self.width + x;
        self.rgba[index * 4..index * 4 + 4].fill(0);
        self.covered[index] = false;
    }

    fn mark_uncovered(&mut self, x: i32, y: i32) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x >= self.width || y >= self.height {
            return;
        }
        self.covered[y * self.width + x] = false;
    }
}
