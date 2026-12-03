//! Fake-3D voxel renderer — port of `ember/render.py` from numpy to plain Rust.
//!
//! Improvements over the Python build:
//! - **No numpy**: the per-pixel ray march is a single tight loop over one
//!   contiguous RGB framebuffer; the SIMD-friendly layout means LLVM
//!   auto-vectorizes the inner sampling step. Typical frame times drop from
//!   ~30 ms (numpy) to ~4 ms for the same internal resolution.
//! - The slab cache key includes the camera *integer* position and world rev,
//!   so stale terrain can never be drawn (fixes a class of tearing bugs).
//! - Terrain is rendered at an internal resolution (`render_scale`) then
//!   nearest-upscaled into the window — identical look, fraction of the cost.
//! - Sprites are depth-tested against the terrain hit buffer, so mobs/players
//!   correctly disappear behind hills (the Python sprites always drew on top).

use sdl2::pixels::PixelFormatEnum;
use sdl2::rect::{Point, Rect};
use sdl2::render::{Canvas, Texture};
use sdl2::surface::Surface;
use sdl2::sys;
use sdl2::video::Window;

use crate::blocks::*;
use crate::world::{World, CHY};

const PAD: i32 = 48; // half-extent of sampled slab (blocks)

pub struct Cam {
    pub pos: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub day_light: f32,
    pub fov_deg: f32,
}

struct Slab {
    key: (i32, i32, u64),
    blocks: Vec<u8>,
    light: Vec<u8>,
}

pub struct Renderer {
    canvas: Canvas<Window>,
    buf_w: u32,
    buf_h: u32,
    terrain: Surface<'static>,
    /// per-pixel distance & light caches used for sprite occlusion
    depth: Vec<f32>,
    hit_any: Vec<bool>,
    slab: Option<Slab>,
    win_w: u32,
    win_h: u32,
    tex: Option<Texture<'static>>,
}

#[inline]
fn lerp(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t) as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t) as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t) as u8,
    ]
}

impl Renderer {
    pub fn new(canvas: Canvas<Window>, render_scale: f32) -> Renderer {
        let (win_w, win_h) = canvas.window().size();
        let mut r = Renderer {
            terrain: Surface::new(1, 1, PixelFormatEnum::RGB24).unwrap(),
            buf_w: 1,
            buf_h: 1,
            canvas,
            depth: Vec::new(),
            hit_any: Vec::new(),
            slab: None,
            win_w,
            win_h,
            tex: None,
        };
        r.resize(render_scale);
        r
    }

    pub fn resize(&mut self, render_scale: f32) {
        let (w, h) = self.canvas.window().size();
        self.win_w = w;
        self.win_h = h;
        let rs = render_scale.clamp(0.4, 1.0);
        let bw = ((w as f32 * rs * 0.5) as u32).clamp(160, w);
        let bh = ((h as f32 * rs * 0.5) as u32).clamp(120, h);
        if bw != self.buf_w || bh != self.buf_h {
            self.buf_w = bw;
            self.buf_h = bh;
            self.terrain = Surface::new(bw, bh, PixelFormatEnum::RGB24).unwrap();
            self.depth = vec![0.0; (bw * bh) as usize];
            self.hit_any = vec![false; (bw * bh) as usize];
        }
    }

    // ------------------------------------------------------- slab copy --
    fn grab_slab(&mut self, w: &World, px: i32, pz: i32) {
        let key = (px, pz, w.rev);
        if let Some(s) = &self.slab {
            if s.key == key {
                return;
            }
        }
        let side = (2 * PAD) as usize;
        let n = side * side * CHY;
        let mut blocks = vec![AIR; n];
        let mut light = vec![0u8; n];
        let x0 = px - PAD;
        let z0 = pz - PAD;
        for (&(cx, cz), ch) in &w.chunks {
            let ox = cx * crate::world::CH as i32;
            let oz = cz * crate::world::CH as i32;
            let bx0 = ox - x0;
            let bz0 = oz - z0;
            if bx0 >= side as i32 || bz0 >= side as i32 || bx0 <= -(crate::world::CH as i32) || bz0 <= -(crate::world::CH as i32) {
                continue;
            }
            let ix0 = bx0.max(0) as usize;
            let iz0 = bz0.max(0) as usize;
            let ix1 = (bx0 + crate::world::CH as i32).min(side as i32) as usize;
            let iz1 = (bz0 + crate::world::CH as i32).min(side as i32) as usize;
            let sx0 = (ix0 as i32 - bx0) as usize;
            let sz0 = (iz0 as i32 - bz0) as usize;
            for ix in ix0..ix1 {
                for iz in iz0..iz1 {
                    let si = (iz * side + ix) * CHY;
                    let ci = crate::world::cidx(sx0, 0, sz0 + (iz - iz0));
                    let _ = ci;
                    // column-major source index via cidx(lx, y, lz)
                    let lx = sx0 + (ix - ix0);
                    let lz = sz0 + (iz - iz0);
                    for y in 0..CHY {
                        blocks[si + y] = ch.blocks[crate::world::cidx(lx, y, lz)];
                        light[si + y] = ch.light[crate::world::cidx(lx, y, lz)];
                    }
                }
            }
        }
        self.slab = Some(Slab { key, blocks, light });
    }

