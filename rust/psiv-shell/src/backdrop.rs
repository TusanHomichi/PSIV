//! Procedural 16-bit Algo starfield/planet texture shared between
//! `psiv-godot` and the Bevy windowed host (`AlgoStarfield` pillarbox).

/// Pixel width of the procedural Algo starfield texture.
pub const STARFIELD_WIDTH: u32 = 320;

/// Pixel height of the procedural Algo starfield texture.
pub const STARFIELD_HEIGHT: u32 = 200;

/// Generates the deterministic 320x200 RGBA8 Algo starfield/nebula/moon/planet
/// texture shared by setup backdrops and `AlgoStarfield` pillarbox borders.
#[must_use]
pub fn build_algo_starfield_rgba() -> Vec<u8> {
    let w = STARFIELD_WIDTH as i32;
    let h = STARFIELD_HEIGHT as i32;
    let mut data = vec![0_u8; (w * h * 4) as usize];

    let planet_cx = w as f32 * 0.90;
    let planet_cy = h as f32 * 1.24;
    let planet_r = h as f32 * 0.62;
    let moon_cx = w as f32 * 0.13;
    let moon_cy = h as f32 * 0.21;
    let moon_r = 13.0_f32;
    let star_cx = w as f32 * 0.86;
    let star_cy = h as f32 * 0.20;

    for y in 0..h {
        let fy = y as f32;
        let ny = fy / h as f32;
        for x in 0..w {
            let fx = x as f32;
            let nx = fx / w as f32;
            let checker = (x + y) & 1 == 0;
            let sparse = (x & 1 == 0) && (y & 1 == 0);

            let band_center = 0.24 + 0.44 * nx + 0.06 * (nx * std::f32::consts::TAU).sin();
            let dist = ((ny - band_center) * 2.1).abs();
            let mut rgb: [u8; 3] = if dist < 0.14 {
                if checker { [18, 42, 108] } else { [13, 33, 92] }
            } else if dist < 0.26 {
                if checker { [13, 32, 88] } else { [9, 23, 68] }
            } else if dist < 0.40 {
                if checker { [8, 20, 60] } else { [5, 13, 42] }
            } else if dist < 0.56 {
                if sparse { [6, 14, 44] } else { [3, 6, 20] }
            } else {
                [3, 5, 16]
            };

            let sdx = (fx - star_cx).abs();
            let sdy = (fy - star_cy).abs();
            let sd = (sdx * sdx + sdy * sdy).sqrt();
            if sd <= 2.2 {
                rgb = [252, 238, 178];
            } else if (sdx <= 0.6 && sdy <= 9.0) || (sdy <= 0.6 && sdx <= 9.0) {
                if checker || sd <= 5.0 {
                    rgb = [228, 184, 92];
                }
            } else if sd <= 8.5 {
                if checker {
                    rgb = [88, 66, 48];
                }
            } else if sd <= 15.0 && sparse {
                rgb = [34, 28, 46];
            }

            let mdx = fx - moon_cx;
            let mdy = fy - moon_cy;
            let md = (mdx * mdx + mdy * mdy).sqrt();
            if md <= moon_r + 1.5 {
                let shade = (mdx * 0.7 - mdy * 0.7) / moon_r;
                if md > moon_r {
                    if checker {
                        rgb = [40, 88, 128];
                    }
                } else if shade > 0.35 {
                    rgb = if checker {
                        [132, 190, 212]
                    } else {
                        [98, 152, 188]
                    };
                } else if shade > -0.15 {
                    rgb = if checker {
                        [66, 114, 162]
                    } else {
                        [46, 84, 134]
                    };
                } else {
                    rgb = if checker { [24, 46, 88] } else { [14, 28, 60] };
                }
            }

            let pdx = fx - planet_cx;
            let pdy = fy - planet_cy;
            let pd = (pdx * pdx + pdy * pdy).sqrt();
            if pd <= planet_r + 3.0 {
                let band = ((fx * 0.06 + fy * 0.11).sin() * 0.5 + 0.5) > 0.55;
                if pd > planet_r {
                    if checker {
                        rgb = [46, 164, 174];
                    }
                } else if pd > planet_r - 3.0 {
                    rgb = [98, 224, 216];
                } else if pd > planet_r - 8.5 {
                    rgb = if checker {
                        [42, 152, 168]
                    } else {
                        [26, 108, 142]
                    };
                } else if pd > planet_r - 22.0 {
                    rgb = if band && checker {
                        [30, 112, 140]
                    } else if checker {
                        [18, 78, 116]
                    } else {
                        [12, 54, 94]
                    };
                } else {
                    rgb = if band && checker {
                        [16, 62, 98]
                    } else if checker {
                        [10, 38, 74]
                    } else {
                        [7, 26, 56]
                    };
                }
            }

            let idx = ((y * w + x) * 4) as usize;
            data[idx] = rgb[0];
            data[idx + 1] = rgb[1];
            data[idx + 2] = rgb[2];
            data[idx + 3] = 255;
        }
    }

    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starfield_rgba_is_deterministic_opaque_and_matches_expected_features() {
        let a = build_algo_starfield_rgba();
        let b = build_algo_starfield_rgba();
        assert_eq!(a.len(), (STARFIELD_WIDTH * STARFIELD_HEIGHT * 4) as usize);
        assert_eq!(a, b);
        assert!(a.as_chunks::<4>().0.iter().all(|px| px[3] == 255));

        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let idx = ((y * STARFIELD_WIDTH + x) * 4) as usize;
            [a[idx], a[idx + 1], a[idx + 2], a[idx + 3]]
        };

        assert_eq!(pixel(0, STARFIELD_HEIGHT - 1), [3, 5, 16, 255]);
        assert_eq!(pixel(275, 40), [252, 238, 178, 255]);
    }
}