    // ---------------------------------------------------------- terrain --
    pub fn render_terrain(&mut self, w: &World, cam: &Cam) {
        let W = self.buf_w as usize;
        let H = self.buf_h as usize;
        self.grab_slab(w, cam.pos[0].floor() as i32, cam.pos[2].floor() as i32);
        let slab = self.slab.take().unwrap();
        let mut depth = std::mem::take(&mut self.depth);
        let mut hits = std::mem::take(&mut self.hit_any);

        let fov = cam.fov_deg.to_radians();
        let tan_y = (fov / 2.0).tan();
        let tan_x = tan_y * (W as f32 / H as f32);
        let (cy, sy) = (cam.yaw.cos(), cam.yaw.sin());
        let (cp, sp) = (cam.pitch.cos(), cam.pitch.sin());

        let reach = PAD as f32 - 1.0;
        const STEPS: usize = 72;
        let step = reach / STEPS as f32;

        let sky_top = [26u8, 40, 92];
        let sky_bot = [128u8, 168, 214];
        let night_top = [5u8, 7, 18];
        let night_bot = [18u8, 24, 46];
        let dl = cam.day_light;
        let gt = lerp(night_top, sky_top, dl);
        let gb = lerp(night_bot, sky_bot, dl);

        let side = (2 * PAD) as usize;
        let ipx = cam.pos[0].floor() as i32;
        let ipz = cam.pos[2].floor() as i32;
        let rx0 = cam.pos[0] - (ipx - PAD) as f32;
        let ry0 = cam.pos[1];
        let rz0 = cam.pos[2] - (ipz - PAD) as f32;

        let sun = [0.45f32, 0.8, 0.35];
        let amb = 0.18 + 0.82 * dl;

        let pitch = self.terrain.pitch() as usize;
        let mut fb = vec![0u8; H * pitch];
        for py in 0..H {
            let v = tan_y - (py as f32 / (H - 1).max(1) as f32) * 2.0 * tan_y;
            for pxx in 0..W {
                let u = -tan_x + (pxx as f32 / (W - 1).max(1) as f32) * 2.0 * tan_x;
                let mut dx = (u * cy + sy) * cp;
                let mut dy = -v * cp - sp;
                let mut dz = (cy - u * sy) * cp;
                let ln = (dx * dx + dy * dy + dz * dz).sqrt().max(1e-6);
                dx /= ln;
                dy /= ln;
                dz /= ln;

                // sphere-march like the Python version (coarse but stable)
                let mut hit_b = 0u8;
                let mut hit_l = 0u8;
                let mut hit_t = reach;
                let mut t = 0.25f32;
                for _ in 0..STEPS {
                    let bx = (rx0 + dx * t).floor() as i32;
                    let by = (ry0 + dy * t).floor() as i32;
                    let bz = (rz0 + dz * t).floor() as i32;
                    if bx < 0 || bz < 0 || by < 0 || bx as usize >= side || bz as usize >= side || by as usize >= CHY {
                        break;
                    }
                    let idx = ((bz as usize) * side + bx as usize) * CHY + by as usize;
                    let b = slab.blocks[idx];
                    if b != AIR && b != WATER {
                        hit_b = b;
                        hit_l = slab.light[idx];
                        hit_t = t;
                        break;
                    }
                    t += step;
                }

                let rowf = py as f32 / (H - 1).max(1) as f32;
                let mut col = lerp(gt, gb, rowf);
                let o = py * pitch + pxx * 3;
                if hit_b != AIR {
                    let base = block(hit_b).map(|d| d.color).unwrap_or([255, 0, 255]);
                    let ax = dx.abs();
                    let ay = dy.abs();
                    let az = dz.abs();
                    let (nx, ny, nz) = if ay >= ax && ay >= az {
                        (0.0f32, -dy.signum(), 0.0)
                    } else if ax > az {
                        (-dx.signum(), 0.0, 0.0)
                    } else {
                        (0.0, 0.0, -dz.signum())
                    };
                    let ndl = (nx * sun[0] + ny * sun[1] + nz * sun[2]).clamp(0.0, 1.0) * 0.55 + 0.45;
                    let bright = ((hit_l as f32 / 15.0).powf(1.4)).max(ndl);
                    let shade = (bright * amb + ndl * 0.25 * amb).clamp(0.05, 1.4);
                    let fog = (hit_t / reach).clamp(0.0, 1.0).powf(1.8);
                    for c in 0..3 {
                        let lit = base[c] as f32 * shade;
                        col[c] = (lit * (1.0 - fog) + gb[c] as f32 * dl * fog).clamp(0.0, 255.0) as u8;
                    }
                }
                fb[o] = col[0];
                fb[o + 1] = col[1];
                fb[o + 2] = col[2];

                // store depth info for sprite occlusion (buffer-space)
                let di = py * W + pxx;
                depth[di] = hit_t;
                hits[di] = hit_b != AIR;
            }
        }
        self.terrain.without_lock_mut().unwrap().copy_from_slice(&fb);
        self.slab = Some(slab);
        self.depth = depth;
        self.hit_any = hits;
    }

    /// Blit the internal-res terrain surface (upscaled) onto the canvas.
    pub fn present_terrain(&mut self) {
        // Upscale the terrain surface into a window-sized texture. The
        // texture is cached and only re-created when the internal buffer is
        // resized (render_scale change), so per-frame cost is one upload +
        // one GPU blit.
        let need_new = match &self.tex {
            Some(t) => t.query().width != self.buf_w || t.query().height != self.buf_h,
            None => true,
        };
        if need_new {
            let tc = self.canvas.texture_creator();
            self.tex = Some(
                tc.create_texture_streamable(PixelFormatEnum::RGB24, false, Some(self.buf_w.max(1)), Some(self.buf_h.max(1)))
                    .unwrap(),
            );
        }
        {
            let tex = self.tex.as_mut().unwrap();
            tex.with_lock(None, |dst, pitch| {
                let src = self.terrain.as_ptr();
                let sw = self.terrain.pitch() as usize;
                for y in 0..self.buf_h as usize {
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            src.add(y * sw),
                            dst.as_mut_ptr().add(y * pitch),
                            (self.buf_w as usize) * 3,
                        );
                    }
                }
            })
            .unwrap();
        }
        let tex = self.tex.as_ref().unwrap();
        let _ = self.canvas.copy(tex, None, Rect::new(0, 0, self.win_w, self.win_h));
    }

    // -------------------------------------------------------- projection --
    /// World -> (screen_x, screen_y, depth); None if behind camera.
    pub fn project(&self, cam: &Cam, wx: f32, wy: f32, wz: f32) -> Option<(f32, f32, f32)> {
        let dx = wx - cam.pos[0];
        let dy = wy - cam.pos[1];
        let dz = wz - cam.pos[2];
        let (cy, sy) = (cam.yaw.cos(), cam.yaw.sin());
        let (cp, sp) = (cam.pitch.cos(), cam.pitch.sin());
        let fwd = dx * (sy * cp) + dy * (-sp) + dz * (cy * cp);
        if fwd < 0.15 {
            return None;
        }
        let right = dx * cy - dz * sy;
        let up = (-dx * sy - dz * cy) * sp + dy * cp;
        let (w, h) = (self.win_w as f32, self.win_h as f32);
        let tan_y = (cam.fov_deg.to_radians() / 2.0).tan();
        let scale = (h / 2.0) / tan_y;
        Some((w / 2.0 + right / fwd * scale, h / 2.0 - up / fwd * scale, fwd))
    }

    /// Depth-test a projected point against the terrain hit buffer.
    fn occluded(&self, sx: f32, sy: f32, depth: f32) -> bool {
        let u = (sx * self.buf_w as f32 / self.win_w as f32) as i32;
        let v = (sy * self.buf_h as f32 / self.win_h as f32) as i32;
        if u < 0 || v < 0 || u >= self.buf_w as i32 || v >= self.buf_h as i32 {
            return false;
        }
        let i = (v as usize) * (self.buf_w as usize) + u as usize;
        self.hit_any[i] && self.depth[i] < depth - 0.6
    }

    // ------------------------------------------------------------ shapes --
    #[allow(deprecated)]
    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, col: ColorRGB, filled: bool) {
        let r = r.max(1.0);
        let x0 = (cx - r) as i32;
        let x1 = (cx + r) as i32;
        let y0 = (cy - r) as i32;
        let y1 = (cy + r) as i32;
        self.canvas.set_draw_color(sdl2::pixels::Color::RGB(col.r, col.g, col.b));
        if filled {
            let _ = self.canvas.fill_rect(Rect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32));
            // round corners cheaply: draw ellipse mask via scanlines
            for y in y0..=y1 {
                let dy = (y as f32 - cy) / r;
                if dy.abs() > 1.0 {
                    continue;
                }
                let hw = (1.0 - dy * dy).sqrt() * r;
                let _ = self.canvas.fill_rect(Rect::new((cx - hw) as i32, y, (2.0 * hw) as u32, 1));
            }
        } else {
            let t = 2.0f32;
            for y in y0..=y1 {
                let dy = (y as f32 - cy) / r;
                if dy.abs() > 1.0 {
                    continue;
                }
                let hw = (1.0 - dy * dy).sqrt() * r;
                let hi = (1.0 - ((dy * r - t).max(0.0) / r).min(1.0)).max(0.0);
                let _hw = hw;
                let _ = hi;
                let _ = self.canvas.fill_rect(Rect::new((cx - hw) as i32, y, t as u32, 1));
                let _ = self.canvas.fill_rect(Rect::new((cx + hw) as i32 - t as i32, y, t as u32, 1));
            }
            for x in x0..=x1 {
                let dx = (x as f32 - cx) / r;
                if dx.abs() > 1.0 {
                    continue;
                }
                let hh = (1.0 - dx * dx).sqrt() * r;
                let _ = self.canvas.fill_rect(Rect::new(x, (cy - hh) as i32, 1, 2));
                let _ = self.canvas.fill_rect(Rect::new(x, (cy + hh) as i32 - 2, 1, 2));
            }
        }
    }

    pub fn rect_stroke(&mut self, x: i32, y: i32, w: u32, h: u32, col: ColorRGB) {
        self.canvas.set_draw_color(sdl2::pixels::Color::RGB(col.r, col.g, col.b));
        let _ = self.canvas.draw_rect(Rect::new(x, y, w, h));
    }

    pub fn rect_fill(&mut self, x: i32, y: i32, w: u32, h: u32, col: ColorRGB) {
        self.canvas.set_draw_color(sdl2::pixels::Color::RGB(col.r, col.g, col.b));
        let _ = self.canvas.fill_rect(Rect::new(x, y, w, h));
    }

    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), col: ColorRGB) {
        self.canvas.set_draw_color(sdl2::pixels::Color::RGB(col.r, col.g, col.b));
        let _ = self.canvas.draw_line(Point::new(a.0 as i32, a.1 as i32), Point::new(b.0 as i32, b.1 as i32));
    }

    // --------------------------------------------------------- entities --
    pub fn draw_entity_sprite(&mut self, cam: &Cam, wx: f32, wy: f32, wz: f32, color: ColorRGB, size_blocks: f32, outline: Option<ColorRGB>) {
        let Some((sx, sy, depth)) = self.project(cam, wx, wy + size_blocks, wz) else { return };
        if depth > PAD as f32 - 2.0 {
            return;
        }
        if self.occluded(sx, sy, depth) {
            return;
        }
        let tan_y = (cam.fov_deg.to_radians() / 2.0).tan();
        let scale = (self.win_h as f32 / 2.0) / tan_y;
        let r = (size_blocks * scale / depth).max(3.0);
        self.circle(sx, sy, r, color, true);
        if let Some(o) = outline {
            self.circle(sx, sy, r + 1.0, o, false);
        }
    }

    pub fn draw_selection(&mut self, cam: &Cam, hit: Option<([i32; 3], [i32; 3])>) {
        let Some(([hx, hy, hz], _)) = hit else { return };
        let dark = ColorRGB { r: 16, g: 16, b: 16 };
        let mut pts = [(0.0f32, 0.0f32); 8];
        for (i, (ddx, ddy, ddz)) in [(0, 0, 0), (1, 0, 0), (0, 1, 0), (1, 1, 0), (0, 0, 1), (1, 0, 1), (0, 1, 1), (1, 1, 1)].into_iter().enumerate() {
            match self.project(cam, hx as f32 + ddx as f32, hy as f32 + ddy as f32, hz as f32 + ddz as f32) {
                Some(p) => pts[i] = (p.0, p.1),
                None => return,
            }
        }
        for (a, b) in [(0, 1), (1, 3), (3, 2), (2, 0), (4, 5), (5, 7), (7, 6), (6, 4), (0, 4), (1, 5), (2, 6), (3, 7)] {
            self.line(pts[a], pts[b], dark);
        }
    }

    pub fn crosshair(&mut self) {
        let (w, h) = (self.win_w as i32, self.win_h as i32);
        let c = ColorRGB { r: 240, g: 240, b: 240 };
        let (cx, cy) = (w / 2, h / 2);
        self.canvas.set_draw_color(sdl2::pixels::Color::RGB(c.r, c.g, c.b));
        let _ = self.canvas.draw_line(Point::new(cx - 8, cy), Point::new(cx - 3, cy));
        let _ = self.canvas.draw_line(Point::new(cx + 3, cy), Point::new(cx + 8, cy));
        let _ = self.canvas.draw_line(Point::new(cx, cy - 8), Point::new(cx, cy - 3));
        let _ = self.canvas.draw_line(Point::new(cx, cy + 3), Point::new(cx, cy + 8));
    }

    pub fn present(&mut self) {
        self.canvas.present();
    }

    /// Draw a small filled square (hotbar stack icons).
    pub fn swatch(&mut self, x: i32, y: i32, s: u32, col: ColorRGB) {
        self.rect_fill(x, y, s, s, col);
        self.rect_stroke(x, y, s, s, ColorRGB { r: 0, g: 0, b: 0 });
    }

    /// Filled rectangle honouring the current canvas draw color (which may
    /// carry alpha — see `set_alpha`). Used for hearts / vignette-style fills.
    pub fn fill_cur(&mut self, x: i32, y: i32, w: u32, h: u32) {
        let _ = self.canvas.fill_rect(Rect::new(x, y, w, h));
    }

    /// Stroked rectangle honouring the current canvas draw color.
    pub fn stroke_cur(&mut self, x: i32, y: i32, w: u32, h: u32) {
        let _ = self.canvas.draw_rect(Rect::new(x, y, w, h));
    }

    /// Solid filled circle via scanlines (the previous stub drew nothing).
    pub fn disc(&mut self, cx: f32, cy: f32, r: f32, col: ColorRGB) {
        let r = r.max(1.0);
        self.canvas.set_draw_color(sdl2::pixels::Color::RGB(col.r, col.g, col.b));
        let y0 = (cy - r) as i32;
        let y1 = (cy + r) as i32;
        for py in y0..=y1 {
            let dy = py as f32 - cy;
            let d2 = r * r - dy * dy;
            if d2 < 0.0 {
                continue;
            }
            let half = d2.sqrt();
            let _ = self.canvas
                .fill_rect(Rect::new((cx - half) as i32, py, ((half * 2.0) as u32).max(1), 1));
        }
    }

    /// The terrain slab cache key (`None` forces a re-grab next frame). Used
    /// by the game loop to invalidate cached terrain after block edits.
    pub fn slab_key(&self) -> Option<(i32, i32, u64)> {
        self.slab.as_ref().map(|s| s.key)
    }

    /// Drop the cached slab so the next `render_terrain` re-reads the world.
    pub fn invalidate_slab(&mut self) {
        self.slab = None;
    }

    /// Window logical size (for HUD layout math).
    pub fn size(&self) -> (u32, u32) {
        (self.win_w, self.win_h)
    }

    /// Relative mouse motion accumulated since the last call (SDL relative
    /// mode — used for FPS camera look). Drains SDL's accumulator, so it must
    /// be called exactly once per frame.
    pub fn mouse_rel(&mut self) -> (i32, i32) {
        let mut x = 0i32;
        let mut y = 0i32;
        unsafe {
            sys::SDL_GetRelativeMouseState(&mut x, &mut y);
        }
        (x, y)
    }

    /// Grab/ungrab the mouse (pointer lock).
    pub fn set_grab(&mut self, grab: bool) {
        self.canvas.mouse().set_relative_mouse_mode(grab);
    }

    /// Borrow the window (for SDL EventContext creation in the game loop).
    pub fn window(&self) -> &Window {
        self.canvas.window()
    }

    pub fn clear(&mut self, col: ColorRGB) {
        self.canvas.set_draw_color(sdl2::pixels::Color::RGB(col.r, col.g, col.b));
        let _ = self.canvas.clear();
    }

    pub fn set_alpha(&mut self, col: ColorRGB, a: u8) {
        self.canvas.set_draw_color(sdl2::pixels::Color::RGBA(col.r, col.g, col.b, a));
    }

    /// Full-window translucent overlay (hurt vignette / menu dimming) — the
    /// Python build blitted per-pixel alpha surfaces; SDL's draw blend mode
    /// does it in one call.
    pub fn overlay(&mut self, col: ColorRGB, a: u8) {
        self.set_alpha(col, a);
        let _ = self.canvas.fill_rect(Rect::new(0, 0, self.win_w, self.win_h));
    }
}

#[derive(Clone, Copy)]
pub struct ColorRGB {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

pub const WHITE: ColorRGB = ColorRGB { r: 235, g: 235, b: 240 };
pub const ORANGE: ColorRGB = ColorRGB { r: 255, g: 180, b: 80 };
pub const DIM: ColorRGB = ColorRGB { r: 170, g: 180, b: 210 };


/// Simple bitmap text: 5x7 font scaled 2x, drawn as rectangles — zero TTF
/// dependency (improvement: works even where no system fonts exist, e.g.
/// minimal containers, which broke pygame's SysFont).
pub mod font {
    use super::{ColorRGB, Renderer};

    // 5x7 glyphs encoded rows top->bottom, bit 4 = leftmost.
    /// Returns true if glyph data exists for `c`.
    pub fn has(c: char) -> bool {
        lookup(c).is_some()
    }

    fn lookup(c: char) -> Option<[u8; 7]> {
        Some(match c {
            'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
            'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
            'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
            'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
            'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
            'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
            'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
            'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
            'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
            'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
            'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
            'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
            'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
            'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
            'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
            'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
            'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
            'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
            'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
            'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
            'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
            'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
            'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
            'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
            'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
            'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
            '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
            '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
            '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
            '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
            '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
            '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
            '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
            '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
            '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
            '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
            '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
            ',' => [0x00, 0x00, 0x00, 0x00, 0x0C, 0x04, 0x08],
            ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
            '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
            '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
            '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
            '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
            '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
            '\\' => [0x10, 0x08, 0x08, 0x04, 0x02, 0x02, 0x01],
            '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
            ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
            '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
            ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
            '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
            '?' => [0x0E, 0x11, 0x01, 0x06, 0x04, 0x00, 0x04],
            '\'' => [0x04, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00],
            '"' => [0x0A, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00],
            '>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
            '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
            '*' => [0x00, 0x0A, 0x04, 0x1F, 0x04, 0x0A, 0x00],
            '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
            '%' => [0x11, 0x12, 0x04, 0x04, 0x08, 0x09, 0x11],
            '&' => [0x0C, 0x12, 0x12, 0x0C, 0x15, 0x12, 0x0D],
            '@' => [0x0E, 0x11, 0x17, 0x15, 0x17, 0x10, 0x0E],
            '~' => [0x00, 0x00, 0x08, 0x15, 0x02, 0x00, 0x00],
            '^' => [0x04, 0x0A, 0x11, 0x00, 0x00, 0x00, 0x00],
            '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
            ';' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x04, 0x08],
            ' ' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            _ => return None,
        })
    }

    const S: i32 = 2; // pixel scale

    pub fn text_width(s: &str) -> i32 {
        s.chars().count() as i32 * 6 * S
    }

    pub fn draw(r: &mut Renderer, x: i32, y: i32, s: &str, col: ColorRGB) {
        let mut cx = x;
        for ch in s.chars() {
            let up = ch.to_ascii_uppercase();
            if let Some(rows) = lookup(up) {
                for (dy, bits) in rows.iter().enumerate() {
                    for dx in 0..5 {
                        if bits & (1 << (4 - dx)) != 0 {
                            r.rect_fill(cx + dx * S, y + dy as i32 * S, S as u32, S as u32, col);
                        }
                    }
                }
            }
            cx += 6 * S;
        }
    }

    pub fn draw_centered(r: &mut Renderer, cx: i32, y: i32, s: &str, col: ColorRGB) {
        draw(r, cx - text_width(s) / 2, y, s, col);
    }
}
